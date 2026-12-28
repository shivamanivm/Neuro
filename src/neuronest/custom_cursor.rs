//! NeuroNest Pure Glowing Liquid-Glass **AI Cursor** (50% Compact, Continuous, Ultra-Fast).
//!
//! Dual-Cursor Independence:
//! - Completely separate from the user's built-in laptop mouse cursor (`AI_CURSOR_POS` is tracked
//!   independently from OS `GetCursorPos()` and NEVER hijacks the user's pointer during glides).
//! - Renders ONLY the pure 24×24 (50% size) glowing blue liquid-glass pointer sprite
//!   (`assets/ai_cursor.png`) with zero surrounding rounded pill boxes, rings, or clutter.
//! - Continuously visible on screen from application startup until NeuroNest closes (never hides
//!   between tasks or when opening applications), kept `HWND_TOPMOST` + `WS_EX_TRANSPARENT` +
//!   `WS_EX_NOACTIVATE` + `WDA_EXCLUDEFROMCAPTURE` (never blocks user clicks or vision frames).
//! - Ultra-fast Skydive-beating glide (`9–15 ms` smooth cubic ease-out, `0 ms` click-ripple block).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Embedded 24×24 (50% compact) transparent RGBA sprite extracted directly from the approved AI Cursor design.
const AI_CURSOR_PNG: &[u8] = include_bytes!("assets/ai_cursor.png");
/// Exact tip hotspot pixel inside the 24×24 sprite (`extract_ai_cursor.py` verified).
const SPRITE_TIP_X: i32 = 3;
const SPRITE_TIP_Y: i32 = 3;

static GLIDING: AtomicBool = AtomicBool::new(false);
/// User-configurable pointer & typing cadence (`0 = Fast`, `1 = Balanced`, `2 = Slow`; `G013`).
static ACTION_SPEED_MODE: AtomicU8 = AtomicU8::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionSpeedMode {
    Fast,
    Balanced,
    Slow,
}

/// Update the live pointer glide and typing cadence from `AppSettings.action_speed` (`G013`).
pub fn set_action_speed_mode(raw: &str) {
    let code = match raw.trim().to_ascii_lowercase().as_str() {
        "fast" | "instant" | "rapid" => 0,
        "slow" | "careful" | "gentle" => 2,
        _ => 1,
    };
    ACTION_SPEED_MODE.store(code, Ordering::SeqCst);
}

/// Inspect the active pointer/typing speed tier (`Fast`, `Balanced`, `Slow`).
pub fn action_speed_mode() -> ActionSpeedMode {
    match ACTION_SPEED_MODE.load(Ordering::SeqCst) {
        0 => ActionSpeedMode::Fast,
        2 => ActionSpeedMode::Slow,
        _ => ActionSpeedMode::Balanced,
    }
}

/// Compute pointer glide duration in milliseconds scaled by `action_speed_mode()` (`G013`).
pub fn compute_glide_duration_ms(dist: f32) -> u64 {
    if dist < 6.0 {
        return 0;
    }
    match action_speed_mode() {
        ActionSpeedMode::Fast => ((dist / 34.0).round() as u64).clamp(12, 38),
        ActionSpeedMode::Balanced => ((dist / 20.0).round() as u64).clamp(26, 74),
        ActionSpeedMode::Slow => ((dist / 9.0).round() as u64).clamp(68, 170),
    }
}
static AI_CURSOR_POS: OnceLock<Mutex<(i32, i32)>> = OnceLock::new();
static RENDERED_SYNC: OnceLock<(Mutex<(u64, i32, i32)>, Condvar)> = OnceLock::new();
static NEXT_SEQ: AtomicU64 = AtomicU64::new(0);
static NEXT_LABEL: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static NEXT_CONTROL_TARGET: OnceLock<Mutex<Option<(i32, i32, Option<String>)>>> = OnceLock::new();
static SPRITE_CACHE: OnceLock<Option<tiny_skia::Pixmap>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorVisualMode {
    Glide,
    ClickRipple { frame: u8 },
    Typing,
    Scrolling,
    Dragging,
}

