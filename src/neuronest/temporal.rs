//! Neuro Skydive-Class Temporal Awareness Engine, Adaptive-FPS Controller & Stage-Span Tracer.
//!
//! Solves the core gap between static screenshot agents and real-time streaming agents:
//! - Maintains a bounded 32-frame temporal history (`TemporalTimeline`) of screen deltas,
//!   hardware dirty rects, focus shifts, and modal transitions.
//! - Classifies live UI temporal phase (`Settled`, `Transitioning`, `LoadingOrAnimating`,
//!   `ModalInterrupted`, `FocusShifted`) so execution waits ONLY until the UI genuinely settles
//!   instead of sleeping fixed durations.
//! - Drives adaptive capture cadence (`Idle 2 FPS` -> `Normal 12 FPS` -> `Active 25 FPS` ->
//!   `RapidChange 60 FPS`) automatically scaling CPU/GPU cost to actual screen activity.
//! - Records monotonic microsecond/millisecond spans for every pipeline stage defined in
//!   `02_Engineering/01_Architecture.md`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

const MAX_TEMPORAL_FRAMES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveFpsMode {
    /// 2 FPS (500 ms) — low-overhead awareness during idle/reading periods.
    Idle,
    /// 12 FPS (83 ms) — routine desktop interaction.
    NormalInteraction,
    /// 25 FPS (40 ms) — active clicks, typing, or page transitions.
    ActiveNavigation,
    /// 60 FPS (16 ms) — rapid animation, delayed SPA render, or dragging.
    RapidVisualChange,
}

impl AdaptiveFpsMode {
    pub fn interval(self) -> Duration {
        match self {
            AdaptiveFpsMode::Idle => Duration::from_millis(500),
            AdaptiveFpsMode::NormalInteraction => Duration::from_millis(83),
            AdaptiveFpsMode::ActiveNavigation => Duration::from_millis(40),
            AdaptiveFpsMode::RapidVisualChange => Duration::from_millis(16),
        }
    }

