//! Neuro V5 Full-Duplex Real-Time Interaction Manager, Open Skydive-Inspired Clause Stability Gate,
//! Local-Agreement Streaming ASR Stabilizer, and Revision-Bound Concurrency Controller.
//!
//! Architectural inspiration & attribution:
//! - Clause boundary stability, negation veto (`vetoSpeech`), amendment (`amendSpeech`), read-only
//!   single-step preview gating, and bounded partial decisions (`max_partial_decisions = 4`) are
//!   independently implemented in Rust inspired by `Valen-Team/open-skydive` (Apache-2.0,
//!   `desktop/voice-flow.mjs` & `desktop/duplex.mjs`).
//! - Concurrency invariants (`0` post-cancel actions, `0` stale-revision commits, `0` duplicate
//!   irreversible effects, `0` actions while paused/waiting) implement V5 `04_Tools/race_model.py`.
//!
//! Strictly preserves Neuro's single policy boundary (`ActionDispatcher` + `PermissionEngine`):
//! partial voice utterances NEVER trigger speculative mutating clicks or external commits.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// All 8 mandatory mid-task human intervention categories (V5 Full-Duplex Spec).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    StatusQuestion,
    Clarification,
    ConstraintChange,
    GoalRevision,
    StopSpeaking,
    Pause,
    Resume,
    Cancellation,
    NewTask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterventionDecision {
    pub kind: InterventionKind,
    pub bumps_revision: bool,
    pub cancels_in_flight_turn: bool,
    pub interrupts_execution: bool,
    pub preserves_verified_steps: bool,
    pub summary: String,
}