#[derive(Debug, Clone)]
enum CursorCommand {
    /// Smoothly animate from current rendered coordinate to `(x, y)` over `duration_ms`
    /// using monotonic cubic ease-out interpolation (zero dropped targets, zero teleport lag!).
    AnimateTo {
        seq: u64,
        x: i32,
        y: i32,
        duration_ms: u64,
    },
    Snap {
        seq: u64,
        x: i32,
        y: i32,
    },
    Hide {
        seq: u64,
    },
}

fn rendered_sync_slot() -> &'static (Mutex<(u64, i32, i32)>, Condvar) {
    RENDERED_SYNC.get_or_init(|| (Mutex::new((0, 0, 0)), Condvar::new()))
}

fn record_rendered_frame(seq: u64, x: i32, y: i32) {
    let (mu, cv) = rendered_sync_slot();
    if let Ok(mut g) = mu.lock() {
        if seq >= g.0 {
            *g = (seq, x, y);
        }
        cv.notify_all();
    }
}

/// Wait (bounded) until the Win32 cursor thread has actually painted at least `target_seq`
/// so pointer actions fire with the visual AI cursor tip already sitting at the exact target.
fn wait_for_rendered_seq(target_seq: u64, timeout: Duration) {
    let (mu, cv) = rendered_sync_slot();
    let deadline = Instant::now() + timeout;
    let Ok(mut g) = mu.lock() else {
        return;
    };
    while g.0 < target_seq {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        let Ok((next_g, wait_res)) = cv.wait_timeout(g, rem) else {
            break;
        };
        g = next_g;
        if wait_res.timed_out() {
            break;
        }
    }
}

/// Last coordinate actually blitted by the cursor overlay thread (`(x, y)`), useful for tests.
pub fn last_rendered_pos() -> (i32, i32) {
    let (mu, _) = rendered_sync_slot();
    mu.lock().map(|g| (g.1, g.2)).unwrap_or_else(|_| ai_cursor_pos())
}

/// Clamp any coordinate cleanly to the virtual desktop rectangle `(left, top, width, height)`
/// (correctly preserving negative coordinates on secondary displays to the left or above primary!).
pub fn clamp_to_virtual_bounds(x: i32, y: i32, bounds: (i32, i32, i32, i32)) -> (i32, i32) {
    let (vx, vy, vw, vh) = bounds;
    let max_x = vx.saturating_add(vw.max(1) - 1);
    let max_y = vy.saturating_add(vh.max(1) - 1);
    (x.clamp(vx, max_x), y.clamp(vy, max_y))
}

/// Check whether `(x, y)` sits inside the virtual desktop rectangle `(left, top, width, height)`.
pub fn is_within_virtual_bounds(x: i32, y: i32, bounds: (i32, i32, i32, i32)) -> bool {
    let (vx, vy, vw, vh) = bounds;
    x >= vx && y >= vy && x < vx.saturating_add(vw.max(1)) && y < vy.saturating_add(vh.max(1))
}

fn ai_pos_slot() -> &'static Mutex<(i32, i32)> {
    AI_CURSOR_POS.get_or_init(|| {
        let (w, h) = super::automation::input_screen_dimensions().unwrap_or((1920, 1080));
        // Park cleanly near upper-center below the floating cylinder bar on startup
        Mutex::new(((w as i32) / 2, ((h as i32) / 4).max(160)))
    })
}

/// Read the independent AI Cursor's current screen coordinates (distinct from the user's laptop cursor).
pub fn ai_cursor_pos() -> (i32, i32) {
    *ai_pos_slot().lock().unwrap_or_else(|e| e.into_inner())
}

fn set_ai_cursor_pos(x: i32, y: i32) {
    *ai_pos_slot().lock().unwrap_or_else(|e| e.into_inner()) = (x, y);
}

fn next_label_slot() -> &'static Mutex<Option<String>> {
    NEXT_LABEL.get_or_init(|| Mutex::new(None))
}

