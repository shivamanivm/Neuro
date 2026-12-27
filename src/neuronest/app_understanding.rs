//! General Application Understanding, Epistemic Separation & Predict-Act-Observe-Reconcile Engine.
//!
//! Designed for zero-hardcoding generalization across unfamiliar Windows applications and websites:
//! - Explicitly separates **Observed** UI facts (roles, labels, values, checked/selected/active/modal
//!   states, verified outcomes), **Inferred** control functions/predicted effects, and **Unknown**
//!   unlabeled/ambiguous controls.
//! - Assesses **Safe Exploration Risk** before any exploratory click (blocking risky sends, deletes,
//!   installs, purchases, settings mutations, or unsaved-work exits).
//! - Tracks **Predict → Act → Observe → Reconcile** cycles so mismatches between predicted and actual
//!   outcomes immediately invalidate stale assumptions, update the screen model, and trigger replanning.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::browser_cdp::{BrowserPageSnapshot, DomInteractiveControl};
use super::vision::ScreenObservation;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Epistemic provenance tag separating verified facts from inferences and genuine unknowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicStatus {
    /// Directly observed from UIA, Browser DOM, or a verified outcome in the current run.
    Observed,
    /// Predicted from control role, accessible label, nearby context, or prior outcomes.
    Inferred,
    /// Insufficient evidence (unlabeled icon, ambiguous symbol, or unobserved behavior).
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceConfidence {
    High,
    Medium,
    Low,
}

/// Risk classification for safe exploration of unfamiliar interfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplorationRisk {
    /// Read-only inspection, tab/section view, focus, or scroll with no lasting mutation.
    SafeReadOnly,
    /// Reversible local UI interaction (selecting a tool, typing into a draft, toggling a local filter).
    ReversibleLocal,
    /// Potentially consequential/irreversible action (send, post, delete, install, buy, pay, submit,
    /// change system settings, close unsaved work). NEVER clicked merely to explore!
    HighImpactExternal,
}

/// General predicted effect category for an action before dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredictedEffectKind {
    NavigateOrOpenView,
    DismissDialogOrModal,
    OpenDialogOrMenu,
    InsertOrEditText,
    SelectDropdownOption,
    ToggleControlState,
    DrawOrMutateCanvas,
    AdvanceGameOrInteractiveState,
    SwitchOrFocusWindow,
    SubmitOrExternalCommit,
    UnknownEffect,
}

impl PredictedEffectKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NavigateOrOpenView => "navigate_or_open_view",
            Self::DismissDialogOrModal => "dismiss_dialog",
            Self::OpenDialogOrMenu => "open_dialog_or_menu",
            Self::InsertOrEditText => "insert_or_edit_text",
            Self::SelectDropdownOption => "select_option",
            Self::ToggleControlState => "toggle_state",
            Self::DrawOrMutateCanvas => "mutate_canvas",
            Self::AdvanceGameOrInteractiveState => "advance_interactive_state",
            Self::SwitchOrFocusWindow => "switch_or_focus_window",
            Self::SubmitOrExternalCommit => "external_commit",
            Self::UnknownEffect => "unknown_effect",
        }
    }
}

/// Structured understanding of one visible control on an unfamiliar screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlUnderstanding {
    pub control_ref: String,
    pub role: String,
    pub label: String,
    /// Strictly observed state attributes (editable, checked, selected, active, password, value).
    pub observed_states: Vec<String>,
    /// Epistemic status of our functional understanding of this control.
    pub epistemic: EpistemicStatus,
    pub inferred_effect: PredictedEffectKind,
    pub confidence: InferenceConfidence,
    pub evidence_source: String,
    pub exploration_risk: ExplorationRisk,
    pub risk_reason: Option<String>,
}

/// Compact, continuously updated understanding of the active window/page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenUnderstanding {
    pub goal_revision: u64,
    pub observed_at_ms: u64,
    pub source: String,
    pub app_or_process: String,
    pub window_title: String,
    pub url: Option<String>,
    pub origin: Option<String>,
    pub modal_open: bool,
    pub has_canvas: bool,
    pub canvas_digest: String,
    pub has_unsaved_indicator: bool,
    pub observed_summary_text: String,
    pub controls: Vec<ControlUnderstanding>,
    pub unknown_controls_count: usize,
    pub high_risk_controls_count: usize,
}

