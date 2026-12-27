//! Win32 resources used by both screen capture and layered windows.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::{
    Foundation::POINT,
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

use super::{Rect, RgbaImage};

// Tokio workers can be reused for unrelated code. Never change the process
// DPI policy or leave a different awareness context on the calling thread.
pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub(crate) fn enter() -> io::Result<Self> {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(previous))
    }

    pub(crate) fn cursor(&self) -> io::Result<POINT> {
        let mut point = POINT::default();
        if unsafe { GetPhysicalCursorPos(&mut point) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(point)
    }

    pub(crate) fn workspace(&self) -> io::Result<Rect> {
        unsafe {
            let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if width <= 0 || height <= 0 {
                return Err(io::Error::other(
                    "GetSystemMetrics(SM_CXVIRTUALSCREEN/SM_CYVIRTUALSCREEN)",
                ));
            }
            Ok(Rect {
                x: GetSystemMetrics(SM_XVIRTUALSCREEN),
                y: GetSystemMetrics(SM_YVIRTUALSCREEN),
                width: width as u32,
                height: height as u32,
            })
        }
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

// A 32-bit top-down DIB has one tightly packed row per scanline. The screen
// and memory contexts and selected bitmap are all local to the owning thread.
pub(crate) struct Dib {
    screen: HDC,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    len: usize,
    pub(crate) size: (u32, u32),
}

impl Dib {
    pub(crate) fn new(width: u32, height: u32) -> io::Result<Self> {
        let len = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|&len| len > 0 && len <= i32::MAX as u32)
            .ok_or_else(|| io::Error::other("Invalid DIB size"))?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let mut dib = Self {
                screen: GetDC(null_mut()),
                dc: null_mut(),
                bitmap: null_mut(),
                previous: null_mut(),
                bits: null_mut(),
                len: len as usize,
                size: (width, height),
            };
            if dib.screen.is_null() {
                return Err(io::Error::last_os_error());
            }
            dib.dc = CreateCompatibleDC(dib.screen);
            if dib.dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut bits = null_mut();
            dib.bitmap =
                CreateDIBSection(dib.screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dib.bitmap.is_null() || bits.is_null() {
                return Err(io::Error::last_os_error());
            }
            dib.bits = bits.cast();
            dib.previous = SelectObject(dib.dc, dib.bitmap);
            if dib.previous.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(dib)
        }
    }

    /// Copy tiny-skia's premultiplied RGBA into GDI's premultiplied BGRA.
    pub(crate) fn upload_rects(
        &mut self,
        rgba: &[u8],
        damage: &[Rect],
    ) -> io::Result<Option<(HDC, Rect)>> {
        use super::win32_plan::{copy_bgra, dirty_union};
        if rgba.len() != self.len {
            return Err(io::Error::other("DIB dimensions do not match the surface"));
        }
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) };
        let (width, height) = self.size;
        Ok(
            dirty_union(width, height, damage, |r| copy_bgra(dst, rgba, width, r))
                .map(|r| (self.dc, r)),
        )
    }

    pub(super) fn capture(bounds: Rect) -> io::Result<RgbaImage> {
        let _pixels = PhysicalPixels::enter()?;
        let dib = Self::new(bounds.width, bounds.height)?;
        let mut data = unsafe {
            if BitBlt(
                dib.dc,
                0,
                0,
                bounds.width as i32,
                bounds.height as i32,
                dib.screen,
                bounds.x,
                bounds.y,
                SRCCOPY | CAPTUREBLT,
            ) == 0
                || GdiFlush() == 0
            {
                return Err(io::Error::last_os_error());
            }
            // GdiFlush guarantees the blit is complete before CPU access.
            std::slice::from_raw_parts(dib.bits, dib.len).to_vec()
        };
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        RgbaImage::from_raw(bounds.width, bounds.height, data)
            .ok_or_else(|| io::Error::other("Invalid DIB dimensions"))
    }

    /// Blit `bounds` directly into this reusable DIB without reallocating GDI objects,
    /// returning a borrowed slice of top-down BGRA32 pixels valid until the next blit.
    pub(crate) fn blit_reuse(&mut self, x: i32, y: i32) -> io::Result<&[u8]> {
        self.blit_reuse_flags(x, y, SRCCOPY | CAPTUREBLT)
    }

    /// Ultra-fast hardware-composited primary blit (`SRCCOPY` only, no `CAPTUREBLT` DWM stall)
    /// for high-frequency continuous world-model awareness frames.
    pub(crate) fn blit_reuse_fast(&mut self, x: i32, y: i32) -> io::Result<&[u8]> {
        self.blit_reuse_flags(x, y, SRCCOPY)
    }

    fn blit_reuse_flags(&mut self, x: i32, y: i32, rop: u32) -> io::Result<&[u8]> {
        let (w, h) = self.size;
        unsafe {
            if BitBlt(
                self.dc,
                0,
                0,
                w as i32,
                h as i32,
                self.screen,
                x,
                y,
                rop,
            ) == 0
                || GdiFlush() == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(std::slice::from_raw_parts(self.bits, self.len))
        }
    }
}

