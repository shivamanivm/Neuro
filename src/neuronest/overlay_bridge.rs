//! Native click-through Win32 target highlight & Guide Mode annotation overlay.
//!
//! Uses a transparent `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE`
//! window with `WDA_EXCLUDEFROMCAPTURE` so annotations never steal focus, never intercept clicks,
//! and never appear inside NeuroNest's own screenshots.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);
static OVERLAY_CLEAR_GEN: AtomicU64 = AtomicU64::new(0);
static NEXT_ANNOTATION_ID: AtomicU64 = AtomicU64::new(0);
static PILL_HWND: AtomicIsize = AtomicIsize::new(0);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

/// Public metadata for one concurrently active screen annotation (`G022`, `G023`, `G024`, `G025`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ActiveAnnotationItem {
    pub id: String,
    pub target_hwnd: isize,
    pub x: i32,
    pub y: i32,
    pub shape: String,
    pub label: String,
    pub color_hex: String,
    pub generation: u64,
}

struct LiveAnnotationHandle {
    item: ActiveAnnotationItem,
    dismissed: Arc<AtomicBool>,
}

static ACTIVE_ANNOTATIONS: OnceLock<Mutex<HashMap<String, LiveAnnotationHandle>>> = OnceLock::new();

fn active_annotations_slot() -> &'static Mutex<HashMap<String, LiveAnnotationHandle>> {
    ACTIVE_ANNOTATIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// List all currently visible screen annotations (`G022`, `G023`).
pub fn list_active_annotations() -> Vec<ActiveAnnotationItem> {
    let mut g = active_annotations_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.retain(|_, h| !h.dismissed.load(Ordering::SeqCst));
    let mut items: Vec<ActiveAnnotationItem> = g.values().map(|h| h.item.clone()).collect();
    items.sort_by_key(|a| a.generation);
    items
}

/// Dismiss one specific screen annotation by ID (`G023`) while leaving other annotations visible.
pub fn dismiss_annotation_by_id(annotation_id: &str) -> bool {
    let mut g = active_annotations_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(handle) = g.remove(annotation_id.trim()) {
        handle.dismissed.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

/// Natural-language & category selective annotation dismissal (`G024`), e.g.:
/// `"clear the arrows"`, `"remove the note"`, `"clear circles"`, `"dismiss red"`, or `"clear all"`.
pub fn dismiss_annotations_matching(query: &str) -> usize {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || q == "all" || q.contains("clear all") || q.contains("remove all") || q.contains("everything") {
        let count = list_active_annotations().len();
        clear_overlay();
        return count;
    }
    let shape_target: Option<&str> = if q.contains("arrow") {
        Some("arrow")
    } else if q.contains("rect") || q.contains("box") || q.contains("square") {
        Some("rect")
    } else if q.contains("circle") || q.contains("ring") {
        Some("circle")
    } else if q.contains("note") || q.contains("callout") || q.contains("badge") {
        Some("note")
    } else {
        None
    };
    let mut g = active_annotations_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut removed = 0usize;
    g.retain(|id, handle| {
        if handle.dismissed.load(Ordering::SeqCst) {
            return false;
        }
        let shape_hit = shape_target.is_some_and(|st| {
            handle.item.shape == st || (st == "rect" && handle.item.shape == "rectangle")
        });
        let id_hit = id.eq_ignore_ascii_case(&q);
        let label_hit = !handle.item.label.is_empty()
            && (handle.item.label.to_ascii_lowercase().contains(&q)
                || q.contains(&handle.item.label.to_ascii_lowercase()));
        if shape_hit || id_hit || label_hit {
            handle.dismissed.store(true, Ordering::SeqCst);
            removed += 1;
            false
        } else {
            true
        }
    });
    removed
}

/// Parse named colors or `#RRGGBB` hex strings into `[R, G, B, A]` for custom annotations (`G025`).
pub fn parse_annotation_color(raw: &str) -> Option<[u8; 4]> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some([r, g, b, 245]);
        }
    }
    match s.as_str() {
        "red" | "crimson" => Some([239, 68, 68, 245]),
        "green" | "emerald" => Some([16, 185, 129, 245]),
        "cyan" | "teal" | "aqua" => Some([6, 182, 212, 245]),
        "yellow" | "gold" | "amber" => Some([245, 158, 11, 250]),
        "orange" => Some([249, 115, 22, 245]),
        "magenta" | "pink" => Some([236, 72, 153, 245]),
        "blue" | "indigo" | "violet" => Some([99, 102, 241, 245]),
        "white" => Some([255, 255, 255, 250]),
        _ => None,
    }
}