/// Pre-action prediction stored before dispatching a mutating step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionPrediction {
    pub turn: usize,
    pub action_desc: String,
    pub target_ref: Option<String>,
    pub expected_effect: PredictedEffectKind,
    pub epistemic: EpistemicStatus,
    pub confidence: InferenceConfidence,
    pub risk: ExplorationRisk,
}

/// Outcome of comparing observed post-action reality against `ActionPrediction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationStatus {
    Confirmed,
    UnexpectedOutcome,
    NoObservableEffect,
    BlockedOrAuthWall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredictionReconciliation {
    pub status: ReconciliationStatus,
    pub expected: PredictedEffectKind,
    pub observed_delta: String,
    pub replan_required: bool,
    pub guidance: Option<String>,
}

/// Evaluate safe-exploration risk for ANY control label/role generically (zero app-specific rules).
pub fn assess_exploration_risk(
    label: &str,
    role: &str,
    is_external_commit: bool,
    has_unsaved_indicator: bool,
) -> (ExplorationRisk, Option<String>) {
    let low = label.trim().to_lowercase();
    let role_low = role.trim().to_lowercase();

    if is_external_commit {
        return (
            ExplorationRisk::HighImpactExternal,
            Some("Control flagged as external commit/submission".to_string()),
        );
    }

    let high_impact_terms = [
        "send",
        "post",
        "publish",
        "delete",
        "erase",
        "remove",
        "format",
        "uninstall",
        "install",
        "buy",
        "purchase",
        "pay now",
        "checkout",
        "place order",
        "confirm order",
        "transfer",
        "submit",
        "sign out",
        "log out",
        "logout",
        "shut down",
        "restart",
        "factory reset",
        "empty recycle",
        "borrow",
    ];
    for term in high_impact_terms {
        if has_word_or_phrase(&low, term) {
            return (
                ExplorationRisk::HighImpactExternal,
                Some(format!("Label indicates high-impact action ('{term}')")),
            );
        }
    }

    if has_unsaved_indicator
        && (low == "close"
            || low == "exit"
            || low == "quit"
            || low.contains("discard")
            || low.contains("don't save")
            || low.contains("leave page"))
    {
        return (
            ExplorationRisk::HighImpactExternal,
            Some("Window shows unsaved work indicator ('*'); closing or discarding may lose data".to_string()),
        );
    }

    if matches!(
        role_low.as_str(),
        "tab" | "menuitem" | "treeitem" | "heading" | "scrollbar" | "document"
    ) || low.starts_with("view ")
        || low.starts_with("show ")
        || low.contains("help")
        || low.contains("about")
        || low.contains("info")
    {
        return (ExplorationRisk::SafeReadOnly, None);
    }

    (ExplorationRisk::ReversibleLocal, None)
}

fn has_word_or_phrase(haystack: &str, needle: &str) -> bool {
    if needle.contains(' ') {
        return haystack.contains(needle);
    }
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == needle)
}