/// Output from the persistent zero-copy primary monitor capture + fused BGRA->RGB downscaler.
pub(crate) struct FastCapturedFrame {
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub monitor_w: u32,
    pub monitor_h: u32,
    pub out_w: u32,
    pub out_h: u32,
    pub rgb_bytes: Vec<u8>,
    pub luma_thumb: Vec<u8>,
    pub frame_hash: u64,
    pub capture_us: u64,
    pub preprocess_us: u64,
}

struct FastCaptureRequest {
    max_width: u32,
    patch_multiple: u32,
    thumb_w: u32,
    thumb_h: u32,
    reply: std::sync::mpsc::SyncSender<io::Result<FastCapturedFrame>>,
}

static FAST_CAPTURE_TX: std::sync::OnceLock<std::sync::mpsc::SyncSender<FastCaptureRequest>> =
    std::sync::OnceLock::new();

fn start_persistent_capture_worker() -> std::sync::mpsc::SyncSender<FastCaptureRequest> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<FastCaptureRequest>(2);
    std::thread::Builder::new()
        .name("neuro-screen-capture".into())
        .spawn(move || {
            // Enter Per-Monitor V2 DPI awareness ONCE on this dedicated GDI capture thread.
            let _dpi_guard = PhysicalPixels::enter().ok();
            let mut cached_dib: Option<Dib> = None;
            let mut cached_dims: (u32, u32) = (0, 0);

            while let Ok(req) = rx.recv() {
                let res = (|| -> io::Result<FastCapturedFrame> {
                    let t_cap = std::time::Instant::now();
                    // Fast (< 0.01 ms) primary monitor physical dimensions (origin is always 0,0 for primary).
                    let mon_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1) as u32;
                    let mon_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1) as u32;

                    if cached_dims != (mon_w, mon_h) || cached_dib.is_none() {
                        cached_dib = Some(Dib::new(mon_w, mon_h)?);
                        cached_dims = (mon_w, mon_h);
                    }
                    let dib = cached_dib
                        .as_mut()
                        .ok_or_else(|| io::Error::other("Primary DIB unavailable"))?;
                    let thumb_only = req.max_width == 0;
                    let bgra = match if thumb_only {
                        dib.blit_reuse_fast(0, 0)
                    } else {
                        dib.blit_reuse(0, 0)
                    } {
                        Ok(slice) => slice,
                        Err(_) => {
                            // Desktop DC can become stale across display mode switches / UAC; recreate once.
                            cached_dib = Some(Dib::new(mon_w, mon_h)?);
                            let d2 = cached_dib
                                .as_mut()
                                .ok_or_else(|| io::Error::other("Primary DIB recreate failed"))?;
                            if thumb_only {
                                d2.blit_reuse_fast(0, 0)?
                            } else {
                                d2.blit_reuse(0, 0)?
                            }
                        }
                    };
                    let capture_us = t_cap.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;

                    let t_pre = std::time::Instant::now();
                    if thumb_only {
                        let luma_thumb = fast_bgra_to_luma_thumb(
                            bgra,
                            mon_w,
                            mon_h,
                            req.thumb_w.max(1),
                            req.thumb_h.max(1),
                        );
                        let frame_hash = xxhash_rust::xxh3::xxh3_64(&luma_thumb);
                        let preprocess_us =
                            t_pre.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        return Ok(FastCapturedFrame {
                            monitor_x: 0,
                            monitor_y: 0,
                            monitor_w: mon_w,
                            monitor_h: mon_h,
                            out_w: req.thumb_w.max(1),
                            out_h: req.thumb_h.max(1),
                            rgb_bytes: Vec::new(),
                            luma_thumb,
                            frame_hash,
                            capture_us,
                            preprocess_us,
                        });
                    }
                    let mult = req.patch_multiple.max(1);
                    let scale = if mon_w > req.max_width && req.max_width >= 320 {
                        req.max_width as f64 / mon_w as f64
                    } else {
                        1.0
                    };
                    let raw_w = ((mon_w as f64 * scale).round() as u32).max(mult);
                    let raw_h = ((mon_h as f64 * scale).round() as u32).max(mult);
                    let half = mult / 2;
                    let out_w = ((raw_w + half) / mult).max(1) * mult;
                    let out_h = ((raw_h + half) / mult).max(1) * mult;

                    let rgb_bytes =
                        fused_bgra_to_rgb_bilinear(bgra, mon_w, mon_h, out_w, out_h);
                    let luma_thumb = fast_rgb_to_luma_thumb(
                        &rgb_bytes,
                        out_w,
                        out_h,
                        req.thumb_w.max(1),
                        req.thumb_h.max(1),
                    );
                    // Hash both the 96x54 luma thumbnail and strided RGB samples so even tiny
                    // text-cursor or single-word changes invalidate cached JPEG frames immediately.
                    let frame_hash = hash_rgb_and_thumb(&rgb_bytes, &luma_thumb);
                    let preprocess_us =
                        t_pre.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;

                    Ok(FastCapturedFrame {
                        monitor_x: 0,
                        monitor_y: 0,
                        monitor_w: mon_w,
                        monitor_h: mon_h,
                        out_w,
                        out_h,
                        rgb_bytes,
                        luma_thumb,
                        frame_hash,
                        capture_us,
                        preprocess_us,
                    })
                })();
                let _ = req.reply.send(res);
            }
        })
        .expect("spawn neuro-screen-capture thread");
    tx
}

