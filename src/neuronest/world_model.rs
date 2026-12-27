//! Neuro V4 Continuous Vision Engine & Live World Model (Sections 11 & 12).
//!
//! Maintains a single authoritative, timestamped, revision-indexed world snapshot
//! updated by lightweight native capture + Win32/UIA inspection, with:
//! - Strictly monotonic `observation_id` for stale-action rejection.
//! - Adaptive changed-tile detection over the 96x54 luma thumbnail (zero extra allocations).
//! - Bounded broadcast event stream (`WorldEvent`) for event-driven readiness waiting
//!   with preemptive `CancellationToken` support (replaces blind fixed sleeps).
//! - RAII `SessionPerceptionGuard` that automatically suspends continuous capture when idle.
//! - Rolling `LatencyTracker` computing exact p50 / p95 / p99 latencies.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::temporal::{AdaptiveFpsMode, TemporalSummary, TemporalTimeline, UiTemporalPhase};
use super::vision::{ScreenObservation, DIFF_H, DIFF_W};

const LATENCY_WINDOW: usize = 256;
const EVENT_CHANNEL_CAPACITY: usize = 128;

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    WarmDxgiDuplication,
    WarmNativeGdi,
    UiaFastFocus,
    UiaFullTree,
    BrowserCdpDom,
    ScreenObservationSync,
    SyntheticTest,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorldElement {
    pub id: String,
    pub runtime_id: Option<String>,
    pub name: String,
    pub role: String,
    pub editable: bool,
    pub password: bool,
    pub enabled: bool,
    pub focused: bool,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorldWindowSummary {
    pub hwnd: isize,
    pub pid: u32,
    pub process_name: String,
    pub title: String,
    pub is_foreground: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub observation_id: u64,
    pub timestamp_ms: u64,
    pub source: ObservationSource,
    pub confidence: f32,
    pub foreground_hwnd: isize,
    pub foreground_pid: u32,
    /// V6 W04: Windows process creation timestamp (100-ns ticks) guarding against PID reuse.
    #[serde(default)]
    pub foreground_process_start_100ns: Option<u64>,
    pub foreground_process: String,
    pub foreground_title: String,
    /// V6 W04: Monitor/DPI topology digest so display changes invalidate cached coordinates.
    #[serde(default)]
    pub display_topology_digest: u64,
    /// V6 W04: Explicit expiry epoch (ms); observations past expiry are treated as stale/unknown.
    #[serde(default)]
    pub expires_at_ms: u64,
    pub modal_active: bool,
    pub password_field_focused: bool,
    pub browser_url: Option<String>,
    pub browser_tab_id: Option<String>,
    pub open_windows: Vec<WorldWindowSummary>,
    pub elements: Vec<WorldElement>,
    pub frame_hash: u64,
    #[serde(skip)]
    pub luma_thumb: Vec<u8>,
    pub changed_tiles: u16,
    pub changed_ratio: f32,
    #[serde(default)]
    pub dirty_rect_count: usize,
    #[serde(default)]
    pub used_dxgi: bool,
    pub capture_us: u64,
    pub uia_us: u64,
}

impl Default for WorldSnapshot {
    fn default() -> Self {
        Self {
            observation_id: 0,
            timestamp_ms: 0,
            source: ObservationSource::SyntheticTest,
            confidence: 0.0,
            foreground_hwnd: 0,
            foreground_pid: 0,
            foreground_process_start_100ns: None,
            foreground_process: String::new(),
            foreground_title: String::new(),
            display_topology_digest: 0,
            expires_at_ms: 0,
            modal_active: false,
            password_field_focused: false,
            browser_url: None,
            browser_tab_id: None,
            open_windows: Vec::new(),
            elements: Vec::new(),
            frame_hash: 0,
            luma_thumb: Vec::new(),
            changed_tiles: 0,
            changed_ratio: 0.0,
            dirty_rect_count: 0,
            used_dxgi: false,
            capture_us: 0,
            uia_us: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorldEvent {
    FrameChanged {
        observation_id: u64,
        changed_tiles: u16,
        changed_ratio: f32,
        frame_hash: u64,
    },
    FocusChanged {
        observation_id: u64,
        foreground_hwnd: isize,
        foreground_process: String,
        foreground_title: String,
    },
    ModalChanged {
        observation_id: u64,
        modal_active: bool,
    },
    ElementTreeUpdated {
        observation_id: u64,
        element_count: usize,
    },
    SessionSuspended {
        last_observation_id: u64,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LatencySummary {
    pub samples: usize,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub min_ms: Option<f64>,
    pub max_ms: Option<f64>,
}

#[derive(Debug, Default)]
pub struct LatencyTracker {
    samples_us: VecDeque<u64>,
}

impl LatencyTracker {
    pub fn record_us(&mut self, us: u64) {
        if self.samples_us.len() >= LATENCY_WINDOW {
            self.samples_us.pop_front();
        }
        self.samples_us.push_back(us);
    }

    pub fn summary(&self) -> LatencySummary {
        if self.samples_us.is_empty() {
            return LatencySummary::default();
        }
        let mut sorted: Vec<u64> = self.samples_us.iter().copied().collect();
        sorted.sort_unstable();
        let pct = |p: f64| -> f64 {
            let n = sorted.len();
            let idx = ((n - 1) as f64 * (p / 100.0)).round() as usize;
            (sorted[idx.min(n - 1)] as f64) / 1000.0
        };
        LatencySummary {
            samples: sorted.len(),
            p50_ms: Some(pct(50.0)),
            p95_ms: Some(pct(95.0)),
            p99_ms: Some(pct(99.0)),
            min_ms: Some((sorted[0] as f64) / 1000.0),
            max_ms: Some((*sorted.last().unwrap_or(&0) as f64) / 1000.0),
        }
    }
}

/// Compute changed 8x6 tile count across two 96x54 luma thumbnails (total 12x9 = 108 tiles).
pub fn compute_changed_tiles(prev: &[u8], next: &[u8]) -> (u16, f32) {
    let expected = (DIFF_W * DIFF_H) as usize;
    if prev.len() != expected || next.len() != expected {
        return if next.is_empty() { (0, 0.0) } else { (108, 1.0) };
    }
    let tile_w = 8usize;
    let tile_h = 6usize;
    let cols = (DIFF_W as usize) / tile_w; // 12
    let rows = (DIFF_H as usize) / tile_h; // 9
    let total_tiles = (cols * rows) as u16;
    let mut changed: u16 = 0;

    for ty in 0..rows {
        for tx in 0..cols {
            let mut sad: u32 = 0;
            for dy in 0..tile_h {
                let row_off = (ty * tile_h + dy) * (DIFF_W as usize) + (tx * tile_w);
                for dx in 0..tile_w {
                    let a = prev[row_off + dx];
                    let b = next[row_off + dx];
                    sad += a.abs_diff(b) as u32;
                }
            }
            // Mean absolute difference >= 6 luma levels triggers tile dirty flag
            if sad >= (tile_w * tile_h * 6) as u32 {
                changed += 1;
            }
        }
    }
    let ratio = if total_tiles > 0 {
        (changed as f32) / (total_tiles as f32)
    } else {
        0.0
    };
    (changed, ratio)
}

/// RAII guard keeping continuous perception active only during an authorized task session.
/// Dropping the final guard immediately returns `LiveWorldModel` to idle-suspended mode.
pub struct SessionPerceptionGuard {
    model: Arc<LiveWorldModel>,
}

impl Drop for SessionPerceptionGuard {
    fn drop(&mut self) {
        let prev = self.model.active_sessions.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            let last_id = self.model.current_observation_id();
            let _ = self.model.events_tx.send(WorldEvent::SessionSuspended {
                last_observation_id: last_id,
            });
        }
    }
}

pub struct LiveWorldModel {
    snapshot: RwLock<WorldSnapshot>,
    next_obs_id: AtomicU64,
    active_sessions: AtomicUsize,
    events_tx: broadcast::Sender<WorldEvent>,
    capture_latency: Mutex<LatencyTracker>,
    uia_latency: Mutex<LatencyTracker>,
    temporal: Mutex<TemporalTimeline>,
}

impl Default for LiveWorldModel {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveWorldModel {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            snapshot: RwLock::new(WorldSnapshot::default()),
            next_obs_id: AtomicU64::new(1),
            active_sessions: AtomicUsize::new(0),
            events_tx,
            capture_latency: Mutex::new(LatencyTracker::default()),
            uia_latency: Mutex::new(LatencyTracker::default()),
            temporal: Mutex::new(TemporalTimeline::new()),
        }
    }

    pub fn temporal_summary(&self) -> TemporalSummary {
        self.temporal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .summary()
    }

    pub fn mark_action_dispatched(&self) {
        self.temporal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mark_action_dispatched();
    }

    /// V6 W04: Validate whether the current world snapshot is still fresh and bound to the
    /// expected window, PID, process creation time (PID-reuse immunity), and monitor/DPI topology.
    pub fn is_fresh_for_target(
        &self,
        expected_hwnd: isize,
        expected_pid: u32,
        expected_start_100ns: Option<u64>,
        max_age_ms: u64,
    ) -> bool {
        let snap = self.snapshot.read().unwrap_or_else(|e| e.into_inner());
        let now = now_epoch_ms();
        if snap.timestamp_ms == 0 || now.saturating_sub(snap.timestamp_ms) > max_age_ms {
            return false;
        }
        if snap.expires_at_ms > 0 && now > snap.expires_at_ms {
            return false;
        }
        if expected_hwnd != 0 && snap.foreground_hwnd != expected_hwnd {
            return false;
        }
        if expected_pid != 0 && snap.foreground_pid != expected_pid {
            return false;
        }
        if let (Some(exp_t), Some(live_t)) = (expected_start_100ns, snap.foreground_process_start_100ns) {
            if exp_t != live_t {
                return false;
            }
        }
        let live_disp = super::automation::monitor_topology_digest();
        if snap.display_topology_digest != 0 && live_disp != 0 && snap.display_topology_digest != live_disp {
            return false;
        }
        true
    }

    pub fn monotonic_ms(&self) -> u64 {
        self.temporal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .monotonic_ms()
    }

    pub fn begin_session(self: &Arc<Self>) -> SessionPerceptionGuard {
        self.active_sessions.fetch_add(1, Ordering::SeqCst);
        SessionPerceptionGuard {
            model: Arc::clone(self),
        }
    }

    pub fn is_idle_suspended(&self) -> bool {
        self.active_sessions.load(Ordering::SeqCst) == 0
    }

    pub fn active_session_count(&self) -> usize {
        self.active_sessions.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WorldEvent> {
        self.events_tx.subscribe()
    }

    pub fn current_observation_id(&self) -> u64 {
        self.snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .observation_id
    }

    pub fn latest_snapshot(&self) -> WorldSnapshot {
        self.snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn capture_latency_summary(&self) -> LatencySummary {
        self.capture_latency
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .summary()
    }

    pub fn uia_latency_summary(&self) -> LatencySummary {
        self.uia_latency
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .summary()
    }

    /// Atomically publish a new snapshot with a strictly monotonic `observation_id`,
    /// compute delta tiles & focus/modal transitions, and broadcast `WorldEvent`s.
    pub fn publish_snapshot(&self, mut snap: WorldSnapshot) -> WorldSnapshot {
        let obs_id = self.next_obs_id.fetch_add(1, Ordering::SeqCst);
        snap.observation_id = obs_id;
        if snap.timestamp_ms == 0 {
            snap.timestamp_ms = now_epoch_ms();
        }
        if snap.capture_us > 0 {
            self.capture_latency
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_us(snap.capture_us);
        }
        if snap.uia_us > 0 {
            self.uia_latency
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_us(snap.uia_us);
        }

        let (focus_changed, modal_changed, frame_changed) = {
            let mut guard = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
            let (tiles, ratio) = compute_changed_tiles(&guard.luma_thumb, &snap.luma_thumb);
            snap.changed_tiles = tiles;
            snap.changed_ratio = ratio;

            let f_changed = guard.foreground_hwnd != snap.foreground_hwnd
                || guard.foreground_title != snap.foreground_title
                || guard.foreground_process != snap.foreground_process;
            let m_changed = guard.modal_active != snap.modal_active;
            let px_changed = guard.frame_hash != snap.frame_hash || tiles > 0 || snap.dirty_rect_count > 0;
            *guard = snap.clone();
            (f_changed, m_changed, px_changed)
        };

        {
            let mut tl = self.temporal.lock().unwrap_or_else(|e| e.into_inner());
            tl.record_frame(
                snap.observation_id,
                snap.frame_hash,
                snap.changed_tiles,
                snap.dirty_rect_count,
                snap.foreground_hwnd,
                snap.foreground_title.clone(),
                snap.modal_active,
                snap.used_dxgi,
                snap.capture_us,
                None,
            );
        }

        if focus_changed {
            let _ = self.events_tx.send(WorldEvent::FocusChanged {
                observation_id: snap.observation_id,
                foreground_hwnd: snap.foreground_hwnd,
                foreground_process: snap.foreground_process.clone(),
                foreground_title: snap.foreground_title.clone(),
            });
        }
        if modal_changed {
            let _ = self.events_tx.send(WorldEvent::ModalChanged {
                observation_id: snap.observation_id,
                modal_active: snap.modal_active,
            });
        }
        if frame_changed {
            let _ = self.events_tx.send(WorldEvent::FrameChanged {
                observation_id: snap.observation_id,
                changed_tiles: snap.changed_tiles,
                changed_ratio: snap.changed_ratio,
                frame_hash: snap.frame_hash,
            });
        }
        if !snap.elements.is_empty() {
            let _ = self.events_tx.send(WorldEvent::ElementTreeUpdated {
                observation_id: snap.observation_id,
                element_count: snap.elements.len(),
            });
        }
        snap
    }

    /// Synchronize the shared live world model from an existing `ScreenObservation`
    /// without duplicating any screen capture or COM UIA walk.
    pub fn sync_from_screen_observation(&self, obs: &ScreenObservation) -> WorldSnapshot {
        let elements: Vec<WorldElement> = obs
            .elements
            .iter()
            .map(|e| WorldElement {
                id: format!("#{}", e.id),
                runtime_id: e.uia_ref.clone(),
                name: e.name.clone(),
                role: e.role.clone(),
                editable: e.is_editable,
                password: e.is_password,
                enabled: true,
                focused: false,
                x: e.px_x,
                y: e.px_y,
                w: e.px_w,
                h: e.px_h,
            })
            .collect();

        let password_focused = elements.iter().any(|e| e.password);
        let open_windows: Vec<WorldWindowSummary> = obs
            .open_windows
            .iter()
            .map(|title| WorldWindowSummary {
                hwnd: 0,
                pid: 0,
                process_name: String::new(),
                title: title.clone(),
                is_foreground: !obs.active_window_title.is_empty()
                    && title == &obs.active_window_title,
            })
            .collect();

        let now_ts = now_epoch_ms();
        let snap = WorldSnapshot {
            observation_id: 0,
            timestamp_ms: now_ts,
            source: ObservationSource::ScreenObservationSync,
            confidence: if !elements.is_empty() { 0.96 } else { 0.85 },
            foreground_hwnd: obs.foreground_hwnd,
            foreground_pid: obs.foreground_pid,
            foreground_process_start_100ns: super::automation::process_start_time_100ns(obs.foreground_pid),
            foreground_process: String::new(),
            foreground_title: obs.active_window_title.clone(),
            display_topology_digest: super::automation::monitor_topology_digest(),
            expires_at_ms: now_ts.saturating_add(5_000),
            modal_active: obs.uia_diagnostics.modal_detected,
            password_field_focused: password_focused,
            browser_url: None,
            browser_tab_id: None,
            open_windows,
            elements,
            frame_hash: obs.frame_hash,
            luma_thumb: obs.luma_thumb.clone(),
            changed_tiles: 0,
            changed_ratio: 0.0,
            dirty_rect_count: 0,
            used_dxgi: false,
            capture_us: obs.timings.capture_us,
            uia_us: obs.timings.accessibility_us,
        };
        self.publish_snapshot(snap)
    }

    /// Capture one ultra-fast warm frame:
    /// - When `max_width == 0` (continuous awareness mode), uses GPU DXGI Desktop Duplication
    ///   (`IDXGIOutputDuplication` + hardware `GetFrameDirtyRects`) with automatic GDI `SRCCOPY`
    ///   fallback + `< 0.5 ms` Win32 focused-control query.
    /// - When `max_width > 0`, captures via persistent zero-copy Win32 GDI downscaler.
    pub fn sample_warm_frame_sync(&self, max_width: u32) -> Result<WorldSnapshot, String> {
        #[cfg(target_os = "windows")]
        {
            let (frame_hash, luma_thumb, capture_us, dirty_rect_count, used_dxgi, source) =
                if max_width == 0 {
                    let dx = crate::desktop::capture_primary_dxgi_luma(DIFF_W, DIFF_H, 4)
                        .map_err(|e| format!("warm DXGI/GDI capture failed: {e}"))?;
                    let src = if dx.used_dxgi {
                        ObservationSource::WarmDxgiDuplication
                    } else {
                        ObservationSource::WarmNativeGdi
                    };
                    (
                        dx.frame_hash,
                        dx.luma_thumb,
                        dx.capture_us,
                        dx.dirty_rects.len(),
                        dx.used_dxgi,
                        src,
                    )
                } else {
                    let cap = crate::desktop::capture_primary_fast_downscaled(
                        max_width,
                        super::vision::HOLO_VISION_PATCH_MULTIPLE,
                        DIFF_W,
                        DIFF_H,
                    )
                    .map_err(|e| format!("warm native capture failed: {e}"))?;
                    (
                        cap.frame_hash,
                        cap.luma_thumb,
                        cap.capture_us + cap.preprocess_us,
                        0,
                        false,
                        ObservationSource::WarmNativeGdi,
                    )
                };

            let uia_t0 = Instant::now();
            let fg = super::automation::get_foreground_window_info();
            let focused = super::uia_win32::query_focused_control_fast();
            let uia_us = uia_t0.elapsed().as_micros().min(u64::MAX as u128) as u64;

            let (fg_hwnd, fg_pid, fg_proc, fg_title) = fg
                .map(|(hwnd, pid, title)| (hwnd, pid, String::new(), title))
                .unwrap_or_default();
            let mut elements = Vec::new();
            let mut modal_active = false;
            let mut password_focused = false;
            if let Some(fc) = focused {
                modal_active = fc.is_modal;
                password_focused = fc.is_password;
                elements.push(WorldElement {
                    id: "focused".to_string(),
                    runtime_id: Some(fc.runtime_id),
                    name: fc.name,
                    role: fc.role,
                    editable: fc.is_editable,
                    password: fc.is_password,
                    enabled: fc.is_enabled,
                    focused: true,
                    x: fc.x,
                    y: fc.y,
                    w: fc.w,
                    h: fc.h,
                });
            }

            let now_ts = now_epoch_ms();
            let snap = WorldSnapshot {
                observation_id: 0,
                timestamp_ms: now_ts,
                source,
                confidence: 0.95,
                foreground_hwnd: fg_hwnd,
                foreground_pid: fg_pid,
                foreground_process_start_100ns: super::automation::process_start_time_100ns(fg_pid),
                foreground_process: fg_proc,
                foreground_title: fg_title,
                display_topology_digest: super::automation::monitor_topology_digest(),
                expires_at_ms: now_ts.saturating_add(2_500),
                modal_active,
                password_field_focused: password_focused,
                browser_url: None,
                browser_tab_id: None,
                open_windows: Vec::new(),
                elements,
                frame_hash,
                luma_thumb,
                changed_tiles: 0,
                changed_ratio: 0.0,
                dirty_rect_count,
                used_dxgi,
                capture_us,
                uia_us,
            };
            Ok(self.publish_snapshot(snap))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = max_width;
            Err("warm native Win32 capture is only supported on Windows".to_string())
        }
    }

    /// Spawn a real concurrent Adaptive-FPS Continuous Perception worker (2 FPS idle -> 60 FPS rapid change)
    /// that automatically pauses when `is_idle_suspended()` and stops cleanly on `cancel`.
    pub fn start_continuous_perception(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        let model = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if cancel.is_cancelled() {
                    break;
                }
                if model.is_idle_suspended() {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_millis(200)) => continue,
                    }
                }
                let _ = model.sample_warm_frame(0).await;
                let fps_mode = model.temporal_summary().recommended_fps_mode;
                let sleep_dur = match fps_mode {
                    AdaptiveFpsMode::RapidVisualChange => Duration::from_millis(16),
                    AdaptiveFpsMode::ActiveNavigation => Duration::from_millis(40),
                    AdaptiveFpsMode::NormalInteraction => Duration::from_millis(83),
                    AdaptiveFpsMode::Idle => Duration::from_millis(500),
                };
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(sleep_dur) => {}
                }
            }
        })
    }

    /// Temporal event-driven settle wait: waits until a real visual/focus effect has occurred
    /// after `since_mono_ms` AND the UI has reached `UiTemporalPhase::Settled`, aborting immediately on cancel.
    pub async fn wait_until_settled(
        &self,
        since_mono_ms: u64,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Option<WorldSnapshot> {
        let mut rx = self.subscribe();
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);

        loop {
            {
                let tl = self.temporal.lock().unwrap_or_else(|e| e.into_inner());
                if tl.effect_observed_and_settled(since_mono_ms)
                    || tl.current_phase() == UiTemporalPhase::ModalInterrupted
                {
                    return Some(self.latest_snapshot());
                }
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return None,
                _ = &mut deadline => return Some(self.latest_snapshot()),
                ev = rx.recv() => {
                    if matches!(ev, Err(broadcast::error::RecvError::Closed)) {
                        return None;
                    }
                }
            }
        }
    }

    pub async fn sample_warm_frame(
        self: &Arc<Self>,
        max_width: u32,
    ) -> Result<WorldSnapshot, String> {
        let model = Arc::clone(self);
        tokio::task::spawn_blocking(move || model.sample_warm_frame_sync(max_width))
            .await
            .map_err(|e| format!("warm frame worker join error: {e}"))?
    }

    /// Event-driven readiness wait: resolves as soon as the world model advances past
    /// `since_observation_id`, or immediately returns `None` on cancellation or timeout.
    pub async fn wait_for_change(
        &self,
        since_observation_id: u64,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Option<WorldSnapshot> {
        let current = self.latest_snapshot();
        if current.observation_id > since_observation_id {
            return Some(current);
        }
        let mut rx = self.subscribe();
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return None,
                _ = &mut deadline => return None,
                ev = rx.recv() => {
                    match ev {
                        Ok(_) => {
                            let snap = self.latest_snapshot();
                            if snap.observation_id > since_observation_id {
                                return Some(snap);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let snap = self.latest_snapshot();
                            if snap.observation_id > since_observation_id {
                                return Some(snap);
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_observation_ids_and_tile_diff() {
        let wm = Arc::new(LiveWorldModel::new());
        assert!(wm.is_idle_suspended());
        let guard = wm.begin_session();
        assert!(!wm.is_idle_suspended());

        let thumb1 = vec![40u8; (DIFF_W * DIFF_H) as usize];
        let mut thumb2 = thumb1.clone();
        // Mutate top-left 8x6 tile by +50 luma
        for dy in 0..6 {
            for dx in 0..8 {
                thumb2[dy * (DIFF_W as usize) + dx] = 90;
            }
        }

        let s1 = wm.publish_snapshot(WorldSnapshot {
            source: ObservationSource::SyntheticTest,
            foreground_hwnd: 101,
            foreground_process: "notepad.exe".into(),
            foreground_title: "Untitled - Notepad".into(),
            frame_hash: 111,
            luma_thumb: thumb1,
            capture_us: 4500,
            ..Default::default()
        });
        let s2 = wm.publish_snapshot(WorldSnapshot {
            source: ObservationSource::SyntheticTest,
            foreground_hwnd: 101,
            foreground_process: "notepad.exe".into(),
            foreground_title: "Untitled - Notepad".into(),
            frame_hash: 222,
            luma_thumb: thumb2,
            capture_us: 6200,
            ..Default::default()
        });

        assert_eq!(s1.observation_id, 1);
        assert_eq!(s2.observation_id, 2);
        assert_eq!(s2.changed_tiles, 1);
        assert!(wm.capture_latency_summary().p50_ms.is_some());

        drop(guard);
        assert!(wm.is_idle_suspended());
    }

    #[tokio::test]
    async fn event_driven_wait_resolves_immediately_and_honors_cancel() {
        let wm = Arc::new(LiveWorldModel::new());
        let cancel = CancellationToken::new();

        let wm_bg = Arc::clone(&wm);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            wm_bg.publish_snapshot(WorldSnapshot {
                source: ObservationSource::SyntheticTest,
                foreground_hwnd: 55,
                foreground_process: "chrome.exe".into(),
                foreground_title: "Workbench".into(),
                frame_hash: 999,
                ..Default::default()
            });
        });

        let t0 = Instant::now();
        let res = wm
            .wait_for_change(0, Duration::from_secs(2), &cancel)
            .await;
        assert!(res.is_some());
        assert!(t0.elapsed() < Duration::from_millis(250));

        // Cancel stops waiting immediately
        let cancel2 = CancellationToken::new();
        cancel2.cancel();
        let t1 = Instant::now();
        let none = wm
            .wait_for_change(res.unwrap().observation_id, Duration::from_secs(5), &cancel2)
            .await;
        assert!(none.is_none());
        assert!(t1.elapsed() < Duration::from_millis(30));
    }
}
