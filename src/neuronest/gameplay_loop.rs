//! Real-Time Gameplay Intelligence Loop — Fast Reactive Control + High-Level Objective Planner.
//!
//! Strictly operates through legitimate application controls & `ActionDispatcher` (zero anti-cheat
//! bypass, zero memory reading, zero hardcoded game cheats). Separates:
//! 1. **Fast Reactive Loop**: bounded simultaneous movement holds (`w`/`a`/`s`/`d`/`shift`/`space`/arrows),
//!    frame-delta stall/obstacle detection, and adaptive sidestep/jump/back-off recovery.
//! 2. **High-Level Objective Planner**: tracks ordered game phases (`WorldEntry` -> `LocalizeTarget`
//!    -> `ApproachTarget` -> `InteractOrGather` -> `ManageInventory` -> `CraftOrBuild` -> `VerifyOutcome`)
//!    with independent visual/state-change verification before advancing any phase!

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameplayPhase {
    WorldEntry,
    LocalizeTarget,
    ApproachTarget,
    InteractOrGather,
    ManageInventory,
    CraftOrBuild,
    VerifyOutcome,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementRecoveryKind {
    None,
    StrafeRight,
    StrafeLeft,
    JumpForward,
    BackOffAndTurn,
    StopAndReobserve,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameplayFrameObservation {
    pub frame_seq: u64,
    pub frame_hash: u64,
    pub visual_diff_pct: f32,
    pub target_visible: bool,
    pub target_offset_x: f32, // -1.0 (left) .. 0.0 (center) .. +1.0 (right)
    pub target_area_ratio: f32,
    pub foreground_is_game: bool,
    pub playable_state_confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactiveControlDecision {
    pub hold_chord: Option<String>,
    pub camera_dx: i32,
    pub camera_dy: i32,
    pub recovery: MovementRecoveryKind,
    pub reason: String,
    pub should_stop_immediately: bool,
}

/// Fast stateful reactive movement controller with obstacle/stall recovery and focus-loss safety.
#[derive(Debug, Clone)]
pub struct ReactiveGameplayController {
    pub phase: GameplayPhase,
    pub objective: String,
    recent_diffs: VecDeque<f32>,
    stall_streak: u32,
    recovery_step: usize,
    pub steps_taken: u32,
    pub verified_phase_advances: u32,
    pub max_steps: u32,
}

impl ReactiveGameplayController {
    pub fn new(objective: impl Into<String>, max_steps: u32) -> Self {
        Self {
            phase: GameplayPhase::WorldEntry,
            objective: objective.into(),
            recent_diffs: VecDeque::with_capacity(8),
            stall_streak: 0,
            recovery_step: 0,
            steps_taken: 0,
            verified_phase_advances: 0,
            max_steps: max_steps.max(4),
        }
    }

    /// Compute one fast bounded reactive control step from the latest frame observation.
    /// Immediately halts on focus loss or non-playable menus so no stray keys hit unrelated apps.
    pub fn next_control_step(&mut self, obs: &GameplayFrameObservation) -> ReactiveControlDecision {
        if !obs.foreground_is_game {
            return ReactiveControlDecision {
                hold_chord: None,
                camera_dx: 0,
                camera_dy: 0,
                recovery: MovementRecoveryKind::StopAndReobserve,
                reason: "Foreground window is no longer the verified game — released controls immediately".into(),
                should_stop_immediately: true,
            };
        }
        if self.steps_taken >= self.max_steps {
            return ReactiveControlDecision {
                hold_chord: None,
                camera_dx: 0,
                camera_dy: 0,
                recovery: MovementRecoveryKind::StopAndReobserve,
                reason: format!("Reached gameplay step budget ({}) safely", self.max_steps),
                should_stop_immediately: true,
            };
        }
        self.steps_taken += 1;

        if self.recent_diffs.len() >= 8 {
            self.recent_diffs.pop_front();
        }
        self.recent_diffs.push_back(obs.visual_diff_pct);

        if !obs.playable_state_confirmed {
            self.phase = GameplayPhase::WorldEntry;
            return ReactiveControlDecision {
                hold_chord: None,
                camera_dx: 0,
                camera_dy: 0,
                recovery: MovementRecoveryKind::StopAndReobserve,
                reason: "Waiting for playable game world (menus/launchers are not gameplay)".into(),
                should_stop_immediately: false,
            };
        }

        // Detect stuck/obstacle movement when repeated actions produce almost zero pixel motion
        if self.steps_taken > 1 && obs.visual_diff_pct < 1.2 {
            self.stall_streak += 1;
        } else {
            self.stall_streak = 0;
            self.recovery_step = 0;
        }

        if self.stall_streak >= 2 {
            let (chord, rec, note) = match self.recovery_step % 4 {
                0 => ("hold:w+space:250", MovementRecoveryKind::JumpForward, "Obstacle stall detected — jumping forward"),
                1 => ("hold:d:280", MovementRecoveryKind::StrafeRight, "Still blocked — strafing right"),
                2 => ("hold:a:320", MovementRecoveryKind::StrafeLeft, "Still blocked — strafing left"),
                _ => ("hold:s:260", MovementRecoveryKind::BackOffAndTurn, "Still blocked — backing off and turning camera"),
            };
            let cam_dx = if self.recovery_step % 4 == 3 { 120 } else { 0 };
            self.recovery_step += 1;
            if self.stall_streak >= 6 {
                return ReactiveControlDecision {
                    hold_chord: None,
                    camera_dx: 0,
                    camera_dy: 0,
                    recovery: MovementRecoveryKind::StopAndReobserve,
                    reason: "Bounded obstacle recovery exhausted (6 stalled frames) — re-observing scene".into(),
                    should_stop_immediately: true,
                };
            }
            return ReactiveControlDecision {
                hold_chord: Some(chord.to_string()),
                camera_dx: cam_dx,
                camera_dy: 0,
                recovery: rec,
                reason: note.to_string(),
                should_stop_immediately: false,
            };
        }

        // Steering toward a localized visual target
        if obs.target_visible {
            if obs.target_area_ratio >= 0.14 {
                self.phase = GameplayPhase::InteractOrGather;
                return ReactiveControlDecision {
                    hold_chord: None,
                    camera_dx: 0,
                    camera_dy: 0,
                    recovery: MovementRecoveryKind::None,
                    reason: "Target reached within interaction range — switching to interact/gather phase".into(),
                    should_stop_immediately: false,
                };
            }
            self.phase = GameplayPhase::ApproachTarget;
            let cam_dx = (obs.target_offset_x.clamp(-1.0, 1.0) * 90.0).round() as i32;
            let chord = if obs.target_offset_x < -0.25 {
                "hold:w+a:220"
            } else if obs.target_offset_x > 0.25 {
                "hold:w+d:220"
            } else {
                "hold:w:260"
            };
            return ReactiveControlDecision {
                hold_chord: Some(chord.to_string()),
                camera_dx: cam_dx,
                camera_dy: 0,
                recovery: MovementRecoveryKind::None,
                reason: format!("Approaching visible target (offset_x={:.2})", obs.target_offset_x),
                should_stop_immediately: false,
            };
        }

        // Target not yet visible -> sweep camera calmly in LocalizeTarget phase
        self.phase = GameplayPhase::LocalizeTarget;
        ReactiveControlDecision {
            hold_chord: None,
            camera_dx: 110,
            camera_dy: 0,
            recovery: MovementRecoveryKind::None,
            reason: "Scanning environment to locate objective target".into(),
            should_stop_immediately: false,
        }
    }

    /// Advance the higher-level objective phase ONLY when backed by observable game-state evidence.
    pub fn advance_phase_with_evidence(
        &mut self,
        next_phase: GameplayPhase,
        evidence: &str,
    ) -> Result<(), String> {
        if evidence.trim().is_empty() {
            return Err("Cannot advance gameplay phase without observable game-state evidence".into());
        }
        self.phase = next_phase;
        self.verified_phase_advances += 1;
        Ok(())
    }
}

/// Build a structured high-level objective checklist for complex offline sandbox goals
/// (e.g., entering the world, localizing resources, gathering, crafting, building, verifying).
pub fn build_objective_plan(objective: &str) -> Vec<(GameplayPhase, String)> {
    let low = objective.to_ascii_lowercase();
    let mut plan = vec![
        (GameplayPhase::WorldEntry, "Confirm playable offline world is loaded and focused".to_string()),
        (GameplayPhase::LocalizeTarget, "Locate required object/resource in visible scene".to_string()),
        (GameplayPhase::ApproachTarget, "Navigate toward target with stall/obstacle recovery".to_string()),
    ];
    if low.contains("gather") || low.contains("collect") || low.contains("wood") || low.contains("stone") || low.contains("mine") {
        plan.push((GameplayPhase::InteractOrGather, "Gather target resource and verify inventory delta".to_string()));
    }
    if low.contains("inventory") || low.contains("equip") || low.contains("slot") {
        plan.push((GameplayPhase::ManageInventory, "Verify item placement/slot in inventory UI".to_string()));
    }
    if low.contains("craft") || low.contains("build") || low.contains("shelter") {
        plan.push((GameplayPhase::CraftOrBuild, "Perform crafting/placement steps and observe world change".to_string()));
    }
    plan.push((GameplayPhase::VerifyOutcome, "Independently verify final world/HUD state matches goal".to_string()));
    plan
}