/// Infer likely control behavior from observed role, label, and prior observed outcomes,
/// honestly marking unlabeled/opaque controls as `EpistemicStatus::Unknown`.
pub fn infer_control_function(
    label: &str,
    role: &str,
    is_editable: bool,
    has_options: bool,
    checked: Option<bool>,
    is_external_commit: bool,
    prior_observed: Option<&str>,
) -> (EpistemicStatus, PredictedEffectKind, InferenceConfidence, String) {
    if let Some(obs) = prior_observed {
        let eff = if obs.contains("modal") || obs.contains("dismiss") {
            PredictedEffectKind::DismissDialogOrModal
        } else if obs.contains("url") || obs.contains("nav") {
            PredictedEffectKind::NavigateOrOpenView
        } else if obs.contains("canvas") {
            PredictedEffectKind::DrawOrMutateCanvas
        } else {
            PredictedEffectKind::ToggleControlState
        };
        return (
            EpistemicStatus::Observed,
            eff,
            InferenceConfidence::High,
            format!("observed_this_run:{obs}"),
        );
    }

    let trimmed = label.trim();
    let low = trimmed.to_lowercase();
    let role_low = role.trim().to_lowercase();

    // Unlabeled or pure-symbol controls MUST be classified as Unknown (never invent behavior!)
    let has_alpha = trimmed.chars().any(|c| c.is_alphabetic());
    if trimmed.is_empty() || (!has_alpha && trimmed.len() <= 2 && !is_editable && !has_options) {
        return (
            EpistemicStatus::Unknown,
            PredictedEffectKind::UnknownEffect,
            InferenceConfidence::Low,
            "unlabeled_or_symbolic_control".to_string(),
        );
    }

    if is_external_commit {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::SubmitOrExternalCommit,
            InferenceConfidence::High,
            "commit_label_semantics".to_string(),
        );
    }
    if has_options || role_low == "combobox" || role_low == "select" {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::SelectDropdownOption,
            InferenceConfidence::High,
            "select_role".to_string(),
        );
    }
    if is_editable || matches!(role_low.as_str(), "textbox" | "searchbox" | "edit" | "document") {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::InsertOrEditText,
            InferenceConfidence::High,
            "editable_role".to_string(),
        );
    }
    if checked.is_some() || matches!(role_low.as_str(), "checkbox" | "switch" | "radio") {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::ToggleControlState,
            InferenceConfidence::High,
            "toggle_role".to_string(),
        );
    }
    if has_word_or_phrase(&low, "dismiss")
        || has_word_or_phrase(&low, "close")
        || has_word_or_phrase(&low, "cancel")
        || has_word_or_phrase(&low, "skip")
        || low.contains("not now")
    {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::DismissDialogOrModal,
            InferenceConfidence::High,
            "dialog_dismiss_label".to_string(),
        );
    }
    if role_low == "a" || role_low == "link" || role_low == "tab" || role_low == "menuitem" {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::NavigateOrOpenView,
            InferenceConfidence::High,
            format!("role:{role_low}"),
        );
    }
    if low.contains("menu")
        || low.contains("options")
        || low.contains("more")
        || low.contains("settings")
        || low.ends_with("...")
    {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::OpenDialogOrMenu,
            InferenceConfidence::Medium,
            "menu_or_dialog_cue".to_string(),
        );
    }
    if matches!(role_low.as_str(), "button") {
        return (
            EpistemicStatus::Inferred,
            PredictedEffectKind::ToggleControlState,
            InferenceConfidence::Medium,
            "button_label".to_string(),
        );
    }

    (
        EpistemicStatus::Unknown,
        PredictedEffectKind::UnknownEffect,
        InferenceConfidence::Low,
        "ambiguous_role_and_label".to_string(),
    )
}

/// Continuously updated per-run Application Understanding & Predict-Act-Observe tracker.
#[derive(Debug, Default)]
pub struct AppUnderstandingTracker {
    pub latest_screen: Option<ScreenUnderstanding>,
    pub pending_prediction: Option<ActionPrediction>,
    /// Verified control behaviors actually observed during the current run (`key -> observed effect`).
    pub observed_behaviors: HashMap<String, String>,
    pub recent_mismatches: Vec<String>,
}

