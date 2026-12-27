//! Live Screen Perception, Hybrid UIA Tree Indexing, Set-of-Mark Grounding, & Change Detection.
//!
//! Captures the active monitor using DeskDive's native desktop capture (HUD excluded via
//! `WDA_EXCLUDEFROMCAPTURE`), resizes adaptively for fast local VLM token throughput, extracts
//! visible interactive UIA controls via `computer-use` (`get_state`), renders numbered Set-of-Mark
//! badges onto the model's private screenshot copy, and hashes/diffs frames with tile sensitivity
//! so even small text-box edits reliably register as visual change.

use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
#[cfg(not(target_os = "windows"))]
use image::imageops::FilterType;
use image::{Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DIFF_W: u32 = 96;
pub const DIFF_H: u32 = 54;
/// Holo3.1-9B (`qwen3_5` vision config): `patch_size = 16`, `spatial_merge_size = 2` -> `32 px` grid.
pub const HOLO_VISION_PATCH_MULTIPLE: u32 = 32;

static OBSERVATION_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiaDiagnostics {
    pub source: String,
    pub raw_node_count: usize,
    pub parsed_count: usize,
    pub filtered_offscreen: usize,
    pub modal_detected: bool,
    pub acquisition_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiElementTarget {
    pub id: usize,
    pub name: String,
    pub role: String,
    /// Center coordinates in the resized screenshot image space (`0..image_w`, `0..image_h`).
    pub img_x: i32,
    pub img_y: i32,
    /// Normalized 0..1000 center coordinates on the captured monitor.
    pub norm_x: i32,
    pub norm_y: i32,
    /// Physical pixel bounds `(x, y, w, h)`.
    pub px_x: i32,
    pub px_y: i32,
    pub px_w: i32,
    pub px_h: i32,
    pub is_password: bool,
    #[serde(default)]
    pub is_editable: bool,
    #[serde(default)]
    pub value: Option<String>,
    pub uia_ref: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PerceptionTimings {
    pub capture_us: u64,
    pub accessibility_us: u64,
    pub preprocessing_us: u64,
    pub encoding_us: u64,
}

fn elapsed_us(started: Instant) -> u64 {
    started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
}

/// Retains only the previous thumbnail and its window binding within a run.
#[derive(Default)]
pub(crate) struct VisualSession {
    previous: Option<VisualSample>,
}

struct VisualSample {
    window: (isize, u32, String),
    monitor: (i32, i32, u32, u32),
    thumbnail: Vec<u8>,
}

impl VisualSession {
    pub(crate) fn difference(&self, observation: &ScreenObservation) -> Option<f32> {
        self.compare(
            observation.foreground_hwnd,
            observation.foreground_pid,
            &observation.active_window_title,
            observation.monitor_identity(),
            &observation.luma_thumb,
        )
    }

    fn compare(
        &self,
        hwnd: isize,
        pid: u32,
        title: &str,
        monitor: (i32, i32, u32, u32),
        thumbnail: &[u8],
    ) -> Option<f32> {
        let sample = self.previous.as_ref()?;
        if hwnd == 0
            || sample.window.0 != hwnd
            || sample.window.1 != pid
            || sample.window.2 != title
            || sample.monitor != monitor
            || sample.thumbnail.len() != thumbnail.len()
        {
            return None;
        }
        Some(frame_diff_score(&sample.thumbnail, thumbnail))
    }

    pub(crate) fn record(&mut self, observation: &ScreenObservation) {
        self.previous = Some(VisualSample {
            window: (
                observation.foreground_hwnd,
                observation.foreground_pid,
                observation.active_window_title.clone(),
            ),
            monitor: observation.monitor_identity(),
            thumbnail: observation.luma_thumb.clone(),
        });
    }
}

#[derive(Debug, Clone)]
pub struct ScreenObservation {
    pub observation_revision: u64,
    pub timings: PerceptionTimings,
    pub timestamp_ms: u64,
    pub foreground_hwnd: isize,
    pub foreground_pid: u32,
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub monitor_w: u32,
    pub monitor_h: u32,
    /// Exact screen dimensions used by Win32 input (`enigo`) and overlays (`GetSystemMetrics`),
    /// eliminating any DPI-scaling click offset across 100%/125%/150%/200% displays.
    pub input_w: u32,
    pub input_h: u32,
    /// Exact width and height of the JPEG sent to Holo3.1-9B (32 px patch-aligned, e.g. 896x512).
    pub image_w: u32,
    pub image_h: u32,
    pub active_window_title: String,
    pub open_windows: Vec<String>,
    pub elements: Vec<UiElementTarget>,
    pub uia_diagnostics: UiaDiagnostics,
    pub jpeg_b64: String,
    pub frame_hash: u64,
    /// 96×54 grayscale thumbnail for tile-sensitive visual change diffing between turns.
    pub luma_thumb: Vec<u8>,
}

impl ScreenObservation {
    fn monitor_identity(&self) -> (i32, i32, u32, u32) {
        (self.monitor_x, self.monitor_y, self.monitor_w, self.monitor_h)
    }

    /// Map coordinates in the sent JPEG's native pixel space (`0..image_w`, `0..image_h`)
    /// directly onto `enigo` / Win32 input coordinates (exact at any Windows DPI scaling!).
    pub fn image_to_physical(&self, ix: i32, iy: i32) -> (i32, i32) {
        let iw = self.image_w.max(1) as f64;
        let ih = self.image_h.max(1) as f64;
        let cx = (ix.clamp(0, self.image_w as i32) as f64) / iw;
        let cy = (iy.clamp(0, self.image_h as i32) as f64) / ih;
        let px = (cx * (self.input_w.saturating_sub(1)) as f64).round() as i32;
        let py = (cy * (self.input_h.saturating_sub(1)) as f64).round() as i32;
        (px, py)
    }

    /// Map Holo3.1-9B normalized `[0, 1000]` coordinates cleanly onto Win32/enigo input coordinates
    /// (DPI-exact across 100%/125%/150%/200% scaling and non-zero multi-monitor origins!).
    pub fn norm_to_input(&self, nx: i32, ny: i32) -> (i32, i32) {
        let cx = nx.clamp(0, 1000) as f64 / 1000.0;
        let cy = ny.clamp(0, 1000) as f64 / 1000.0;
        let (ox, oy) = if self.input_w == self.monitor_w && self.input_h == self.monitor_h {
            (self.monitor_x, self.monitor_y)
        } else {
            (0, 0)
        };
        let px = ox + (cx * (self.input_w.saturating_sub(1)) as f64).round() as i32;
        let py = oy + (cy * (self.input_h.saturating_sub(1)) as f64).round() as i32;
        (px, py)
    }

    /// Map a UIA element's center cleanly into `enigo` / Win32 input coordinates.
    pub fn element_to_input(&self, el: &UiElementTarget) -> (i32, i32) {
        self.norm_to_input(el.norm_x, el.norm_y)
    }

    /// Map normalized `0..1000` coordinates cleanly onto physical monitor pixel coordinates.
    pub fn norm_to_physical(&self, nx: i32, ny: i32) -> (i32, i32) {
        let cx = nx.clamp(0, 1000) as f64 / 1000.0;
        let cy = ny.clamp(0, 1000) as f64 / 1000.0;
        let px = self.monitor_x + (cx * (self.monitor_w.saturating_sub(1)) as f64).round() as i32;
        let py = self.monitor_y + (cy * (self.monitor_h.saturating_sub(1)) as f64).round() as i32;
        (px, py)
    }

    /// Format compact COM UIA element table using Holo2-4B normalized `[0, 1000]` coordinates.
    pub fn format_element_table(&self) -> String {
        if self.elements.is_empty() {
            return String::new();
        }
        let mut lines = Vec::with_capacity(self.elements.len());
        for el in &self.elements {
            let pw = if el.is_password { " [PASSWORD]" } else { "" };
            let ed = if el.is_editable { " [EDITABLE]" } else { "" };
            lines.push(format!(
                "id={}: \"{}\" ({}) @({},{}){}{}",
                el.id, el.name, el.role, el.norm_x, el.norm_y, ed, pw
            ));
        }
        lines.join("\n")
    }

    /// Rank visible UIA elements by relevance to `goal` + interactivity, skip `excluded_names`
    /// (controls that already produced 0 visual change), and cap strictly to `limit` so small
    /// 2B–7B local VLMs stay fast and well within KV memory budget!
    pub fn format_ranked_element_table(
        &self,
        goal: &str,
        excluded_names: &std::collections::HashSet<String>,
        limit: usize,
    ) -> String {
        let ranked = rank_ui_elements(&self.elements, goal, excluded_names, limit);
        if ranked.is_empty() {
            return self.format_element_table();
        }
        ranked
            .iter()
            .map(|el| {
                let pw = if el.is_password { " [PASSWORD]" } else { "" };
                let ed = if el.is_editable { " [EDITABLE]" } else { "" };
                format!(
                    "id={}: \"{}\" ({}) @({},{}){}{}",
                    el.id, el.name, el.role, el.norm_x, el.norm_y, ed, pw
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Score & rank visible UIA controls by goal keyword match, interactivity (`Edit`/`Button`/`Tab`),
/// and non-empty meaningful names, demoting noisy help/feedback links.
pub fn rank_ui_elements(
    elements: &[UiElementTarget],
    goal: &str,
    excluded_names: &std::collections::HashSet<String>,
    limit: usize,
) -> Vec<UiElementTarget> {
    let goal_tokens = super::memory::extract_keywords(goal);
    let mut scored: Vec<(i32, usize, &UiElementTarget)> = elements
        .iter()
        .enumerate()
        .filter(|(_, el)| !excluded_names.contains(&el.name.to_lowercase()))
        .map(|(ord, el)| {
            let low = el.name.to_lowercase();
            let role_low = el.role.to_lowercase();
            let mut score = 0i32;
            for tok in &goal_tokens {
                if low == *tok {
                    score += 140;
                } else if low.split_whitespace().any(|w| w == tok) {
                    score += 95;
                } else if low.contains(tok.as_str()) {
                    score += 55;
                }
            }
            if el.is_editable {
                score += 45;
            }
            if role_low.contains("edit") || role_low.contains("search") || role_low.contains("combo") {
                score += 35;
            } else if role_low.contains("button") || role_low.contains("tab") || role_low.contains("menu") {
                score += 22;
            } else if role_low.contains("list") || role_low.contains("tree") || role_low.contains("check") {
                score += 14;
            }
            if low.contains("get help")
                || low.contains("give feedback")
                || low.contains("learn more")
                || low.contains("privacy")
            {
                score -= 40;
            }
            if el.px_w >= 20 && el.px_h >= 16 {
                score += 10;
            }
            (score, ord, el)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(limit.max(1))
        .map(|(_, _, el)| el.clone())
        .collect()
}

/// Tile-aware change score (0.0..255.0) between two luma thumbnails.
/// Uses the maximum mean-absolute-difference across 6×4 spatial tiles when sized 96×54
/// (falling back to global MAD for arbitrary test vectors) so small text-box edits or
/// taskbar highlights reliably register as real screen change.
pub fn frame_diff_score(prev: &[u8], curr: &[u8]) -> f32 {
    if prev.len() != curr.len() || prev.is_empty() {
        return 255.0;
    }
    let expected = (DIFF_W * DIFF_H) as usize;
    if prev.len() == expected {
        let tile_w = (DIFF_W / 6) as usize; // 16
        let tile_h = (DIFF_H / 4) as usize; // 13
        let mut max_tile_mad = 0.0f32;
        for ty in 0..4 {
            for tx in 0..6 {
                let mut sum = 0u32;
                let mut count = 0u32;
                for y in (ty * tile_h)..((ty + 1) * tile_h).min(DIFF_H as usize) {
                    let row = y * DIFF_W as usize;
                    for x in (tx * tile_w)..((tx + 1) * tile_w).min(DIFF_W as usize) {
                        let idx = row + x;
                        sum += (prev[idx] as i32 - curr[idx] as i32).unsigned_abs();
                        count += 1;
                    }
                }
                if count > 0 {
                    let mad = sum as f32 / count as f32;
                    if mad > max_tile_mad {
                        max_tile_mad = mad;
                    }
                }
            }
        }
        return max_tile_mad;
    }

    let sum: u32 = prev
        .iter()
        .zip(curr.iter())
        .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs())
        .sum();
    sum as f32 / prev.len() as f32
}

/// Cached encoded JPEG for exact frame-hash deduplication when the screen pixels did not change.
static LAST_JPEG_CACHE: std::sync::Mutex<Option<(u64, u32, u32, String)>> =
    std::sync::Mutex::new(None);

/// Capture live desktop screen (HUD-excluded), inspect UIA interactive elements and open windows
/// IN PARALLEL, run single-pass fused BGRA->RGB downscaling + fast box luma thumbnail, and
/// deduplicate JPEG encoding when the exact frame hash is unchanged.
pub fn observe_screen(max_width: u32) -> Result<ScreenObservation, String> {
    let input_dims = super::automation::input_screen_dimensions();
    let foreground_before = super::automation::get_foreground_window_info();

    #[cfg(target_os = "windows")]
    let (
        mon_x,
        mon_y,
        mon_w,
        mon_h,
        out_w,
        out_h,
        rgb_bytes,
        luma_thumb,
        frame_hash,
        native_title,
        capture_us,
        preprocessing_us,
        uia_report,
        open_windows,
        fg_after,
        accessibility_us,
    ) = {
        // Overlap persistent zero-copy GDI capture + fused downscale with native COM UIA walk!
        let (cap_res, (uia_report, open_windows, fg_after, accessibility_us)) =
            std::thread::scope(|s| {
                let cap_handle = s.spawn(|| {
                    crate::desktop::capture_primary_fast_downscaled(
                        max_width,
                        HOLO_VISION_PATCH_MULTIPLE,
                        DIFF_W,
                        DIFF_H,
                    )
                    .map_err(|e| format!("Win32 persistent fast capture failed: {e}"))
                });
                let uia_stage = Instant::now();
                let uia_report = super::uia_win32::inspect_foreground_uia_detailed(180);
                let open_windows = super::automation::list_open_windows();
                let fg_after = super::automation::get_foreground_window_info();
                let accessibility_us = elapsed_us(uia_stage);
                let cap_res = cap_handle
                    .join()
                    .unwrap_or_else(|_| Err("Screen capture worker panicked".to_string()));
                (cap_res, (uia_report, open_windows, fg_after, accessibility_us))
            });
        let frame = cap_res?;
        (
            frame.monitor_x,
            frame.monitor_y,
            frame.monitor_w,
            frame.monitor_h,
            frame.out_w,
            frame.out_h,
            frame.rgb_bytes,
            frame.luma_thumb,
            frame.frame_hash,
            None::<String>,
            frame.capture_us,
            frame.preprocess_us,
            uia_report,
            open_windows,
            fg_after,
            accessibility_us,
        )
    };

    #[cfg(not(target_os = "windows"))]
    let (
        mon_x,
        mon_y,
        mon_w,
        mon_h,
        out_w,
        out_h,
        rgb_bytes,
        luma_thumb,
        frame_hash,
        native_title,
        capture_us,
        preprocessing_us,
        uia_report,
        open_windows,
        fg_after,
        accessibility_us,
    ) = {
        let stage = Instant::now();
        let (mon_x, mon_y, mon_w, mon_h, rgb, native_title) = capture_primary_rgb()?;
        let capture_us = elapsed_us(stage);
        let scale = if mon_w > max_width && max_width >= 320 {
            max_width as f64 / mon_w as f64
        } else {
            1.0
        };
        let raw_w = ((mon_w as f64 * scale).round() as u32).max(HOLO_VISION_PATCH_MULTIPLE);
        let raw_h = ((mon_h as f64 * scale).round() as u32).max(HOLO_VISION_PATCH_MULTIPLE);
        let half = HOLO_VISION_PATCH_MULTIPLE / 2;
        let out_w = ((raw_w + half) / HOLO_VISION_PATCH_MULTIPLE).max(1) * HOLO_VISION_PATCH_MULTIPLE;
        let out_h = ((raw_h + half) / HOLO_VISION_PATCH_MULTIPLE).max(1) * HOLO_VISION_PATCH_MULTIPLE;

        let uia_stage = Instant::now();
        let uia_report = super::uia_win32::inspect_foreground_uia_detailed(180);
        let open_windows = super::automation::list_open_windows();
        let fg_after = super::automation::get_foreground_window_info();
        let accessibility_us = elapsed_us(uia_stage);

        let pre_stage = Instant::now();
        let model_img = if out_w != mon_w || out_h != mon_h {
            image::imageops::resize(&rgb, out_w, out_h, FilterType::Triangle)
        } else {
            rgb
        };
        let thumb_img = image::imageops::resize(&model_img, DIFF_W, DIFF_H, FilterType::Triangle);
        let luma_thumb: Vec<u8> = thumb_img
            .pixels()
            .map(|p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8)
            .collect();
        let rgb_bytes = model_img.into_raw();
        let frame_hash = xxhash_rust::xxh3::xxh3_64(&luma_thumb)
            ^ xxhash_rust::xxh3::xxh3_64(&rgb_bytes).rotate_left(17);
        let preprocessing_us = elapsed_us(pre_stage);
        (
            mon_x,
            mon_y,
            mon_w,
            mon_h,
            out_w,
            out_h,
            rgb_bytes,
            luma_thumb,
            frame_hash,
            native_title,
            capture_us,
            preprocessing_us,
            uia_report,
            open_windows,
            fg_after,
            accessibility_us,
        )
    };

    let (input_w, input_h) = input_dims.unwrap_or((mon_w, mon_h));
    let (fg_hwnd, fg_pid, fg_title) =
        fg_after.unwrap_or((uia_report.hwnd, uia_report.pid, uia_report.window_title.clone()));

    #[cfg(target_os = "windows")]
    if foreground_before.as_ref().is_some_and(|(hwnd, pid, title)| {
        *hwnd != fg_hwnd || *pid != fg_pid || *title != fg_title
    }) || (uia_report.hwnd != 0 && uia_report.hwnd != fg_hwnd)
    {
        return Err(
            "The foreground changed during screen capture. Observe the current window again."
                .into(),
        );
    }
    #[cfg(not(target_os = "windows"))]
    let _ = foreground_before;

    let active_window_title = if fg_title.trim().is_empty() {
        native_title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Windows Desktop".into())
    } else {
        fg_title
    };

    let elements =
        map_native_uia_nodes(&uia_report.controls, mon_x, mon_y, mon_w, mon_h, out_w, out_h);
    let uia_diagnostics = UiaDiagnostics {
        source: "win32_uia_com".to_string(),
        raw_node_count: uia_report.raw_node_count,
        parsed_count: elements.len(),
        filtered_offscreen: uia_report.filtered_offscreen,
        modal_detected: uia_report.modal_detected,
        acquisition_error: uia_report.acquisition_error.clone(),
    };

    let _ = capture_primary_rgb as fn() -> Result<(i32, i32, u32, u32, RgbImage, Option<String>), String>;

    // Render crisp numbered Set-of-Marks (SoM) badges directly onto the model's private RGB copy
    // (never onto the user's screen!) so Holo2-4B visually correlates `#id` boxes with `RANKED UI ELEMENTS`.
    let mut marked_rgb = rgb_bytes;
    if !elements.is_empty() && mon_w > 0 && mon_h > 0 && out_w > 0 && out_h > 0 {
        if let Some(mut img) = RgbImage::from_raw(out_w, out_h, marked_rgb) {
            let sx = out_w as f64 / mon_w as f64;
            let sy = out_h as f64 / mon_h as f64;
            draw_set_of_mark(&mut img, &elements, mon_x, mon_y, sx, sy);
            marked_rgb = img.into_raw();
        } else {
            marked_rgb = Vec::new();
        }
    }

    // Encode JPEG to base64 (deduplicated when frame_hash & dims are identical; quality 72 is
    // visually crisp for VLM grounding while ~20% faster and smaller over local loopback)
    let enc_stage = Instant::now();
    let cached_b64 = LAST_JPEG_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|(h, w, hh, b64)| (*h == frame_hash && *w == out_w && *hh == out_h).then(|| b64.clone()));
    let jpeg_b64 = if let Some(hit) = cached_b64 {
        hit
    } else if !marked_rgb.is_empty() {
        let mut jpeg_buf = Cursor::new(Vec::with_capacity(64 * 1024));
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_buf, 72);
        encoder
            .encode(
                &marked_rgb,
                out_w,
                out_h,
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| format!("JPEG encode failed: {e}"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(jpeg_buf.into_inner());
        *LAST_JPEG_CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((frame_hash, out_w, out_h, encoded.clone()));
        encoded
    } else {
        return Err("Failed to construct Set-of-Marks RGB buffer".into());
    };
    let encoding_us = elapsed_us(enc_stage);

    let observation_revision = OBSERVATION_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    Ok(ScreenObservation {
        observation_revision,
        timings: PerceptionTimings {
            capture_us,
            accessibility_us,
            preprocessing_us,
            encoding_us,
        },
        timestamp_ms,
        foreground_hwnd: fg_hwnd,
        foreground_pid: fg_pid,
        monitor_x: mon_x,
        monitor_y: mon_y,
        monitor_w: mon_w,
        monitor_h: mon_h,
        input_w,
        input_h,
        image_w: out_w,
        image_h: out_h,
        active_window_title,
        open_windows,
        elements,
        uia_diagnostics,
        jpeg_b64,
        frame_hash,
        luma_thumb,
    })
}

/// Convert native Windows `UiaControlNode`s into `UiElementTarget`s with exact `[0, 1000]`
/// normalized coordinates, editability, value, and password flags.
#[allow(clippy::too_many_arguments)]
fn map_native_uia_nodes(
    nodes: &[super::uia_win32::UiaControlNode],
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    img_w: u32,
    img_h: u32,
) -> Vec<UiElementTarget> {
    if mon_w == 0 || mon_h == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for node in nodes {
        if out.len() >= 56 || node.is_offscreen || !node.is_enabled {
            continue;
        }
        // Never expose read-only display/status Text nodes (e.g. Calculator "Display is 0")
        // as clickable [#id] targets — otherwise the model wastes turns clicking a static readout!
        if node.role.eq_ignore_ascii_case("text") && !node.is_editable {
            continue;
        }
        if node.w < 6 || node.h < 6 {
            continue;
        }
        if node.w as u32 > (mon_w * 85 / 100) && node.h as u32 > (mon_h * 85 / 100) {
            continue;
        }
        let cx = node.x + node.w / 2;
        let cy = node.y + node.h / 2;
        if cx < mon_x || cy < mon_y || cx >= mon_x + mon_w as i32 || cy >= mon_y + mon_h as i32 {
            continue;
        }
        let rel_x = (cx - mon_x) as f64 / mon_w as f64;
        let rel_y = (cy - mon_y) as f64 / mon_h as f64;
        let nx = (rel_x * 1000.0).round() as i32;
        let ny = (rel_y * 1000.0).round() as i32;
        let ix = (rel_x * img_w as f64).round() as i32;
        let iy = (rel_y * img_h as f64).round() as i32;
        let clean_name: String = if node.name.trim().is_empty() {
            node.role.clone()
        } else {
            node.name.trim().chars().take(48).collect()
        };
        let id = out.len() + 1;
        out.push(UiElementTarget {
            id,
            name: clean_name,
            role: node.role.clone(),
            img_x: ix.clamp(0, img_w as i32),
            img_y: iy.clamp(0, img_h as i32),
            norm_x: nx.clamp(0, 1000),
            norm_y: ny.clamp(0, 1000),
            px_x: node.x,
            px_y: node.y,
            px_w: node.w,
            px_h: node.h,
            is_password: node.is_password,
            is_editable: node.is_editable,
            value: node.value.clone(),
            uia_ref: if node.runtime_id.is_empty() {
                None
            } else {
                Some(node.runtime_id.clone())
            },
        });
    }
    out
}

fn capture_primary_rgb() -> Result<(i32, i32, u32, u32, RgbImage, Option<String>), String> {
    #[cfg(target_os = "windows")]
    {
        let (rect, rgba, active) = crate::desktop::capture_primary_sync()
            .map_err(|e| format!("Win32 native capture failed: {e}"))?;
        let (w, h) = rgba.dimensions();
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in rgba.as_raw().chunks_exact(4) {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        }
        let img = RgbImage::from_raw(w, h, rgb)
            .ok_or_else(|| "Captured frame buffer size mismatch".to_string())?;
        let title = active.map(|win| {
            if let Some(app) = win.app.filter(|a| !a.is_empty() && !win.title.contains(a)) {
                format!("{} — {}", win.title, app)
            } else {
                win.title
            }
        });
        return Ok((rect.x, rect.y, w, h, img, title));
    }

    #[cfg(not(target_os = "windows"))]
    {
        let resp = super::automation::dispatch_computer_use(serde_json::json!({
            "action": "screenshot",
            "format": "png",
            "base64": true,
            "no_overlay": true
        }))?;
        let b64 = resp
            .get("data")
            .or_else(|| resp.get("image"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Screenshot did not contain base64 image data".to_string())?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| e.to_string())?;
        let dyn_img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        let rgb = dyn_img.to_rgb8();
        let (w, h) = rgb.dimensions();
        Ok((0, 0, w, h, rgb, None))
    }
}

/// Extract interactive UIA elements from `computer-use` `get_state` output.
pub fn extract_uia_elements(
    state: &Value,
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    img_w: u32,
    img_h: u32,
) -> Vec<UiElementTarget> {
    let mut out = Vec::new();
    if let Some(tree_text) = state.get("tree").and_then(|v| v.as_str()) {
        parse_rendered_tree(tree_text, mon_x, mon_y, mon_w, mon_h, img_w, img_h, &mut out);
    }
    out
}

/// Parse `computer-use` `tree::render` lines such as:
/// `  [12] Button "Search" @420,88 120x36 value="..." actions=Invoke`
#[allow(clippy::too_many_arguments)]
pub fn parse_rendered_tree(
    tree_text: &str,
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    img_w: u32,
    img_h: u32,
    out: &mut Vec<UiElementTarget>,
) {
    if mon_w == 0 || mon_h == 0 {
        return;
    }
    for raw_line in tree_text.lines() {
        if out.len() >= 36 {
            break;
        }
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close_bracket) = line.find(']') else {
            continue;
        };
        let uia_index_str = &line[1..close_bracket];
        if uia_index_str.parse::<u32>().is_err() {
            continue;
        }
        let rest = line[close_bracket + 1..].trim();
        let mut parts = rest.splitn(2, char::is_whitespace);
        let role = parts.next().unwrap_or("").trim();
        let tail = parts.next().unwrap_or("").trim();

        let (label, after_label) = if let Some(stripped) = tail.strip_prefix('"') {
            extract_quoted_str(stripped)
        } else {
            (String::new(), tail)
        };

        let Some(at_pos) = after_label.find('@') else {
            continue;
        };
        let coord_str = &after_label[at_pos + 1..];
        let mut coord_tokens = coord_str.split_whitespace();
        let Some(xy_tok) = coord_tokens.next() else {
            continue;
        };
        let Some(wh_tok) = coord_tokens.next() else {
            continue;
        };
        let Some((xs, ys)) = xy_tok.split_once(',') else {
            continue;
        };
        let Some((ws, hs)) = wh_tok.split_once('x') else {
            continue;
        };
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            xs.parse::<i32>(),
            ys.parse::<i32>(),
            ws.parse::<i32>(),
            hs.parse::<i32>(),
        ) else {
            continue;
        };

        if w < 8 || h < 8 {
            continue;
        }
        if w as u32 > (mon_w * 85 / 100) && h as u32 > (mon_h * 85 / 100) {
            continue;
        }

        let role_low = role.to_lowercase();
        let has_actions = after_label.contains("actions=");
        let interactive_role = role_low.contains("button")
            || role_low.contains("edit")
            || role_low.contains("text")
            || role_low.contains("link")
            || role_low.contains("hyperlink")
            || role_low.contains("tab")
            || role_low.contains("menu")
            || role_low.contains("combo")
            || role_low.contains("check")
            || role_low.contains("radio")
            || role_low.contains("search")
            || role_low.contains("listitem")
            || role_low.contains("treeitem")
            || (has_actions && !label.is_empty());

        if !interactive_role {
            continue;
        }
        if label.is_empty() && !role_low.contains("edit") && !role_low.contains("text") {
            continue;
        }

        let cx = x + w / 2;
        let cy = y + h / 2;
        if cx < mon_x || cy < mon_y || cx >= mon_x + mon_w as i32 || cy >= mon_y + mon_h as i32 {
            continue;
        }

        let is_password = after_label.contains("value=\"••••\"")
            || role_low.contains("password")
            || role_low.contains("secure")
            || label.to_lowercase().contains("password");

        let rel_x = (cx - mon_x) as f64 / mon_w as f64;
        let rel_y = (cy - mon_y) as f64 / mon_h as f64;
        let nx = (rel_x * 1000.0).round() as i32;
        let ny = (rel_y * 1000.0).round() as i32;
        let ix = (rel_x * img_w as f64).round() as i32;
        let iy = (rel_y * img_h as f64).round() as i32;

        let clean_name: String = if label.is_empty() {
            role.to_string()
        } else {
            label.chars().take(42).collect()
        };

        let id = out.len() + 1;
        out.push(UiElementTarget {
            id,
            name: clean_name,
            role: role.to_string(),
            img_x: ix.clamp(0, img_w as i32),
            img_y: iy.clamp(0, img_h as i32),
            norm_x: nx.clamp(0, 1000),
            norm_y: ny.clamp(0, 1000),
            px_x: x,
            px_y: y,
            px_w: w,
            px_h: h,
            is_password,
            is_editable: role_low.contains("edit") || role_low.contains("document") || role_low.contains("search"),
            value: None,
            uia_ref: Some(uia_index_str.to_string()),
        });
    }
}

fn extract_quoted_str(s: &str) -> (String, &str) {
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return (out, &s[idx + 1..]);
        } else {
            out.push(ch);
        }
    }
    (out, "")
}

/// Draw crisp numbered Set-of-Mark badges onto the model's private resized screenshot copy.
fn draw_set_of_mark(
    img: &mut RgbImage,
    elements: &[UiElementTarget],
    mon_x: i32,
    mon_y: i32,
    scale_x: f64,
    scale_y: f64,
) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let accent = Rgb([139u8, 140u8, 248u8]);
    let badge_bg = Rgb([22u8, 23u8, 25u8]);
    let fg = Rgb([255u8, 255u8, 255u8]);

    for el in elements {
        let x0 = (((el.px_x - mon_x) as f64) * scale_x).round() as i32;
        let y0 = (((el.px_y - mon_y) as f64) * scale_y).round() as i32;
        let x1 = (x0 + (el.px_w as f64 * scale_x).round() as i32).min(iw - 1);
        let y1 = (y0 + (el.px_h as f64 * scale_y).round() as i32).min(ih - 1);
        if x0 < 0 || y0 < 0 || x1 <= x0 + 2 || y1 <= y0 + 2 {
            continue;
        }
        for x in x0..=x1 {
            if x >= 0 && x < iw {
                if y0 >= 0 && y0 < ih {
                    img.put_pixel(x as u32, y0 as u32, accent);
                }
                if y1 >= 0 && y1 < ih {
                    img.put_pixel(x as u32, y1 as u32, accent);
                }
            }
        }
        for y in y0..=y1 {
            if y >= 0 && y < ih {
                if x0 >= 0 && x0 < iw {
                    img.put_pixel(x0 as u32, y as u32, accent);
                }
                if x1 >= 0 && x1 < iw {
                    img.put_pixel(x1 as u32, y as u32, accent);
                }
            }
        }

        let label = el.id.to_string();
        let bw = (label.len() as i32) * 5 + 4;
        let bh = 9;
        let bx0 = x0.clamp(0, (iw - bw - 1).max(0));
        let by0 = (y0 - bh).max(0).min((ih - bh - 1).max(0));
        for py in by0..(by0 + bh).min(ih) {
            for px in bx0..(bx0 + bw).min(iw) {
                img.put_pixel(px as u32, py as u32, badge_bg);
            }
        }
        for (ci, ch) in label.chars().enumerate() {
            draw_digit_3x5(img, bx0 + 2 + (ci as i32) * 5, by0 + 2, ch, fg);
        }
    }
}

fn draw_digit_3x5(img: &mut RgbImage, ox: i32, oy: i32, ch: char, color: Rgb<u8>) {
    const GLYPHS: [[u8; 5]; 10] = [
        [0b111, 0b101, 0b101, 0b101, 0b111],
        [0b010, 0b110, 0b010, 0b010, 0b111],
        [0b111, 0b001, 0b111, 0b100, 0b111],
        [0b111, 0b001, 0b111, 0b001, 0b111],
        [0b101, 0b101, 0b111, 0b001, 0b001],
        [0b111, 0b100, 0b111, 0b001, 0b111],
        [0b111, 0b100, 0b111, 0b101, 0b111],
        [0b111, 0b001, 0b010, 0b010, 0b010],
        [0b111, 0b101, 0b111, 0b101, 0b111],
        [0b111, 0b101, 0b111, 0b001, 0b111],
    ];
    let Some(d) = ch.to_digit(10) else { return };
    let rows = GLYPHS[d as usize];
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..3 {
            if (bits >> (2 - rx)) & 1 == 1 {
                let px = ox + rx;
                let py = oy + ry as i32;
                if px >= 0 && px < iw && py >= 0 && py < ih {
                    img.put_pixel(px as u32, py as u32, color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_computer_use_rendered_uia_tree_and_password_flag() {
        let sample = r#"[0] Window "Google Chrome" @0,0 1920x1080
  [1] Edit "Address and search bar" @200,52 900x34 value="https://example.com" actions=SetValue
  [2] Button "Sign in" @1760,110 90x36 actions=Invoke
  [3] Edit "Password" @700,420 260x32 value="••••"
"#;
        let mut out = Vec::new();
        parse_rendered_tree(sample, 0, 0, 1920, 1080, 1000, 563, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].name, "Address and search bar");
        assert_eq!(out[0].uia_ref.as_deref(), Some("1"));
        assert!(!out[0].is_password);
        assert_eq!(out[1].name, "Sign in");
        assert_eq!(out[1].uia_ref.as_deref(), Some("2"));
        assert!(out[2].is_password);
    }
}

#[cfg(test)]
mod visual_session_tests {
    use super::{DIFF_H, DIFF_W, VisualSample, VisualSession};

    #[test]
    fn difference_requires_the_same_window_process_and_monitor() {
        let monitor = (0, 0, 1920, 1080);
        let thumbnail = vec![36; (DIFF_W * DIFF_H) as usize];
        let session = VisualSession {
            previous: Some(VisualSample {
                window: (19, 42, "Document A".into()),
                monitor,
                thumbnail: thumbnail.clone(),
            }),
        };
        assert_eq!(session.compare(19, 42, "Document A", monitor, &thumbnail), Some(0.0));
        assert_eq!(session.compare(19, 43, "Document A", monitor, &thumbnail), None);
        assert_eq!(session.compare(19, 42, "Document B", monitor, &thumbnail), None);
        assert_eq!(session.compare(19, 42, "Document A", (-1920, 0, 1920, 1080), &thumbnail), None);
    }
}