/// Register NeuroNest's floating assistant pill HWND so automation never collides with or types into it.
pub fn register_pill_hwnd(hwnd: isize) {
    PILL_HWND.store(hwnd, Ordering::SeqCst);
}

/// Register NeuroNest's Control Center main window HWND.
pub fn register_main_hwnd(hwnd: isize) {
    MAIN_HWND.store(hwnd, Ordering::SeqCst);
}

pub fn get_pill_hwnd() -> isize {
    PILL_HWND.load(Ordering::SeqCst)
}

pub fn get_main_hwnd() -> isize {
    MAIN_HWND.load(Ordering::SeqCst)
}

pub fn is_neuronest_hwnd(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    hwnd == PILL_HWND.load(Ordering::SeqCst) || hwnd == MAIN_HWND.load(Ordering::SeqCst)
}

/// If NeuroNest's pill (or main window) currently holds Win32 keyboard focus, immediately
/// yield focus back to the topmost visible non-NeuroNest desktop window so typing/hotkeys
/// never land inside NeuroNest's own input box.
pub fn release_neuronest_focus() {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> isize;
            fn SetForegroundWindow(hwnd: isize) -> i32;
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
            fn GetWindowTextLengthW(hwnd: isize) -> i32;
            fn GetWindowLongW(hwnd: isize, n_index: i32) -> i32;
            fn EnumWindows(
                lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
                lparam: isize,
            ) -> i32;
        }
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TOOLWINDOW: i32 = 0x0000_0080;

        let fg = unsafe { GetForegroundWindow() };
        if !is_neuronest_hwnd(fg) {
            return;
        }

        let mut target: isize = 0;
        unsafe extern "system" fn pick_first_desktop(hwnd: isize, lparam: isize) -> i32 {
            if is_neuronest_hwnd(hwnd) {
                return 1;
            }
            unsafe {
                if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                    return 1;
                }
                if GetWindowTextLengthW(hwnd) <= 0 {
                    return 1;
                }
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
                if (ex & WS_EX_TOOLWINDOW) != 0 {
                    return 1;
                }
                *(lparam as *mut isize) = hwnd;
            }
            0 // stop enumerating
        }

        unsafe {
            EnumWindows(pick_first_desktop, (&mut target as *mut isize) as isize);
            if target != 0 {
                let _ = SetForegroundWindow(target);
            }
        }
        std::thread::sleep(Duration::from_millis(18));
    }
}

/// Temporarily shield a coordinate click from hitting NeuroNest's floating pill.
/// If `(px, py)` falls inside the pill's rect (+ `margin` px), hides the pill briefly for
/// the click duration and restores it with `SW_SHOWNOACTIVATE` (zero focus steal).
pub fn with_pill_click_shield<T, F: FnOnce() -> T>(px: i32, py: i32, margin: i32, op: F) -> T {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct Rect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetWindowRect(hwnd: isize, lp_rect: *mut Rect) -> i32;
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        }
        const SW_HIDE: i32 = 0;
        const SW_SHOWNOACTIVATE: i32 = 4;

        let pill = PILL_HWND.load(Ordering::SeqCst);
        let mut hidden = false;
        if pill != 0 && unsafe { IsWindowVisible(pill) } != 0 {
            let mut r = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(pill, &mut r) } != 0 {
                let hit = px >= r.left - margin
                    && px <= r.right + margin
                    && py >= r.top - margin
                    && py <= r.bottom + margin;
                if hit {
                    unsafe {
                        let _ = ShowWindow(pill, SW_HIDE);
                    }
                    std::thread::sleep(Duration::from_millis(14));
                    hidden = true;
                }
            }
        }
        let result = op();
        if hidden {
            std::thread::sleep(Duration::from_millis(18));
            unsafe {
                let _ = ShowWindow(pill, SW_SHOWNOACTIVATE);
            }
        }
        return result;
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (px, py, margin);
        op()
    }
}