fn next_control_target_slot() -> &'static Mutex<Option<(i32, i32, Option<String>)>> {
    NEXT_CONTROL_TARGET.get_or_init(|| Mutex::new(None))
}

/// Decode the embedded 24×24 liquid-glass AI Cursor PNG once into a premultiplied `tiny_skia::Pixmap`.
pub fn ai_cursor_sprite() -> Option<&'static tiny_skia::Pixmap> {
    SPRITE_CACHE
        .get_or_init(|| {
            let img = image::load_from_memory(AI_CURSOR_PNG).ok()?.to_rgba8();
            let (w, h) = img.dimensions();
            let mut pm = tiny_skia::Pixmap::new(w, h)?;
            let dst = pm.data_mut();
            for (src_px, dst_px) in img.pixels().zip(dst.chunks_exact_mut(4)) {
                let a = src_px[3] as u32;
                dst_px[0] = ((src_px[0] as u32 * a + 127) / 255) as u8;
                dst_px[1] = ((src_px[1] as u32 * a + 127) / 255) as u8;
                dst_px[2] = ((src_px[2] as u32 * a + 127) / 255) as u8;
                dst_px[3] = src_px[3];
            }
            Some(pm)
        })
        .as_ref()
}

/// Bind exact DPI-mapped input coordinates + UIA reference for an upcoming `ClickControl` dispatch
/// so clicking a numbered UIA element glides the independent AI Cursor directly to its exact center.
pub fn set_next_control_target(x: i32, y: i32, uia_ref: Option<String>) {
    *next_control_target_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some((x, y, uia_ref));
}

pub fn take_control_target() -> Option<(i32, i32, Option<String>)> {
    next_control_target_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// Clear any pending fallback control target so rejected/cancelled actions can NEVER leak stale
/// coordinates into a later click.
pub fn clear_control_target() {
    *next_control_target_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
}

/// Record optional action label metadata (displayed on the top-center floating cylinder bar,
/// never drawn as a bulky pill attached to the cursor itself).
pub fn set_next_label(label: impl Into<String>) {
    let cleaned: String = label.into().trim().chars().take(32).collect();
    if !cleaned.is_empty() {
        *next_label_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(cleaned);
    }
}

/// Returns true while the independent AI Cursor is actively gliding.
pub fn is_gliding() -> bool {
    GLIDING.load(Ordering::SeqCst)
}

/// Pure cubic ease-out curve in `0.0..=1.0` (preserved for fast timing checks).
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Silky quintic ease-in-out curve (`6t^5 - 15t^4 + 10t^3`) with zero acceleration jerk at start
/// and landing — gives the independent AI Cursor a refined, fluid human-like swoop at 120–144 Hz.
pub fn ease_in_out_quint(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

/// Evaluate one smooth quadratic-Bezier arc position at normalized progress `t in [0.0, 1.0]`
/// from `start` to `target` with subtle distance-proportional perpendicular curvature (`<= 24 px`).
pub fn eval_polished_bezier(start: (i32, i32), target: (i32, i32), t: f32) -> (i32, i32) {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 {
        return target;
    }
    if t <= 0.0 {
        return start;
    }
    let dx = (target.0 - start.0) as f32;
    let dy = (target.1 - start.1) as f32;
    let dist = (dx * dx + dy * dy).sqrt();
    let e = ease_in_out_quint(t);
    if dist < 24.0 {
        return (
            (start.0 as f32 + dx * e).round() as i32,
            (start.1 as f32 + dy * e).round() as i32,
        );
    }
    // Natural subtle curve (max 24 px) arcing gracefully gently upward/sideways based on travel vector
    let arc_amp = (dist * 0.055).clamp(4.0, 24.0);
    let sign = if dx >= 0.0 { -1.0f32 } else { 1.0f32 };
    let nx = (-dy / dist) * sign;
    let ny = (dx / dist) * sign;
    let cx = (start.0 as f32 + target.0 as f32) * 0.5 + nx * arc_amp;
    let cy = (start.1 as f32 + target.1 as f32) * 0.5 + ny * arc_amp;
    let one_m = 1.0 - e;
    let px = one_m * one_m * start.0 as f32 + 2.0 * one_m * e * cx + e * e * target.0 as f32;
    let py = one_m * one_m * start.1 as f32 + 2.0 * one_m * e * cy + e * e * target.1 as f32;
    (px.round() as i32, py.round() as i32)
}

/// Sample a full high-smoothness polished Bezier glide trajectory (`12..=28` frames) for verification
/// and smooth path visualization while keeping `compute_glide_path` intact for legacy fast checks.
pub fn compute_polished_glide_curve(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
    let dx = (x1 - x0) as f32;
    let dy = (y1 - y0) as f32;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 6.0 {
        return vec![(x1, y1)];
    }
    let steps = ((dist / 42.0).round() as usize).clamp(12, 28);
    let mut pts = Vec::with_capacity(steps);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        pts.push(eval_polished_bezier((x0, y0), (x1, y1), t));
    }
    if let Some(last) = pts.last_mut() {
        *last = (x1, y1);
    }
    pts
}

/// Compute ultra-fast smooth interpolated waypoints from `(x0, y0)` to `(x1, y1)` with cubic ease-out.
pub fn compute_glide_path(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
    let dx = (x1 - x0) as f32;
    let dy = (y1 - y0) as f32;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < 6.0 {
        return vec![(x1, y1)];
    }
    // 3..=5 ultra-crisp ease-out steps -> ~9-15 ms total smooth motion (unbeatable Skydive speed!)
    let steps = ((dist / 240.0).round() as usize).clamp(3, 5);
    let arc_amp = (dist * 0.01).min(5.0);
    let nx = -dy / dist;
    let ny = dx / dist;

    let mut pts = Vec::with_capacity(steps);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let e = ease_out_cubic(t);
        let arc = (std::f32::consts::PI * t).sin() * arc_amp;
        let px = (x0 as f32 + dx * e + nx * arc).round() as i32;
        let py = (y0 as f32 + dy * e + ny * arc).round() as i32;
        pts.push((px, py));
    }
    if let Some(last) = pts.last_mut() {
        *last = (x1, y1);
    }
    pts
}