/// Capture the primary monitor via the persistent reusable DIB worker and run single-pass fused
/// BGRA->RGB bilinear downscaling + fast luma thumbnail generation with zero intermediate copies.
pub(crate) fn capture_primary_fast(
    max_width: u32,
    patch_multiple: u32,
    thumb_w: u32,
    thumb_h: u32,
) -> io::Result<FastCapturedFrame> {
    let tx = FAST_CAPTURE_TX.get_or_init(start_persistent_capture_worker);
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    tx.send(FastCaptureRequest {
        max_width,
        patch_multiple,
        thumb_w,
        thumb_h,
        reply: reply_tx,
    })
    .map_err(|_| io::Error::other("Persistent screen capture worker disconnected"))?;
    reply_rx
        .recv()
        .map_err(|_| io::Error::other("Persistent screen capture worker closed"))?
}

/// Single-pass fixed-point 16.16 bilinear BGRA32 -> RGB24 downscaler.
/// Reads directly from the kernel-mapped GDI DIB buffer (ZERO full-resolution copies, ZERO floats).
pub(crate) fn fused_bgra_to_rgb_bilinear(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 3];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || bgra.len() < sw * sh * 4 {
        return out;
    }

    if sw == dw && sh == dh {
        for (dst_px, src_px) in out.chunks_exact_mut(3).zip(bgra.chunks_exact(4)) {
            dst_px[0] = src_px[2];
            dst_px[1] = src_px[1];
            dst_px[2] = src_px[0];
        }
        return out;
    }

    // Precompute horizontal source pixel indices (byte offsets * 4) and 8-bit blend weights (0..256).
    let mut x_off0 = Vec::with_capacity(dw);
    let mut x_off1 = Vec::with_capacity(dw);
    let mut x_w1 = Vec::with_capacity(dw);
    let max_x = sw.saturating_sub(1);
    for dx in 0..dw {
        let num = ((dx as u64 * 2 + 1) * sw as u64).saturating_sub(dw as u64);
        let fp = (num << 8) / (2 * dw as u64);
        let x0 = ((fp >> 8) as usize).min(max_x);
        let x1 = (x0 + 1).min(max_x);
        let frac = (fp & 0xFF) as u32;
        x_off0.push(x0 * 4);
        x_off1.push(x1 * 4);
        x_w1.push(frac);
    }

    let stride = sw * 4;
    let max_y = sh.saturating_sub(1);
    for dy in 0..dh {
        let num = ((dy as u64 * 2 + 1) * sh as u64).saturating_sub(dh as u64);
        let fp = (num << 8) / (2 * dh as u64);
        let y0 = ((fp >> 8) as usize).min(max_y);
        let y1 = (y0 + 1).min(max_y);
        let wy1 = (fp & 0xFF) as u32;
        let wy0 = 256 - wy1;

        let row0 = &bgra[y0 * stride..(y0 + 1) * stride];
        let row1 = &bgra[y1 * stride..(y1 + 1) * stride];
        let dst_row = &mut out[dy * dw * 3..(dy + 1) * dw * 3];

        for dx in 0..dw {
            let o0 = x_off0[dx];
            let o1 = x_off1[dx];
            let wx1 = x_w1[dx];
            let wx0 = 256 - wx1;

            let w00 = wx0 * wy0;
            let w01 = wx1 * wy0;
            let w10 = wx0 * wy1;
            let w11 = wx1 * wy1;

            // BGRA memory layout: [0]=B, [1]=G, [2]=R
            let b = (row0[o0] as u32 * w00
                + row0[o1] as u32 * w01
                + row1[o0] as u32 * w10
                + row1[o1] as u32 * w11
                + 32768)
                >> 16;
            let g = (row0[o0 + 1] as u32 * w00
                + row0[o1 + 1] as u32 * w01
                + row1[o0 + 1] as u32 * w10
                + row1[o1 + 1] as u32 * w11
                + 32768)
                >> 16;
            let r = (row0[o0 + 2] as u32 * w00
                + row0[o1 + 2] as u32 * w01
                + row1[o0 + 2] as u32 * w10
                + row1[o1 + 2] as u32 * w11
                + 32768)
                >> 16;

            let d = dx * 3;
            dst_row[d] = r as u8;
            dst_row[d + 1] = g as u8;
            dst_row[d + 2] = b as u8;
        }
    }
    out
}