/// Clear any active highlight/annotation overlay immediately.
/// V6 W09 (`GUIDE-02` / `UI-02`): Short-lived numbered control mapping anchored to an
/// observation generation + target HWND so numbers invalidate immediately on layout/focus change.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NumberedControlItem {
    pub number: usize,
    pub label: String,
    pub role: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct NumberedOverlaySnapshot {
    pub generation: u64,
    pub target_hwnd: isize,
    pub items: Vec<NumberedControlItem>,
}

static NUMBERED_OVERLAY_STATE: std::sync::OnceLock<std::sync::Mutex<NumberedOverlaySnapshot>> =
    std::sync::OnceLock::new();

pub fn set_numbered_controls(target_hwnd: isize, items: Vec<NumberedControlItem>) -> NumberedOverlaySnapshot {
    let next_gen = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let snap = NumberedOverlaySnapshot {
        generation: next_gen,
        target_hwnd,
        items,
    };
    let lock = NUMBERED_OVERLAY_STATE.get_or_init(|| std::sync::Mutex::new(NumberedOverlaySnapshot::default()));
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = snap.clone();
    snap
}

pub fn current_numbered_controls() -> NumberedOverlaySnapshot {
    let lock = NUMBERED_OVERLAY_STATE.get_or_init(|| std::sync::Mutex::new(NumberedOverlaySnapshot::default()));
    lock.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Resolve a spoken/keyboard control number ONLY if its generation and target HWND still match
/// the live screen observation (`GUIDE-02`). Returns `None` on stale/invalidated mappings.
pub fn resolve_numbered_control(
    number: usize,
    live_hwnd: isize,
    expected_generation: u64,
) -> Option<NumberedControlItem> {
    let cur_gen = OVERLAY_GEN.load(Ordering::SeqCst);
    let lock = NUMBERED_OVERLAY_STATE.get_or_init(|| std::sync::Mutex::new(NumberedOverlaySnapshot::default()));
    let snap = lock.lock().unwrap_or_else(|e| e.into_inner());
    if snap.generation == 0 || snap.generation != cur_gen || snap.generation != expected_generation {
        return None;
    }
    if live_hwnd != 0 && snap.target_hwnd != 0 && snap.target_hwnd != live_hwnd {
        return None;
    }
    snap.items.iter().find(|it| it.number == number).cloned()
}

pub fn clear_overlay() {
    OVERLAY_GEN.fetch_add(1, Ordering::SeqCst);
    OVERLAY_CLEAR_GEN.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut g) = active_annotations_slot().lock() {
        for (_, handle) in g.drain() {
            handle.dismissed.store(true, Ordering::SeqCst);
        }
    }
    if let Some(lock) = NUMBERED_OVERLAY_STATE.get() {
        if let Ok(mut g) = lock.lock() {
            g.items.clear();
            g.target_hwnd = 0;
        }
    }
}

/// Acknowledgement returned after requesting a native click-through Guide annotation (F16).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OverlayRenderAck {
    pub annotation_id: String,
    pub rendered: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub label: String,
    pub shape: String,
    pub generation: u64,
}

/// Show a brief non-blocking target highlight ring in Execute mode or a persistent labeled
/// annotation in Guide mode. Automatically clears after `duration_ms` or `clear_overlay()`.
pub fn show_annotation(px_x: i32, px_y: i32, shape: &str, label: &str, duration_ms: u64) {
    let _ = show_annotation_with_ack(px_x, px_y, shape, label, duration_ms);
}