    pub fn target_fps(self) -> u32 {
        match self {
            AdaptiveFpsMode::Idle => 2,
            AdaptiveFpsMode::NormalInteraction => 12,
            AdaptiveFpsMode::ActiveNavigation => 25,
            AdaptiveFpsMode::RapidVisualChange => 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTemporalPhase {
    /// No meaningful dirty tiles or focus changes across recent frames (>= 120 ms quiet).
    Settled,
    /// Active visual update or layout transition currently occurring.
    Transitioning,
    /// Repeated small dirty regions sustained over >= 350 ms (spinner / skeleton / animation).
    LoadingOrAnimating,
    /// Blocking modal dialog appeared in the latest frame transition.
    ModalInterrupted,
    /// Foreground HWND or window title changed in the latest frame transition.
    FocusShifted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalFrameSample {
    pub observation_id: u64,
    pub monotonic_ms: u64,
    pub frame_hash: u64,
    pub changed_tiles: u16,
    pub dirty_rect_count: usize,
    pub foreground_hwnd: isize,
    pub foreground_title: String,
    pub modal_active: bool,
    pub used_dxgi: bool,
    pub capture_us: u64,
    pub phase: UiTemporalPhase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalSummary {
    pub total_frames_observed: u64,
    pub current_phase: UiTemporalPhase,
    pub recommended_fps_mode: AdaptiveFpsMode,
    pub quiet_duration_ms: u64,
    pub recent_focus_shifts: usize,
    pub recent_dirty_frames: usize,
    pub dxgi_frames_ratio: f32,
}

/// Bounded sliding-window temporal analyzer computing UI phase, settle timing, and adaptive FPS.
pub struct TemporalTimeline {
    origin: Instant,
    frames: VecDeque<TemporalFrameSample>,
    total_observed: u64,
    dxgi_frames: u64,
    last_change_mono_ms: u64,
    last_action_mono_ms: Option<u64>,
}

impl Default for TemporalTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl TemporalTimeline {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            frames: VecDeque::with_capacity(MAX_TEMPORAL_FRAMES),
            total_observed: 0,
            dxgi_frames: 0,
            last_change_mono_ms: 0,
            last_action_mono_ms: None,
        }
    }

    pub fn monotonic_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }

    pub fn mark_action_dispatched(&mut self) {
        self.last_action_mono_ms = Some(self.monotonic_ms());
    }

    /// Record a new frame sample at monotonic timestamp `mono_ms_override` (or live monotonic clock)
    /// and classify the current temporal UI phase.
    #[allow(clippy::too_many_arguments)]
    pub fn record_frame(
        &mut self,
        observation_id: u64,
        frame_hash: u64,
        changed_tiles: u16,
        dirty_rect_count: usize,
        foreground_hwnd: isize,
        foreground_title: String,
        modal_active: bool,
        used_dxgi: bool,
        capture_us: u64,
        mono_ms_override: Option<u64>,
    ) -> TemporalFrameSample {
        let mono_ms = mono_ms_override.unwrap_or_else(|| self.monotonic_ms());
        self.total_observed += 1;
        if used_dxgi {
            self.dxgi_frames += 1;
        }

        let prev = self.frames.back();
        let focus_shifted = prev.is_some_and(|p| {
            p.foreground_hwnd != foreground_hwnd || p.foreground_title != foreground_title
        });
        let modal_appeared = modal_active && prev.is_some_and(|p| !p.modal_active);
        let visually_changed = changed_tiles > 0
            || dirty_rect_count > 0
            || prev.is_some_and(|p| p.frame_hash != frame_hash);

        if visually_changed || focus_shifted || modal_appeared {
            self.last_change_mono_ms = mono_ms;
        }

        let quiet_ms = mono_ms.saturating_sub(self.last_change_mono_ms);

        // Count consecutive recent frames with small sustained motion (spinner/loading heuristic)
        let recent_small_dirty = self
            .frames
            .iter()
            .rev()
            .take(5)
            .filter(|f| f.changed_tiles > 0 && f.changed_tiles <= 12)
            .count();

        let phase = if modal_appeared {
            UiTemporalPhase::ModalInterrupted
        } else if focus_shifted {
            UiTemporalPhase::FocusShifted
        } else if visually_changed {
            if recent_small_dirty >= 3 && changed_tiles <= 12 {
                UiTemporalPhase::LoadingOrAnimating
            } else {
                UiTemporalPhase::Transitioning
            }
        } else if quiet_ms >= 120 {
            UiTemporalPhase::Settled
        } else {
            UiTemporalPhase::Transitioning
        };

        let sample = TemporalFrameSample {
            observation_id,
            monotonic_ms: mono_ms,
            frame_hash,
            changed_tiles,
            dirty_rect_count,
            foreground_hwnd,
            foreground_title,
            modal_active,
            used_dxgi,
            capture_us,
            phase,
        };

        if self.frames.len() >= MAX_TEMPORAL_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(sample.clone());
        sample
    }

    pub fn current_phase(&self) -> UiTemporalPhase {
        self.frames
            .back()
            .map(|f| f.phase)
            .unwrap_or(UiTemporalPhase::Settled)
    }

    /// Recommend optimal adaptive capture frequency from recent frame velocity and action recency.
    pub fn recommended_fps_mode(&self, now_mono_ms: Option<u64>) -> AdaptiveFpsMode {
        let now = now_mono_ms.unwrap_or_else(|| self.monotonic_ms());
        let quiet_ms = now.saturating_sub(self.last_change_mono_ms);
        let since_action_ms = self
            .last_action_mono_ms
            .map(|t| now.saturating_sub(t))
            .unwrap_or(u64::MAX);

        match self.current_phase() {
            UiTemporalPhase::ModalInterrupted | UiTemporalPhase::FocusShifted => {
                AdaptiveFpsMode::RapidVisualChange
            }
            UiTemporalPhase::Transitioning => {
                if self.frames.back().is_some_and(|f| f.changed_tiles >= 16 || f.dirty_rect_count >= 4) {
                    AdaptiveFpsMode::RapidVisualChange
                } else {
                    AdaptiveFpsMode::ActiveNavigation
                }
            }
            UiTemporalPhase::LoadingOrAnimating => AdaptiveFpsMode::ActiveNavigation,
            UiTemporalPhase::Settled => {
                if since_action_ms < 800 {
                    AdaptiveFpsMode::ActiveNavigation
                } else if quiet_ms < 3_000 {
                    AdaptiveFpsMode::NormalInteraction
                } else {
                    AdaptiveFpsMode::Idle
                }
            }
        }
    }

    /// Check whether a real visual/focus effect occurred AFTER `since_mono_ms` and has now settled.
    pub fn effect_observed_and_settled(&self, since_mono_ms: u64) -> bool {
        let saw_change = self.frames.iter().any(|f| {
            f.monotonic_ms > since_mono_ms
                && (f.changed_tiles > 0
                    || f.dirty_rect_count > 0
                    || matches!(
                        f.phase,
                        UiTemporalPhase::Transitioning
                            | UiTemporalPhase::FocusShifted
                            | UiTemporalPhase::ModalInterrupted
                    ))
        });
        saw_change && self.current_phase() == UiTemporalPhase::Settled
    }

    pub fn summary(&self) -> TemporalSummary {
        let now = self.monotonic_ms();
        let recent_focus_shifts = self
            .frames
            .iter()
            .filter(|f| f.phase == UiTemporalPhase::FocusShifted)
            .count();
        let recent_dirty_frames = self
            .frames
            .iter()
            .filter(|f| f.changed_tiles > 0 || f.dirty_rect_count > 0)
            .count();
        let dxgi_ratio = if self.total_observed > 0 {
            (self.dxgi_frames as f32) / (self.total_observed as f32)
        } else {
            0.0
        };
        TemporalSummary {
            total_frames_observed: self.total_observed,
            current_phase: self.current_phase(),
            recommended_fps_mode: self.recommended_fps_mode(Some(now)),
            quiet_duration_ms: now.saturating_sub(self.last_change_mono_ms),
            recent_focus_shifts,
            recent_dirty_frames,
            dxgi_frames_ratio: dxgi_ratio,
        }
    }
}

/// Monotonic pipeline stage-span telemetry matching `02_Engineering/01_Architecture.md`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StageSpanTrace {
    pub task_id: String,
    pub command_received_ms: Option<u64>,
    pub intent_final_ms: Option<u64>,
    pub frame_ready_ms: Option<u64>,
    pub grounding_start_ms: Option<u64>,
    pub grounding_end_ms: Option<u64>,
    pub proposal_start_ms: Option<u64>,
    pub proposal_end_ms: Option<u64>,
    pub validation_ms: Option<u64>,
    pub dispatch_ms: Option<u64>,
    pub effect_observed_ms: Option<u64>,
    pub verification_ms: Option<u64>,
    pub goal_complete_ms: Option<u64>,
    pub cancel_detected_ms: Option<u64>,
    pub cancel_ack_ms: Option<u64>,
    pub queue_depth: usize,
    pub frame_drops: u64,
    pub retries: u32,
}

impl StageSpanTrace {
    pub fn observe_to_verified_effect_ms(&self) -> Option<u64> {
        Some(self.verification_ms?.saturating_sub(self.frame_ready_ms?))
    }