impl AppUnderstandingTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a fresh `ScreenUnderstanding` from a live Chrome CDP DOM snapshot.
    pub fn update_from_browser(
        &mut self,
        snap: &BrowserPageSnapshot,
        goal_revision: u64,
        process_name: &str,
    ) -> ScreenUnderstanding {
        let has_unsaved = snap.title.starts_with('*') || snap.title.contains("(unsaved)");
        let mut controls = Vec::with_capacity(snap.controls.len().min(32));
        let mut unknown_cnt = 0usize;
        let mut high_risk_cnt = 0usize;

        for c in snap.controls.iter().take(32) {
            let cu = self.analyze_dom_control(c, has_unsaved);
            if cu.epistemic == EpistemicStatus::Unknown {
                unknown_cnt += 1;
            }
            if cu.exploration_risk == ExplorationRisk::HighImpactExternal {
                high_risk_cnt += 1;
            }
            controls.push(cu);
        }

        let screen = ScreenUnderstanding {
            goal_revision,
            observed_at_ms: now_ms(),
            source: "browser_cdp".to_string(),
            app_or_process: process_name.to_string(),
            window_title: snap.title.clone(),
            url: Some(snap.url.clone()),
            origin: Some(snap.origin.clone()),
            modal_open: snap.modal_open,
            has_canvas: snap.has_canvas,
            canvas_digest: snap.canvas_digest.clone(),
            has_unsaved_indicator: has_unsaved,
            observed_summary_text: snap.viewport_text.chars().take(280).collect(),
            controls,
            unknown_controls_count: unknown_cnt,
            high_risk_controls_count: high_risk_cnt,
        };
        self.latest_screen = Some(screen.clone());
        screen
    }

    fn analyze_dom_control(
        &self,
        c: &DomInteractiveControl,
        has_unsaved: bool,
    ) -> ControlUnderstanding {
        let mut observed_states = Vec::new();
        if c.is_editable {
            observed_states.push(if c.is_password {
                "editable_password".to_string()
            } else if c.value_preview.is_empty() {
                "editable_empty".to_string()
            } else {
                format!("editable_val={}", c.value_preview.chars().take(24).collect::<String>())
            });
        }
        if let Some(ch) = c.checked {
            observed_states.push(if ch { "checked" } else { "unchecked" }.to_string());
        }
        if c.is_active {
            observed_states.push("active".to_string());
        }
        if let Some(ref sel) = c.selected_value {
            observed_states.push(format!("selected={sel}"));
        }
        if c.draggable {
            observed_states.push("draggable".to_string());
        }
        if c.is_dropzone {
            observed_states.push("dropzone".to_string());
        }

        let key = format!("dom:{}:{}", c.role.to_lowercase(), c.label.to_lowercase());
        let prior = self.observed_behaviors.get(&key).map(|s| s.as_str());
        let (epistemic, inferred_effect, confidence, evidence_source) = infer_control_function(
            &c.label,
            &c.role,
            c.is_editable,
            !c.options.is_empty(),
            c.checked,
            c.is_external_commit,
            prior,
        );
        let (exploration_risk, risk_reason) =
            assess_exploration_risk(&c.label, &c.role, c.is_external_commit, has_unsaved);

        ControlUnderstanding {
            control_ref: format!("D{}", c.index),
            role: c.role.clone(),
            label: c.label.clone(),
            observed_states,
            epistemic,
            inferred_effect,
            confidence,
            evidence_source,
            exploration_risk,
            risk_reason,
        }
    }

    /// Build a fresh `ScreenUnderstanding` from a Windows UIA + visual `ScreenObservation`.
    pub fn update_from_uia(
        &mut self,
        obs: &ScreenObservation,
        goal_revision: u64,
        process_name: &str,
    ) -> ScreenUnderstanding {
        let has_unsaved = obs.active_window_title.starts_with('*')
            || obs.active_window_title.contains("Unsaved");
        let mut controls = Vec::with_capacity(obs.elements.len().min(32));
        let mut unknown_cnt = 0usize;
        let mut high_risk_cnt = 0usize;

        for el in obs.elements.iter().take(32) {
            let mut observed_states = Vec::new();
            if el.is_editable {
                observed_states.push("editable".to_string());
            }
            if let Some(ref val) = el.value {
                if !val.is_empty() {
                    observed_states.push(format!(
                        "val={}",
                        val.chars().take(24).collect::<String>()
                    ));
                }
            }
            let key = format!("uia:{}:{}", el.role.to_lowercase(), el.name.to_lowercase());
            let prior = self.observed_behaviors.get(&key).map(|s| s.as_str());
            let (epistemic, inferred_effect, confidence, evidence_source) = infer_control_function(
                &el.name,
                &el.role,
                el.is_editable,
                el.role.eq_ignore_ascii_case("combobox"),
                None,
                false,
                prior,
            );
            let (exploration_risk, risk_reason) =
                assess_exploration_risk(&el.name, &el.role, false, has_unsaved);
            if epistemic == EpistemicStatus::Unknown {
                unknown_cnt += 1;
            }
            if exploration_risk == ExplorationRisk::HighImpactExternal {
                high_risk_cnt += 1;
            }
            controls.push(ControlUnderstanding {
                control_ref: format!("#{}", el.id),
                role: el.role.clone(),
                label: el.name.clone(),
                observed_states,
                epistemic,
                inferred_effect,
                confidence,
                evidence_source,
                exploration_risk,
                risk_reason,
            });
        }

        let screen = ScreenUnderstanding {
            goal_revision,
            observed_at_ms: now_ms(),
            source: "windows_uia".to_string(),
            app_or_process: process_name.to_string(),
            window_title: obs.active_window_title.clone(),
            url: None,
            origin: None,
            modal_open: obs.uia_diagnostics.modal_detected,
            has_canvas: false,
            canvas_digest: String::new(),
            has_unsaved_indicator: has_unsaved,
            observed_summary_text: obs.active_window_title.clone(),
            controls,
            unknown_controls_count: unknown_cnt,
            high_risk_controls_count: high_risk_cnt,
        };
        self.latest_screen = Some(screen.clone());
        screen
    }

    /// Record a pre-action prediction before executing an action.
    pub fn record_prediction(
        &mut self,
        turn: usize,
        action_desc: &str,
        target_ref: Option<String>,
        expected_effect: PredictedEffectKind,
        epistemic: EpistemicStatus,
        confidence: InferenceConfidence,
        risk: ExplorationRisk,
    ) -> ActionPrediction {
        let pred = ActionPrediction {
            turn,
            action_desc: action_desc.to_string(),
            target_ref,
            expected_effect,
            epistemic,
            confidence,
            risk,
        };
        self.pending_prediction = Some(pred.clone());
        pred
    }

    /// Compare actual observed post-action state against the recorded prediction.
    /// Updates `observed_behaviors` and returns a concrete replanning signal on mismatch!
    pub fn reconcile_after_action(
        &mut self,
        before: &ScreenUnderstanding,
        after: &ScreenUnderstanding,
        auth_or_blocked: bool,
    ) -> Option<PredictionReconciliation> {
        let pred = self.pending_prediction.take()?;

        if auth_or_blocked {
            return Some(PredictionReconciliation {
                status: ReconciliationStatus::BlockedOrAuthWall,
                expected: pred.expected_effect,
                observed_delta: "Authentication wall or policy block encountered".to_string(),
                replan_required: true,
                guidance: Some("Execution paused by auth wall or safety policy; hand off to user.".to_string()),
            });
        }

        let url_changed = before.url != after.url;
        let title_changed = before.window_title != after.window_title;
        let modal_dismissed = before.modal_open && !after.modal_open;
        let modal_opened = !before.modal_open && after.modal_open;
        let canvas_changed = !after.canvas_digest.is_empty() && before.canvas_digest != after.canvas_digest;
        let text_changed = before.observed_summary_text != after.observed_summary_text;
        let controls_changed = before.controls.len() != after.controls.len()
            || before
                .controls
                .iter()
                .zip(after.controls.iter())
                .any(|(a, b)| a.observed_states != b.observed_states);

        let any_change = url_changed
            || title_changed
            || modal_dismissed
            || modal_opened
            || canvas_changed
            || text_changed
            || controls_changed;

        let mut delta_parts = Vec::new();
        if url_changed {
            delta_parts.push("url_changed");
        }
        if title_changed {
            delta_parts.push("title_changed");
        }
        if modal_dismissed {
            delta_parts.push("modal_dismissed");
        }
        if modal_opened {
            delta_parts.push("modal_opened");
        }
        if canvas_changed {
            delta_parts.push("canvas_mutated");
        }
        if text_changed {
            delta_parts.push("viewport_text_changed");
        }
        if controls_changed {
            delta_parts.push("control_state_changed");
        }
        let observed_delta = if delta_parts.is_empty() {
            "no_observable_change".to_string()
        } else {
            delta_parts.join("+")
        };

        // Record actually observed control behavior so future inferences become `Observed`
        if let Some(ref tref) = pred.target_ref {
            if let Some(ctrl) = before.controls.iter().find(|c| &c.control_ref == tref) {
                let prefix = if before.source == "browser_cdp" { "dom" } else { "uia" };
                let key = format!("{prefix}:{}:{}", ctrl.role.to_lowercase(), ctrl.label.to_lowercase());
                self.observed_behaviors.insert(key, observed_delta.clone());
            }
        }

        if !any_change {
            let msg = format!(
                "Prediction mismatch on '{}': expected {} but observed no state change — re-inspect screen and try a different control or method.",
                pred.action_desc,
                pred.expected_effect.as_str()
            );
            self.recent_mismatches.push(msg.clone());
            if self.recent_mismatches.len() > 6 {
                self.recent_mismatches.remove(0);
            }
            return Some(PredictionReconciliation {
                status: ReconciliationStatus::NoObservableEffect,
                expected: pred.expected_effect,
                observed_delta,
                replan_required: true,
                guidance: Some(msg),
            });
        }

        // Detect unexpected modal popup when expecting simple text edit or navigation
        let unexpected = modal_opened
            && matches!(
                pred.expected_effect,
                PredictedEffectKind::InsertOrEditText
                    | PredictedEffectKind::NavigateOrOpenView
                    | PredictedEffectKind::DrawOrMutateCanvas
            );

        if unexpected {
            let msg = format!(
                "Unexpected dialog/modal opened after '{}' (expected {}) — handle or dismiss the modal before continuing.",
                pred.action_desc,
                pred.expected_effect.as_str()
            );
            self.recent_mismatches.push(msg.clone());
            if self.recent_mismatches.len() > 6 {
                self.recent_mismatches.remove(0);
            }
            return Some(PredictionReconciliation {
                status: ReconciliationStatus::UnexpectedOutcome,
                expected: pred.expected_effect,
                observed_delta,
                replan_required: true,
                guidance: Some(msg),
            });
        }

        Some(PredictionReconciliation {
            status: ReconciliationStatus::Confirmed,
            expected: pred.expected_effect,
            observed_delta,
            replan_required: false,
            guidance: None,
        })
    }

    /// Format a compact, token-efficient App Understanding summary for local models (separating
    /// Observed vs Inferred vs Unknown + flagging high-impact controls against unsafe exploration).
    pub fn format_compact_prompt_note(&self) -> String {
        let Some(ref scr) = self.latest_screen else {
            return String::new();
        };
        let mut parts = Vec::new();
        parts.push(format!(
            "APP MODEL [rev={}, src={}]: app='{}' | view='{}' | modal={} | canvas={} | unsaved={} | controls={} (unknown={}, high_risk={})",
            scr.goal_revision,
            scr.source,
            scr.app_or_process,
            scr.window_title.chars().take(48).collect::<String>(),
            scr.modal_open,
            scr.has_canvas,
            scr.has_unsaved_indicator,
            scr.controls.len(),
            scr.unknown_controls_count,
            scr.high_risk_controls_count
        ));
        if scr.high_risk_controls_count > 0 {
            let risky: Vec<String> = scr
                .controls
                .iter()
                .filter(|c| c.exploration_risk == ExplorationRisk::HighImpactExternal)
                .take(4)
                .map(|c| format!("{} '{}'", c.control_ref, c.label))
                .collect();
            if !risky.is_empty() {
                parts.push(format!(
                    "SAFE EXPLORATION GUARD (do NOT click just to explore): {}",
                    risky.join(", ")
                ));
            }
        }
        if let Some(last_mismatch) = self.recent_mismatches.last() {
            parts.push(format!("LAST PREDICTION UPDATE: {last_mismatch}"));
        }
        parts.join("\n")
    }
}