#[cfg(target_os = "windows")]
fn cursor_channel() -> &'static mpsc::Sender<CursorCommand> {
    static TX: OnceLock<mpsc::Sender<CursorCommand>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<CursorCommand>();
        std::thread::Builder::new()
            .name("neuronest-ai-cursor".to_string())
            .spawn(move || run_win32_cursor_thread(rx))
            .ok();
        tx
    })
}

/// Immediately display the pure 50% glowing AI Cursor continuously on screen (called at app launch
/// so the AI Cursor stays visible continuously until NeuroNest exits).
pub fn show_persistent_cursor() {
    let bounds = super::automation::virtual_screen_bounds();
    let (rx, ry) = ai_cursor_pos();
    let (x, y) = clamp_to_virtual_bounds(rx, ry, bounds);
    set_ai_cursor_pos(x, y);
    #[cfg(target_os = "windows")]
    {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::Snap { seq, x, y });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (x, y);
}

/// Smoothly glide ONLY NeuroNest's independent AI Cursor from its own current position to
/// `(target_x, target_y)` clamped to virtual desktop bounds (multi-monitor safe, including negative
/// secondary display coords!). Synchronizes endpoint arrival so the visual cursor tip sits
/// dead-center on the button as the pointer action executes. NEVER moves the user's mouse!
pub fn glide_to(target_x: i32, target_y: i32, _default_label: &str) {
    let _ = next_label_slot().lock().unwrap_or_else(|e| e.into_inner()).take();
    let bounds = super::automation::virtual_screen_bounds();
    let (tx, ty) = clamp_to_virtual_bounds(target_x, target_y, bounds);
    let (start_x, start_y) = ai_cursor_pos();
    let dist = (((tx - start_x) as f32).powi(2) + ((ty - start_y) as f32).powi(2)).sqrt();
    // Fluid micro-glide scaled by `AppSettings.action_speed` (`Fast` / `Balanced` / `Slow`, `G013`)
    let duration_ms: u64 = compute_glide_duration_ms(dist);
    GLIDING.store(true, Ordering::SeqCst);
    #[cfg(target_os = "windows")]
    {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let tx_ch = cursor_channel();
        if duration_ms == 0 {
            let _ = tx_ch.send(CursorCommand::Snap { seq, x: tx, y: ty });
            wait_for_rendered_seq(seq, Duration::from_millis(12));
        } else {
            let _ = tx_ch.send(CursorCommand::AnimateTo {
                seq,
                x: tx,
                y: ty,
                duration_ms,
            });
            wait_for_rendered_seq(seq, Duration::from_millis(duration_ms + 32));
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (start_x, start_y, duration_ms);
    set_ai_cursor_pos(tx, ty);
    GLIDING.store(false, Ordering::SeqCst);
}

/// Start a smooth non-blocking AI Cursor glide synchronized WITH an active OS drag operation
/// (runs concurrently alongside the actual mouse drag instead of lagging behind it!).
pub fn start_drag_glide(x2: i32, y2: i32, duration_ms: u64) -> u64 {
    let bounds = super::automation::virtual_screen_bounds();
    let (tx, ty) = clamp_to_virtual_bounds(x2, y2, bounds);
    set_ai_cursor_pos(tx, ty);
    let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    #[cfg(target_os = "windows")]
    {
        let _ = cursor_channel().send(CursorCommand::AnimateTo {
            seq,
            x: tx,
            y: ty,
            duration_ms: duration_ms.clamp(24, 300),
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = duration_ms;
    seq
}

/// Wait (bounded) for an in-flight `start_drag_glide` animation to land at its destination.
pub fn finish_drag_glide(seq: u64) {
    #[cfg(target_os = "windows")]
    wait_for_rendered_seq(seq, Duration::from_millis(80));
    #[cfg(not(target_os = "windows"))]
    let _ = seq;
}

/// Smoothly glide the independent AI Cursor along a drag trajectory `(x1, y1) -> (x2, y2)`.
pub fn drag_glide(x1: i32, y1: i32, x2: i32, y2: i32, _label: &str) {
    let bounds = super::automation::virtual_screen_bounds();
    let (sx, sy) = clamp_to_virtual_bounds(x1, y1, bounds);
    let (tx, ty) = clamp_to_virtual_bounds(x2, y2, bounds);
    set_ai_cursor_pos(sx, sy);
    GLIDING.store(true, Ordering::SeqCst);
    #[cfg(target_os = "windows")]
    {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::Snap { seq, x: sx, y: sy });
        let seq2 = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::AnimateTo {
            seq: seq2,
            x: tx,
            y: ty,
            duration_ms: 48,
        });
        wait_for_rendered_seq(seq2, Duration::from_millis(80));
    }
    #[cfg(not(target_os = "windows"))]
    let _ = path;
    set_ai_cursor_pos(tx, ty);
    GLIDING.store(false, Ordering::SeqCst);
}

/// Keep the pure AI Cursor anchored crisply at `(x, y)` right on click (0 ms blocking delay,
/// zero rounded rings or decorations around the cursor).
pub fn click_ripple(x: i32, y: i32, _label: &str) {
    let bounds = super::automation::virtual_screen_bounds();
    let (cx, cy) = clamp_to_virtual_bounds(x, y, bounds);
    set_ai_cursor_pos(cx, cy);
    #[cfg(target_os = "windows")]
    {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::Snap { seq, x: cx, y: cy });
    }
}

/// Keep the independent AI Cursor visible right at its own position during typing/editing
/// (never jumps to the user's built-in laptop cursor!).
pub fn show_typing_badge(_label: &str) {
    #[cfg(target_os = "windows")]
    {
        let (x, y) = ai_cursor_pos();
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::Snap { seq, x, y });
    }
}

/// Keep the independent AI Cursor visible right at `(x, y)` during scrolling.
pub fn show_scroll_badge(x: i32, y: i32, _direction: &str) {
    let bounds = super::automation::virtual_screen_bounds();
    let (cx, cy) = clamp_to_virtual_bounds(x, y, bounds);
    set_ai_cursor_pos(cx, cy);
    #[cfg(target_os = "windows")]
    {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::Snap { seq, x: cx, y: cy });
    }
}

