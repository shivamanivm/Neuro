//! Neuro V4 Deterministic Evidence-Driven Recovery Controller (Section 16).
//!
//! Enforces reproducible, bounded recovery policies for every failure class:
//! - `StaleObservation`     -> InvalidateAction -> RefreshWorldState -> RegroundTarget -> Verify
//! - `WrongApplication`     -> BlockAction -> RestoreCorrectTarget -> VerifyOwnership
//! - `ModelInvalidOutput`   -> RejectProposal -> ValidateSchema -> ReplanOrEscalate
//! - `NoProgress`           -> StopFailingStrategy -> SelectAlternativeStrategy -> ResumeFromCheckpoint
//! - `ProviderUnavailable`  -> ActivateCircuitBreaker -> SwitchAuthorizedFallback -> VerifyCapability
//!
//! Guarantees:
//! - Bounded retry budgets (terminates safely when exhausted; zero infinite runtime loops).
//! - Detects repeated identical state fingerprints AND period-2 oscillation (`A -> B -> A -> B`).
//! - Never activates an unauthorized cloud fallback when `cloud_opt_in == false`.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use super::world_model::now_epoch_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecoveryFailureKind {
    StaleObservation,
    WrongApplication,
    ModelInvalidOutput,
    NoProgress,
    ProviderUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStep {
    InvalidateAction,
    RefreshWorldState,
    RegroundTarget,
    Verify,
    BlockAction,
    RestoreCorrectTarget,
    VerifyOwnership,
    RejectProposal,
    ValidateSchema,
    ReplanOrEscalate,
    StopFailingStrategy,
    SelectAlternativeStrategy,
    ResumeFromCheckpoint,
    ActivateCircuitBreaker,
    SwitchAuthorizedFallback,
    VerifyCapability,
    ReportBlockerAndStop,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryPlan {
    pub failure_kind: RecoveryFailureKind,
    pub steps: Vec<RecoveryStep>,
    pub attempt: u32,
    pub max_attempts: u32,
    pub should_terminate_safely: bool,
    pub oscillation_detected: bool,
    pub circuit_breaker_provider: Option<String>,
    pub strategy_hint: String,
}

#[derive(Debug, Clone)]
pub struct DeterministicRecoveryController {
    max_attempts_per_kind: u32,
    circuit_cooldown_ms: u64,
    attempts: HashMap<RecoveryFailureKind, u32>,
    recent_fingerprints: VecDeque<u64>,
    circuit_open_until_ms: HashMap<String, u64>,
    strategy_index: usize,
}

impl Default for DeterministicRecoveryController {
    fn default() -> Self {
        Self::new(3, 90_000)
    }
}

impl DeterministicRecoveryController {
    pub fn new(max_attempts_per_kind: u32, circuit_cooldown_ms: u64) -> Self {
        Self {
            max_attempts_per_kind: max_attempts_per_kind.max(1),
            circuit_cooldown_ms,
            attempts: HashMap::new(),
            recent_fingerprints: VecDeque::with_capacity(12),
            circuit_open_until_ms: HashMap::new(),
            strategy_index: 0,
        }
    }

    pub fn is_provider_circuit_open(&self, provider: &str, now_ms: u64) -> bool {
        self.circuit_open_until_ms
            .get(&provider.to_lowercase())
            .is_some_and(|until| now_ms < *until)
    }

    /// Reset per-kind failure counters when verified forward progress is observed.
    pub fn record_verified_progress(&mut self, new_fingerprint: u64) {
        self.attempts.clear();
        self.push_fingerprint(new_fingerprint);
    }

    fn push_fingerprint(&mut self, fp: u64) {
        if self.recent_fingerprints.len() >= 12 {
            self.recent_fingerprints.pop_front();
        }
        self.recent_fingerprints.push_back(fp);
    }

    fn detect_oscillation(&self) -> bool {
        let n = self.recent_fingerprints.len();
        if n >= 4 {
            let a = self.recent_fingerprints[n - 4];
            let b = self.recent_fingerprints[n - 3];
            let c = self.recent_fingerprints[n - 2];
            let d = self.recent_fingerprints[n - 1];
            if a == c && b == d && a != b {
                return true;
            }
        }
        if n >= 3 {
            let x = self.recent_fingerprints[n - 3];
            let y = self.recent_fingerprints[n - 2];
            let z = self.recent_fingerprints[n - 1];
            if x == y && y == z {
                return true;
            }
        }
        false
    }

    /// Produce a deterministic recovery plan for the classified failure.
    pub fn decide(
        &mut self,
        kind: RecoveryFailureKind,
        state_fingerprint: u64,
        provider_name: Option<&str>,
        cloud_opt_in: bool,
        local_fallback_available: bool,
    ) -> RecoveryPlan {
        self.push_fingerprint(state_fingerprint);
        let oscillation = self.detect_oscillation();
        let entry = self.attempts.entry(kind).or_insert(0);
        *entry += 1;
        let attempt = *entry;
        let exhausted = attempt > self.max_attempts_per_kind;

        let now = now_epoch_ms();
        let mut cb_provider: Option<String> = None;

        if kind == RecoveryFailureKind::ProviderUnavailable {
            if let Some(p) = provider_name {
                let key = p.to_lowercase();
                self.circuit_open_until_ms
                    .insert(key.clone(), now.saturating_add(self.circuit_cooldown_ms));
                cb_provider = Some(key);
            }
        }

        if exhausted {
            return RecoveryPlan {
                failure_kind: kind,
                steps: vec![RecoveryStep::ReportBlockerAndStop],
                attempt,
                max_attempts: self.max_attempts_per_kind,
                should_terminate_safely: true,
                oscillation_detected: oscillation,
                circuit_breaker_provider: cb_provider,
                strategy_hint: format!(
                    "Bounded recovery budget ({}) exhausted for {:?}; terminating safely with evidence.",
                    self.max_attempts_per_kind, kind
                ),
            };
        }

        let alt_strategies = [
            "Switch from pointer click to semantic UIA/DOM control invocation or keyboard navigation",
            "Use verified shortcut/Tab focus traversal or filter search box",
            "Refresh full accessibility tree + local visual grounding from checkpoint",
        ];

        match kind {
            RecoveryFailureKind::StaleObservation => RecoveryPlan {
                failure_kind: kind,
                steps: vec![
                    RecoveryStep::InvalidateAction,
                    RecoveryStep::RefreshWorldState,
                    RecoveryStep::RegroundTarget,
                    RecoveryStep::Verify,
                ],
                attempt,
                max_attempts: self.max_attempts_per_kind,
                should_terminate_safely: false,
                oscillation_detected: oscillation,
                circuit_breaker_provider: None,
                strategy_hint: "Invalidated stale action; refresh LiveWorldModel snapshot and reground target before retrying.".into(),
            },
            RecoveryFailureKind::WrongApplication => RecoveryPlan {
                failure_kind: kind,
                steps: vec![
                    RecoveryStep::BlockAction,
                    RecoveryStep::RestoreCorrectTarget,
                    RecoveryStep::VerifyOwnership,
                ],
                attempt,
                max_attempts: self.max_attempts_per_kind,
                should_terminate_safely: false,
                oscillation_detected: oscillation,
                circuit_breaker_provider: None,
                strategy_hint: "Blocked cross-application drift; restore locked target window and verify HWND/process ownership.".into(),
            },
            RecoveryFailureKind::ModelInvalidOutput => RecoveryPlan {
                failure_kind: kind,
                steps: vec![
                    RecoveryStep::RejectProposal,
                    RecoveryStep::ValidateSchema,
                    RecoveryStep::ReplanOrEscalate,
                ],
                attempt,
                max_attempts: self.max_attempts_per_kind,
                should_terminate_safely: false,
                oscillation_detected: oscillation,
                circuit_breaker_provider: None,
                strategy_hint: if cloud_opt_in && attempt >= 2 {
                    "Rejected malformed proposal; escalate strictly via authorized cloud model.".into()
                } else {
                    "Rejected malformed proposal; enforce grounded schema and replan locally (zero silent cloud fallback).".into()
                },
            },
            RecoveryFailureKind::NoProgress => {
                let strat = alt_strategies[self.strategy_index % alt_strategies.len()];
                self.strategy_index += 1;
                RecoveryPlan {
                    failure_kind: kind,
                    steps: vec![
                        RecoveryStep::StopFailingStrategy,
                        RecoveryStep::SelectAlternativeStrategy,
                        RecoveryStep::ResumeFromCheckpoint,
                    ],
                    attempt,
                    max_attempts: self.max_attempts_per_kind,
                    should_terminate_safely: false,
                    oscillation_detected: oscillation,
                    circuit_breaker_provider: None,
                    strategy_hint: format!(
                        "{}{}",
                        if oscillation { "[Oscillation detected] " } else { "" },
                        strat
                    ),
                }
            }
            RecoveryFailureKind::ProviderUnavailable => {
                if local_fallback_available {
                    RecoveryPlan {
                        failure_kind: kind,
                        steps: vec![
                            RecoveryStep::ActivateCircuitBreaker,
                            RecoveryStep::SwitchAuthorizedFallback,
                            RecoveryStep::VerifyCapability,
                        ],
                        attempt,
                        max_attempts: self.max_attempts_per_kind,
                        should_terminate_safely: false,
                        oscillation_detected: oscillation,
                        circuit_breaker_provider: cb_provider,
                        strategy_hint: "Circuit breaker opened for unavailable provider; switched to authorized local fallback and verified capability.".into(),
                    }
                } else {
                    RecoveryPlan {
                        failure_kind: kind,
                        steps: vec![
                            RecoveryStep::ActivateCircuitBreaker,
                            RecoveryStep::ReportBlockerAndStop,
                        ],
                        attempt,
                        max_attempts: self.max_attempts_per_kind,
                        should_terminate_safely: true,
                        oscillation_detected: oscillation,
                        circuit_breaker_provider: cb_provider,
                        strategy_hint: "Provider unavailable and no authorized fallback capability is ready; reporting blocker cleanly.".into(),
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
    fn enforces_section16_policies_and_bounded_retries() {
        let mut rc = DeterministicRecoveryController::new(2, 60_000);
        let p1 = rc.decide(RecoveryFailureKind::StaleObservation, 100, None, false, true);
        assert_eq!(
            p1.steps,
            vec![
                RecoveryStep::InvalidateAction,
                RecoveryStep::RefreshWorldState,
                RecoveryStep::RegroundTarget,
                RecoveryStep::Verify
            ]
        );
        assert!(!p1.should_terminate_safely);

        let p2 = rc.decide(RecoveryFailureKind::StaleObservation, 101, None, false, true);
        assert!(!p2.should_terminate_safely);
        let p3 = rc.decide(RecoveryFailureKind::StaleObservation, 102, None, false, true);
        assert!(p3.should_terminate_safely);
        assert_eq!(p3.steps, vec![RecoveryStep::ReportBlockerAndStop]);
    }

    #[test]
    fn detects_period2_oscillation_and_provider_circuit_breaker() {
        let mut rc = DeterministicRecoveryController::new(4, 60_000);
        rc.decide(RecoveryFailureKind::NoProgress, 10, None, false, true);
        rc.decide(RecoveryFailureKind::NoProgress, 20, None, false, true);
        rc.decide(RecoveryFailureKind::NoProgress, 10, None, false, true);
        let p4 = rc.decide(RecoveryFailureKind::NoProgress, 20, None, false, true);
        assert!(p4.oscillation_detected);

        let prov = rc.decide(
            RecoveryFailureKind::ProviderUnavailable,
            30,
            Some("nvidia_vision"),
            true,
            true,
        );
        assert_eq!(prov.circuit_breaker_provider.as_deref(), Some("nvidia_vision"));
        assert!(rc.is_provider_circuit_open("nvidia_vision", now_epoch_ms()));
    }
}