/// Configurable accessible overlay coaching style (A2 & `G025`: contrast, text scale & custom color).
#[derive(Debug, Clone, Copy)]
pub struct OverlayStyle {
    pub high_contrast: bool,
    pub text_scale: f32,
    pub stroke_rgba: Option<[u8; 4]>,
    pub fill_rgba: Option<[u8; 4]>,
}

impl Default for OverlayStyle {
    fn default() -> Self {
        Self {
            high_contrast: false,
            text_scale: 1.0,
            stroke_rgba: None,
            fill_rgba: None,
        }
    }
}

/// Show a click-through annotation anchored to a target HWND (`G022`..`G027`) so multiple shapes/notes
/// can coexist concurrently, move with their target window, and be dismissed individually or all at once!
pub fn show_anchored_annotation(
    target_hwnd: isize,
    px_x: i32,
    px_y: i32,
    shape: &str,
    label: &str,
    mut style: OverlayStyle,
    duration_ms: u64,
) -> OverlayRenderAck {
    let generation = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let clear_epoch = OVERLAY_CLEAR_GEN.load(Ordering::SeqCst);
    let ann_num = NEXT_ANNOTATION_ID.fetch_add(1, Ordering::SeqCst) + 1;
    let annotation_id = format!("ann_{ann_num}");

    // Allow inline `shape` color syntax like `"red:arrow"`, `"cyan:rect"`, `"#10b981:note"` (`G025`)
    let (parsed_color, clean_shape) = if let Some((c_part, s_part)) = shape.split_once(':') {
        (parse_annotation_color(c_part), s_part.trim().to_lowercase())
    } else {
        (None, shape.trim().to_lowercase())
    };
    if style.stroke_rgba.is_none() {
        if let Some(rgba) = parsed_color {
            style.stroke_rgba = Some(rgba);
            style.fill_rgba = Some([rgba[0], rgba[1], rgba[2], 62]);
        }
    }
    let color_hex = match style.stroke_rgba {
        Some([r, g, b, _]) => format!("#{r:02x}{g:02x}{b:02x}"),
        None if style.high_contrast => "#ffe600".to_string(),
        None => "#8b8cf8".to_string(),
    };

    let shape_owned = if clean_shape.is_empty() {
        "circle".to_string()
    } else {
        clean_shape
    };
    let label_owned = label.trim().chars().take(64).collect::<String>();
    let label_ret = label_owned.clone();
    let shape_ret = shape_owned.clone();
    let dismissed = Arc::new(AtomicBool::new(false));

    {
        let mut g = active_annotations_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.retain(|_, h| !h.dismissed.load(Ordering::SeqCst));
        g.insert(
            annotation_id.clone(),
            LiveAnnotationHandle {
                item: ActiveAnnotationItem {
                    id: annotation_id.clone(),
                    target_hwnd,
                    x: px_x,
                    y: px_y,
                    shape: shape_owned.clone(),
                    label: label_owned.clone(),
                    color_hex,
                    generation,
                },
                dismissed: dismissed.clone(),
            },
        );
    }

    #[cfg(target_os = "windows")]
    {
        let (tx, rx) = std::sync::mpsc::sync_channel::<(bool, i32, i32)>(1);
        let id_for_thread = annotation_id.clone();
        let dismissed_for_thread = dismissed.clone();
        std::thread::spawn(move || {
            render_win32_ring_with_label(
                target_hwnd,
                px_x,
                px_y,
                &shape_owned,
                &label_owned,
                style,
                duration_ms,
                clear_epoch,
                dismissed_for_thread.clone(),
                tx,
            );
            dismissed_for_thread.store(true, Ordering::SeqCst);
            if let Ok(mut g) = active_annotations_slot().lock() {
                g.remove(&id_for_thread);
            }
        });
        let (rendered, width, height) = rx
            .recv_timeout(Duration::from_millis(2500))
            .unwrap_or((false, 96, 96));
        return OverlayRenderAck {
            annotation_id,
            rendered,
            x: px_x,
            y: px_y,
            width,
            height,
            label: label_ret,
            shape: shape_ret,
            generation,
        };
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (target_hwnd, style, duration_ms, label_owned, shape_owned, clear_epoch);
        OverlayRenderAck {
            annotation_id,
            rendered: false,
            x: px_x,
            y: px_y,
            width: 96,
            height: 96,
            label: label_ret,
            shape: shape_ret,
            generation,
        }
    }
}