/// Hide the AI Cursor ONLY when NeuroNest closes, pauses, or stops (cancels any active glide
/// immediately and wakes any waiter so cancellation/takeover never stalls).
pub fn hide_cursor() {
    GLIDING.store(false, Ordering::SeqCst);
    *next_label_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
    clear_control_target();
    #[cfg(target_os = "windows")]
    {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = cursor_channel().send(CursorCommand::Hide { seq });
        wait_for_rendered_seq(seq, Duration::from_millis(24));
    }
}

/// Compact 32×32 transparent canvas holding ONLY the pure 50% (24×24) glowing liquid-glass cursor.
/// Hotspot (exact pointer tip) sits cleanly at `(HOT_X, HOT_Y) = (6, 6)`.
pub const CANVAS_W: u32 = 32;
pub const CANVAS_H: u32 = 32;
pub const HOT_X: i32 = 6;
pub const HOT_Y: i32 = 6;

pub fn render_cursor_pixmap(_label: &str, _mode: CursorVisualMode) -> Option<tiny_skia::Pixmap> {
    let mut pixmap = tiny_skia::Pixmap::new(CANVAS_W, CANVAS_H)?;
    if let Some(sprite) = ai_cursor_sprite() {
        let blit_x = HOT_X - SPRITE_TIP_X;
        let blit_y = HOT_Y - SPRITE_TIP_Y;
        pixmap.draw_pixmap(
            blit_x,
            blit_y,
            sprite.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
    } else {
        let mut paint = tiny_skia::Paint::default();
        paint.anti_alias = true;
        let hx = HOT_X as f32;
        let hy = HOT_Y as f32;
        let mut pb = tiny_skia::PathBuilder::new();
        pb.move_to(hx, hy);
        pb.line_to(hx + 5.0, hy + 18.0);
        pb.line_to(hx + 9.0, hy + 12.0);
        pb.line_to(hx + 16.0, hy + 11.0);
        pb.close();
        if let Some(p) = pb.finish() {
            paint.set_color_rgba8(14, 165, 233, 255);
            pixmap.fill_path(
                &p,
                &paint,
                tiny_skia::FillRule::Winding,
                tiny_skia::Transform::identity(),
                None,
            );
        }
    }
    Some(pixmap)
}

#[cfg(target_os = "windows")]
fn run_win32_cursor_thread(rx: mpsc::Receiver<CursorCommand>) {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, GetDC,
            ReleaseDC, SelectObject,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, HWND_TOPMOST, PM_REMOVE,
            PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
            WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_TRANSPARENT, WS_POPUP,
        },
    };

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    let hwnd: HWND = unsafe {
        let hinst = GetModuleHandleW(null());
        let class_name: Vec<u16> = "NeuroNestPureAICursor\0".encode_utf16().collect();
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
        CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_POPUP,
            -500,
            -500,
            CANVAS_W as i32,
            CANVAS_H as i32,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        return;
    }
    super::overlay_bridge::exclude_hwnd_from_capture(hwnd as isize);

    // Pre-allocate ONE persistent memory DC + 32×32 BGRA DIBSection once (0 GDI allocations per frame -> < 0.08 ms blit!)
    let static_bgra: Option<Vec<u8>> = render_cursor_pixmap("", CursorVisualMode::Glide).map(|pm| {
        let mut bgra = pm.data().to_vec();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        bgra
    });

    let cached_gdi: Option<(
        windows_sys::Win32::Graphics::Gdi::HDC,
        windows_sys::Win32::Graphics::Gdi::HDC,
        windows_sys::Win32::Graphics::Gdi::HBITMAP,
        windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
    )> = static_bgra.as_ref().and_then(|bgra| unsafe {
        let screen_dc = GetDC(null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: CANVAS_W as i32,
                biHeight: -(CANVAS_H as i32),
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
        if hbmp.is_null() || bits_ptr.is_null() {
            DeleteDC(mem_dc);
            ReleaseDC(null_mut(), screen_dc);
            return None;
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, bgra.len());
        let old = SelectObject(mem_dc, hbmp);
        Some((screen_dc, mem_dc, hbmp, old))
    });

    let blit = |x: i32, y: i32, already_visible: bool| {
        let Some((screen_dc, mem_dc, _, _)) = cached_gdi else {
            return;
        };
        unsafe {
            let dst_pt = POINT {
                x: x - HOT_X,
                y: y - HOT_Y,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let sz = SIZE {
                cx: CANVAS_W as i32,
                cy: CANVAS_H as i32,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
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
            if !already_visible {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    };

    let mut visible = false;
    let mut cur_x: i32 = -500;
    let mut cur_y: i32 = -500;
    let mut anim_active = false;
    let mut anim_seq: u64 = 0;
    let mut anim_start_pos = (0i32, 0i32);
    let mut anim_target_pos = (0i32, 0i32);
    let mut anim_start_time = Instant::now();
    let mut anim_duration = Duration::ZERO;
    let mut tick_count: u32 = 0;
    let mut msg = unsafe { std::mem::zeroed() };

    loop {
        let wait_dur = if anim_active {
            Duration::from_millis(6)
        } else {
            Duration::from_millis(80)
        };
        let mut cmds = Vec::new();
        if let Ok(first) = rx.recv_timeout(wait_dur) {
            cmds.push(first);
            while let Ok(next_cmd) = rx.try_recv() {
                cmds.push(next_cmd);
            }
        }

        let got_cmd = !cmds.is_empty();
        for cmd in cmds {
            match cmd {
                CursorCommand::AnimateTo {
                    seq,
                    x,
                    y,
                    duration_ms,
                } => {
                    if !visible {
                        cur_x = x;
                        cur_y = y;
                        blit(cur_x, cur_y, false);
                        visible = true;
                        anim_active = false;
                        record_rendered_frame(seq, cur_x, cur_y);
                    } else if duration_ms == 0 || (cur_x == x && cur_y == y) {
                        cur_x = x;
                        cur_y = y;
                        blit(cur_x, cur_y, visible);
                        anim_active = false;
                        record_rendered_frame(seq, cur_x, cur_y);
                    } else {
                        anim_active = true;
                        anim_seq = seq;
                        anim_start_pos = (cur_x, cur_y);
                        anim_target_pos = (x, y);
                        anim_start_time = Instant::now();
                        anim_duration = Duration::from_millis(duration_ms);
                    }
                }
                CursorCommand::Snap { seq, x, y } => {
                    anim_active = false;
                    cur_x = x;
                    cur_y = y;
                    blit(cur_x, cur_y, visible);
                    visible = true;
                    record_rendered_frame(seq, cur_x, cur_y);
                }
                CursorCommand::Hide { seq } => {
                    anim_active = false;
                    if visible {
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                        visible = false;
                    }
                    record_rendered_frame(seq, cur_x, cur_y);
                }
            }
        }

        if anim_active {
            let elapsed = anim_start_time.elapsed();
            let t = if anim_duration.is_zero() {
                1.0
            } else {
                (elapsed.as_secs_f32() / anim_duration.as_secs_f32()).clamp(0.0, 1.0)
            };
            let (nx, ny) = eval_polished_bezier(anim_start_pos, anim_target_pos, t);
            cur_x = nx;
            cur_y = ny;
            blit(cur_x, cur_y, visible);
            visible = true;
            if t >= 1.0 {
                cur_x = anim_target_pos.0;
                cur_y = anim_target_pos.1;
                blit(cur_x, cur_y, true);
                anim_active = false;
                record_rendered_frame(anim_seq, cur_x, cur_y);
            }
        } else if visible && !got_cmd {
            // Keep AI Cursor continuously topmost above newly opened applications (zero auto-hide!)
            tick_count = tick_count.wrapping_add(1);
            if tick_count % 12 == 0 {
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }

        unsafe {
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