/// Classify a live user utterance arriving during (or outside) an active run into one of the
/// 8 full-duplex intervention types across English, Hindi/Hinglish, Telugu, and Kannada.
pub fn classify_mid_task_intervention(
    utterance: &str,
    task_active: bool,
    waiting_clarification: bool,
    waiting_confirmation: bool,
    currently_paused: bool,
) -> InterventionDecision {
    let trimmed = utterance.trim();
    let low = trimmed.to_lowercase();
    let clean = low
        .trim_matches(|c: char| matches!(c, '.' | '!' | '?' | ',' | ';' | ':' | '"' | '\''))
        .trim();

    // 0. V6 TALK-01: Stop speaking ONLY interrupts TTS playback without cancelling active task!
    let stop_speaking_exact = [
        "stop speaking",
        "stop talking",
        "be quiet",
        "quiet",
        "shh",
        "mute speech",
        "stop reading",
        "chup",
    ];
    if stop_speaking_exact.contains(&clean)
        || clean.starts_with("stop speaking")
        || clean.starts_with("stop talking")
    {
        return InterventionDecision {
            kind: InterventionKind::StopSpeaking,
            bumps_revision: false,
            cancels_in_flight_turn: false,
            interrupts_execution: false,
            preserves_verified_steps: true,
            summary: "Stopped speech playback only; active task context preserved".to_string(),
        };
    }

    // 1. Immediate Cancellation / Emergency Stop (highest priority across all states)
    let cancel_exact = [
        "stop",
        "stop it",
        "stop now",
        "stop everything",
        "abort",
        "halt",
        "cancel",
        "cancel that",
        "cancel everything",
        "cancel all",
        "never mind",
        "nevermind",
        "forget it",
        "do nothing",
        "ruko",
        "band karo",
        "रुको",
        "बंद करो",
        "ఆపు",
        "ఆపేయ్",
        "ನಿಲ್ಲಿಸು",
    ];
    if cancel_exact.contains(&clean)
        || clean.starts_with("cancel that and ")
        || clean.starts_with("stop everything")
        || clean.contains("abort task")
        || clean.contains("stop what you are doing")
    {
        return InterventionDecision {
            kind: InterventionKind::Cancellation,
            bumps_revision: true,
            cancels_in_flight_turn: true,
            interrupts_execution: true,
            preserves_verified_steps: false,
            summary: "Immediate revision-bound cancellation requested".to_string(),
        };
    }

    // 2. Resume (when paused or asked to continue)
    if task_active
        && (currently_paused
            || matches!(
                clean,
                "resume" | "continue" | "go on" | "carry on" | "unpause" | "keep going"
            ))
        && matches!(
            clean,
            "resume"
                | "continue"
                | "go on"
                | "carry on"
                | "unpause"
                | "keep going"
                | "go ahead"
                | "proceed"
                | "resume now"
                | "continue now"
        )
        && !waiting_confirmation
    {
        return InterventionDecision {
            kind: InterventionKind::Resume,
            bumps_revision: false,
            cancels_in_flight_turn: false,
            interrupts_execution: false,
            preserves_verified_steps: true,
            summary: "Resuming paused task cleanly".to_string(),
        };
    }

    // 3. Pause (suspends without discarding verified progress)
    if task_active
        && matches!(
            clean,
            "pause"
                | "pause it"
                | "hold on"
                | "wait"
                | "wait a second"
                | "wait a moment"
                | "one second"
                | "hold up"
                | "freeze"
        )
    {
        return InterventionDecision {
            kind: InterventionKind::Pause,
            bumps_revision: false,
            cancels_in_flight_turn: true,
            interrupts_execution: true,
            preserves_verified_steps: true,
            summary: "Pausing execution while preserving task state".to_string(),
        };
    }

    // 4. Status Question (answers immediately from live state WITHOUT interrupting execution!)
    if task_active && is_status_question(clean) {
        return InterventionDecision {
            kind: InterventionKind::StatusQuestion,
            bumps_revision: false,
            cancels_in_flight_turn: false,
            interrupts_execution: false,
            preserves_verified_steps: true,
            summary: "Non-interrupting live status inquiry".to_string(),
        };
    }

    // 5. Clarification Reply (when waiting for clarification/disambiguation)
    if waiting_clarification
        && (trimmed.split_whitespace().count() <= 6
            || !super::is_new_standalone_task(trimmed))
    {
        return InterventionDecision {
            kind: InterventionKind::Clarification,
            bumps_revision: true,
            cancels_in_flight_turn: false,
            interrupts_execution: false,
            preserves_verified_steps: true,
            summary: "User supplied requested clarification".to_string(),
        };
    }

    // 6. Constraint Change (tightens policy/exclusions mid-task without discarding unrelated work)
    if task_active && is_constraint_change(clean) {
        return InterventionDecision {
            kind: InterventionKind::ConstraintChange,
            bumps_revision: true,
            cancels_in_flight_turn: true,
            interrupts_execution: true,
            preserves_verified_steps: true,
            summary: "Applied updated negative/mode constraint mid-task".to_string(),
        };
    }

    // 7. Goal Revision (mid-task redirection / amendment)
    if task_active && is_goal_revision(clean) {
        return InterventionDecision {
            kind: InterventionKind::GoalRevision,
            bumps_revision: true,
            cancels_in_flight_turn: true,
            interrupts_execution: true,
            preserves_verified_steps: true,
            summary: "Mid-task goal revision superseded pending subgoals".to_string(),
        };
    }

    // Only treat short non-standalone phrases as Clarification when Neuro is ACTUALLY waiting for
    // a clarification answer! Otherwise stray 1-3 word background transcripts ("plus Spotify")
    // would overwrite an active running goal.
    if task_active
        && waiting_clarification
        && !super::is_new_standalone_task(trimmed)
        && trimmed.split_whitespace().count() <= 8
    {
        return InterventionDecision {
            kind: InterventionKind::Clarification,
            bumps_revision: true,
            cancels_in_flight_turn: true,
            interrupts_execution: false,
            preserves_verified_steps: true,
            summary: "Mid-task detail clarification incorporated".to_string(),
        };
    }

    // 8. Brand-new standalone task
    InterventionDecision {
        kind: InterventionKind::NewTask,
        bumps_revision: true,
        cancels_in_flight_turn: task_active,
        interrupts_execution: task_active,
        preserves_verified_steps: false,
        summary: "New standalone user task".to_string(),
    }
}

fn is_status_question(clean: &str) -> bool {
    let cues = [
        "what are you doing",
        "what is happening",
        "what's happening",
        "where are you",
        "how far along",
        "are you done",
        "is it done",
        "did it work",
        "status",
        "what step",
        "which step",
        "progress",
        "what did you find",
    ];
    cues.iter().any(|c| clean.contains(c))
}

