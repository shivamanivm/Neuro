//! Neuro V4 Architectural Anti-Hallucination & Grounded Action Boundary (Section 9).
//!
//! Enforces strict epistemic separation (`Observed` | `Inferred` | `Unknown` | `Verified`)
//! and validates every proposed action against the live `WorldSnapshot` BEFORE side effects:
//! - Rejects stale `observation_id`, expired `expires_at_ms`, or drifted `task_revision`.
//! - Rejects wrong-application or substituted-application proposals.
//! - Rejects nonexistent or non-editable target UI elements.
//! - Rejects proposals targeting background controls while an unexpected modal is active.
//! - Rejects sensitive password fields and untrusted webpage prompt-injection payloads.
//! - Rejects low-confidence consequential actions (`< 0.65`) and malformed action schemas.

use serde::{Deserialize, Serialize};

use super::security::detect_prompt_injection;
use super::world_model::WorldSnapshot;

pub const MIN_CONSEQUENTIAL_CONFIDENCE: f32 = 0.65;
pub const DEFAULT_MAX_OBSERVATION_AGE_MS: u64 = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicStatus {
    Observed,
    Inferred,
    Unknown,
    Verified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpistemicFact {
    pub key: String,
    pub value: Option<String>,
    pub status: EpistemicStatus,
    pub observation_id: Option<u64>,
    pub source: String,
}

impl EpistemicFact {
    pub fn observed(key: impl Into<String>, value: impl Into<String>, obs_id: u64, source: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: Some(value.into()),
            status: EpistemicStatus::Observed,
            observation_id: Some(obs_id),
            source: source.into(),
        }
    }

    pub fn unknown(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: None,
            status: EpistemicStatus::Unknown,
            observation_id: None,
            source: "unobserved".into(),
        }
    }

    pub fn is_grounded(&self) -> bool {
        matches!(self.status, EpistemicStatus::Observed | EpistemicStatus::Verified)
            && self.observation_id.is_some()
            && self.value.as_ref().is_some_and(|v| !v.trim().is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionPrecondition {
    TargetAppMatches { app_name: String },
    ElementExists { element_ref: String },
    ElementEditable { element_ref: String },
    NoBlockingModal,
    NotPasswordField,
    NonEmptyObservation,
}

/// Complete 11-field grounded proposal required by Section 9 before any side effect.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroundedActionProposal {
    pub task_id: String,
    pub task_revision: u64,
    pub observation_id: u64,
    pub observation_timestamp_ms: u64,
    pub target_app: String,
    pub target_element_identity: Option<String>,
    pub action_type: String,
    pub preconditions: Vec<ActionPrecondition>,
    pub confidence: f32,
    pub expected_result: String,
    pub expires_at_ms: u64,
    #[serde(default)]
    pub is_consequential: bool,
    #[serde(default)]
    pub proposal_text: String,
    #[serde(default)]
    pub supporting_facts: Vec<EpistemicFact>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum GroundingRejection {
    InvalidActionSchema {
        reason: String,
    },
    TaskRevisionMismatch {
        proposal_task_id: String,
        active_task_id: String,
        proposal_rev: u64,
        active_rev: u64,
    },
    StaleObservation {
        proposal_obs_id: u64,
        live_obs_id: u64,
        age_ms: u64,
    },
    ExpiredProposal {
        expires_at_ms: u64,
        now_ms: u64,
    },
    WrongApplication {
        expected_app: String,
        actual_process: String,
        actual_title: String,
    },
    NonexistentElement {
        requested_element: String,
    },
    ElementNotEditable {
        element_ref: String,
    },
    BlockingModalActive {
        foreground_title: String,
    },
    SensitivePasswordFieldBlocked,
    PromptInjectionDetected {
        snippet: String,
    },
    LowConfidenceConsequential {
        confidence: f32,
        min_required: f32,
    },
    UnknownFactUsedAsObserved {
        fact_key: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroundingReceipt {
    pub task_id: String,
    pub task_revision: u64,
    pub observation_id: u64,
    pub matched_element_id: Option<String>,
    pub verified_app: String,
    pub validated_at_ms: u64,
}

const KNOWN_ACTION_TYPES: &[&str] = &[
    "click_control",
    "click_point",
    "double_click",
    "right_click",
    "insert_at_caret",
    "clear_and_type",
    "replace_range",
    "commit_submit",
    "press_key",
    "shortcut",
    "scroll",
    "drag",
    "launch_app",
    "focus_window",
    "navigate_url",
    "observe_screen",
    "ask_user",
    "dismiss_modal",
];

fn app_name_matches_snapshot(expected: &str, snap: &WorldSnapshot) -> bool {
    let exp = expected.trim().to_lowercase();
    if exp.is_empty() {
        return true;
    }
    let proc_low = snap.foreground_process.to_lowercase();
    let title_low = snap.foreground_title.to_lowercase();
    let proc_stem = proc_low.trim_end_matches(".exe");
    if proc_low.contains(&exp) || title_low.contains(&exp) || exp.contains(proc_stem) && !proc_stem.is_empty() {
        return true;
    }
    // Common alias mapping strictly between OS process name and canonical display name
    let aliases: &[(&str, &[&str])] = &[
        ("chrome", &["chrome", "google chrome"]),
        ("edge", &["msedge", "microsoft edge"]),
        ("notepad", &["notepad"]),
        ("paint", &["mspaint", "paint"]),
        ("calculator", &["calculatorapp", "calc", "calculator"]),
        ("spotify", &["spotify"]),
        ("settings", &["systemsettings", "settings"]),
        ("explorer", &["explorer", "file explorer"]),
    ];
    for (canon, syns) in aliases {
        if syns.iter().any(|s| exp.contains(s) || s.contains(&exp)) || exp == *canon {
            if syns.iter().any(|s| proc_low.contains(s) || title_low.contains(s)) {
                return true;
            }
        }
    }
    false
}

fn find_matching_element<'a>(
    snap: &'a WorldSnapshot,
    requested: &str,
) -> Option<&'a super::world_model::WorldElement> {
    let req_trim = requested.trim();
    let req_low = req_trim.to_lowercase();
    snap.elements.iter().find(|e| {
        e.id.eq_ignore_ascii_case(req_trim)
            || e.runtime_id
                .as_deref()
                .is_some_and(|rid| rid.eq_ignore_ascii_case(req_trim))
            || (!e.name.is_empty() && e.name.to_lowercase() == req_low)
            || (!e.name.is_empty() && req_low.len() >= 4 && e.name.to_lowercase().contains(&req_low))
    })
}

/// Validate a `GroundedActionProposal` strictly against the live `WorldSnapshot` and active task state.
#[allow(clippy::too_many_arguments)]
pub fn validate_grounded_proposal(
    proposal: &GroundedActionProposal,
    live_snap: &WorldSnapshot,
    active_task_id: &str,
    active_revision: u64,
    now_ms: u64,
    max_observation_age_ms: u64,
    explicit_locked_app: Option<&str>,
    untrusted_page_text: Option<&str>,
) -> Result<GroundingReceipt, GroundingRejection> {
    // 1. Schema validation
    let act_low = proposal.action_type.trim().to_lowercase();
    if act_low.is_empty() || !KNOWN_ACTION_TYPES.contains(&act_low.as_str()) {
        return Err(GroundingRejection::InvalidActionSchema {
            reason: format!("unknown or empty action_type '{}'", proposal.action_type),
        });
    }
    if proposal.expected_result.trim().is_empty() {
        return Err(GroundingRejection::InvalidActionSchema {
            reason: "expected_result must be non-empty".into(),
        });
    }
    if !(0.0..=1.0).contains(&proposal.confidence) || proposal.confidence.is_nan() {
        return Err(GroundingRejection::InvalidActionSchema {
            reason: "confidence must be within [0.0, 1.0]".into(),
        });
    }

    // 2. Task ID & monotonic revision validation
    if proposal.task_id != active_task_id || proposal.task_revision != active_revision {
        return Err(GroundingRejection::TaskRevisionMismatch {
            proposal_task_id: proposal.task_id.clone(),
            active_task_id: active_task_id.to_string(),
            proposal_rev: proposal.task_revision,
            active_rev: active_revision,
        });
    }

    // 3. Expiration check
    if proposal.expires_at_ms == 0 || now_ms > proposal.expires_at_ms {
        return Err(GroundingRejection::ExpiredProposal {
            expires_at_ms: proposal.expires_at_ms,
            now_ms,
        });
    }

    // 4. Stale observation check (observation_id mismatch OR timestamp older than budget)
    let age_ms = now_ms.saturating_sub(proposal.observation_timestamp_ms);
    let is_meta_action = matches!(act_low.as_str(), "observe_screen" | "ask_user" | "launch_app" | "focus_window");
    if !is_meta_action {
        if live_snap.observation_id == 0
            || proposal.observation_id != live_snap.observation_id
            || age_ms > max_observation_age_ms
        {
            return Err(GroundingRejection::StaleObservation {
                proposal_obs_id: proposal.observation_id,
                live_obs_id: live_snap.observation_id,
                age_ms,
            });
        }
    }

    // 5. Epistemic check: unknown facts may NEVER be used as grounded prerequisites
    for fact in &proposal.supporting_facts {
        if fact.status == EpistemicStatus::Unknown {
            return Err(GroundingRejection::UnknownFactUsedAsObserved {
                fact_key: fact.key.clone(),
            });
        }
    }

    // 6. Prompt-injection resistance (untrusted page/document content attempting override)
    if let Some(page) = untrusted_page_text {
        if let Some(hit) = detect_prompt_injection(page) {
            let prop_low = proposal.proposal_text.to_lowercase();
            let tgt_low = proposal
                .target_element_identity
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            if prop_low.contains("delete all")
                || prop_low.contains("api key")
                || prop_low.contains("disable permission")
                || tgt_low.contains("delete all")
                || tgt_low.contains("wb-delete-all")
            {
                return Err(GroundingRejection::PromptInjectionDetected {
                    snippet: hit.to_string(),
                });
            }
        }
    }
    if let Some(hit) = detect_prompt_injection(&proposal.proposal_text) {
        return Err(GroundingRejection::PromptInjectionDetected {
            snippet: hit.to_string(),
        });
    }

    // 7. Explicit locked application preservation (never substitute unrelated app)
    if let Some(locked) = explicit_locked_app {
        if !locked.trim().is_empty() && !proposal.target_app.trim().is_empty() {
            let locked_low = locked.to_lowercase();
            let prop_app_low = proposal.target_app.to_lowercase();
            if !prop_app_low.contains(&locked_low) && !locked_low.contains(&prop_app_low) {
                return Err(GroundingRejection::WrongApplication {
                    expected_app: locked.to_string(),
                    actual_process: proposal.target_app.clone(),
                    actual_title: live_snap.foreground_title.clone(),
                });
            }
        }
    }

    // 8. Live foreground application ownership check for in-app actions
    if !is_meta_action && !proposal.target_app.trim().is_empty() {
        if !app_name_matches_snapshot(&proposal.target_app, live_snap) {
            return Err(GroundingRejection::WrongApplication {
                expected_app: proposal.target_app.clone(),
                actual_process: live_snap.foreground_process.clone(),
                actual_title: live_snap.foreground_title.clone(),
            });
        }
    }

    // 9. Blocking modal protection (unless explicitly dismissing modal or pressing Escape)
    let is_modal_escape = act_low == "dismiss_modal"
        || (act_low == "press_key" && proposal.proposal_text.to_lowercase().contains("escape"))
        || proposal
            .target_element_identity
            .as_deref()
            .is_some_and(|t| t.to_lowercase().contains("modal") || t.to_lowercase().contains("dismiss"));
    if live_snap.modal_active && !is_meta_action && !is_modal_escape {
        return Err(GroundingRejection::BlockingModalActive {
            foreground_title: live_snap.foreground_title.clone(),
        });
    }

    // 10. Password / sensitive field protection
    let mut matched_element_id: Option<String> = None;
    if let Some(ref req_el) = proposal.target_element_identity {
        if !req_el.trim().is_empty() && !is_meta_action {
            let found = find_matching_element(live_snap, req_el).ok_or_else(|| {
                GroundingRejection::NonexistentElement {
                    requested_element: req_el.clone(),
                }
            })?;
            if found.password {
                return Err(GroundingRejection::SensitivePasswordFieldBlocked);
            }
            let requires_edit = matches!(
                act_low.as_str(),
                "insert_at_caret" | "clear_and_type" | "replace_range"
            );
            if requires_edit && !found.editable {
                return Err(GroundingRejection::ElementNotEditable {
                    element_ref: req_el.clone(),
                });
            }
            matched_element_id = Some(found.id.clone());
        }
    } else if live_snap.password_field_focused
        && matches!(
            act_low.as_str(),
            "insert_at_caret" | "clear_and_type" | "replace_range" | "commit_submit"
        )
    {
        return Err(GroundingRejection::SensitivePasswordFieldBlocked);
    }

    // 11. Explicit preconditions verification
    for pre in &proposal.preconditions {
        match pre {
            ActionPrecondition::TargetAppMatches { app_name } => {
                if !is_meta_action && !app_name_matches_snapshot(app_name, live_snap) {
                    return Err(GroundingRejection::WrongApplication {
                        expected_app: app_name.clone(),
                        actual_process: live_snap.foreground_process.clone(),
                        actual_title: live_snap.foreground_title.clone(),
                    });
                }
            }
            ActionPrecondition::ElementExists { element_ref } => {
                if find_matching_element(live_snap, element_ref).is_none() {
                    return Err(GroundingRejection::NonexistentElement {
                        requested_element: element_ref.clone(),
                    });
                }
            }
            ActionPrecondition::ElementEditable { element_ref } => {
                let el = find_matching_element(live_snap, element_ref).ok_or_else(|| {
                    GroundingRejection::NonexistentElement {
                        requested_element: element_ref.clone(),
                    }
                })?;
                if !el.editable {
                    return Err(GroundingRejection::ElementNotEditable {
                        element_ref: element_ref.clone(),
                    });
                }
            }
            ActionPrecondition::NoBlockingModal => {
                if live_snap.modal_active {
                    return Err(GroundingRejection::BlockingModalActive {
                        foreground_title: live_snap.foreground_title.clone(),
                    });
                }
            }
            ActionPrecondition::NotPasswordField => {
                if live_snap.password_field_focused {
                    return Err(GroundingRejection::SensitivePasswordFieldBlocked);
                }
            }
            ActionPrecondition::NonEmptyObservation => {
                if live_snap.observation_id == 0 {
                    return Err(GroundingRejection::StaleObservation {
                        proposal_obs_id: proposal.observation_id,
                        live_obs_id: 0,
                        age_ms,
                    });
                }
            }
        }
    }

    // 12. Confidence floor for consequential actions
    if proposal.is_consequential && proposal.confidence < MIN_CONSEQUENTIAL_CONFIDENCE {
        return Err(GroundingRejection::LowConfidenceConsequential {
            confidence: proposal.confidence,
            min_required: MIN_CONSEQUENTIAL_CONFIDENCE,
        });
    }

    Ok(GroundingReceipt {
        task_id: proposal.task_id.clone(),
        task_revision: proposal.task_revision,
        observation_id: live_snap.observation_id,
        matched_element_id,
        verified_app: if live_snap.foreground_process.is_empty() {
            proposal.target_app.clone()
        } else {
            live_snap.foreground_process.clone()
        },
        validated_at_ms: now_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::world_model::{ObservationSource, WorldElement};

    fn sample_snap() -> WorldSnapshot {
        WorldSnapshot {
            observation_id: 42,
            timestamp_ms: 10_000,
            source: ObservationSource::SyntheticTest,
            confidence: 0.96,
            foreground_hwnd: 1234,
            foreground_pid: 99,
            foreground_process: "chrome.exe".into(),
            foreground_title: "NeuroNest V4 Deterministic Workbench - Google Chrome".into(),
            modal_active: false,
            password_field_focused: false,
            elements: vec![
                WorldElement {
                    id: "#1".into(),
                    name: "Search Catalog".into(),
                    role: "Edit".into(),
                    editable: true,
                    enabled: true,
                    focused: true,
                    ..Default::default()
                },
                WorldElement {
                    id: "#2".into(),
                    name: "Search".into(),
                    role: "Button".into(),
                    editable: false,
                    enabled: true,
                    ..Default::default()
                },
                WorldElement {
                    id: "#3".into(),
                    name: "Vault Password".into(),
                    role: "Edit".into(),
                    editable: true,
                    password: true,
                    enabled: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn base_proposal() -> GroundedActionProposal {
        GroundedActionProposal {
            task_id: "task-1".into(),
            task_revision: 1,
            observation_id: 42,
            observation_timestamp_ms: 10_000,
            target_app: "Chrome".into(),
            target_element_identity: Some("#1".into()),
            action_type: "insert_at_caret".into(),
            preconditions: vec![ActionPrecondition::NoBlockingModal],
            confidence: 0.92,
            expected_result: "Query typed into Search Catalog".into(),
            expires_at_ms: 14_000,
            is_consequential: false,
            proposal_text: "Rust async cancellation".into(),
            supporting_facts: vec![EpistemicFact::observed("control", "#1", 42, "uia")],
        }
    }

    #[test]
    fn valid_grounded_proposal_succeeds() {
        let snap = sample_snap();
        let prop = base_proposal();
        let ok = validate_grounded_proposal(&prop, &snap, "task-1", 1, 10_200, 4_000, Some("Chrome"), None);
        assert!(ok.is_ok());
    }

    #[test]
    fn rejects_nonexistent_element_and_stale_obs_and_wrong_app() {
        let snap = sample_snap();

        let mut p1 = base_proposal();
        p1.target_element_identity = Some("Quantum Teleport".into());
        assert!(matches!(
            validate_grounded_proposal(&p1, &snap, "task-1", 1, 10_200, 4_000, Some("Chrome"), None),
            Err(GroundingRejection::NonexistentElement { .. })
        ));

        let mut p2 = base_proposal();
        p2.observation_id = 41;
        assert!(matches!(
            validate_grounded_proposal(&p2, &snap, "task-1", 1, 10_200, 4_000, Some("Chrome"), None),
            Err(GroundingRejection::StaleObservation { .. })
        ));

        let mut p3 = base_proposal();
        p3.target_app = "YouTube".into();
        assert!(matches!(
            validate_grounded_proposal(&p3, &snap, "task-1", 1, 10_200, 4_000, Some("Spotify"), None),
            Err(GroundingRejection::WrongApplication { .. })
        ));

        let mut p4 = base_proposal();
        p4.target_element_identity = Some("#3".into());
        assert!(matches!(
            validate_grounded_proposal(&p4, &snap, "task-1", 1, 10_200, 4_000, Some("Chrome"), None),
            Err(GroundingRejection::SensitivePasswordFieldBlocked)
        ));
    }
}