    pub fn cancel_latency_ms(&self) -> Option<u64> {
        Some(self.cancel_ack_ms?.saturating_sub(self.cancel_detected_ms?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporal_timeline_classifies_transition_loading_and_settle_with_adaptive_fps() {
        let mut tl = TemporalTimeline::new();
        // Initial frame
        tl.record_frame(1, 100, 0, 0, 1, "Chrome".into(), false, true, 4000, Some(0));
        // Rapid visual burst after action -> RapidVisualChange
        tl.record_frame(2, 200, 24, 6, 1, "Chrome".into(), false, true, 4200, Some(30));
        assert_eq!(tl.current_phase(), UiTemporalPhase::Transitioning);
        assert_eq!(tl.recommended_fps_mode(Some(35)), AdaptiveFpsMode::RapidVisualChange);

        // Unchanged frames for 160 ms -> Settled + effect_observed_and_settled == true!
        tl.record_frame(3, 200, 0, 0, 1, "Chrome".into(), false, true, 500, Some(200));
        assert_eq!(tl.current_phase(), UiTemporalPhase::Settled);
        assert!(tl.effect_observed_and_settled(10));
        // After > 3s quiet -> automatically scales down to Idle (2 FPS)
        assert_eq!(tl.recommended_fps_mode(Some(4_000)), AdaptiveFpsMode::Idle);
    }

    #[test]
    fn detects_sustained_loading_spinner_and_modal_interrupt() {
        let mut tl = TemporalTimeline::new();
        tl.record_frame(1, 10, 0, 0, 1, "Fixture".into(), false, true, 3000, Some(0));
        tl.record_frame(2, 11, 3, 1, 1, "Fixture".into(), false, true, 3000, Some(100));
        tl.record_frame(3, 12, 3, 1, 1, "Fixture".into(), false, true, 3000, Some(200));
        tl.record_frame(4, 13, 3, 1, 1, "Fixture".into(), false, true, 3000, Some(300));
        let s5 = tl.record_frame(5, 14, 3, 1, 1, "Fixture".into(), false, true, 3000, Some(400));
        assert_eq!(s5.phase, UiTemporalPhase::LoadingOrAnimating);

        let s6 = tl.record_frame(6, 15, 20, 2, 1, "Fixture".into(), true, true, 3000, Some(450));
        assert_eq!(s6.phase, UiTemporalPhase::ModalInterrupted);
    }
}