/// W02 Runtime-Discovered Application Capability Inventory (never hardcoded workflows).
/// Records `(app_name, app_version, locale, last_verified_ms, supported_ui_ops)` observed live
/// and automatically revalidates whenever an application version changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppCapabilityRecord {
    pub app_name: String,
    pub process_name: String,
    pub app_version: String,
    pub locale: String,
    pub last_verified_ms: u64,
    pub supports_uia_tree: bool,
    pub supports_item_container: bool,
    pub supports_browser_cdp: bool,
    pub supported_ui_ops: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CapabilityInventory {
    pub records: HashMap<String, AppCapabilityRecord>,
}

impl CapabilityInventory {
    pub fn record_observed_capabilities(
        &mut self,
        app_name: &str,
        process_name: &str,
        app_version: &str,
        locale: &str,
        supports_uia_tree: bool,
        supports_item_container: bool,
        supports_browser_cdp: bool,
        supported_ui_ops: Vec<String>,
    ) -> bool {
        let key = process_name.trim().to_lowercase();
        if key.is_empty() {
            return false;
        }
        let version_changed = self
            .records
            .get(&key)
            .is_some_and(|prev| prev.app_version != app_version && !app_version.is_empty());
        self.records.insert(
            key,
            AppCapabilityRecord {
                app_name: app_name.to_string(),
                process_name: process_name.to_string(),
                app_version: app_version.to_string(),
                locale: locale.to_string(),
                last_verified_ms: now_ms(),
                supports_uia_tree,
                supports_item_container,
                supports_browser_cdp,
                supported_ui_ops,
            },
        );
        version_changed
    }

    pub fn lookup(&self, process_name: &str) -> Option<&AppCapabilityRecord> {
        self.records.get(&process_name.trim().to_lowercase())
    }

    pub fn needs_revalidation(&self, process_name: &str, current_version: &str) -> bool {
        match self.lookup(process_name) {
            None => true,
            Some(rec) => !current_version.is_empty() && rec.app_version != current_version,
        }
    }
}