/// Render a real click-through annotation WITH visible text label, optional directional arrow,
/// and synchronous render acknowledgement (fixes F16: label was previously discarded!).
pub fn show_annotation_with_ack(
    px_x: i32,
    px_y: i32,
    shape: &str,
    label: &str,
    duration_ms: u64,
) -> OverlayRenderAck {
    show_anchored_annotation(0, px_x, px_y, shape, label, OverlayStyle::default(), duration_ms)
}

/// Exclude a native Win32 HWND (such as NeuroNest's floating pill) from screen captures.
#[cfg(target_os = "windows")]
pub fn exclude_hwnd_from_capture(hwnd: isize) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowDisplayAffinity(hwnd: isize, dw_affinity: u32) -> i32;
    }
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
    if hwnd != 0 {
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn render_win32_ring_with_label(
    anchor_hwnd: isize,
    cx: i32,
    cy: i32,
    shape: &str,
    label: &str,
    style: OverlayStyle,
    duration_ms: u64,
    clear_epoch: u64,
    dismissed: Arc<AtomicBool>,
    ack_tx: std::sync::mpsc::SyncSender<(bool, i32, i32)>,
) {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            GetDC, ReleaseDC, SelectObject,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
            GetWindowRect, IsWindowVisible, PM_REMOVE, PeekMessageW, RegisterClassW,
            SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOWNOACTIVATE, SetWindowPos, ShowWindow,
            TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW, WS_EX_LAYERED,
            WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    };

    const RING_BOX: i32 = 96;
    let scale = style.text_scale.clamp(0.85, 2.0);
    let has_label = !label.is_empty() && duration_ms >= 900;
    let canvas_w: i32 = if has_label {
        ((320.0 * scale).round() as i32).clamp(320, 560)
    } else {
        RING_BOX
    };
    let canvas_h: i32 = if has_label {
        ((136.0 * scale).round() as i32).clamp(136, 220)
    } else {
        RING_BOX
    };
    let ring_cx = (canvas_w / 2) as f32;
    let ring_cy = (RING_BOX / 2) as f32;

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    let Some(mut pixmap) = tiny_skia::Pixmap::new(canvas_w as u32, canvas_h as u32) else {
        let _ = ack_tx.try_send((false, 0, 0));
        return;
    };
    let mut paint = tiny_skia::Paint::default();
    paint.anti_alias = true;
    if let Some([r, g, b, a]) = style.fill_rgba {
        paint.set_color_rgba8(r, g, b, a);
    } else if style.high_contrast {
        paint.set_color_rgba8(255, 230, 0, 85);
    } else {
        paint.set_color_rgba8(139, 140, 248, 55);
    }
    let mut pb_fill = tiny_skia::PathBuilder::new();
    if shape == "rect" || shape == "rectangle" || shape == "note" {
        if let Some(r) = tiny_skia::Rect::from_xywh(ring_cx - 36.0, ring_cy - 36.0, 72.0, 72.0) {
            pb_fill.push_rect(r);
        }
    } else if shape == "arrow" {
        pb_fill.move_to(ring_cx, ring_cy - 34.0);
        pb_fill.line_to(ring_cx + 22.0, ring_cy + 14.0);
        pb_fill.line_to(ring_cx - 22.0, ring_cy + 14.0);
        pb_fill.close();
    } else {
        pb_fill.push_circle(ring_cx, ring_cy, 34.0);
    }
    if let Some(path) = pb_fill.finish() {
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            tiny_skia::Transform::identity(),
            None,
        );
        if let Some([r, g, b, a]) = style.stroke_rgba {
            paint.set_color_rgba8(r, g, b, a);
        } else if style.high_contrast {
            paint.set_color_rgba8(255, 230, 0, 255);
        } else {
            paint.set_color_rgba8(139, 140, 248, 245);
        }
        let mut stroke = tiny_skia::Stroke::default();
        stroke.width = if style.high_contrast { 4.5 } else { 3.5 };
        pixmap.stroke_path(
            &path,
            &paint,
            &stroke,
            tiny_skia::Transform::identity(),
            None,
        );
    }
    paint.set_color_rgba8(52, 211, 153, 245);
    let mut dot_pb = tiny_skia::PathBuilder::new();
    dot_pb.push_circle(ring_cx, ring_cy, 4.5);
    if let Some(dot) = dot_pb.finish() {
        pixmap.fill_path(
            &dot,
            &paint,
            tiny_skia::FillRule::Winding,
            tiny_skia::Transform::identity(),
            None,
        );
    }

    if has_label {
        let pill_h = (34.0 * scale).round().clamp(32.0, 68.0);
        if let Some(pill_rect) =
            tiny_skia::Rect::from_xywh(12.0, (RING_BOX + 4) as f32, (canvas_w - 24) as f32, pill_h)
        {
            if style.high_contrast {
                paint.set_color_rgba8(0, 0, 0, 252);
            } else {
                paint.set_color_rgba8(22, 23, 25, 240);
            }
            pixmap.fill_rect(pill_rect, &paint, tiny_skia::Transform::identity(), None);
            let mut border_pb = tiny_skia::PathBuilder::new();
            border_pb.push_rect(pill_rect);
            if let Some(bp) = border_pb.finish() {
                if style.high_contrast {
                    paint.set_color_rgba8(255, 230, 0, 255);
                } else {
                    paint.set_color_rgba8(139, 140, 248, 245);
                }
                let mut st = tiny_skia::Stroke::default();
                st.width = if style.high_contrast { 2.5 } else { 1.5 };
                pixmap.stroke_path(&bp, &paint, &st, tiny_skia::Transform::identity(), None);
            }
        }
        draw_label_text_on_pixmap(
            &mut pixmap,
            label,
            22,
            RING_BOX + 10,
            canvas_w - 44,
            scale,
            style.high_contrast,
        );
    }

    let mut bgra = pixmap.data().to_vec();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    unsafe {
        let hinst = GetModuleHandleW(null());
        let class_name: Vec<u16> = "NeuroNestOverlayRing\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        let _ = RegisterClassW(&wc);

        let ex_style = WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW;
        let win_x = cx - canvas_w / 2;
        let win_y = cy - RING_BOX / 2;
        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_POPUP,
            win_x,
            win_y,
            canvas_w,
            canvas_h,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            let _ = ack_tx.try_send((false, 0, 0));
            return;
        }
        exclude_hwnd_from_capture(hwnd as isize);

        let screen_dc = GetDC(null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: canvas_w,
                biHeight: -canvas_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed(); 1],
        };
        let mut bits_ptr: *mut core::ffi::c_void = null_mut();
        let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0);
        let mut rendered_ok = false;
        if !hbmp.is_null() && !bits_ptr.is_null() {
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, bgra.len());
            let old = SelectObject(mem_dc, hbmp);
            let dst_pt = POINT { x: win_x, y: win_y };
            let src_pt = POINT { x: 0, y: 0 };
            let sz = SIZE {
                cx: canvas_w,
                cy: canvas_h,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let rc = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                &dst_pt,
                &sz,
                mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
            rendered_ok = rc != 0;
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SelectObject(mem_dc, old);
            DeleteObject(hbmp);
        }
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
        let _ = ack_tx.try_send((rendered_ok, canvas_w, canvas_h));

        let initial_anchor_rect = if anchor_hwnd != 0 {
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(anchor_hwnd as HWND, &mut r) != 0 {
                Some(r)
            } else {
                None
            }
        } else {
            None
        };
        let mut last_rect = initial_anchor_rect;

        let deadline =
            std::time::Instant::now() + Duration::from_millis(duration_ms.clamp(250, 30_000));
        let mut msg = std::mem::zeroed();
        while std::time::Instant::now() < deadline
            && !dismissed.load(Ordering::SeqCst)
            && OVERLAY_CLEAR_GEN.load(Ordering::SeqCst) == clear_epoch
        {
            if let Some(base_r) = initial_anchor_rect {
                let target_h = anchor_hwnd as HWND;
                if IsWindowVisible(target_h) == 0 {
                    break;
                }
                let fg = GetForegroundWindow();
                if !fg.is_null() && fg != target_h && !is_neuronest_hwnd(fg as isize) {
                    break;
                }
                let mut cur_r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetWindowRect(target_h, &mut cur_r) != 0 {
                    if last_rect.map(|pr| (pr.left, pr.top)) != Some((cur_r.left, cur_r.top)) {
                        let dx = cur_r.left - base_r.left;
                        let dy = cur_r.top - base_r.top;
                        let new_x = cx + dx - (canvas_w / 2);
                        let new_y = cy + dy - (RING_BOX / 2);
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            new_x,
                            new_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        last_rect = Some(cur_r);
                    }
                }
            }

            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        DestroyWindow(hwnd);
    }
}