/// Fast integer box-sampled RGB24 -> grayscale luma thumbnail (< 0.3 ms for 896x512 -> 96x54).
pub(crate) fn fast_rgb_to_luma_thumb(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    thumb_w: u32,
    thumb_h: u32,
) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let tw = thumb_w as usize;
    let th = thumb_h as usize;
    let mut out = vec![0u8; tw * th];
    if sw == 0 || sh == 0 || tw == 0 || th == 0 || rgb.len() < sw * sh * 3 {
        return out;
    }
    let stride = sw * 3;
    for ty in 0..th {
        let y0 = (ty * sh) / th;
        let y1 = (((ty + 1) * sh) / th).max(y0 + 1).min(sh);
        let ym = (y0 + y1 - 1) / 2;
        for tx in 0..tw {
            let x0 = (tx * sw) / tw;
            let x1 = (((tx + 1) * sw) / tw).max(x0 + 1).min(sw);
            let xm = (x0 + x1 - 1) / 2;
            // 4-point box tap (corners + center) captures thin text strokes cleanly in O(1) per tile.
            let pts = [
                y0 * stride + x0 * 3,
                y0 * stride + (x1 - 1) * 3,
                (y1 - 1) * stride + x0 * 3,
                ym * stride + xm * 3,
            ];
            let mut sum = 0u32;
            for idx in pts {
                let luma = (rgb[idx] as u32 * 77
                    + rgb[idx + 1] as u32 * 150
                    + rgb[idx + 2] as u32 * 29)
                    >> 8;
                sum += luma;
            }
            out[ty * tw + tx] = (sum >> 2) as u8;
        }
    }
    out
}

/// Direct 4-point box-sampled BGRA32 -> grayscale luma thumbnail (< 0.1 ms, zero RGB copy)
/// used by `LiveWorldModel` for high-frequency continuous screen awareness.
pub(crate) fn fast_bgra_to_luma_thumb(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    thumb_w: u32,
    thumb_h: u32,
) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let tw = thumb_w as usize;
    let th = thumb_h as usize;
    let mut out = vec![0u8; tw * th];
    if sw == 0 || sh == 0 || tw == 0 || th == 0 || bgra.len() < sw * sh * 4 {
        return out;
    }
    let stride = sw * 4;
    for ty in 0..th {
        let y0 = (ty * sh) / th;
        let y1 = (((ty + 1) * sh) / th).max(y0 + 1).min(sh);
        let ym = (y0 + y1 - 1) / 2;
        for tx in 0..tw {
            let x0 = (tx * sw) / tw;
            let x1 = (((tx + 1) * sw) / tw).max(x0 + 1).min(sw);
            let xm = (x0 + x1 - 1) / 2;
            let pts = [
                y0 * stride + x0 * 4,
                y0 * stride + (x1 - 1) * 4,
                (y1 - 1) * stride + x0 * 4,
                ym * stride + xm * 4,
            ];
            let mut sum = 0u32;
            for idx in pts {
                // BGRA memory layout: [0]=B, [1]=G, [2]=R
                let luma = (bgra[idx + 2] as u32 * 77
                    + bgra[idx + 1] as u32 * 150
                    + bgra[idx] as u32 * 29)
                    >> 8;
                sum += luma;
            }
            out[ty * tw + tx] = (sum >> 2) as u8;
        }
    }
    out
}

fn hash_rgb_and_thumb(rgb: &[u8], thumb: &[u8]) -> u64 {
    let h_thumb = xxhash_rust::xxh3::xxh3_64(thumb);
    let h_rgb = xxhash_rust::xxh3::xxh3_64(rgb);
    h_thumb ^ h_rgb.rotate_left(17)
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.screen.is_null() {
                ReleaseDC(null_mut(), self.screen);
            }
        }
    }
}