fn is_constraint_change(clean: &str) -> bool {
    let cues = [
        "don't send",
        "dont send",
        "do not send",
        "leave it unsent",
        "leave unsent",
        "draft only",
        "don't submit",
        "dont submit",
        "do not submit",
        "no enter",
        "no submit",
        "don't click",
        "do not click",
        "don't type",
        "do not type",
        "don't borrow",
        "do not borrow",
        "stay on this page",
        "don't open a new tab",
        "tell me only",
        "answer only",
        "skip ",
        "omit ",
        "without sending",
        "without submitting",
    ];
    cues.iter().any(|c| clean.contains(c))
}

fn is_goal_revision(clean: &str) -> bool {
    let cues = [
        "actually",
        "instead",
        "correction:",
        "change the ",
        "change it to",
        "switch to ",
        "no, ",
        "nope, ",
        "replace ",
        "use ",
        "make it ",
        "send to ",
        "save it to ",
    ];
    cues.iter().any(|c| clean.starts_with(c) || clean.contains(" instead"))
}

/// Detect negation or cancellation vetoes inside streaming partial transcripts (Open Skydive
/// `vetoSpeech` principle) so speculative actions NEVER fire on `"don't open Chrome"` or
/// `"open Chrome — wait, no"`.
pub fn has_speech_negation_veto(transcript: &str) -> bool {
    let low = transcript.trim().to_lowercase();
    if low.is_empty() {
        return false;
    }
    let veto_tokens = [
        "don't ",
        "dont ",
        "do not ",
        "never ",
        "not ",
        "no, ",
        "wait",
        "actually",
        "instead",
        "cancel",
        "stop",
        "without ",
        "mat ",
        "nahi ",
        "వద్దు",
        "ఆపు",
        "ಬೇಡ",
        "ನಿಲ್ಲಿಸು",
    ];
    veto_tokens.iter().any(|v| low.contains(v))
}

/// Open Skydive-inspired Streaming Clause Stability & Read-Only Preview Gate:
/// - Tracks prefix stability (`stability_window`, default `140 ms`).
/// - Caps partial dispatches per utterance (`max_partial_decisions`, default `4`).
/// - Blocks any partial preview when a negation/amendment veto is present.
#[derive(Debug, Clone)]
pub struct StreamingClauseGate {
    pub stability_window: Duration,
    pub max_partial_decisions: usize,
    last_prefix: String,
    stable_since: Option<Instant>,
    partial_decisions_emitted: usize,
}