#[cfg(target_os = "windows")]
fn cached_font_system() -> &'static std::sync::Mutex<cosmic_text::FontSystem> {
    static FONT_SYSTEM: std::sync::OnceLock<std::sync::Mutex<cosmic_text::FontSystem>> =
        std::sync::OnceLock::new();
    FONT_SYSTEM.get_or_init(|| std::sync::Mutex::new(cosmic_text::FontSystem::new()))
}

#[cfg(target_os = "windows")]
fn draw_label_text_on_pixmap(
    pixmap: &mut tiny_skia::Pixmap,
    text: &str,
    origin_x: i32,
    origin_y: i32,
    max_width: i32,
    scale: f32,
    high_contrast: bool,
) {
    use cosmic_text::{Attrs, Buffer, Color, Metrics, Shaping, SwashCache};
    let Ok(mut font_system) = cached_font_system().lock() else {
        return;
    };
    let mut swash_cache = SwashCache::new();
    let font_px = (14.0 * scale).clamp(12.0, 28.0);
    let line_px = (18.0 * scale).clamp(16.0, 36.0);
    let mut buffer = Buffer::new(&mut font_system, Metrics::new(font_px, line_px));
    buffer.set_size(Some(max_width as f32), Some(line_px + 6.0));
    buffer.set_text(text, &Attrs::new(), Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut font_system, false);

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let text_color = if high_contrast {
        Color::rgb(255, 255, 255)
    } else {
        Color::rgb(245, 245, 245)
    };
    buffer.draw(
        &mut font_system,
        &mut swash_cache,
        text_color,
        |x, y, w, h, color| {
            let a = color.a() as u32;
            if a == 0 {
                return;
            }
            for dy in 0..(h as i32) {
                for dx in 0..(w as i32) {
                    let px = origin_x + x + dx;
                    let py = origin_y + y + dy;
                    if px >= 0 && py >= 0 && px < pw && py < ph {
                        let idx = ((py * pw + px) * 4) as usize;
                        let inv = 255 - a;
                        let r = ((color.r() as u32 * a) + (data[idx] as u32 * inv)) / 255;
                        let g = ((color.g() as u32 * a) + (data[idx + 1] as u32 * inv)) / 255;
                        let b = ((color.b() as u32 * a) + (data[idx + 2] as u32 * inv)) / 255;
                        let out_a = (a + (data[idx + 3] as u32 * inv) / 255).min(255);
                        data[idx] = r as u8;
                        data[idx + 1] = g as u8;
                        data[idx + 2] = b as u8;
                        data[idx + 3] = out_a as u8;
                    }
                }
            }
        },
    );
}