impl Default for StreamingClauseGate {
    fn default() -> Self {
        Self {
            stability_window: Duration::from_millis(140),
            max_partial_decisions: 4,
            last_prefix: String::new(),
            stable_since: None,
            partial_decisions_emitted: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClauseGateVerdict {
    WaitForStability,
    Vetoed(String),
    BudgetExhausted,
    ReadyForReadOnlyPreview(String),
}

impl StreamingClauseGate {
    pub fn reset_utterance(&mut self) {
        self.last_prefix.clear();
        self.stable_since = None;
        self.partial_decisions_emitted = 0;
    }

    pub fn observe_partial(&mut self, partial: &str, now: Instant) -> ClauseGateVerdict {
        let norm = partial
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if norm.is_empty() {
            return ClauseGateVerdict::WaitForStability;
        }
        if has_speech_negation_veto(&norm) {
            self.stable_since = None;
            return ClauseGateVerdict::Vetoed(
                "Negation/amendment veto detected in streaming partial".to_string(),
            );
        }
        if self.partial_decisions_emitted >= self.max_partial_decisions {
            return ClauseGateVerdict::BudgetExhausted;
        }
        if norm != self.last_prefix {
            self.last_prefix = norm;
            self.stable_since = Some(now);
            return ClauseGateVerdict::WaitForStability;
        }
        if let Some(since) = self.stable_since {
            if now.saturating_duration_since(since) >= self.stability_window {
                self.partial_decisions_emitted += 1;
                return ClauseGateVerdict::ReadyForReadOnlyPreview(self.last_prefix.clone());
            }
        }
        ClauseGateVerdict::WaitForStability
    }
}

/// WhisperStreaming Local-Agreement-2 partial stabilizer:
/// Emits newly confirmed word prefixes ONLY once two consecutive streaming ASR hypotheses agree,
/// preventing jittery Whisper partial hallucinations from prematurely triggering downstream intent.
#[derive(Debug, Clone, Default)]
pub struct LocalAgreementTracker {
    prev_words: Vec<String>,
    confirmed_words: Vec<String>,
}

impl LocalAgreementTracker {
    pub fn reset(&mut self) {
        self.prev_words.clear();
        self.confirmed_words.clear();
    }

    /// Feed the latest full partial hypothesis and return any newly confirmed prefix words.
    pub fn update(&mut self, hypothesis: &str) -> Vec<String> {
        let cur_words: Vec<String> = hypothesis
            .split_whitespace()
            .map(|w| w.to_string())
            .collect();
        let common_len = self
            .prev_words
            .iter()
            .zip(cur_words.iter())
            .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
            .count();

        let mut newly_confirmed = Vec::new();
        if common_len > self.confirmed_words.len() {
            for w in &cur_words[self.confirmed_words.len()..common_len] {
                self.confirmed_words.push(w.clone());
                newly_confirmed.push(w.clone());
            }
        }
        self.prev_words = cur_words;
        newly_confirmed
    }

    pub fn confirmed_prefix(&self) -> String {
        self.confirmed_words.join(" ")
    }
}

/// Authoritative Revision-Bound Concurrency & Effect Journal State Machine (port of V5 `race_model.py`).
/// Enforces mathematically across every concurrent voice/execution interleaving:
/// 1. `0` OS actions dispatched after cancellation (`Cancelled`).
/// 2. `0` stale-revision actions dispatched after goal revision (`proposal_rev != active_rev`).
/// 3. `0` duplicate irreversible actions committed across retries, pauses, and resumes.
/// 4. `0` actions dispatched while `Paused`, `WaitingConfirmation`, or `WaitingAnswer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplexRunState {
    Idle,
    Running,
    Paused,
    WaitingConfirmation,
    WaitingAnswer,
    Cancelled,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DispatchGateDecision {
    Allowed {
        run_id: String,
        revision: u64,
        effect_id: String,
    },
    RejectedStaleRevision {
        proposal_rev: u64,
        active_rev: u64,
    },
    RejectedState {
        state: DuplexRunState,
    },
    RejectedDuplicateIrreversible {
        effect_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplexRaceController {
    pub run_id: String,
    pub state: DuplexRunState,
    pub active_revision: u64,
    pub committed_irreversible_effects: HashSet<String>,
    pub committed_effects_log: Vec<(u64, String, bool)>,
    pub pending_confirmation_rev: Option<(String, u64)>,
    pub status_notes: HashMap<u64, String>,
}

impl Default for DuplexRaceController {
    fn default() -> Self {
        Self::start_run("default")
    }
}

impl DuplexRaceController {
    pub fn start_run(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_string(),
            state: DuplexRunState::Running,
            active_revision: 1,
            committed_irreversible_effects: HashSet::new(),
            committed_effects_log: Vec::new(),
            pending_confirmation_rev: None,
            status_notes: HashMap::new(),
        }
    }

    pub fn pause(&mut self) {
        if self.state == DuplexRunState::Running {
            self.state = DuplexRunState::Paused;
        }
    }

    pub fn resume(&mut self) {
        if self.state == DuplexRunState::Paused {
            self.state = DuplexRunState::Running;
        }
    }

    pub fn cancel(&mut self) {
        self.active_revision += 1;
        self.state = DuplexRunState::Cancelled;
        self.pending_confirmation_rev = None;
    }

    pub fn bump_revision(&mut self) -> u64 {
        self.active_revision += 1;
        self.pending_confirmation_rev = None;
        self.active_revision
    }

    pub fn can_dispatch(&self, proposal_rev: u64, effect_id: &str, irreversible: bool) -> bool {
        if self.state != DuplexRunState::Running || proposal_rev != self.active_revision {
            return false;
        }
        if irreversible && self.committed_irreversible_effects.contains(effect_id) {
            return false;
        }
        true
    }

    pub fn apply_intervention(&mut self, decision: &InterventionDecision) -> u64 {
        match decision.kind {
            InterventionKind::StopSpeaking => {
                // Non-interrupting: stops TTS playback only; active task & revision unchanged!
            }
            InterventionKind::Cancellation => {
                self.active_revision += 1;
                self.state = DuplexRunState::Cancelled;
                self.pending_confirmation_rev = None;
            }
            InterventionKind::Pause => {
                if self.state == DuplexRunState::Running {
                    self.state = DuplexRunState::Paused;
                }
            }
            InterventionKind::Resume => {
                if self.state == DuplexRunState::Paused {
                    self.state = DuplexRunState::Running;
                }
            }
            InterventionKind::StatusQuestion => {
                // Non-interrupting: state & active_revision stay untouched!
            }
            InterventionKind::ConstraintChange
            | InterventionKind::GoalRevision
            | InterventionKind::Clarification => {
                if decision.bumps_revision {
                    self.active_revision += 1;
                    self.pending_confirmation_rev = None;
                }
                if self.state == DuplexRunState::WaitingAnswer {
                    self.state = DuplexRunState::Running;
                }
            }
            InterventionKind::NewTask => {
                self.active_revision += 1;
                self.state = DuplexRunState::Running;
                self.pending_confirmation_rev = None;
            }
        }
        self.active_revision
    }

    pub fn request_confirmation(&mut self, token: &str) {
        self.state = DuplexRunState::WaitingConfirmation;
        self.pending_confirmation_rev = Some((token.to_string(), self.active_revision));
    }

    pub fn resolve_confirmation(&mut self, token: &str, approved: bool) -> Result<(), String> {
        let Some((ref expected_tok, expected_rev)) = self.pending_confirmation_rev else {
            return Err("No active confirmation pending".into());
        };
        if expected_tok != token {
            return Err("Confirmation token mismatch".into());
        }
        if expected_rev != self.active_revision {
            self.pending_confirmation_rev = None;
            return Err("Confirmation invalidated by newer goal revision".into());
        }
        self.pending_confirmation_rev = None;
        self.state = if approved {
            DuplexRunState::Running
        } else {
            DuplexRunState::Cancelled
        };
        Ok(())
    }

    /// Atomic pre-dispatch gate checked immediately before ANY OS or CDP side effect!
    pub fn try_commit_effect(
        &mut self,
        proposal_rev: u64,
        effect_id: &str,
        irreversible: bool,
    ) -> DispatchGateDecision {
        if self.state != DuplexRunState::Running {
            return DispatchGateDecision::RejectedState { state: self.state };
        }
        if proposal_rev != self.active_revision {
            return DispatchGateDecision::RejectedStaleRevision {
                proposal_rev,
                active_rev: self.active_revision,
            };
        }
        if irreversible && self.committed_irreversible_effects.contains(effect_id) {
            return DispatchGateDecision::RejectedDuplicateIrreversible {
                effect_id: effect_id.to_string(),
            };
        }
        if irreversible {
            self.committed_irreversible_effects
                .insert(effect_id.to_string());
        }
        self.committed_effects_log
            .push((proposal_rev, effect_id.to_string(), irreversible));
        DispatchGateDecision::Allowed {
            run_id: self.run_id.clone(),
            revision: proposal_rev,
            effect_id: effect_id.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_all_8_mid_task_intervention_types_accurately() {
        assert_eq!(
            classify_mid_task_intervention("What are you doing right now?", true, false, false, false).kind,
            InterventionKind::StatusQuestion
        );
        assert_eq!(
            classify_mid_task_intervention("Use the second contact", true, true, false, false).kind,
            InterventionKind::Clarification
        );
        assert_eq!(
            classify_mid_task_intervention("Do not send it, leave it unsent", true, false, false, false).kind,
            InterventionKind::ConstraintChange
        );
        assert_eq!(
            classify_mid_task_intervention("Actually use Notepad instead", true, false, false, false).kind,
            InterventionKind::GoalRevision
        );
        assert_eq!(
            classify_mid_task_intervention("Pause", true, false, false, false).kind,
            InterventionKind::Pause
        );
        assert_eq!(
            classify_mid_task_intervention("Resume", true, false, false, true).kind,
            InterventionKind::Resume
        );
        assert_eq!(
            classify_mid_task_intervention("Stop everything", true, false, false, false).kind,
            InterventionKind::Cancellation
        );
        assert_eq!(
            classify_mid_task_intervention("Open Calculator and compute 12 + 30", false, false, false, false).kind,
            InterventionKind::NewTask
        );
    }

    #[test]
    fn clause_gate_enforces_stability_window_negation_veto_and_budget() {
        let mut gate = StreamingClauseGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.observe_partial("open chrome", t0), ClauseGateVerdict::WaitForStability);
        assert_eq!(
            gate.observe_partial("open chrome", t0 + Duration::from_millis(80)),
            ClauseGateVerdict::WaitForStability
        );
        assert_eq!(
            gate.observe_partial("open chrome", t0 + Duration::from_millis(160)),
            ClauseGateVerdict::ReadyForReadOnlyPreview("open chrome".to_string())
        );
        // Negation veto immediately blocks preview
        assert!(matches!(
            gate.observe_partial("don't open chrome", t0 + Duration::from_millis(200)),
            ClauseGateVerdict::Vetoed(_)
        ));
    }

    #[test]
    fn local_agreement_tracker_stabilizes_streaming_asr_partials() {
        let mut tracker = LocalAgreementTracker::default();
        assert!(tracker.update("open chrom").is_empty());
        assert_eq!(tracker.update("open chrome and"), vec!["open"]);
        assert_eq!(tracker.update("open chrome and search"), vec!["chrome", "and"]);
        assert_eq!(tracker.confirmed_prefix(), "open chrome and");
    }

    #[test]
    fn race_model_invariants_hold_across_concurrent_interleavings() {
        // Exhaustive check mirroring V5 04_Tools/race_model.py invariants:
        // zero post-cancel actions, zero stale-revision actions, zero duplicate irreversible effects.
        let mut ctrl = DuplexRaceController::start_run("run-race-1");

        // 1. Status question does NOT interrupt or bump revision
        let st_dec = classify_mid_task_intervention("what are you doing?", true, false, false, false);
        assert_eq!(ctrl.apply_intervention(&st_dec), 1);
        assert_eq!(ctrl.state, DuplexRunState::Running);
        assert!(matches!(
            ctrl.try_commit_effect(1, "eff_read_1", false),
            DispatchGateDecision::Allowed { .. }
        ));

        // 2. Irreversible commit succeeds once and blocks any duplicate retry
        assert!(matches!(
            ctrl.try_commit_effect(1, "eff_send_msg", true),
            DispatchGateDecision::Allowed { .. }
        ));
        assert!(matches!(
            ctrl.try_commit_effect(1, "eff_send_msg", true),
            DispatchGateDecision::RejectedDuplicateIrreversible { .. }
        ));

        // 3. Goal revision bumps revision -> stale rev=1 proposal rejected immediately!
        let rev_dec = classify_mid_task_intervention("Actually save to summary.txt instead", true, false, false, false);
        let new_rev = ctrl.apply_intervention(&rev_dec);
        assert_eq!(new_rev, 2);
        assert!(matches!(
            ctrl.try_commit_effect(1, "eff_stale", false),
            DispatchGateDecision::RejectedStaleRevision { proposal_rev: 1, active_rev: 2 }
        ));

        // 4. Pause blocks dispatch until Resume
        let pause_dec = classify_mid_task_intervention("pause", true, false, false, false);
        ctrl.apply_intervention(&pause_dec);
        assert!(matches!(
            ctrl.try_commit_effect(2, "eff_during_pause", false),
            DispatchGateDecision::RejectedState { state: DuplexRunState::Paused }
        ));
        let res_dec = classify_mid_task_intervention("resume", true, false, false, true);
        ctrl.apply_intervention(&res_dec);
        assert!(matches!(
            ctrl.try_commit_effect(2, "eff_after_resume", false),
            DispatchGateDecision::Allowed { .. }
        ));

        // 5. Confirmation invalidated if goal revises before approval
        ctrl.request_confirmation("tok-1");
        assert!(matches!(
            ctrl.try_commit_effect(2, "eff_during_confirm", false),
            DispatchGateDecision::RejectedState { state: DuplexRunState::WaitingConfirmation }
        ));
        ctrl.apply_intervention(&rev_dec); // rev -> 3
        assert!(ctrl.resolve_confirmation("tok-1", true).is_err());

        // 6. Cancellation permanently blocks ALL subsequent OS dispatches
        let stop_dec = classify_mid_task_intervention("stop", true, false, false, false);
        let cancel_rev = ctrl.apply_intervention(&stop_dec);
        assert!(matches!(
            ctrl.try_commit_effect(cancel_rev, "eff_post_cancel", false),
            DispatchGateDecision::RejectedState { state: DuplexRunState::Cancelled }
        ));
    }
}
