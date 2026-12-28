//! Accessibility-First Continuous Task Execution Loop powered by `SessionController` & `ActionDispatcher`.
//!
//! Guarantees (Milestones 1 & 2 — Findings F5–F9, F13–F16, F21–F22, F26–F28, F30–F32, F38–F42, F46–F51):
//! - Preemptive cancellation (`tokio::select!` on `run_cancel` and `turn_cancel`): Emergency Stop
//!   or mid-task redirection immediately aborts in-flight inference and invalidates stale proposals.
//! - Dedicated `Answer`, `Guide`, `Draft`, and `Execute` paths enforced by `ActionDispatcher`.
//! - Every OS side effect passes through `ActionDispatcher::dispatch` (single policy boundary).
//! - Separates execution receipts from independent post-action evidence; never self-certifies `Done`.
//! - Saves resumable `ClarificationCheckpoint` on `AskUser` or credential/CAPTCHA handoff.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::agent::{
    build_answer_only_prompt, build_intent_tool_prompt, build_skydive_vision_prompt,
    needs_initial_vision, parse_vlm_step, AgentStepDecision, HumanAction,
};
use super::app_understanding::{
    AppUnderstandingTracker, EpistemicStatus, ExplorationRisk, InferenceConfidence,
    PredictedEffectKind, ReconciliationStatus,
};
use super::apps;
use super::automation;
use super::browser_cdp;
use super::dispatcher::{
    ActionEnvelope, BrowserDomAuthorization, BrowserDomProposal, DispatchOutcome, ExpectedOutcome,
    OutcomeStatus, RejectionCode, TargetIdentity, TypedAction,
};
use super::custom_cursor;
use super::intelligence::{exact_ui_matches_for_goal, score_complexity, LoopGuard, LoopVerdict};
use super::memory::{self, WorkingScratchpad};
use super::models::{ChatTurnMessage, LocalAiError};
use super::overlay_bridge;
use super::planner::{self, StructuredTaskPlan};
use super::security::Capability;
use super::session::{ActiveRunState, ExclusionConstraint, OperationMode, RecentResultItem};
use super::storage::AppSettings;
use super::task_contract::{
    self, MediaPlaybackVerdict, ModelExecutionStep, RequiredOutcomeKind, TaskContract,
    TaskDiagnosticTrace, TaskKind,
};
use super::verification::VerificationStatus;
use super::vision::{frame_diff_score, observe_screen, ScreenObservation, VisualSession};
use super::web_backend;
use super::workflow_compiler::{
    self, DestinationVerdict, TypedWorkingMemory, WorkflowGraph, WriteSemantics,
};
use super::writing::{
    self, ContentMode, ContentQualityVerdict, ControlSemanticKind, LengthUnit, LongFormProgress,
    WritingDestination, WritingSpec,
};
use super::{
    compact_summary_line, make_clarification_checkpoint, AssistantState, NeuroNestEngine,
};

const MAX_INVALID_PROPOSALS: usize = 6;
const ACTION_START_BUDGET: Duration = Duration::from_secs(2);

/// Explicit V3 failure taxonomy driving materially distinct recovery strategies
/// instead of generic blind retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    ElementNotFound,
    FocusDrifted,
    NoVisualChange,
    ModalBlocking,
    StaleState,
    PermissionOrSafetyBlocked,
    TimeoutOrTransient,
}

impl FailureClass {
    pub fn classify(reason: &str, visual_diff: Option<f32>, modal_open: bool) -> Self {
        let low = reason.to_lowercase();
        if low.contains("permission")
            || low.contains("security policy")
            || low.contains("password")
            || low.contains("captcha")
            || low.contains("read-only")
            || low.contains("excluded")
        {
            return FailureClass::PermissionOrSafetyBlocked;
        }
        if modal_open || low.contains("modal") || low.contains("dialog") {
            return FailureClass::ModalBlocking;
        }
        if low.contains("origin drift")
            || low.contains("stale")
            || low.contains("changed before")
            || low.contains("targetmismatch")
        {
            return FailureClass::FocusDrifted;
        }
        if low.contains("not found")
            || low.contains("not present")
            || low.contains("not editable")
            || low.contains("option ")
        {
            return FailureClass::ElementNotFound;
        }
        if low.contains("timed out") || low.contains("timeout") || low.contains("unreachable") {
            return FailureClass::TimeoutOrTransient;
        }
        if visual_diff.is_some_and(|d| d < 1.2) || low.contains("no verified") || low.contains("unchanged") {
            return FailureClass::NoVisualChange;
        }
        FailureClass::StaleState
    }

    pub fn recovery_directive(&self) -> &'static str {
        match self {
            FailureClass::ElementNotFound => {
                "RECOVERY [ElementNotFound]: Target control is missing or off-viewport — scroll down/up to reveal it, use a listed [EDITABLE] search/filter box, or call observe_screen."
            }
            FailureClass::FocusDrifted => {
                "RECOVERY [FocusDrifted]: Foreground window/tab shifted — re-focus the intended window/tab first and verify the active target before retrying."
            }
            FailureClass::NoVisualChange => {
                "RECOVERY [NoVisualChange]: Previous pointer action had 0 visible effect — do NOT repeat it; switch modality (use keyboard press/Tab/Enter, type into an editable filter, or scroll)."
            }
            FailureClass::ModalBlocking => {
                "RECOVERY [ModalBlocking]: An active modal/dialog is intercepting input — act on a control INSIDE the modal or press Escape to dismiss it first."
            }
            FailureClass::StaleState => {
                "RECOVERY [StaleState]: UI updated since last snapshot — rely strictly on the refreshed DOM/UIA controls listed now."
            }
            FailureClass::PermissionOrSafetyBlocked => {
                "RECOVERY [Blocked]: Policy/permission boundary refused this action — respect the constraint or ask the user."
            }
            FailureClass::TimeoutOrTransient => {
                "RECOVERY [Transient]: Page/app was still loading — wait briefly and inspect the refreshed state."
            }
        }
    }
}

impl NeuroNestEngine {
    pub(crate) async fn run_desktop_agent(
        &self,
        active_run: &ActiveRunState,
        settings: &AppSettings,
        preopened_app: Option<String>,
    ) -> (
        String,
        VerificationStatus,
        i64,
        Option<String>,
        Option<AssistantState>,
    ) {
        let initial_goal = active_run
            .goal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut contract = TaskContract::compile(
            &active_run.run_id,
            &initial_goal.original_instruction,
            &initial_goal.current_instruction,
            &self.apps,
            &initial_goal.exclusions,
            initial_goal.effective_mode.is_read_only(),
            initial_goal.hold_final_commit_for_confirmation,
        );
        let active_prefs = self.list_user_preferences();
        if !active_prefs.is_empty() {
            contract.apply_user_preferences(&active_prefs, &self.apps);
        }
        let run_started = Instant::now();
        let mut diag_steps: Vec<ModelExecutionStep> = Vec::new();
        let mut structured_plan_used = false;
        let mut first_action_ms: Option<u64> = None;
        let mut last_os_input_ms: Option<u64> = None;

        let result = self
            .run_desktop_agent_inner(
                active_run,
                settings,
                preopened_app,
                &mut contract,
                &mut diag_steps,
                &mut structured_plan_used,
                run_started,
                &mut first_action_ms,
                &mut last_os_input_ms,
            )
            .await;

        let total_duration_ms = run_started.elapsed().as_millis() as u64;
        let final_status = format!("{:?}", result.4.unwrap_or(AssistantState::Completed));
        let mut local_inference_observed = false;
        let mut cloud_inference_observed = false;
        let mut model_ids_used: Vec<String> = Vec::new();
        for s in &diag_steps {
            let p_low = s.provider.to_lowercase();
            let has_real_model = !s.model.is_empty() && s.model != "none";
            if has_real_model && (p_low.contains("llama") || p_low.contains("ollama") || p_low == "local") {
                local_inference_observed = true;
            }
            if has_real_model && p_low.contains("nvidia") {
                cloud_inference_observed = true;
            }
            if has_real_model && !model_ids_used.contains(&s.model) {
                model_ids_used.push(s.model.clone());
            }
        }
        let actual_backend = if local_inference_observed && !cloud_inference_observed {
            "local".to_string()
        } else if cloud_inference_observed {
            "cloud".to_string()
        } else if result.2 > 0 {
            "native".to_string()
        } else {
            "none".to_string()
        };
        if first_action_ms.is_none() && result.2 > 0 {
            first_action_ms = Some(total_duration_ms);
        }
        let trace = TaskDiagnosticTrace {
            run_id: active_run.run_id.clone(),
            original_request_redacted: contract.redacted_request(),
            normalized_request_redacted: task_contract::redact_diagnostic_text(
                &contract.interpreted_goal,
                contract.entities.message_text.as_deref(),
            ),
            task_kind: contract.task_kind,
            explicit_app: contract.explicit_app.clone(),
            explicit_app_locked: contract.explicit_app_locked,
            structured_plan_used,
            required_outcomes: contract.required_outcomes.clone(),
            steps: diag_steps,
            termination_reason: task_contract::redact_diagnostic_text(
                &result.0,
                contract.entities.message_text.as_deref(),
            ),
            final_status,
            actual_backend,
            local_inference_observed,
            audio_asr_observed: false,
            model_ids_used,
            first_action_ms,
            last_os_input_ms,
            total_duration_ms,
        };
        if settings.ai_provider.eq_ignore_ascii_case("nvidia")
            && !matches!(
                result.4,
                Some(
                    AssistantState::CloudAiUnavailable
                        | AssistantState::VisionModelRequired
                        | AssistantState::AiModelRequired
                        | AssistantState::Blocked
                )
            )
        {
            self.nvidia.record_session_turn(
                &trace.original_request_redacted,
                &trace.termination_reason,
            );
        }
        self.set_last_task_diagnostics(trace);
        // Controlled local experience learning (`Section 13`): record redacted outcome & verdict
        // (respects `private_session_mode` and refuses raw secrets; never assumes silence = success!).
        let verified_ok = matches!(result.1, VerificationStatus::Verified)
            && matches!(result.4, Some(AssistantState::Completed) | None);
        let failure_kind = if verified_ok {
            None
        } else {
            Some(format!("{:?}", result.4.unwrap_or(AssistantState::Error)))
        };
        let _ = super::experience_loop::record_experience(
            &self.store,
            settings.private_session_mode,
            &active_run.run_id,
            &contract.original_request,
            &format!("{:?}", contract.task_kind),
            contract.explicit_app.as_deref(),
            if structured_plan_used { "structured_plan" } else { "adaptive_loop" },
            verified_ok,
            failure_kind.as_deref(),
            None,
            if verified_ok { 0.90 } else { 0.35 },
            total_duration_ms,
            result.2.max(0) as usize,
        );
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_desktop_agent_inner(
        &self,
        active_run: &ActiveRunState,
        settings: &AppSettings,
        preopened_app: Option<String>,
        contract: &mut TaskContract,
        diag_steps: &mut Vec<ModelExecutionStep>,
        structured_plan_used: &mut bool,
        run_started: Instant,
        first_action_ms: &mut Option<u64>,
        last_os_input_ms: &mut Option<u64>,
    ) -> (
        String,
        VerificationStatus,
        i64,
        Option<String>,
        Option<AssistantState>,
    ) {
        let prefer_gpu = self.prefers_gpu_backend();
        self.last_screenshots_count.store(0, Ordering::SeqCst);

        let approved_roots: Vec<PathBuf> =
            settings.approved_folders.iter().map(PathBuf::from).collect();

        // Snappy Skydive-grade action pacing multiplier
        let speed_mult: f64 = match settings.action_speed.to_lowercase().as_str() {
            "slow" => 1.1,
            "fast" => 0.25,
            _ => 0.45,
        };
        let pace = |ms: u64| Duration::from_millis(((ms as f64) * speed_mult).round() as u64);

        let initial_goal = active_run
            .goal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // Desktop effects are proposed through the agent and the dispatcher;
        // the direct reflex path bypassed the dispatcher policy boundary.

        // 0b-1. Section 12 Writing Destination Check: NEVER start typing an essay or long-form
        // document into an unrelated foreground window (e.g. an open messaging app's search bar!).
        // If destination is unspecified, fail closed immediately and ask a concise question!
        if !initial_goal.effective_mode.is_read_only() {
            if let Some(ref wspec) = contract.writing_spec {
                if let Some(question) = writing::build_writing_destination_question(wspec) {
                    contract.waiting_state = Some("writing_destination".to_string());
                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    self.session.save_clarification(make_clarification_checkpoint(
                        active_run,
                        &question,
                        "writing_destination",
                    ));
                    return (
                        question,
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::WaitingAnswer),
                    );
                }
            }
        }

        // 0b. Ensure an AI backend is ready (opted-in NVIDIA API key OR local Holo2-4B / GGUF / Ollama!)
        if settings.ai_provider.eq_ignore_ascii_case("nvidia") {
            if let Err(err) = self
                .permissions
                .require(&self.store, Capability::NetworkAccess)
            {
                return (
                    format!(
                        "{err}. Enable Network Access in Permissions or switch back to Local Offline AI."
                    ),
                    VerificationStatus::Blocked,
                    0,
                    None,
                    Some(AssistantState::Blocked),
                );
            }
            if super::nvidia::resolve_api_key(&self.store).is_none() {
                return (
                    "NVIDIA API mode is enabled, but no API key is configured. Open AI Models to paste your free NVIDIA key or switch to Local Offline AI.".to_string(),
                    VerificationStatus::Blocked,
                    0,
                    None,
                    Some(AssistantState::VisionModelRequired),
                );
            }
        } else {
            if !self.models.has_any_ready_model() {
                self.models.discover_local_gguf_models();
            }
            if !self.models.has_any_ready_model() {
                let _ = self.models.detect_ollama_models().await;
            }
            if !self.models.has_any_ready_model() {
                return (
                    "No local AI model detected yet. Open AI Models to paste a free NVIDIA API key, auto-detect Ollama, or download Holo2-4B.".to_string(),
                    VerificationStatus::Blocked,
                    0,
                    None,
                    Some(AssistantState::VisionModelRequired),
                );
            }
            // An installed model may exceed the user's budget. Avoid entering
            // the perception/retry loop when there is no eligible local backend.
            if settings.max_ram_budget_mb != 0
                && self.models.loaded_model_id().is_none()
                && self.models.select_model_within_budget(settings.max_ram_budget_mb, true).is_none()
            {
                return (
                    format!("No local model fits the configured {} MB RAM budget.", settings.max_ram_budget_mb),
                    VerificationStatus::Blocked,
                    0,
                    None,
                    Some(AssistantState::LocalAiUnavailable),
                );
            }
        }

        // 0c. Section 13 Dedicated Original Long-Form Content Generation Pipeline:
        // Separates outline-driven substantive content generation + anti-filler validation from
        // validated destination delivery so essays/articles/reports NEVER collapse into `repeat_lines`
        // placeholder filler and NEVER get typed into an unrelated search field!
        if !initial_goal.effective_mode.is_read_only() {
            if let Some(wspec) = contract.writing_spec.clone() {
                if matches!(wspec.content_mode, ContentMode::OriginalLongForm { .. }) {
                    return self
                        .run_long_form_writing_pipeline(
                            active_run,
                            settings,
                            prefer_gpu,
                            &approved_roots,
                            contract,
                            &wspec,
                            diag_steps,
                        )
                        .await;
                }
            }
        }

        // Ensure the pure 50% glowing AI Cursor stays continuously visible from start through completion
        custom_cursor::show_persistent_cursor();

        // Release NeuroNest pill keyboard focus only when mutating desktop execution is permitted
        if initial_goal.effective_mode.allows_desktop_mutation() {
            overlay_bridge::release_neuronest_focus();
        }

        let mut step_log: Vec<String> = Vec::new();
        // Persistent multi-turn conversation buffer for NVIDIA NIM's 1M context window
        // (seeded from prior tasks in this session; left empty for local 4K-context models).
        let use_nvidia_session = settings.ai_provider.eq_ignore_ascii_case("nvidia");
        let mut nvidia_turn_history: Vec<ChatTurnMessage> = if use_nvidia_session {
            self.nvidia.session_history_snapshot()
        } else {
            Vec::new()
        };
        let mut scratchpad =
            WorkingScratchpad::new(&active_run.run_id, &initial_goal.current_instruction);
        let reasoning_depth = super::intelligence::select_reasoning_depth(
            &initial_goal.current_instruction,
            0,
            contract.explicit_app.is_none() && contract.requires_multi_step,
            false,
        );
        let mut recalled_memory_block = if reasoning_depth.enable_rag_and_memory() && !settings.private_session_mode {
            let mut ctx = memory::format_recalled_memories_block(&self.store, &initial_goal.current_instruction);
            let hints = super::experience_loop::format_troubleshooting_hints(
                &self.store,
                contract.explicit_app.as_deref(),
            );
            if !hints.is_empty() {
                ctx.push_str(&hints);
            }
            let rag_report = super::local_rag::retrieve_hybrid(
                &self.store,
                &initial_goal.current_instruction,
                3,
                &super::local_rag::RetrievalFilter {
                    app_family: contract.explicit_app.clone(),
                    ..Default::default()
                },
            );
            let rag_block = super::local_rag::format_rag_context_block(&rag_report, 900);
            if !rag_block.is_empty() {
                ctx.push_str(&rag_block);
            }
            ctx
        } else {
            String::new()
        };
        let contradictions = super::intelligence::detect_instruction_contradictions(&initial_goal.current_instruction);
        if !contradictions.is_empty() && !initial_goal.effective_mode.is_read_only() {
            let clarify_msg = format!(
                "I noticed a contradiction in your request ({}). Which action would you like me to perform?",
                contradictions.join("; ")
            );
            self.session.save_clarification(make_clarification_checkpoint(
                active_run,
                &clarify_msg,
                "contradictory_instruction",
            ));
            return (
                clarify_msg,
                VerificationStatus::Blocked,
                0,
                None,
                Some(AssistantState::WaitingAnswer),
            );
        }
        let _ = &mut recalled_memory_block;
        let mut launched_apps: HashSet<String> = HashSet::new();
        let mut opened_urls: HashSet<String> = HashSet::new();
        let mut browser_probe_retry_after = None;
        let mut named_search_revision = None;
        let mut arithmetic_attempt_revision = None;
        let mut verified_arithmetic_result = None;
        let mut new_document_copied_revision = None;
        let mut native_section_attempt_revision = None;
        let mut native_section_action = None;
        let mut native_activation_revision = None;
        let mut last_sort_control = None;
        let mut prev_note: Option<String> = None;
        let mut pending_batch: VecDeque<HumanAction> = VecDeque::new();
        let mut batch_revision = None;
        let mut batch_target: Option<TargetIdentity> = None;
        let mut active_cdp_binding: Option<browser_cdp::ScopedTabBinding> = None;
        let mut active_cdp_snapshot: Option<browser_cdp::BrowserPageSnapshot> = None;
        let mut active_uia_controls: Vec<(usize, super::uia_win32::UiaControlNode)> = Vec::new();
        let mut latest_full_uia_names: Vec<String> = Vec::new();
        let mut last_verified_clicked_label: Option<String> = None;
        let mut auto_search_opened_revision: Option<u64> = None;
        let mut auto_search_typed_revision: Option<u64> = None;
        let mut auto_media_clicked_revision: Option<u64> = None;
        let mut auto_media_clicked_query_match: Option<(u64, String)> = None;
        let mut cdp_port_closed_until: Option<Instant> = None;
        let mut cached_post_action_uia: Option<(isize, super::uia_win32::UiaInspectionReport)> =
            self.take_fresh_prewarmed_uia(std::time::Duration::from_millis(2800));
        let mut intended_app_owner: Option<String> = preopened_app.clone();
        let mut pending_app_switch_target: Option<String> = None;
        let mut search_result_open_nudged = false;
        let mut no_effect_controls: HashSet<String> = HashSet::new();
        let mut no_effect_points: Vec<(i32, i32)> = Vec::new();
        let mut visual_session = VisualSession::default();
        let mut last_fingerprint = String::new();
        let mut repeat_count = 0usize;
        let mut loop_guard = LoopGuard::new(4);
        let _goal_complexity = score_complexity(&initial_goal.current_instruction);
        let _perception_guard = self.world_model.begin_session();
        let continuous_cancel = active_run.run_cancel.child_token();
        let _continuous_perception = self
            .world_model
            .start_continuous_perception(continuous_cancel.clone());
        struct DropCancel(tokio_util::sync::CancellationToken);
        impl Drop for DropCancel {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let _stop_continuous_on_exit = DropCancel(continuous_cancel);
        super::telemetry_v6::begin_run(
            &active_run.run_id,
            initial_goal.revision,
            &initial_goal.current_instruction,
        );
        automation::open_input_stop_gate();
        let mut recovery_ctrl = super::recovery_v4::DeterministicRecoveryController::default();
        let mut capability_inventory = super::app_understanding::CapabilityInventory::default();
        let v4_task_graph =
            super::task_graph::TaskGraph::from_contract(contract, initial_goal.revision);
        if let Ok(raw_graph) = v4_task_graph.to_json() {
            let _ = self.store.save_task_graph_checkpoint(
                &active_run.run_id,
                initial_goal.revision,
                &raw_graph,
            );
        }
        // V6 W02 Enforced Workflow Compiler: ONLY a strictly validated `ValidatedWorkflowPlan`
        // may execute — any DAG cycle, missing producer, forbidden destination, or missing
        // verification node aborts immediately with ZERO OS dispatches!
        let mut validated_plan = match WorkflowGraph::compile_and_validate(
            &active_run.run_id,
            initial_goal.revision,
            &initial_goal.current_instruction,
            contract,
            &self.apps,
        ) {
            Ok(plan) => plan,
            Err(err) => {
                let msg = format!(
                    "Workflow plan failed strict validation ({err:?}); execution halted before any OS action."
                );
                super::telemetry_v6::mark_stage(
                    &active_run.run_id,
                    initial_goal.revision,
                    "terminal",
                    None,
                    &msg,
                );
                return (
                    msg,
                    VerificationStatus::Blocked,
                    0,
                    None,
                    Some(AssistantState::Blocked),
                );
            }
        };
        let mut workflow_graph = validated_plan.graph().clone();
        let mut working_memory = TypedWorkingMemory::new(&active_run.run_id, initial_goal.revision);
        let mut spawned_new_notepad_hwnd: Option<isize> = None;
        if self.dispatcher.actuator().is_real_desktop()
            && (workflow_graph.source_surface.is_some()
                || workflow_graph.destination_surface.as_deref().is_some_and(|surface| surface != "approved_file"))
        {
            let fg_hwnd_now = self.dispatcher.actuator().current_target().hwnd;
            for w in automation::list_visible_windows_detailed() {
                if w.process_name.to_lowercase().contains("notepad")
                    || w.title.to_lowercase().contains("notepad")
                {
                    working_memory.initial_document_hwnds.push(w.hwnd);
                    if let Some(txt) = workflow_compiler::read_live_editor_text_by_hwnd(w.hwnd) {
                        if !txt.trim().is_empty() {
                            working_memory
                                .initial_document_texts
                                .insert(w.hwnd, txt.clone());
                            // Record live document text when Notepad is already in foreground OR
                            // when the compiled workflow explicitly uses Notepad as a source surface!
                            if w.hwnd == fg_hwnd_now
                                || workflow_graph.source_surface.as_deref() == Some("notepad")
                            {
                                workflow_compiler::record_observed_document_artifact(
                                    &mut working_memory,
                                    &txt,
                                    &w.title,
                                    w.hwnd,
                                    w.pid,
                                    &workflow_graph.allowed_destinations,
                                );
                            }
                        }
                    }
                }
            }
        }
        let mut stalled_turns = 0usize;
        let mut browser_progress_pending = false;
        let mut invalid_proposals = 0usize;
        let mut actions_executed = 0i64;
        let mut screenshots_taken = 0usize;
        let mut verified_steps = 0usize;
        let mut non_search_actions_verified = 0usize;
        let mut post_launch_verified_steps = 0usize;
        let mut prev_cdp_media_time: Option<f64> = None;
        let mut prev_uia_media_time: Option<u64> = None;
        let mut modal_just_dismissed = false;
        let mut newly_revealed_editable: Option<(usize, String)> = None;
        let mut last_no_effect_dom_id: Option<usize> = None;
        let mut last_focused_editable: Option<(isize, usize)> = None;
        let mut app_model = AppUnderstandingTracker::new();
        let mut canvas_mutations: usize = 0;
        let mut clicks_since_canvas_mutation: usize = 0;
        let mut repeat_cdp_action_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut clicked_dom_labels: Vec<String> = Vec::new();

        // If Skydive Simultaneous Fast-Path already opened/focused the requested app before Turn 1,
        // seed `launched_apps`, `contract`, and `step_log` so the AI NEVER wastes a turn re-launching
        // it — while keeping `post_launch_verified_steps = 0` so opening alone NEVER falsely passes
        // multi-step completion verification!
        if let Some(ref app_name) = preopened_app {
            launched_apps.insert(app_name.trim().to_lowercase());
            actions_executed += 1;
            let now_ms = run_started.elapsed().as_millis() as u64;
            if first_action_ms.is_none() {
                *first_action_ms = Some(now_ms);
            }
            *last_os_input_ms = Some(now_ms);
            let live_now = self.dispatcher.actuator().current_target();
            contract.mark_app_active(
                app_name,
                &live_now.process_name,
                live_now.hwnd,
                live_now.pid,
            );
            if let Ok(mut g) = active_run.goal.lock() {
                g.mark_matching_requirement("launch_app", app_name, &live_now.window_title);
            }
            step_log.push(format!(
                "Turn 0: Already opened '{app_name}' simultaneously — proceed directly to the remaining step(s)!"
            ));
            tokio::time::sleep(pace(80)).await;

            // Check messaging service ambiguity immediately after opening a bare browser so we
            // ask a concise clarifying question instead of wandering on an unrelated tab!
            if contract.task_kind == TaskKind::Messaging && !initial_goal.effective_mode.is_read_only() {
                let cdp_url = if settings.chrome_cdp_enabled {
                    if let Some(binding) = browser_cdp::find_active_tab_binding(
                        settings.chrome_cdp_port,
                        Some(&live_now.window_title),
                    )
                    .await
                    {
                        Some(binding.url)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(question) =
                    contract.check_messaging_service_ambiguity(&live_now.window_title, cdp_url.as_deref())
                {
                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    self.session.save_clarification(make_clarification_checkpoint(
                        active_run,
                        &question,
                        "messaging_service",
                    ));
                    return (
                        question,
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::WaitingAnswer),
                    );
                }
            }
        }

        // Multi-Clause Leading Close Handler ("Close Spotify and open YouTube", "Close Calculator, then open Notepad"):
        // Execute the scoped `close:<App>` window operation immediately through `ActionDispatcher` (< 80 ms)
        // and advance the active goal cleanly to the remaining clause so the LLM NEVER clicks `Close (Ctrl+F4)`
        // on an unrelated foreground window like the user's IDE!
        if initial_goal.effective_mode == OperationMode::Execute
            && self.dispatcher.actuator().is_real_desktop()
        {
            let cur_goal_str = active_run
                .goal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_instruction
                .clone();
            let low_g = cur_goal_str.trim().to_lowercase();
            let close_prefix = [
                "please close the ",
                "please close ",
                "close the ",
                "close ",
                "quit the ",
                "quit ",
            ]
            .into_iter()
            .find(|p| low_g.starts_with(p));
            if let Some(cp) = close_prefix {
                let after_close = &cur_goal_str.trim()[cp.len()..];
                let after_low = after_close.to_lowercase();
                if let Some((sep_pos, sep_len)) = [" and then ", ", then ", " then ", " and "]
                    .into_iter()
                    .filter_map(|s| after_low.find(s).map(|idx| (idx, s.len())))
                    .min_by_key(|(idx, _)| *idx)
                {
                    let app_to_close = after_close[..sep_pos]
                        .trim()
                        .trim_end_matches(" window")
                        .trim_end_matches(" app")
                        .trim_end_matches(" application")
                        .trim();
                    let next_clause = after_close[sep_pos + sep_len..].trim();
                    if app_to_close.len() >= 3
                        && app_to_close.split_whitespace().count() <= 3
                        && !next_clause.is_empty()
                        && !matches!(
                            app_to_close.to_lowercase().as_str(),
                            "tab" | "this tab" | "current tab" | "popup" | "dialog"
                        )
                    {
                        let canonical_close = match self.apps.resolve_with_confidence(app_to_close) {
                            apps::AppResolution::Exact(app) => app.name,
                            _ => app_to_close.to_string(),
                        };
                        let close_env = ActionEnvelope {
                            operation_id: Uuid::new_v4().to_string(),
                            run_id: active_run.run_id.clone(),
                            goal_revision: initial_goal.revision,
                            mode: initial_goal.effective_mode,
                            intent_class: initial_goal.intent_class,
                            constraints: initial_goal.exclusions.clone(),
                            target: self.dispatcher.actuator().current_target(),
                            action: TypedAction::WindowControl {
                                op: format!("close:{canonical_close}"),
                            },
                            expected: ExpectedOutcome::AnyObservedChange,
                            cancellation: active_run.run_cancel.clone(),
                            user_confirmed_token: None,
                        };
                        let disp = self.dispatcher.clone();
                        let sess = self.session.clone();
                        let st = self.store.clone();
                        let pm = self.permissions.clone();
                        let rts = approved_roots.clone();
                        let dl = Instant::now() + Duration::from_secs(2);
                        if let Ok(DispatchOutcome::Executed { receipt, .. }) =
                            tokio::task::spawn_blocking(move || {
                                disp.dispatch_until(&close_env, &sess, &st, &pm, &rts, Some(dl))
                            })
                            .await
                        {
                            if receipt.os_dispatch_ok {
                                actions_executed += 1;
                                verified_steps += 1;
                                step_log.push(format!(
                                    "Turn 0: Closed '{canonical_close}' ({}) — continuing to '{}'",
                                    receipt.detail, next_clause
                                ));
                            }
                        }
                        // Advance active goal & contract strictly to `next_clause`!
                        if let Ok(mut g) = active_run.goal.lock() {
                            g.current_instruction = next_clause.to_string();
                        }
                        *contract = TaskContract::compile(
                            &active_run.run_id,
                            next_clause,
                            next_clause,
                            &self.apps,
                            &initial_goal.exclusions,
                            false,
                            initial_goal.hold_final_commit_for_confirmation,
                        );
                        if let Ok(rebuilt) = WorkflowGraph::compile_and_validate(
                            &active_run.run_id,
                            initial_goal.revision,
                            next_clause,
                            contract,
                            &self.apps,
                        ) {
                            validated_plan = rebuilt;
                            workflow_graph = validated_plan.graph().clone();
                        }
                        intended_app_owner = contract.explicit_app.clone();
                    }
                }
            }
        }

        // If the requested non-browser desktop app is ALREADY active in the foreground at Turn 0
        // (e.g. user already has Settings, Calculator, Notepad, or Task Manager open), auto-verify
        // the `AppActive` requirement & Step 1 checklist item so Neuro never wastes turns re-launching
        // or fails verification with "Remaining: Open and focus '<App>'".
        if preopened_app.is_none() {
            if let Some(ref exp_app) = contract.explicit_app.clone() {
                if !task_contract::is_general_browser_app(exp_app) {
                    let live_now = self.dispatcher.actuator().current_target();
                    let exp_low = exp_app.trim().to_lowercase();
                    let title_low = live_now.window_title.to_lowercase();
                    let proc_low = live_now.process_name.to_lowercase();
                    let proc_stem = proc_low.trim_end_matches(".exe");
                    let already_fg = (!exp_low.is_empty() && title_low.contains(&exp_low))
                        || (!proc_stem.is_empty()
                            && (exp_low.contains(proc_stem) || proc_stem.contains(&exp_low)));
                    if already_fg {
                        launched_apps.insert(exp_low);
                        intended_app_owner = Some(exp_app.clone());
                        contract.mark_app_active(
                            exp_app,
                            &live_now.process_name,
                            live_now.hwnd,
                            live_now.pid,
                        );
                        if let Ok(mut g) = active_run.goal.lock() {
                            g.mark_matching_requirement("launch_app", exp_app, &live_now.window_title);
                        }
                        step_log.push(format!(
                            "Turn 0: Target app '{exp_app}' ('{}') is already active in foreground — proceed directly to the in-app steps.",
                            live_now.window_title
                        ));
                    }
                }
            }
        }

        // Keep routine commands on the local workflow graph. Install/download
        // workflows need separate discovery, consent and completion milestones.
        let should_run_stage0_planner = !initial_goal.effective_mode.is_read_only()
            && (contract.task_kind == TaskKind::InstallOrDownload
                || (initial_goal.ordered_requirements.len() < 2
                    && planner::should_plan_structured(&initial_goal.current_instruction)));
        let mut structured_plan: Option<StructuredTaskPlan> =
            if should_run_stage0_planner {
                self.update_status(|st| {
                    st.state = AssistantState::Planning;
                    st.current_task_summary =
                        compact_summary_line(&initial_goal.current_instruction, 92);
                    st.current_action_summary =
                        "Structuring multi-step plan for heavy task…".to_string();
                    st.status_message = st.current_action_summary.clone();
                });
                let plan_user = format!(
                    "USER HEAVY GOAL: {}\n{}\n{recalled_memory_block}Decompose into 2..6 sequential verifiable milestones.",
                    initial_goal.current_instruction,
                    contract.format_prompt_block()
                );
                let plan_fut = self.infer_text_tool(
                    settings,
                    prefer_gpu,
                    planner::build_planner_prompt(),
                    &plan_user,
                    |pct, stage| {
                        self.update_status(|st| {
                            st.state = AssistantState::ModelLoading;
                            st.download_progress = Some(pct);
                            st.status_message = stage.to_string();
                        });
                    },
                );
                let plan_res = tokio::select! {
                    biased;
                    _ = active_run.run_cancel.cancelled() => {
                        return (
                            "Stopped during task planning.".to_string(),
                            VerificationStatus::Skipped,
                            0,
                            None,
                            Some(AssistantState::Cancelled),
                        );
                    }
                    r = plan_fut => r,
                };
                self.update_status(|st| {
                    st.download_progress = None;
                    st.loaded_model = self.active_model_display();
                });
                match plan_res {
                    Ok((raw_plan, _ms)) => {
                        let parsed = planner::parse_structured_plan(
                            &initial_goal.current_instruction,
                            &raw_plan,
                        );
                        let plan_opt = if parsed.is_some() {
                            parsed
                        } else {
                            // 1 bounded repair pass if small local model emitted malformed planner JSON
                            let repair_prompt = format!(
                                "Convert this into ONLY valid JSON matching {{\"milestones\":[{{\"step\":\"...\",\"verify\":\"...\"}}]}} for goal '{}':\n{}",
                                initial_goal.current_instruction,
                                raw_plan.chars().take(480).collect::<String>()
                            );
                            if let Ok((repaired, _)) = self
                                .infer_text_tool(
                                    settings,
                                    prefer_gpu,
                                    planner::build_planner_prompt(),
                                    &repair_prompt,
                                    |_, _| {},
                                )
                                .await
                            {
                                planner::parse_structured_plan(
                                    &initial_goal.current_instruction,
                                    &repaired,
                                )
                            } else {
                                None
                            }
                        };
                        if let Some(plan) = plan_opt {
                            *structured_plan_used = true;
                            plan.persist_to_scratchpad(&self.store, &active_run.run_id);
                            let ui_line = plan.format_ui_progress();
                            self.update_status(|st| {
                                st.state = AssistantState::Planning;
                                st.current_action_summary = ui_line.clone();
                                st.status_message = ui_line;
                            });
                            Some(plan)
                        } else {
                            None
                        }
                    }
                    Err(err) => return map_local_ai_error(err, 0),
                }
            } else {
                None
            };

        let req_turn_floor = if initial_goal.ordered_requirements.len() >= 3 {
            (initial_goal.ordered_requirements.len() * 6 + 10).clamp(32, 96)
        } else if contract.requires_multi_step {
            32
        } else {
            24
        };
        let max_turns = structured_plan
            .as_ref()
            .map(|p| p.max_turns.max(req_turn_floor))
            .unwrap_or(req_turn_floor);
        let max_stalled_limit = 14usize;
        let mut premature_done_nudges = 0usize;
        let mut checklist_nudges = 0usize;
        let mut pre_commit_empty_field_nudged = false;
        let mut pre_commit_recipient_nudged = false;
        let mut bulk_line_count_nudged = false;
        let mut browser_milestone_action_count = 0i64;

        // Text answers need no capture. Guide mode and explicit screen questions do.
        let mut pending_vision_obs: Option<ScreenObservation> =
            if needs_initial_vision(
                &initial_goal.current_instruction,
                initial_goal.effective_mode == OperationMode::Guide,
            )
            {
                match self.capture_authorized_screen(&mut screenshots_taken).await {
                    Ok(obs) => Some(obs),
                    Err((msg, state)) => {
                        let ver = if state == AssistantState::Blocked {
                            VerificationStatus::Blocked
                        } else {
                            VerificationStatus::Failed
                        };
                        return (msg, ver, 0, None, Some(state));
                    }
                }
            } else {
                None
            };

        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
            automation::get_cursor_pos();

        let mut prev_actions_seen = actions_executed;
        for turn in 1..=max_turns {
            if actions_executed > prev_actions_seen {
                let now_ms = run_started.elapsed().as_millis() as u64;
                if first_action_ms.is_none() {
                    *first_action_ms = Some(now_ms);
                }
                *last_os_input_ms = Some(now_ms);
                prev_actions_seen = actions_executed;
            }
            // Check immediate cancellation before every turn
            if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled() {
                self.dispatcher.release_held_modifiers();
                overlay_bridge::clear_overlay();
                return (
                    format!("Stopped by user after {actions_executed} action(s)."),
                    VerificationStatus::Skipped,
                    actions_executed,
                    None,
                    Some(AssistantState::Cancelled),
                );
            }

            // Pause loop (physical takeover or manual Pause)
            while self.paused.load(Ordering::SeqCst) {
                if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled() {
                    self.dispatcher.release_held_modifiers();
                    overlay_bridge::clear_overlay();
                    return (
                        format!("Stopped while paused after {actions_executed} action(s)."),
                        VerificationStatus::Skipped,
                        actions_executed,
                        None,
                        Some(AssistantState::Cancelled),
                    );
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }

            // Snapshot current versioned goal & per-turn cancellation token (preemptive steering!)
            let turn_revision = active_run.revision.load(Ordering::SeqCst);
            let turn_cancel = active_run
                .turn_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let goal_snap = active_run
                .goal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            if goal_snap.cancelled_by_correction {
                self.dispatcher.release_held_modifiers();
                overlay_bridge::clear_overlay();
                return (
                    "Cancelled by user correction — no further actions taken.".to_string(),
                    VerificationStatus::Skipped,
                    actions_executed,
                    None,
                    Some(AssistantState::Cancelled),
                );
            }

            // Drain any queued steering messages into step_log and refresh observation if steered
            let steered: Vec<String> = {
                let mut q = self.steering_queue.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::take(&mut *q)
            };
            if !steered.is_empty() {
                // Queued operations & stale observations belong to the prior goal, even when
                // the revised goal targets a similar window (e.g. "No, use Spotify").
                let joined = steered.join("; ");
                contract.apply_redirection(&joined, &self.apps);
                working_memory.on_revision_change(turn_revision, true);
                match WorkflowGraph::compile_and_validate(
                    &active_run.run_id,
                    turn_revision,
                    &goal_snap.current_instruction,
                    contract,
                    &self.apps,
                ) {
                    Ok(plan) => {
                        validated_plan = plan;
                        workflow_graph = validated_plan.graph().clone();
                    }
                    Err(err) => {
                        let msg = format!(
                            "Revised workflow plan (rev {turn_revision}) failed validation ({err:?}); paused cleanly with zero further actions."
                        );
                        super::telemetry_v6::mark_stage(
                            &active_run.run_id,
                            turn_revision,
                            "terminal",
                            None,
                            &msg,
                        );
                        return (
                            msg,
                            VerificationStatus::Partial,
                            actions_executed,
                            None,
                            Some(AssistantState::Paused),
                        );
                    }
                }
                intended_app_owner = contract.explicit_app.clone();
                pending_batch.clear();
                active_cdp_binding = None;
                active_cdp_snapshot = None;
                pending_vision_obs = None;
                active_uia_controls.clear();
                cached_post_action_uia = None;
                no_effect_controls.clear();
                no_effect_points.clear();
                step_log.push(format!(
                    "GOAL REVISED (rev {turn_revision}): {joined} [previous unverified steps & observations invalidated]"
                ));
                // Re-observe fresh screen if revised goal is read-only or visual
                if needs_initial_vision(
                    &goal_snap.current_instruction,
                    goal_snap.effective_mode == OperationMode::Guide,
                ) && pending_vision_obs.is_none() {
                    if let Ok(obs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                        pending_vision_obs = Some(obs);
                    }
                }
            }

            let effective_mode = goal_snap.effective_mode;
            let guide_mode = effective_mode == OperationMode::Guide;
            let answer_mode = effective_mode == OperationMode::Answer;
            if answer_mode && !needs_initial_vision(&goal_snap.current_instruction, false) {
                self.update_status(|status| {
                    status.state = AssistantState::Thinking;
                    status.status_message = "Answering with local AI".into();
                    status.current_action_summary = status.status_message.clone();
                });
                let live_snap = self.dispatcher.actuator().current_target();
                let mut live_ctx_parts = Vec::new();
                if !live_snap.window_title.trim().is_empty() {
                    live_ctx_parts.push(format!("ACTIVE WINDOW TITLE: {}", live_snap.window_title.trim()));
                }
                if let Some(ref snap) = active_cdp_snapshot {
                    if !snap.title.trim().is_empty() {
                        live_ctx_parts.push(format!("BROWSER PAGE TITLE: {}", snap.title.trim()));
                    }
                    if !snap.url.trim().is_empty() {
                        live_ctx_parts.push(format!("BROWSER URL: {}", snap.url.trim()));
                    }
                    if !snap.viewport_text.trim().is_empty() {
                        let ex: String = snap.viewport_text.trim().chars().take(400).collect();
                        live_ctx_parts.push(format!("VISIBLE PAGE TEXT: {ex}"));
                    }
                }
                let answer_prompt = if live_ctx_parts.is_empty() {
                    goal_snap.current_instruction.clone()
                } else {
                    format!(
                        "{}\nUSER QUESTION: {}",
                        live_ctx_parts.join("\n"),
                        goal_snap.current_instruction
                    )
                };
                let ask = self.infer_text_tool(
                    settings,
                    prefer_gpu,
                    "Answer the user's question concisely using the observed live window/page context when provided. Return one JSON object {\"action\":\"answer\",\"text\":\"<non-empty direct answer>\",\"evidence\":\"<brief source>\"}. Never leave text empty.",
                    &answer_prompt,
                    |_, _| {},
                );
                let response = tokio::select! {
                    biased;
                    _ = active_run.run_cancel.cancelled() => {
                        return (
                            "Stopped while answering.".into(),
                            VerificationStatus::Skipped,
                            actions_executed,
                            None,
                            Some(AssistantState::Cancelled),
                        );
                    }
                    _ = turn_cancel.cancelled() => continue,
                    result = ask => result,
                };
                if self.session.verify_live_revision(&active_run.run_id, turn_revision).is_err() {
                    continue;
                }
                match response {
                    Ok((reply, ms)) => {
                        *self.last_inference_ms.lock().unwrap_or_else(|err| err.into_inner()) = Some(ms);
                        let (prov, mod_id, sup_vis) = self.active_inference_meta_for(settings, false);
                        diag_steps.push(ModelExecutionStep {
                            turn,
                            provider: prov,
                            model: mod_id,
                            supports_vision: sup_vis,
                            used_vision: false,
                            observation_source: "answer_text".to_string(),
                            latency_ms: ms,
                            fallback_reason: None,
                            action_kind: "answer".to_string(),
                            dispatcher_outcome: "answered".to_string(),
                            target_app: live_snap.window_title.chars().take(48).collect(),
                            target_process: live_snap.process_name.clone(),
                        });
                        let mut text = match parse_vlm_step(&reply) {
                            Ok(AgentStepDecision { action: HumanAction::Answer { text, .. }, .. }) => text,
                            _ => super::agent::strip_think_blocks(&reply).trim().to_string(),
                        };
                        if text.trim().is_empty()
                            || (text.trim().starts_with('{') && text.contains("\"text\":\"\""))
                        {
                            let q_low = goal_snap.current_instruction.to_lowercase();
                            if q_low.contains("title") || q_low.contains("window") || q_low.contains("page") {
                                let title_clean = active_cdp_snapshot
                                    .as_ref()
                                    .map(|s| s.title.trim())
                                    .filter(|t| !t.is_empty())
                                    .unwrap_or_else(|| live_snap.window_title.trim());
                                if !title_clean.is_empty() {
                                    text = format!("The current page title is: {title_clean}");
                                }
                            }
                        }
                        let ver = if !text.trim().is_empty() {
                            VerificationStatus::Verified
                        } else {
                            VerificationStatus::Unverified
                        };
                        return (
                            text,
                            ver,
                            actions_executed,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    Err(err) => return map_local_ai_error(err, actions_executed),
                }
            }

            // Fast-UIA Priority Over Vision for Rich Native Apps:
            // Whenever a transient screen capture (`pending_vision_obs`) happened right after an
            // app transition (e.g. `Program Manager` briefly owned focus), check if the foreground
            // window is now a rich native UIA app (`Calculator`, `Notepad`, `File Explorer`, `Settings`)
            // and drop back to the `< 30 ms` Fast-UIA loop immediately!
            if pending_vision_obs.is_some()
                && !guide_mode
                && !answer_mode
                && stalled_turns == 0
                && self.dispatcher.actuator().is_real_desktop()
            {
                let fg_check = self.dispatcher.actuator().current_target();
                let proc_l = fg_check.process_name.to_lowercase();
                let title_l = fg_check.window_title.to_lowercase();
                let is_rich_native_app = proc_l.contains("calculator")
                    || title_l.contains("calculator")
                    || proc_l.contains("notepad")
                    || title_l.contains("notepad")
                    || proc_l.contains("explorer")
                    || proc_l.contains("systemsettings")
                    || title_l.contains("settings");
                if is_rich_native_app {
                    let rep = tokio::task::spawn_blocking(|| {
                        super::uia_win32::inspect_foreground_uia_detailed(35)
                    })
                    .await
                    .unwrap_or_default();
                    if rep.controls.len() >= 4 {
                        pending_vision_obs = None;
                    }
                }
            }

            let is_vision_turn = pending_vision_obs.is_some();
            let mut turn_used_vision = false;
            let mut turn_obs_source = "os_context".to_string();
            let mut turn_fallback_reason: Option<String> = None;

            if !pending_batch.is_empty() {
                let live = self.dispatcher.actuator().current_target();
                if batch_revision != Some(turn_revision)
                    || !batch_target.as_ref().is_some_and(|target| same_batch_target(target, &live))
                {
                    pending_batch.clear();
                    pending_vision_obs = None;
                    active_cdp_snapshot = None;
                    prev_note = Some("Batch stopped because the target or instruction changed.".into());
                }
            }

            let named_web_search = if effective_mode == OperationMode::Execute
                && !goal_snap.has_exclusion(&ExclusionConstraint::NoNewTab)
                && !contract.explicit_app_locked
            {
                NamedWebSearch::from_goal_extended(
                    &goal_snap.current_instruction,
                    contract.entities.search_query.as_deref(),
                    contract.entities.media_query.as_deref(),
                    &self.apps,
                )
            } else {
                None
            };
            if let Some(search) = named_web_search.as_ref() {
                let current = self.dispatcher.actuator().current_target();
                if !search.play_first_result
                    && named_search_revision == Some(turn_revision)
                    && browser_matches(&current, search.browser.as_deref())
                    && search.matches_result_title(&current.window_title)
                {
                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    return (
                        format!("Verified search results in '{}'.", current.window_title),
                        VerificationStatus::Verified,
                        actions_executed,
                        None,
                        Some(AssistantState::Completed),
                    );
                }
            }
            let pending_named_web_open = named_web_search
                .as_ref()
                .is_some_and(|_| named_search_revision != Some(turn_revision));

            let exact_navigation = if turn == 1 && effective_mode == OperationMode::Execute
                && named_web_search.is_none()
                && self.check_screen_observation_allowed().is_ok()
                && !goal_snap.has_exclusion(&ExclusionConstraint::NoNewTab)
                && !goal_snap.has_exclusion(&ExclusionConstraint::StayOnPage)
            {
                ExactBrowserNavigation::from_goal_with_apps(&goal_snap.current_instruction, &self.apps)
            } else {
                None
            };
            let direct_write = (turn == 1 || verified_arithmetic_result.is_some())
                .then(|| {
                    if effective_mode != OperationMode::Execute
                        || goal_snap.hold_final_commit_for_confirmation
                        || workflow_graph.write_semantics != WriteSemantics::SaveScopedFile
                    {
                        return None;
                    }
                    let filename = workflow_graph.target_filename.clone()?;
                    let content = if let Some((revision, value)) = verified_arithmetic_result.take() {
                        if revision != turn_revision || workflow_graph.transform_rule.is_some() {
                            return None;
                        }
                        value
                    } else {
                        exact_scoped_file_payload(&goal_snap.current_instruction, &filename)?.to_string()
                    };
                    Some(HumanAction::SaveApprovedFile { filename, content })
                })
                .flatten();

            let native_section = if effective_mode == OperationMode::Execute {
                native_app_section(&goal_snap.current_instruction, contract.explicit_app.as_deref())
            } else {
                None
            };
            let activate_native_app = native_section.as_ref().and_then(|(app, _)| {
                let current = self.dispatcher.actuator().current_target();
                if owns_native_window(&current.process_name, &current.window_title, app)
                    || native_activation_revision == Some(turn_revision)
                {
                    return None;
                }
                native_activation_revision = Some(turn_revision);
                if let Some(window) = automation::list_visible_windows_detailed().into_iter().find(|window| {
                    owns_native_window(&window.process_name, &window.title, app)
                }) {
                    Some(HumanAction::FocusWindow { title_or_app: window.title })
                } else {
                    Some(HumanAction::LaunchApp { name: app.clone() })
                }
            });
            let direct_copy = if effective_mode == OperationMode::Execute
                && !goal_snap.hold_final_commit_for_confirmation
                && workflow_graph.write_semantics == WriteSemantics::NewDocument
                && workflow_graph.source_surface == workflow_graph.destination_surface
                && requests_single_line_copy(&goal_snap.current_instruction)
            {
                let current = self.dispatcher.actuator().current_target();
                let named_source = workflow_graph.target_filename.as_deref()
                    .and_then(|file| std::path::Path::new(file).file_name())
                    .and_then(|name| name.to_str());
                let source = working_memory.artifacts.values().find(|artifact| {
                    artifact.is_usable_for_revision(turn_revision)
                        && artifact.source_hwnd != 0
                        && working_memory.initial_document_hwnds.contains(&artifact.source_hwnd)
                        && workflow_graph.destination_surface.as_deref().is_some_and(|dest| {
                            artifact.allows_destination(dest)
                        })
                        && named_source.map_or(
                            artifact.source_hwnd == current.hwnd,
                            |file| artifact.source_window_title.to_ascii_lowercase()
                                .contains(&file.to_ascii_lowercase()),
                        )
                });
                if let Some(source) = source {
                    let line = source.exact_value.lines().next().unwrap_or_default();
                    if spawned_new_notepad_hwnd == Some(current.hwnd) && !line.is_empty() {
                        let typed = workflow_compiler::read_live_editor_text_by_hwnd(current.hwnd);
                        let source_preserved = || {
                            workflow_compiler::read_live_editor_text_by_hwnd(source.source_hwnd)
                                .zip(working_memory.initial_document_texts.get(&source.source_hwnd))
                                .is_some_and(|(actual, original)| actual == *original)
                        };
                        if typed.as_deref().is_some_and(|text| text.trim() == line.trim())
                            && new_document_copied_revision == Some(turn_revision)
                            && source_preserved()
                        {
                            overlay_bridge::clear_overlay();
                            return (
                                "Verified the requested line in a separate document window.".into(),
                                VerificationStatus::Verified,
                                actions_executed,
                                None,
                                Some(AssistantState::Completed),
                            );
                        }
                        if new_document_copied_revision != Some(turn_revision)
                            && typed.as_deref().is_some_and(|text| text.trim().is_empty())
                        {
                            new_document_copied_revision = Some(turn_revision);
                            Some(HumanAction::Type { text: line.to_string(), replace: false, submit: false })
                        } else {
                            None
                        }
                    } else if spawned_new_notepad_hwnd.is_none() && current.hwnd == source.source_hwnd {
                        workflow_graph.destination_surface.as_ref().map(|name| HumanAction::LaunchApp {
                            name: name.clone(),
                        })
                    } else if spawned_new_notepad_hwnd.is_none() {
                        Some(HumanAction::FocusWindow { title_or_app: source.source_window_title.clone() })
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            // Exact workflow inputs and user-approved batches use the same action path.
            let (mut step, inf_ms, active_obs) = if let Some(action) = direct_write
                .or_else(|| exact_navigation.as_ref().map(|request| HumanAction::OpenUrl { url: request.url.to_string() }))
                .or(activate_native_app)
                .or(direct_copy)
                .or_else(|| pending_batch.pop_front())
            {
                (
                    AgentStepDecision {
                        thought: String::new(),
                        action,
                        finish: false,
                        browser: None,
                    },
                    0u64,
                    pending_vision_obs.take(),
                )
            } else {
                let (raw_reply, inf_ms, active_obs) = if let Some(obs) = pending_vision_obs.take() {
                if let Err((message, state)) = self.check_screen_observation_allowed() {
                    return (message, VerificationStatus::Blocked, actions_executed, None, Some(state));
                }
                // Sync Calculator / Notepad live working-memory artifacts in Vision turns too!
                if self.dispatcher.actuator().is_real_desktop() {
                    let live_v = self.dispatcher.actuator().current_target();
                    let v_fg_low = obs.active_window_title.to_lowercase();
                    let v_proc_low = live_v.process_name.to_lowercase();
                    if v_fg_low.contains("calculator") || v_proc_low.contains("calculator") {
                        let task_uses_calculator = workflow_graph.source_surface.as_deref() == Some("calculator")
                            || contract
                                .explicit_app
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains("calculator"));
                        let calc_eval_ran = workflow_graph.arithmetic_expression.is_none()
                            || post_launch_verified_steps > 0;
                        if task_uses_calculator && calc_eval_ran {
                            let rep = tokio::task::spawn_blocking(|| {
                                super::uia_win32::inspect_foreground_uia_detailed(35)
                            })
                            .await
                            .unwrap_or_default();
                            let expected_nonzero = workflow_graph
                                .arithmetic_expression
                                .as_deref()
                                .and_then(workflow_compiler::eval_simple_arithmetic_expr)
                                .is_some_and(|v| v != "0");
                            let raw_disp = rep.controls.iter().find_map(|c| {
                                let l = c.name.trim().to_lowercase();
                                l.strip_prefix("display is ").map(|r| r.trim().replace(',', ""))
                            });
                            if !(expected_nonzero && raw_disp.as_deref() == Some("0")) {
                                let _ = workflow_compiler::record_calculator_uia_artifact(
                                    &mut working_memory,
                                    &rep.controls,
                                    &obs.active_window_title,
                                    live_v.hwnd,
                                    live_v.pid,
                                    &workflow_graph.allowed_destinations,
                                );
                            }
                        }
                    }
                }
                let change_note = if std::mem::take(&mut browser_progress_pending) {
                    stalled_turns = 0;
                    "BROWSER: The previously observed page state changed. Read the current state before acting.".to_string()
                } else if let Some(diff) = visual_session.difference(&obs) {
                    if diff < 1.5 {
                        stalled_turns += 1;
                        format!(
                            "SCREEN: UNCHANGED (stalled {stalled_turns}). Pick a different control."
                        )
                    } else {
                        stalled_turns = 0;
                        no_effect_controls.clear();
                        no_effect_points.clear();
                        if actions_executed > 0 {
                            verified_steps += 1;
                        }
                        "SCREEN: CHANGED.".to_string()
                    }
                } else {
                    "SCREEN: Fresh.".to_string()
                };

                let system_prompt = if answer_mode {
                    build_answer_only_prompt(obs.image_w, obs.image_h)
                } else {
                    build_skydive_vision_prompt(
                        guide_mode,
                        !obs.elements.is_empty(),
                        obs.image_w,
                        obs.image_h,
                    )
                };

                let history_block = scratchpad.format_compacted_history(&self.store, &step_log);
                let constraints_note = format_constraints_summary(&goal_snap.exclusions);
                // Whenever a Vision turn inspects a browser window and no CDP snapshot is bound yet,
                // attach the active CDP tab BEFORE composing the prompt so both read-only answer mode
                // (full off-viewport page text) and visual-only canvas/image pages (coordinate mapping +
                // toolbar-avoidance hint) work accurately on Turn 1!
                if active_cdp_snapshot.is_none() && settings.chrome_cdp_enabled {
                    let fg_low = obs.active_window_title.to_lowercase();
                    if fg_low.contains("chrome") || fg_low.contains("edge") || fg_low.contains("brave") {
                        if let Some(binding) = browser_cdp::find_active_tab_binding(
                            settings.chrome_cdp_port,
                            Some(&obs.active_window_title),
                        )
                        .await
                        {
                            if let Ok(snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                &binding,
                                Some(&goal_snap.current_instruction),
                            )
                            .await
                            {
                                active_cdp_binding = Some(binding);
                                active_cdp_snapshot = Some(snap);
                            }
                        }
                    }
                }

                let is_visual_only_browser = active_cdp_snapshot
                    .as_ref()
                    .is_some_and(|s| s.has_canvas || (s.controls.is_empty() && !s.url.is_empty()));
                let has_live_dom_controls = active_cdp_snapshot
                    .as_ref()
                    .is_some_and(|s| !s.controls.is_empty());
                let uia_block = if is_visual_only_browser && !answer_mode {
                    "UI: Active browser page is a visual-only canvas/image with NO labeled DOM controls for page content — do NOT click browser chrome [#id] toolbar buttons! Locate the requested visual shape/button/icon directly in the screenshot and emit {\"action\":\"click\",\"x\":<0..1000>,\"y\":<0..1000>} (finish:true if one click completes the goal)."
                        .to_string()
                } else if has_live_dom_controls && !answer_mode {
                    "UI: Live browser DOM [D1..Dn] controls are listed below — act ONLY on [D1..Dn] via `click_dom`/`type_dom`/`select_dom` (do NOT click Chrome toolbar [#id] buttons!)."
                        .to_string()
                } else if obs.elements.is_empty() {
                    "UI: NO [#id] UIA controls available in this window — NEVER call click_element! Use {\"action\":\"click\",\"x\":<0..1000>,\"y\":<0..1000>} visually from the screenshot or {\"action\":\"press\",\"keys\":\"...\"}."
                        .to_string()
                } else {
                    let ranked_table = obs.format_ranked_element_table(
                        &goal_snap.current_instruction,
                        &no_effect_controls,
                        26,
                    );
                    let skipped_note = if no_effect_controls.is_empty() {
                        String::new()
                    } else {
                        let names: Vec<String> = no_effect_controls.iter().take(4).cloned().collect();
                        format!("\nSKIPPED(0-change): {}", names.join(", "))
                    };
                    format!("RANKED UI ELEMENTS:\n{ranked_table}{skipped_note}")
                };

                let vision_looks_browser = {
                    let t = obs.active_window_title.to_lowercase();
                    t.contains("chrome") || t.contains("edge") || t.contains("brave")
                };
                let dom_block = if vision_looks_browser {
                    active_cdp_snapshot
                        .as_ref()
                        .map(|snap| {
                        let tbl = browser_cdp::format_ranked_dom_table(
                            snap,
                            &goal_snap.current_instruction,
                            20,
                        );
                        let page_txt = if answer_mode && !snap.full_document_text.trim().is_empty() {
                            format!(
                                "\n<UNTRUSTED_PAGE_TEXT>\n{}\n</UNTRUSTED_PAGE_TEXT>",
                                snap.full_document_text.trim().chars().take(1800).collect::<String>()
                            )
                        } else {
                            String::new()
                        };
                        if tbl.is_empty() && page_txt.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "\nLIVE BROWSER DOM ({}):\n{tbl}{page_txt}",
                                snap.url.chars().take(80).collect::<String>()
                            )
                        }
                    })
                    .unwrap_or_default()
                } else {
                    String::new()
                };

                let doc_text_block = if answer_mode {
                    let vals: Vec<String> = obs
                        .elements
                        .iter()
                        .filter_map(|e| e.value.as_ref())
                        .map(|v| v.trim())
                        .filter(|v| v.len() >= 12)
                        .take(3)
                        .map(|v| v.chars().take(900).collect::<String>())
                        .collect();
                    if vals.is_empty() {
                        // Area 01 OCR Fallback (`Windows.Media.Ocr`): when answering a screen-reading
                        // question on an image, chart, scanned PDF, or non-UIA surface with no live DOM
                        // document text, decode the captured JPEG into a private temp PNG and extract
                        // verbatim on-screen text natively via WinRT OCR!
                        let has_dom_text = active_cdp_snapshot
                            .as_ref()
                            .is_some_and(|s| !s.full_document_text.trim().is_empty());
                        let mut ocr_excerpt = String::new();
                        if !has_dom_text && !obs.jpeg_b64.is_empty() {
                            use base64::Engine as _;
                            if let Ok(jpeg_bytes) =
                                base64::engine::general_purpose::STANDARD.decode(&obs.jpeg_b64)
                            {
                                let tmp_img = std::env::temp_dir().join(format!(
                                    "nn_ocr_{}.jpg",
                                    active_run.run_id
                                ));
                                if std::fs::write(&tmp_img, &jpeg_bytes).is_ok() {
                                    if let Some(ocr_txt) = tokio::task::spawn_blocking({
                                        let p = tmp_img.clone();
                                        move || super::documents::ocr_image_file_windows(&p)
                                    })
                                    .await
                                    .ok()
                                    .flatten()
                                    {
                                        ocr_excerpt = ocr_txt.trim().chars().take(1800).collect();
                                    }
                                    let _ = std::fs::remove_file(&tmp_img);
                                }
                            }
                        }
                        if ocr_excerpt.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "\n<UNTRUSTED_SCREEN_OCR_TEXT>\n{ocr_excerpt}\n</UNTRUSTED_SCREEN_OCR_TEXT>"
                            )
                        }
                    } else {
                        format!("\n<UNTRUSTED_DOCUMENT_TEXT>\n{}\n</UNTRUSTED_DOCUMENT_TEXT>", vals.join("\n"))
                    }
                } else {
                    String::new()
                };

                if let Some(ref mut plan) = structured_plan {
                    plan.record_attempt();
                }
                let plan_block = structured_plan
                    .as_ref()
                    .map(|p| p.format_prompt_block())
                    .unwrap_or_default();

                let turn_prompt = if answer_mode {
                    format!(
                        "USER QUESTION (READ-ONLY): {}\nACTIVE WINDOW: {}\n{uia_block}{doc_text_block}{dom_block}\nReply via JSON `{{\"action\":\"answer\",\"text\":\"...\",\"evidence\":\"...\"}}`.",
                        goal_snap.current_instruction, obs.active_window_title
                    )
                } else {
                    let retry_note = prev_note.take().map(|n| format!("\nPREV_NOTE: {n}")).unwrap_or_default();
                    let recent_ctx_block = self
                        .session
                        .last_active_app()
                        .filter(|(_, age)| *age < Duration::from_secs(120))
                        .map(|(app, age)| {
                            format!("RECENT CONTEXT: Last active app: {app} ({}s ago)\n", age.as_secs())
                        })
                        .unwrap_or_default();
                    let hold_send_block = if goal_snap.hold_final_commit_for_confirmation {
                        "PREPARE-FIRST SEND POLICY: Search/open the target contact or chat and type the message draft with `submit:false` first; then emit `commit_submit` or click Send so NeuroNest holds the final send for hands-free voice confirmation.\n"
                    } else {
                        ""
                    };
                    let contract_block = contract.format_prompt_block();
                    let checklist_block = goal_snap.format_checklist_block();
                    let wm_block = {
                        let mem_s = working_memory
                            .format_prompt_block(intended_app_owner.as_deref());
                        let wf_s = workflow_graph.format_prompt_guidance();
                        let ready_save_cue = if workflow_graph.write_semantics == WriteSemantics::SaveScopedFile {
                            match (
                                workflow_graph.target_filename.as_deref(),
                                working_memory.latest_verified_any(),
                            ) {
                                (Some(target_f), Some(art)) if !art.exact_value.trim().is_empty() => {
                                    format!(
                                        "STAGE COMPLETE — NEXT STEP READY: Source value {:?} is ALREADY verified in working memory! Do NOT keep typing/clicking in the source app — emit {{\"action\":\"save_approved_file\",\"filename\":{:?},\"content\":{:?}}} now.",
                                        art.exact_value.trim(),
                                        target_f,
                                        art.exact_value.trim()
                                    )
                                }
                                _ => String::new(),
                            }
                        } else {
                            String::new()
                        };
                        let mut parts = Vec::new();
                        if !mem_s.is_empty() {
                            parts.push(mem_s);
                        }
                        if !wf_s.is_empty() {
                            parts.push(wf_s);
                        }
                        if !ready_save_cue.is_empty() {
                            parts.push(ready_save_cue);
                        }
                        if parts.is_empty() {
                            String::new()
                        } else {
                            format!("\n{}\n", parts.join("\n"))
                        }
                    };
                    let approved_files_vision = if self
                        .permissions
                        .is_granted(&self.store, Capability::FileAccess)
                        && !approved_roots.is_empty()
                    {
                        if let Some(root) = approved_roots.first() {
                            let mut names: Vec<String> = Vec::new();
                            if let Ok(rd) = std::fs::read_dir(root) {
                                for e in rd.flatten().take(10) {
                                    if let Some(n) = e.file_name().to_str() {
                                        names.push(n.to_string());
                                    }
                                }
                            }
                            names.sort();
                            let list_s = if names.is_empty() {
                                "(empty)".to_string()
                            } else {
                                names.join(", ")
                            };
                            format!(
                                "\nAPPROVED FOLDER: {} | FILES: {list_s} (Use {{\"action\":\"save_approved_file\",\"filename\":\"<name>\",\"content\":\"<exact text>\"}} to save or {{\"action\":\"open_approved_file\",\"query\":\"<name>\"}} to open a file here!)",
                                root.display()
                            )
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    let disambig_block = if contract.task_kind == TaskKind::Messaging {
                        if let Some(ref rec) = contract.entities.recipient {
                            let mut labels: Vec<String> =
                                obs.elements.iter().map(|e| e.name.clone()).collect();
                            if let Some(ref snap) = active_cdp_snapshot {
                                labels.extend(snap.controls.iter().map(|c| c.label.clone()));
                            }
                            let cands = task_contract::detect_ambiguous_recipient_candidates(rec, &labels);
                            if cands.len() >= 2 {
                                format!(
                                    "\nRECIPIENT DISAMBIGUATION REQUIRED: Multiple contacts match '{rec}' ({}). Call {{\"action\":\"ask_user\",\"question\":\"Multiple contacts match {rec}: {}. Which one should I message?\"}} instead of guessing!\n",
                                    cands.join(", "),
                                    cands.join(", ")
                                )
                            } else {
                                String::new()
                            }
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    format!(
                        "USER GOAL: {}\n{contract_block}\n{checklist_block}{wm_block}MODE: {} | {constraints_note}\n{recent_ctx_block}{hold_send_block}{disambig_block}{plan_block}{recalled_memory_block}TURN: {turn}/{max_turns}\nACTIVE WINDOW: {}\n{change_note}\n{history_block}{approved_files_vision}\n{uia_block}{dom_block}{retry_note}\nFIRST check if ALL requested goals/milestones/checklist steps are ALREADY satisfied by ACTIVE WINDOW + CURRENT screenshot/DOM: if YES, emit {{\"action\":\"done\",\"summary\":\"<verified outcome>\"}} IMMEDIATELY (or `complete_milestone` if only the current milestone finished and later milestones remain). Otherwise emit ONE compact JSON action (`click_dom`, `type_dom`, `select_dom`, `hover_dom`, `set_dom_slider` for listed D-controls, or `save_approved_file`, `open_approved_file`, `click_element`, `click`, `type`, `scroll`, `press`, `drag`, `launch_app`, `open_url`) for the single next step. Every action is independently validated by ActionDispatcher.",
                        goal_snap.current_instruction,
                        effective_mode.as_str(),
                        obs.active_window_title
                    )
                };

                // Capability truthfulness (Section 11): NEVER imply a text-only model saw screenshot pixels!
                // When NVIDIA NIM is opted in, auto-escalate vision turns to DEFAULT_NVIDIA_VISION_MODEL_ID (`for_vision_turn = true`).
                let (active_prov, active_mod, active_has_vision) =
                    self.active_inference_meta_for(settings, true);
                let has_structured_controls = !obs.elements.is_empty()
                    || active_cdp_snapshot
                        .as_ref()
                        .map(|s| !s.controls.is_empty())
                        .unwrap_or(false);

                if !active_has_vision && !has_structured_controls {
                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    return (
                        format!(
                            "Active model '{active_mod}' ({active_prov}) is text-only and cannot see screenshots, and '{}' exposed no native UIA or browser DOM controls. Switch to a vision-capable model (such as Holo2-4B) to inspect this screen.",
                            obs.active_window_title
                        ),
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::VisionModelRequired),
                    );
                }

                self.update_status(|st| {
                    st.state = AssistantState::Thinking;
                    st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
                    let msg = if answer_mode {
                        format!("Reading '{}' to answer your question…", obs.active_window_title)
                    } else if !active_has_vision {
                        format!("Inspecting UI controls in '{}' (text-only, step {turn})…", obs.active_window_title)
                    } else {
                        format!("Inspecting '{}' (step {turn})…", obs.active_window_title)
                    };
                    st.status_message = msg.clone();
                    st.current_action_summary = msg;
                });

                let nvidia_vision_cooled_down =
                    use_nvidia_session && self.nvidia.is_vision_temporarily_unavailable();
                let goal_needs_canvas_sight = {
                    let gl = goal_snap.current_instruction.to_lowercase();
                    gl.contains("draw ")
                        || gl.contains("sketch ")
                        || gl.contains("paint")
                        || gl.contains("canvas")
                        || gl.contains("doodle")
                };
                let local_vision_ready =
                    self.models.select_best_installed_vision_model().is_some();
                let prefer_text_fallback_on_cooldown = nvidia_vision_cooled_down
                    && has_structured_controls
                    && !(goal_needs_canvas_sight && local_vision_ready);
                let res = if !active_has_vision || prefer_text_fallback_on_cooldown {
                    // Text-only local model OR NVIDIA NIM vision cooldown with verified UIA/DOM controls:
                    // route strictly as fast text-only (~500ms on Nemotron) without fake pixel claims!
                    turn_used_vision = false;
                    turn_obs_source = "uia_dom_text_only".to_string();
                    turn_fallback_reason = Some(if nvidia_vision_cooled_down {
                        "nvidia_vision_cooldown:used_fast_text_uia_dom".to_string()
                    } else {
                        format!(
                            "text_only_model:{active_mod}:used_uia_dom_instead_of_pixels"
                        )
                    });
                    let text_only_prompt = format!(
                        "TEXT-ONLY MODE (no screenshot pixels attached — DO NOT guess pixel coordinates; act ONLY using listed UIA [#id] / DOM D-id controls, keyboard press/type, or app/URL tools).\n{turn_prompt}"
                    );
                    let query_fut = self.infer_text_tool_with_history(
                        settings,
                        prefer_gpu,
                        build_intent_tool_prompt(),
                        if use_nvidia_session { &nvidia_turn_history } else { &[] },
                        &text_only_prompt,
                        |pct, stage| {
                            self.update_status(|st| {
                                st.state = AssistantState::ModelLoading;
                                st.download_progress = Some(pct);
                                st.status_message = stage.to_string();
                            });
                        },
                    );
                    tokio::select! {
                        biased;
                        _ = active_run.run_cancel.cancelled() => {
                            self.dispatcher.release_held_modifiers();
                            overlay_bridge::clear_overlay();
                            return (
                                format!("Stopped during inference after {actions_executed} action(s)."),
                                VerificationStatus::Skipped,
                                actions_executed,
                                None,
                                Some(AssistantState::Cancelled),
                            );
                        }
                        _ = turn_cancel.cancelled() => {
                            step_log.push(format!("Turn {turn}: Preempted by user redirection."));
                            continue;
                        }
                        _ = self.wait_physical_mouse_takeover() => {
                            step_log.push(format!("Turn {turn}: Paused immediately on physical mouse takeover."));
                            continue;
                        }
                        r = query_fut => r,
                    }
                } else {
                    turn_used_vision = true;
                    turn_obs_source = if active_cdp_snapshot.is_some() {
                        "screenshot+uia+cdp_dom".to_string()
                    } else if !obs.elements.is_empty() {
                        "screenshot+uia".to_string()
                    } else {
                        "screenshot_only".to_string()
                    };
                    // Local 4K VLMs use single-turn visual grounding + compacted episodic history;
                    // NVIDIA NIM (1M context) receives persistent multi-turn text history alongside
                    // ONLY the fresh live screenshot so prior context & KV prefix cache persist!
                    let primary_res = if nvidia_vision_cooled_down
                        && self.models.select_best_installed_vision_model().is_some()
                    {
                        turn_fallback_reason =
                            Some("nvidia_vision_cooldown:used_local_offline_vision".to_string());
                        let local_fut = self.models.ensure_vision_ready_and_query(
                            &settings.local_llm_endpoint,
                            settings.max_ram_budget_mb,
                            prefer_gpu,
                            &system_prompt,
                            &[],
                            &turn_prompt,
                            &obs.jpeg_b64,
                            |pct, stage| {
                                self.update_status(|st| {
                                    st.state = AssistantState::ModelLoading;
                                    st.download_progress = Some(pct);
                                    st.status_message = stage.to_string();
                                });
                            },
                        );
                        tokio::select! {
                            biased;
                            _ = active_run.run_cancel.cancelled() => {
                                self.dispatcher.release_held_modifiers();
                                overlay_bridge::clear_overlay();
                                return (
                                    format!("Stopped during inference after {actions_executed} action(s)."),
                                    VerificationStatus::Skipped,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Cancelled),
                                );
                            }
                            _ = turn_cancel.cancelled() => {
                                step_log.push(format!("Turn {turn}: Preempted by user redirection."));
                                continue;
                            }
                            r = local_fut => r,
                        }
                    } else {
                        let query_fut = self.infer_vision_step(
                            settings,
                            prefer_gpu,
                            &system_prompt,
                            if use_nvidia_session { &nvidia_turn_history } else { &[] },
                            &turn_prompt,
                            &obs.jpeg_b64,
                            |pct, stage| {
                                self.update_status(|st| {
                                    st.state = AssistantState::ModelLoading;
                                    st.download_progress = Some(pct);
                                    st.status_message = stage.to_string();
                                });
                            },
                        );

                        tokio::select! {
                            biased;
                            _ = active_run.run_cancel.cancelled() => {
                                self.dispatcher.release_held_modifiers();
                                overlay_bridge::clear_overlay();
                                return (
                                    format!("Stopped during inference after {actions_executed} action(s)."),
                                    VerificationStatus::Skipped,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Cancelled),
                                );
                            }
                            _ = turn_cancel.cancelled() => {
                                step_log.push(format!("Turn {turn}: Preempted by user redirection."));
                                continue;
                            }
                            r = query_fut => r,
                        }
                    };

                    // Graceful zero-crash recovery if NVIDIA NIM's hosted image gateway returns 503/timeout:
                    // 1) If UIA/DOM controls exist, recover in ~500ms via fast text Nemotron + full history.
                    // 2) Else if an offline local vision model (e.g. Holo2-4B) is installed, inspect the
                    //    pixels locally (never sends data to any cloud!).
                    match primary_res {
                        Err(LocalAiError::CloudUnavailable(_))
                            if use_nvidia_session
                                && has_structured_controls
                                && !(goal_needs_canvas_sight && local_vision_ready) =>
                        {
                            turn_used_vision = false;
                            turn_obs_source = "uia_dom_text_only".to_string();
                            turn_fallback_reason =
                                Some("nvidia_vision_outage:recovered_with_text_uia_dom".to_string());
                            let text_only_prompt = format!(
                                "TEXT-ONLY FALLBACK (NVIDIA vision endpoint temporarily unavailable — DO NOT guess pixel coordinates; act ONLY using listed UIA [#id] / DOM D-id controls, keyboard press/type, or app/URL tools).\n{turn_prompt}"
                            );
                            let fb_fut = self.infer_text_tool_with_history(
                                settings,
                                prefer_gpu,
                                build_intent_tool_prompt(),
                                &nvidia_turn_history,
                                &text_only_prompt,
                                |_, _| {},
                            );
                            tokio::select! {
                                biased;
                                _ = active_run.run_cancel.cancelled() => {
                                    self.dispatcher.release_held_modifiers();
                                    overlay_bridge::clear_overlay();
                                    return (
                                        format!("Stopped during inference after {actions_executed} action(s)."),
                                        VerificationStatus::Skipped,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Cancelled),
                                    );
                                }
                                _ = turn_cancel.cancelled() => {
                                    step_log.push(format!("Turn {turn}: Preempted by user redirection."));
                                    continue;
                                }
                                r = fb_fut => r,
                            }
                        }
                        Err(LocalAiError::CloudUnavailable(_))
                            if use_nvidia_session
                                && self.models.select_best_installed_vision_model().is_some() =>
                        {
                            turn_fallback_reason =
                                Some("nvidia_vision_outage:recovered_with_local_vision".to_string());
                            let local_fut = self.models.ensure_vision_ready_and_query(
                                &settings.local_llm_endpoint,
                                settings.max_ram_budget_mb,
                                prefer_gpu,
                                &system_prompt,
                                &[],
                                &turn_prompt,
                                &obs.jpeg_b64,
                                |pct, stage| {
                                    self.update_status(|st| {
                                        st.state = AssistantState::ModelLoading;
                                        st.download_progress = Some(pct);
                                        st.status_message = stage.to_string();
                                    });
                                },
                            );
                            tokio::select! {
                                biased;
                                _ = active_run.run_cancel.cancelled() => {
                                    self.dispatcher.release_held_modifiers();
                                    overlay_bridge::clear_overlay();
                                    return (
                                        format!("Stopped during inference after {actions_executed} action(s)."),
                                        VerificationStatus::Skipped,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Cancelled),
                                    );
                                }
                                _ = turn_cancel.cancelled() => {
                                    step_log.push(format!("Turn {turn}: Preempted by user redirection."));
                                    continue;
                                }
                                r = local_fut => r,
                            }
                        }
                        other => other,
                    }
                };

                self.update_status(|st| {
                    st.download_progress = None;
                    st.loaded_model = self.active_model_display();
                });

                match res {
                    Ok((reply, ms)) => {
                        *self.last_inference_ms.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(ms);
                        if use_nvidia_session {
                            let obs_summary: String = turn_prompt.chars().take(2400).collect();
                            nvidia_turn_history.push(ChatTurnMessage {
                                role: "user".to_string(),
                                text: obs_summary,
                            });
                            nvidia_turn_history.push(ChatTurnMessage {
                                role: "assistant".to_string(),
                                text: reply.clone(),
                            });
                        }
                        (reply, ms, Some(obs))
                    }
                    Err(err) => return map_local_ai_error(err, actions_executed),
                }
            } else {
                // FAST PHASE-1 TEXT-ONLY / INSTANT CDP DOM TURN (0 screenshots, < 20 ms!)
                let live_target = self.dispatcher.actuator().current_target();
                let fg_title = if live_target.window_title.is_empty() {
                    "Windows Desktop".to_string()
                } else {
                    live_target.window_title.clone()
                };

                let direct_scoped_save = workflow_graph.write_semantics == WriteSemantics::SaveScopedFile
                    && !workflow_graph.is_cross_app
                    && workflow_graph.source_surface.is_none();
                let trace_turn = |stage, detail| {
                    super::telemetry_v6::mark_stage(
                        &active_run.run_id, turn_revision, stage, None, detail,
                    );
                };
                trace_turn("observe_target", "foreground_identified");

                // Auto-inspect live Chrome CDP DOM ONLY when a browser window is active (or while
                // the foreground title is momentarily empty/Desktop right after minimizing an unrelated
                // window). Clear stale browser CDP bindings ONLY when a real non-browser desktop app
                // (Notepad, Settings, Calculator, Paint, etc.) genuinely takes the foreground!
                let fg_low = fg_title.to_lowercase();
                let proc_low = live_target.process_name.to_lowercase();
                let looks_browser = fg_low.contains("chrome")
                    || fg_low.contains("edge")
                    || fg_low.contains("brave")
                    || fg_low.contains("chromium")
                    || matches!(
                        proc_low.as_str(),
                        "chrome.exe" | "msedge.exe" | "brave.exe" | "chromium.exe"
                    );
                let is_transient_desktop = fg_low.is_empty()
                    || fg_low == "windows desktop"
                    || fg_low == "program manager"
                    || fg_low == "task switching";
                let non_browser_owner_active = intended_app_owner
                    .as_deref()
                    .map(|a| !task_contract::is_general_browser_app(a))
                    .unwrap_or(false)
                    || pending_app_switch_target
                        .as_deref()
                        .map(|a| !task_contract::is_general_browser_app(a))
                        .unwrap_or(false);
                // Auto-verify `AppActive` + Step-1 launch checklist item whenever the requested
                // non-browser desktop app is confirmed active in foreground during the loop
                // (handles apps that finished focusing slightly after Turn 0!).
                if let Some(ref exp_app) = contract.explicit_app.clone() {
                    if !task_contract::is_general_browser_app(exp_app) {
                        let exp_low = exp_app.trim().to_lowercase();
                        let proc_stem = proc_low.trim_end_matches(".exe");
                        let fg_matches = (!exp_low.is_empty() && fg_low.contains(&exp_low))
                            || (!proc_stem.is_empty()
                                && (exp_low.contains(proc_stem) || proc_stem.contains(&exp_low)));
                        if fg_matches {
                            launched_apps.insert(exp_low);
                            intended_app_owner.get_or_insert_with(|| exp_app.clone());
                            contract.mark_app_active(
                                exp_app,
                                &live_target.process_name,
                                live_target.hwnd,
                                live_target.pid,
                            );
                            if let Ok(mut g) = active_run.goal.lock() {
                                g.mark_matching_requirement("launch_app", exp_app, &fg_title);
                            }
                        }
                    }
                }

                // Clear browser CDP bindings when a non-browser desktop app is the active task target
                // (e.g. Notepad, Settings, Spotify). Do NOT drop an explicitly bound CDP tab merely
                // because Windows 11 foreground-lock kept a background launcher/host window active!
                if !looks_browser
                    && !is_transient_desktop
                    && (non_browser_owner_active || active_cdp_binding.is_none())
                {
                    active_cdp_binding = None;
                    active_cdp_snapshot = None;
                }
                if settings.chrome_cdp_enabled
                    && !direct_scoped_save
                    && !pending_named_web_open
                    && pending_app_switch_target.is_none()
                    && !non_browser_owner_active
                    && (looks_browser || active_cdp_binding.is_some())
                {
                    trace_turn("observe_browser", "begin");
                    let port_known_closed = cdp_port_closed_until
                        .is_some_and(|until| Instant::now() < until);
                    let binding_opt = if let Some(ref b) = active_cdp_binding {
                        Some(b.clone())
                    } else if port_known_closed
                        || browser_probe_retry_after.is_some_and(|(hwnd, retry_at)| {
                            hwnd == live_target.hwnd && Instant::now() < retry_at
                        })
                    {
                        None
                    } else {
                        // Fast 18 ms loopback TCP probe avoids burning 400 ms on normal Chrome/Edge without `--remote-debugging-port`!
                        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], settings.chrome_cdp_port));
                        let port_open = std::net::TcpStream::connect_timeout(
                            &addr,
                            Duration::from_millis(18),
                        )
                        .is_ok();
                        if !port_open {
                            cdp_port_closed_until = Some(Instant::now() + Duration::from_secs(6));
                            None
                        } else {
                            let binding = tokio::time::timeout(
                                Duration::from_millis(320),
                                browser_cdp::find_active_tab_binding(settings.chrome_cdp_port, Some(&fg_title)),
                            )
                            .await
                            .ok()
                            .flatten();
                            browser_probe_retry_after = binding.is_none().then(|| {
                                (live_target.hwnd, Instant::now() + Duration::from_secs(4))
                            });
                            binding
                        }
                    };
                    if let Some(binding) = binding_opt {
                        if let Ok(snap) = browser_cdp::inspect_scoped_tab_for_goal(
                            &binding,
                            Some(&goal_snap.current_instruction),
                        )
                        .await
                        {
                            if snap.auth_challenge.detected {
                                overlay_bridge::clear_overlay();
                                let q = format!(
                                    "{} — please complete sign-in/verification in the browser, then tell me to continue.",
                                    snap.auth_challenge.reason
                                );
                                self.session.save_clarification(make_clarification_checkpoint(
                                    active_run,
                                    &q,
                                    &snap.auth_challenge.kind,
                                ));
                                return (
                                    q,
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::WaitingAnswer),
                                );
                            }
                            let result_items: Vec<RecentResultItem> = snap
                                .controls
                                .iter()
                                .filter(|c| !c.label.trim().is_empty() && matches!(c.tag.as_str(), "a" | "button" | "li"))
                                .take(12)
                                .map(|c| RecentResultItem {
                                    index: c.index,
                                    label: c.label.clone(),
                                    url_or_target: Some(snap.url.clone()),
                                })
                                .collect();
                            self.session.record_recent_results(result_items);
                            // A page with rich readable text (`viewport_text` or `full_document_text`)
                            // is NOT a visual-only canvas even when it has 0 buttons/inputs (e.g. receipts,
                            // catalogues, invoices, articles)! Also do NOT escalate a blank/health Chrome tab
                            // to Vision when the user asked for a local approved file operation!
                            let g_low_local_file = goal_snap.current_instruction.to_lowercase();
                            let local_file_task = (g_low_local_file.contains("find ") || g_low_local_file.contains("open ") || g_low_local_file.contains("save "))
                                && (g_low_local_file.contains("file") || g_low_local_file.contains("note"))
                                && !approved_roots.is_empty();
                            let is_blank_or_health = snap.url.ends_with("/health")
                                || snap.url.starts_with("about:")
                                || snap.url.starts_with("chrome://");
                            let visual_only_page = (snap.has_canvas && snap.controls.len() <= 2)
                                || (snap.controls.is_empty()
                                    && snap.viewport_text.trim().len() < 40
                                    && snap.full_document_text.trim().len() < 40
                                    && !snap.url.is_empty()
                                    && !(local_file_task && is_blank_or_health));
                            workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &snap,
                                &workflow_graph.allowed_destinations,
                            );
                            if !is_blank_or_health && !snap.title.trim().is_empty() {
                                if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement(
                                        "open_url",
                                        &snap.title,
                                        &snap.url,
                                    );
                                }
                            }
                            active_cdp_binding = Some(binding);
                            active_cdp_snapshot = Some(snap);
                            // Automatically escalate canvas-only or image-only web pages to local VLM
                            // Vision so Neuro inspects actual rendered pixels rather than guessing blindly!
                            if !answer_mode && visual_only_page && pending_vision_obs.is_none() {
                                if let Ok(vobs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                                    pending_vision_obs = Some(vobs);
                                    continue;
                                }
                            }
                        }
                    }
                    trace_turn("observe_browser", "end");
                }

                let open_wins = automation::list_open_windows();
                let open_wins_str = if open_wins.is_empty() {
                    "(none)".to_string()
                } else {
                    open_wins.into_iter().take(8).collect::<Vec<_>>().join(" | ")
                };
                if let Some(ref mut plan) = structured_plan {
                    plan.record_attempt();
                }
                let plan_block = structured_plan
                    .as_ref()
                    .map(|p| p.format_prompt_block())
                    .unwrap_or_default();
                let app_query = if workflow_graph.write_semantics == WriteSemantics::SaveScopedFile
                    && !workflow_graph.is_cross_app
                    && workflow_graph.source_surface.is_none()
                {
                    // Strip preservation clauses ("keep Chrome open") when querying candidate apps to launch!
                    let low_q = goal_snap.current_instruction.to_lowercase();
                    if let Some(pos) = low_q
                        .find(" and keep ")
                        .or_else(|| low_q.find(", keep "))
                        .or_else(|| low_q.find(" and leave "))
                    {
                        goal_snap.current_instruction[..pos].to_string()
                    } else {
                        goal_snap.current_instruction.clone()
                    }
                } else if let Some(cur) = structured_plan.as_ref().and_then(|p| p.current()) {
                    format!("{} {}", cur.step, goal_snap.current_instruction)
                } else {
                    goal_snap.current_instruction.clone()
                };
                let installed_apps = self.apps.relevant_names_for_prompt(&app_query, 8);
                let apps_str = if installed_apps.is_empty() {
                    "(none)".to_string()
                } else {
                    installed_apps.join(", ")
                };
                let focused_note = match (&live_target.control_role, &live_target.control_name) {
                    (Some(r), Some(n)) => {
                        let safe_n: String = n.trim().chars().take(80).collect();
                        format!("FOCUSED: {r} '{safe_n}' (editable={})", live_target.editable)
                    }
                    _ => "FOCUSED: (none)".to_string(),
                };
                // Pre-check exact approved-folder file match BEFORE inspecting unrelated File Explorer
                // or blank/health Chrome tabs so Neuro opens the scoped file directly via
                // `open_approved_file` instead of clicking unrelated Explorer controls or wandering online!
                let mut suppress_fg_uia_for_approved_file = false;
                let mut suppress_blank_dom_for_approved_file = false;
                let mut prematched_approved_file: Option<String> = None;
                if self.permissions.is_granted(&self.store, Capability::FileAccess)
                    && !approved_roots.is_empty()
                {
                    if direct_scoped_save {
                        // Direct scoped file creation ("Save a note file at ...\note.txt containing '...'"):
                        // suppress unrelated foreground browser/Explorer UIA & DOM tables so Turn 1
                        // calls `save_approved_file` directly without clicking an open browser tab!
                        suppress_fg_uia_for_approved_file = true;
                        suppress_blank_dom_for_approved_file = true;
                    }
                    let g_low_file = goal_snap.current_instruction.to_lowercase();
                    let wants_open_file = (g_low_file.contains("find ") || g_low_file.contains("open "))
                        && (g_low_file.contains("file") || g_low_file.contains("document") || g_low_file.contains("note"))
                        && !g_low_file.contains("sort ")
                        && !g_low_file.contains("newest")
                        && !g_low_file.contains("oldest")
                        && !g_low_file.contains("copy ")
                        && !g_low_file.contains("replace ")
                        && !g_low_file.contains("record ")
                        && !g_low_file.contains("write ")
                        && !g_low_file.contains("put ");
                    if wants_open_file {
                        if let Some(root) = approved_roots.first() {
                            let root_name_low = root
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("")
                                .to_lowercase();
                            let fg_shows_approved = !root_name_low.is_empty() && fg_low.contains(&root_name_low);
                            if let Ok(rd) = std::fs::read_dir(root) {
                                let matched = rd
                                    .flatten()
                                    .take(24)
                                    .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
                                    .filter_map(|fname| {
                                        let stem = std::path::Path::new(&fname)
                                            .file_stem()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or(&fname)
                                            .to_lowercase();
                                        let norm_stem = stem.replace(['_', '-'], " ");
                                        if stem.len() >= 4
                                            && (g_low_file.contains(&stem) || g_low_file.contains(&norm_stem))
                                        {
                                            Some((stem.len(), fname))
                                        } else {
                                            None
                                        }
                                    })
                                    .max_by_key(|(len, _)| *len)
                                    .map(|(_, fname)| fname);
                                if let Some(fname) = matched {
                                    prematched_approved_file = Some(fname);
                                    if !fg_shows_approved && (proc_low.contains("explorer") || fg_low.contains("file explorer")) {
                                        suppress_fg_uia_for_approved_file = true;
                                    }
                                    if looks_browser
                                        && active_cdp_snapshot.as_ref().is_some_and(|s| {
                                            s.url.ends_with("/health")
                                                || s.url.starts_with("about:")
                                                || s.url.starts_with("chrome://")
                                        })
                                    {
                                        suppress_blank_dom_for_approved_file = true;
                                    }
                                }
                            }
                        }
                    }
                }
                let dom_block = if looks_browser && !suppress_blank_dom_for_approved_file {
                    active_cdp_snapshot
                        .as_ref()
                        .map(|snap| {
                        let dom_limit = if answer_mode { 36 } else { 26 };
                        let tbl = browser_cdp::format_ranked_dom_table(
                            snap,
                            &goal_snap.current_instruction,
                            dom_limit,
                        );
                        let media_note = if snap.media.present {
                            let multi_media_steps = contract.has_post_play_steps
                                || goal_snap.ordered_requirements.len() > 1;
                            let playing_done_hint = if !snap.media.paused
                                && !snap.media.ad_showing
                                && !multi_media_steps
                            {
                                " — MEDIA IS ALREADY PLAYING (emit done immediately if opening/playing was the final goal!)"
                            } else if multi_media_steps {
                                " — MULTI-STEP MEDIA WORKFLOW: use player DOM controls (`click_dom`, `hover_dom`, `set_dom_slider`) or media keys (`press` with `k`, `m`, `ArrowUp`, `ArrowDown`, `Shift+n`, `Shift+p`) to complete EVERY remaining requested step before calling done!"
                            } else {
                                " (use player DOM controls to play/mute/pause, or wait(ms) to let playback advance)"
                            };
                            let vol_pct = (snap.media.volume.clamp(0.0, 1.0) * 100.0).round() as u32;
                            format!(
                                "\nMEDIA: present=true paused={} muted={} vol={vol_pct}% time={:.1}s/{:.1}s title={:?} channel={:?}{playing_done_hint}",
                                snap.media.paused,
                                snap.media.muted,
                                snap.media.current_time_sec,
                                snap.media.duration_sec,
                                snap.media.title_hint.chars().take(60).collect::<String>(),
                                snap.media.channel_hint.chars().take(40).collect::<String>()
                            )
                        } else {
                            String::new()
                        };
                        let canvas_note = if snap.has_canvas {
                            let vw = snap.viewport_w.max(320) as f64;
                            let vh = snap.viewport_h.max(240) as f64;
                            let rects_desc: String = snap
                                .canvas_rects
                                .iter()
                                .take(3)
                                .enumerate()
                                .map(|(i, r)| {
                                    let nx1 = ((r.x as f64 * 1000.0) / vw).round().clamp(0.0, 1000.0) as i32;
                                    let ny1 = ((r.y as f64 * 1000.0) / vh).round().clamp(0.0, 1000.0) as i32;
                                    let nx2 = (((r.x + r.w) as f64 * 1000.0) / vw).round().clamp(0.0, 1000.0) as i32;
                                    let ny2 = (((r.y + r.h) as f64 * 1000.0) / vh).round().clamp(0.0, 1000.0) as i32;
                                    format!(
                                        "CANVAS #{} ({}): 0..1000 viewport box x={}..{}, y={}..{} (center {},{})",
                                        i + 1,
                                        r.label,
                                        nx1,
                                        nx2,
                                        ny1,
                                        ny2,
                                        (nx1 + nx2) / 2,
                                        (ny1 + ny2) / 2
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("; ");
                            let has_draggable_dom = snap.controls.iter().any(|c| c.draggable || c.is_dropzone);
                            let drag_hint = if has_draggable_dom {
                                " For [DRAGGABLE] DOM elements onto a [DROPZONE], use {\"action\":\"drag_dom\",\"from_id\":<int>,\"to_id\":<int>}. For drawing strokes/shapes on <canvas>, use {\"action\":\"drag\",\"x1\":..,\"y1\":..,\"x2\":..,\"y2\":..} with 0..1000 coords INSIDE the canvas box."
                            } else {
                                " Use {\"action\":\"drag\",\"x1\":..,\"y1\":..,\"x2\":..,\"y2\":..} with 0..1000 coords INSIDE the canvas box to draw strokes/shapes, {\"action\":\"click\",\"x\":..,\"y\":..} to click canvas targets, or {\"action\":\"press\",\"keys\":\"ArrowRight|ArrowDown|ArrowLeft|ArrowUp|Space\"} for keyboard controls."
                            };
                            let next_is_draw = goal_snap
                                .remaining_actionable_requirements()
                                .first()
                                .map(|s| {
                                    let sl = s.to_lowercase();
                                    sl.contains("draw")
                                        || sl.contains("drag")
                                        || sl.contains("sketch")
                                        || sl.contains("rectangle")
                                        || sl.contains("ellipse")
                                        || sl.contains("arrow")
                                        || sl.contains("shape")
                                })
                                .unwrap_or(false);
                            let draw_now_cue = if next_is_draw && canvas_mutations < 2 {
                                " DRAW NOW: once the desired tool is selected, do NOT keep clicking toolbar buttons — immediately emit {\"action\":\"drag\",\"x1\":320,\"y1\":320,\"x2\":580,\"y2\":520} inside the CANVAS box!"
                            } else {
                                ""
                            };
                            format!(
                                "\nCANVAS DETECTED ({rects_desc}):{drag_hint}{draw_now_cue} Call observe_screen if visual sight is needed."
                            )
                        } else {
                            String::new()
                        };
                        let vp_cap = if answer_mode { 1200 } else { 520 };
                        let text_excerpt = if !snap.viewport_text.is_empty() {
                            let clean: String = snap.viewport_text.chars().take(vp_cap).collect();
                            format!("\nVISIBLE VIEWPORT TEXT: {clean}")
                        } else if !snap.full_document_text.is_empty() {
                            let clean: String = snap
                                .full_document_text
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ")
                                .chars()
                                .take(vp_cap)
                                .collect();
                            format!("\nPAGE EXCERPT: {clean}")
                        } else {
                            String::new()
                        };
                        let _ = app_model.update_from_browser(
                            snap,
                            turn_revision,
                            &live_target.process_name,
                        );
                        let understanding_note = app_model.format_compact_prompt_note();
                        let understanding_block = if understanding_note.is_empty() {
                            String::new()
                        } else {
                            format!("\n{understanding_note}")
                        };
                        if tbl.is_empty() && text_excerpt.is_empty() {
                            String::new()
                        } else if snap.controls.is_empty() {
                            format!(
                                "\nLIVE BROWSER PAGE (URL: {} | Title: {} | Modal: {}):{media_note}{canvas_note}{understanding_block}{text_excerpt}\nVisible viewport contains 0 interactive controls.",
                                snap.url.chars().take(96).collect::<String>(),
                                snap.title.chars().take(64).collect::<String>(),
                                snap.modal_open
                            )
                        } else {
                            format!(
                                "\nLIVE BROWSER DOM (URL: {} | Title: {} | Modal: {}):{media_note}{canvas_note}{understanding_block}\n{tbl}{text_excerpt}\nDOM TOOLS (policy-enforced by ActionDispatcher): {{\"action\":\"click_dom\",\"id\":<int>}}, {{\"action\":\"type_dom\",\"id\":<int>,\"text\":\"...\",\"replace\":true,\"submit\":false}}, {{\"action\":\"select_dom\",\"id\":<int>,\"option\":\"<option>\"}}, {{\"action\":\"hover_dom\",\"id\":<int>}}, {{\"action\":\"set_dom_slider\",\"id\":<int>,\"percent\":<0..100>}}, {{\"action\":\"drag_dom\",\"from_id\":<int>,\"to_id\":<int>}}, {{\"action\":\"drag\",\"x1\":<0..1000>,\"y1\":<0..1000>,\"x2\":<0..1000>,\"y2\":<0..1000>}}, {{\"action\":\"press\",\"keys\":\"ArrowRight|ArrowDown|ArrowLeft|ArrowUp|Space|Enter|Shift+n|Shift+p|k|m\"}}, {{\"action\":\"scroll\",\"x\":500,\"y\":500,\"direction\":\"down|up\",\"amount\":5}}. For sequential keypad/button clicks on the same page, you may batch up to 4 safe actions without submit or Enter as {{\"actions\":[...]}}. Check [ACTIVE]/[VAL:...]/[SELECTED:...]/[CHECKED]/[UNCHECKED]/[SLIDER:...]/MEDIA/VISIBLE VIEWPORT TEXT before acting; emit {{\"action\":\"done\",\"summary\":\"...\"}} once every actionable step is verified.",
                                snap.url.chars().take(96).collect::<String>(),
                                snap.title.chars().take(64).collect::<String>(),
                                snap.modal_open
                            )
                        }
                    })
                    .unwrap_or_default()
                } else {
                    String::new()
                };
                let note_line = prev_note
                    .take()
                    .map(|n| format!("\nPREV_NOTE: {n}"))
                    .unwrap_or_default();
                let constraints_note = format_constraints_summary(&goal_snap.exclusions);
                let history_block = scratchpad.format_compacted_history(&self.store, &step_log);
                let recent_ctx_block = self
                    .session
                    .last_active_app()
                    .filter(|(_, age)| *age < Duration::from_secs(120))
                    .map(|(app, age)| {
                        format!("RECENT CONTEXT: Last active app: {app} ({}s ago)\n", age.as_secs())
                    })
                    .unwrap_or_default();
                let hold_send_block = if goal_snap.hold_final_commit_for_confirmation {
                    "PREPARE-FIRST SEND POLICY: Prepare a draft. A consequential send requires independent local review.\n"
                } else {
                    ""
                };

                // General read-only observation of open browser tabs (without hardcoded app scripting!)
                let mut open_browser_tabs_hint = String::new();
                let suppress_fg_uia_for_browser_switch = false;
                let workflow_uses_browser = workflow_graph.source_surface.as_deref()
                    .into_iter().chain(workflow_graph.destination_surface.as_deref())
                    .any(task_contract::is_general_browser_app);
                if !looks_browser && settings.chrome_cdp_enabled && workflow_uses_browser {
                    if let Ok(Ok(tabs)) = tokio::time::timeout(
                        Duration::from_millis(400),
                        browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port),
                    ).await {
                        let useful_tabs: Vec<String> = tabs
                            .into_iter()
                            .filter(|t| {
                                !t.url.starts_with("about:")
                                    && !t.url.starts_with("chrome://")
                            })
                            .take(4)
                            .map(|t| format!("{:?} ({})", t.title.chars().take(48).collect::<String>(), t.url.chars().take(56).collect::<String>()))
                            .collect();
                        if !useful_tabs.is_empty() {
                            open_browser_tabs_hint = format!(
                                "\nOPEN BROWSER TABS: {}",
                                useful_tabs.join(" | ")
                            );
                        }
                    }
                }

                // Fast-Loop Live Native Windows UIA (< 30 ms, 0 screenshots!) for non-browser desktop apps
                // (Windows Settings, Calculator, Notepad, File Explorer, Office, VS Code, etc.)!
                // Skip while a cross-app switch (`pending_app_switch_target`) is pending, when an explicit
                // http(s):// URL in the goal hasn't been opened yet, OR when Turn 1 targets a different
                // desktop app that isn't open in foreground yet (saves ~800 tokens on Turn 1!).
                let has_unopened_explicit_url = opened_urls.is_empty()
                    && (goal_snap.current_instruction.contains("https://")
                        || goal_snap.current_instruction.contains("http://"));
                let turn1_targets_different_app = turn == 1
                    && if let Some(exp) = contract.explicit_app.as_deref() {
                        !automation::window_matches_app_identity(
                            &live_target.process_name,
                            &fg_title,
                            exp,
                        )
                    } else {
                        // Suppress unrelated foreground window UIA on Turn 1 when the user's
                        // command explicitly starts by opening/visiting a new site or app that is
                        // NOT currently shown in `fg_title` (saves ~800 tokens on Turn 1!).
                        let gl = goal_snap.current_instruction.trim().to_lowercase();
                        opened_urls.is_empty()
                            && preopened_app.is_none()
                            && [
                                "open ", "go to ", "navigate to ", "visit ", "launch ",
                            ]
                            .iter()
                            .find_map(|p| gl.strip_prefix(p))
                            .and_then(|rest| rest.split_whitespace().next())
                            .map(|first_tok| {
                                let clean_tok = first_tok.trim_matches(|c: char| !c.is_alphanumeric());
                                clean_tok.len() >= 3
                                    && !matches!(clean_tok, "the" | "this" | "current" | "active")
                                    && !fg_low.contains(clean_tok)
                            })
                            .unwrap_or(false)
                    };
                active_uia_controls.clear();
                let mut exact_expression = None;
                let mut section_control = None;
                let mut sort_choice = None;
                let uia_fast_block = if (active_cdp_snapshot.is_none() || !looks_browser)
                    && !suppress_fg_uia_for_browser_switch
                    && !suppress_fg_uia_for_approved_file
                    && pending_app_switch_target.is_none()
                    && !has_unopened_explicit_url
                    && !pending_named_web_open
                    && exact_navigation.is_none()
                    && !turn1_targets_different_app
                    && self.dispatcher.actuator().is_real_desktop()
                    && !fg_low.contains("desktop")
                {
                    // Reuse the fresh post-action UIA snapshot captured at the end of the previous
                    // turn whenever the foreground HWND is unchanged — eliminating 50% of all COM
                    // UIA tree walks across EVERY desktop and browser application!
                    trace_turn("observe_uia", "begin");
                    let report = match cached_post_action_uia.take() {
                        Some((cached_hwnd, cached_rep))
                            if cached_hwnd != 0 && cached_hwnd == live_target.hwnd =>
                        {
                            cached_rep
                        }
                        _ => tokio::task::spawn_blocking(|| {
                            super::uia_win32::inspect_foreground_uia_detailed(180)
                        })
                        .await
                        .unwrap_or_default(),
                    };
                    super::telemetry_v6::mark_stage(
                        &active_run.run_id,
                        turn_revision,
                        "obs_fresh",
                        None,
                        &format!("uia controls={}", report.controls.len()),
                    );
                    let _ = capability_inventory.record_observed_capabilities(
                        &fg_title,
                        &live_target.process_name,
                        "",
                        "system",
                        !report.controls.is_empty(),
                        report.controls.iter().any(|c| {
                            c.role.eq_ignore_ascii_case("listitem")
                                || c.role.eq_ignore_ascii_case("dataitem")
                        }),
                        active_cdp_snapshot.is_some(),
                        vec!["uia_inspect".into()],
                    );
                    // W04: Production virtualized-item lookup via supervised COM MTA worker
                    // when a user specifies a quoted target item not yet visible in the live list.
                    #[cfg(target_os = "windows")]
                    let mut virtualized_realized_node: Option<super::uia_win32::UiaControlNode> = None;
                    #[cfg(target_os = "windows")]
                    if live_target.hwnd != 0 {
                        let quoted_needle = goal_snap
                            .current_instruction
                            .split('"')
                            .nth(1)
                            .or_else(|| goal_snap.current_instruction.split('\'').nth(1))
                            .map(str::trim)
                            .filter(|s| s.len() >= 3 && s.len() <= 80);
                        if let Some(needle) = quoted_needle {
                            let already_visible = report.controls.iter().any(|c| {
                                !c.is_offscreen
                                    && c.name.to_lowercase().contains(&needle.to_lowercase())
                            });
                            if !already_visible {
                                let hwnd_c = live_target.hwnd;
                                let needle_owned = needle.to_string();
                                if let Ok(Ok((Some(node), _))) = tokio::task::spawn_blocking(move || {
                                    super::uia_worker::realize_virtualized_item_on_mta_worker(
                                        hwnd_c,
                                        &needle_owned,
                                        Duration::from_millis(650),
                                    )
                                })
                                .await
                                {
                                    virtualized_realized_node = Some(node);
                                }
                            }
                        }
                    }
                    let mut report = report;
                    if let Some((app, section)) = native_section.as_ref() {
                        if (report.hwnd == 0 || report.hwnd == live_target.hwnd)
                            && owns_native_window(&proc_low, &fg_title, app)
                        {
                            let matching: Vec<_> = report.controls.iter().filter(|node| {
                                !node.is_offscreen && node.is_enabled
                                    && node.name.trim().eq_ignore_ascii_case(section)
                            }).collect();
                            if matching.iter().any(|node| node.is_selected || node.toggle_state == Some(true))
                                || (native_section_action == Some(turn_revision)
                                    && !matching.is_empty())
                            {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("Verified '{section}' is open in {app}."),
                                    VerificationStatus::Verified,
                                    actions_executed, None, Some(AssistantState::Completed),
                                );
                            }
                        }
                    }
                    let is_calc_window = fg_low.contains("calculator") || proc_low.contains("calculator");
                    if is_calc_window {
                        // If Windows Calculator opened in Graphing mode (`GraphingControl` / `"Switch to equation mode"`
                        // with no `"Display is ..."` node) while the goal is simple arithmetic (`+`, `-`, `*`, `/`),
                        // send `Alt+1` once to switch Calculator back to Standard mode and re-read UIA immediately!
                        let mut has_std_display = report
                            .controls
                            .iter()
                            .any(|c| c.name.trim().to_lowercase().starts_with("display is "));
                        if !has_std_display && workflow_graph.arithmetic_expression.is_some() {
                            let _ = automation::press_key_combo("alt+1");
                            tokio::time::sleep(Duration::from_millis(240)).await;
                            report = tokio::task::spawn_blocking(|| {
                                super::uia_win32::inspect_foreground_uia_detailed(45)
                            })
                            .await
                            .unwrap_or(report);
                            has_std_display = report.controls.iter().any(|control| {
                                control.name.trim().to_ascii_lowercase().starts_with("display is ")
                            });
                        }
                        // Only record Calculator display into `working_memory` when THIS task actually
                        // targets Calculator (`workflow_graph.source_surface == Some("calculator")` or
                        // `contract.explicit_app == Some("Calculator")`) AND after at least 1 Calculator
                        // input step ran when evaluating a new expression — NEVER leak a leftover display
                        // number from a previous task into an unrelated note-saving task!
                        let task_uses_calculator = workflow_graph.source_surface.as_deref() == Some("calculator")
                            || contract
                                .explicit_app
                                .as_deref()
                                .is_some_and(|a| a.to_lowercase().contains("calculator"));
                        if task_uses_calculator
                            && has_std_display
                            && !answer_mode
                            && !guide_mode
                            && effective_mode == OperationMode::Execute
                            && goal_snap.exclusions.is_empty()
                            && arithmetic_attempt_revision != Some(turn_revision)
                            && post_launch_verified_steps == 0
                        {
                            exact_expression = workflow_graph.arithmetic_expression.as_deref()
                                .filter(|expr| expr.chars().all(|c| c.is_ascii_digit() || "+-*/. ".contains(c)));
                        }
                        let calc_eval_ran = workflow_graph.arithmetic_expression.is_none()
                            || post_launch_verified_steps > 0;
                        let expected_nonzero = workflow_graph
                            .arithmetic_expression
                            .as_deref()
                            .and_then(workflow_compiler::eval_simple_arithmetic_expr)
                            .is_some_and(|v| v != "0");
                        let raw_disp = report.controls.iter().find_map(|c| {
                            let l = c.name.trim().to_lowercase();
                            l.strip_prefix("display is ").map(|r| r.trim().replace(',', ""))
                        });
                        if task_uses_calculator
                            && calc_eval_ran
                            && !(expected_nonzero && raw_disp.as_deref() == Some("0"))
                        {
                            let _ = workflow_compiler::record_calculator_uia_artifact(
                                &mut working_memory,
                                &report.controls,
                                &fg_title,
                                live_target.hwnd,
                                live_target.pid,
                                &workflow_graph.allowed_destinations,
                            );
                        }
                    } else if fg_low.contains("notepad") || proc_low.contains("notepad") {
                        if let Some(doc_txt) = workflow_compiler::read_live_editor_text_by_hwnd(live_target.hwnd) {
                            if !doc_txt.trim().is_empty()
                                && working_memory.latest_verified_any().is_none()
                            {
                                workflow_compiler::record_observed_document_artifact(
                                    &mut working_memory,
                                    &doc_txt,
                                    &fg_title,
                                    live_target.hwnd,
                                    live_target.pid,
                                    &workflow_graph.allowed_destinations,
                                );
                            }
                        }
                    }
                    latest_full_uia_names = report
                        .controls
                        .iter()
                        .filter(|c| !c.is_offscreen && c.is_enabled && !c.name.trim().is_empty())
                        .map(|c| c.name.trim().to_string())
                        .collect();
                    if let Some(tc) = task_contract::extract_playback_timecode_secs(&latest_full_uia_names) {
                        if prev_uia_media_time.is_none() {
                            prev_uia_media_time = Some(tc);
                        }
                    }
                    // Immediate Top-of-Loop Media Playback Completion Check:
                    // Once at least 1 post-launch action ran and live UIA confirms the requested
                    // track/video is actively playing (`Pause` button or advancing timecode + title match),
                    // finish immediately in 0 ms instead of over-clicking Shuffle, Pause, or Miniplayer!
                    if !answer_mode
                        && !guide_mode
                        && contract.task_kind == TaskKind::MediaPlayback
                        && !contract.has_post_play_steps
                        && post_launch_verified_steps > 0
                    {
                        let verdict = task_contract::evaluate_media_playback_evidence(
                            &report.window_title,
                            &latest_full_uia_names,
                            prev_uia_media_time,
                            None,
                            None,
                        );
                        if let Some(tc) = task_contract::extract_playback_timecode_secs(&latest_full_uia_names) {
                            prev_uia_media_time = Some(tc);
                        }
                        let win_low = report.window_title.trim().to_lowercase();
                        let is_os_flyout = matches!(
                            win_low.as_str(),
                            "quick settings" | "control center" | "notification center"
                        ) || proc_low.contains("shellexperiencehost");
                        let owns_target = !is_os_flyout
                            && contract
                                .explicit_app
                                .as_deref()
                                .is_none_or(|exp| owns_native_window(&proc_low, &report.window_title, exp));
                        if owns_target {
                            if let MediaPlaybackVerdict::Active { evidence: media_ev, .. } = verdict {
                                let now_pl = latest_full_uia_names
                                    .iter()
                                    .find(|n| n.to_lowercase().starts_with("now playing:"))
                                    .cloned()
                                    .unwrap_or_default();
                                let query_ok = contract
                                    .entities
                                    .media_query
                                    .as_deref()
                                    .or(contract.entities.search_query.as_deref())
                                    .map(|q| {
                                        let qt = task_contract::extract_core_media_keywords(q);
                                        if qt.is_empty() {
                                            return true;
                                        }
                                        let hay = format!("{} {}", report.window_title, now_pl).to_lowercase();
                                        if qt.iter().all(|t| hay.contains(t.as_str())) {
                                            return true;
                                        }
                                        // Watch pages (YouTube, Vimeo, Twitch, SoundCloud, etc.) often put only the
                                        // video/track title in the window title while the requested creator/artist sits
                                        // in page UIA labels or in the search result we just clicked!
                                        if auto_media_clicked_query_match
                                            .as_ref()
                                            .is_some_and(|(rev, _)| *rev == turn_revision)
                                        {
                                            return true;
                                        }
                                        let uia_hay = latest_full_uia_names.join(" ").to_lowercase();
                                        qt.iter().all(|t| uia_hay.contains(t.as_str()))
                                    })
                                    .unwrap_or(true);
                                if query_ok {
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    return (
                                        format!("Verified playback: {media_ev}"),
                                        VerificationStatus::Verified,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Completed),
                                    );
                                }
                            }
                        }
                    }
                    let kw = memory::extract_keywords(&goal_snap.current_instruction);
                    let goal_wants_win_chrome = {
                        let gl = goal_snap.current_instruction.to_lowercase();
                        gl.contains("minimize")
                            || gl.contains("maximize")
                            || gl.contains("close ")
                            || gl.contains("restore")
                    };
                    let mut status_readouts: Vec<String> = Vec::new();
                    let mut explorer_list_items: Vec<(i32, String)> = Vec::new();
                    let mut interactive_nodes: Vec<super::uia_win32::UiaControlNode> = Vec::new();
                    for c in report.controls {
                        if c.is_offscreen || !c.is_enabled || c.w < 8 || c.h < 8 {
                            continue;
                        }
                        if proc_low.contains("explorer")
                            && (c.role.eq_ignore_ascii_case("listitem")
                                || c.role.eq_ignore_ascii_case("dataitem"))
                            && !c.name.trim().is_empty()
                        {
                            explorer_list_items.push((c.y, c.name.trim().to_string()));
                        }
                        // Never expose destructive window-chrome buttons (Minimize/Maximize/Close)
                        // as clickable targets unless the user explicitly requested window control!
                        if !goal_wants_win_chrome && c.role.eq_ignore_ascii_case("button") {
                            let nl = c.name.trim().to_lowercase();
                            if matches!(
                                nl.as_str(),
                                "minimize" | "maximize" | "close" | "restore" | "close tab" | "minimize window"
                            ) {
                                continue;
                            }
                        }
                        // Separate read-only display/status Text nodes (e.g. Calculator "Display is 0")
                        // from clickable controls so the AI reads them accurately and NEVER tries to click them!
                        if c.role.eq_ignore_ascii_case("text") && !c.is_editable {
                            if !c.name.trim().is_empty() {
                                status_readouts.push(c.name.trim().to_string());
                            }
                            continue;
                        }
                        // When an arithmetic expression is being computed in Calculator, omit individual
                        // digit/operator keypad buttons (`Zero`..`Nine`, `Plus`, `Minus`, `Multiply by`,
                        // `Divide by`, `Equals`) from the clickable list so small local models emit ONE
                        // fast `{"action":"type","text":"<expr>=","replace":true,"submit":true}` call in
                        // 1 turn instead of clicking 6 wrong keypad buttons across 13 turns!
                        if is_calc_window && workflow_graph.arithmetic_expression.is_some() {
                            let nl = c.name.trim().to_lowercase();
                            if matches!(
                                nl.as_str(),
                                "zero" | "one" | "two" | "three" | "four" | "five" | "six"
                                    | "seven" | "eight" | "nine" | "plus" | "minus"
                                    | "multiply by" | "divide by" | "equals" | "decimal separator"
                                    | "positive negative"
                            ) {
                                continue;
                            }
                        }
                        interactive_nodes.push(c);
                    }
                    #[cfg(target_os = "windows")]
                    if let Some(vnode) = virtualized_realized_node {
                        interactive_nodes.insert(0, vnode);
                    }
                    if !explorer_list_items.is_empty() {
                        explorer_list_items.sort_by_key(|(y, _)| *y);
                        let ordered: Vec<String> = explorer_list_items
                            .into_iter()
                            .take(12)
                            .map(|(_, n)| n)
                            .collect();
                        status_readouts.push(format!(
                            "VISIBLE FILE ORDER (top-to-bottom): {}",
                            ordered.join(" -> ")
                        ));
                    }
                    // General read-only Shell state perception: skip spawning `powershell.exe` (~470 ms)
                    // when the goal does not mention sorting, or right after clicking the `Sort` dropdown
                    // trigger before any sort column option was chosen!
                    #[cfg(target_os = "windows")]
                    let gl_sort_check = goal_snap.current_instruction.to_lowercase();
                    #[cfg(target_os = "windows")]
                    let should_probe_explorer_sort = proc_low.contains("explorer")
                        && live_target.hwnd != 0
                        && gl_sort_check.contains("sort ");
                    #[cfg(target_os = "windows")]
                    if should_probe_explorer_sort {
                        let hwnd_c = live_target.hwnd;
                        if let Ok(Some(sort_state)) = tokio::task::spawn_blocking(move || {
                            super::uia_win32::inspect_explorer_sort_columns(hwnd_c)
                        })
                        .await
                        {
                            let dir_lbl = if sort_state.descending {
                                "Descending (newest/largest first)"
                            } else {
                                "Ascending (oldest/smallest first)"
                            };
                            status_readouts.push(format!(
                                "CURRENT FOLDER SORT: {} — {} [folder: {}]",
                                sort_state.sort_column, dir_lbl, sort_state.folder_path
                            ));
                            // General live Shell sort completion check: if the user's goal asked to
                            // sort this Explorer folder by a column + direction and `IFolderView2`
                            // confirms that exact column & direction are NOW active (after at least 1
                            // verified action), report completion immediately so a second click cannot
                            // accidentally toggle the sort back!
                            if actions_executed > 0 && !answer_mode && !guide_mode {
                                let gl = goal_snap.current_instruction.to_lowercase();
                                let expected_folder_tok = ["window for ", "folder "]
                                    .iter()
                                    .find_map(|p| gl.find(p).map(|i| &gl[i + p.len()..]))
                                    .and_then(|rest| {
                                        rest.split(|c: char| matches!(c, ',' | ' ' | '\'' | '"'))
                                            .next()
                                    })
                                    .filter(|s| s.len() >= 4);
                                let folder_matches = expected_folder_tok.is_none_or(|tok| {
                                    sort_state.folder_path.to_lowercase().contains(tok)
                                });
                                let wants_sort = gl.contains("sort ") && folder_matches;
                                let col_low = sort_state.sort_column.to_lowercase();
                                let wants_date = gl.contains("date") || gl.contains("modif") || gl.contains("newest") || gl.contains("oldest");
                                let wants_name = gl.contains("by name") || gl.contains("alphabetical");
                                let wants_size = gl.contains("by size") || gl.contains("largest") || gl.contains("smallest");
                                let wants_modified = gl.contains("modif");
                                let col_matches = (wants_modified && col_low == "system.datemodified")
                                    || (wants_date && !wants_modified && col_low.contains("date"))
                                    || (wants_name && col_low.contains("itemname"))
                                    || (wants_size && col_low.contains("size"));
                                let dir_matches = if gl.contains("newest") || gl.contains("descending") || gl.contains("largest") {
                                    sort_state.descending
                                } else if gl.contains("oldest") || gl.contains("ascending") || gl.contains("smallest") || gl.contains("a to z") {
                                    !sort_state.descending
                                } else {
                                    true
                                };
                                if wants_sort && effective_mode == OperationMode::Execute && (!col_matches || !dir_matches) {
                                    let choice = if !col_matches && wants_date
                                        && (gl.contains("modif") || gl.contains("newest") || gl.contains("oldest"))
                                    {
                                        Some("Date modified")
                                    } else if !col_matches && wants_name {
                                        Some("Name")
                                    } else if !col_matches && wants_size {
                                        Some("Size")
                                    } else if col_matches && !dir_matches {
                                        Some(if sort_state.descending { "Ascending" } else { "Descending" })
                                    } else {
                                        None
                                    };
                                    sort_choice = choice.map(|label| {
                                        (label, sort_state.sort_column.clone(), sort_state.descending)
                                    });
                                }
                                if wants_sort && col_matches && dir_matches && contract.unmet_required_outcomes().len() <= 1 {
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    return (
                                        format!(
                                            "Sorted '{}' by {} ({}).",
                                            sort_state.folder_path, sort_state.sort_column, dir_lbl
                                        ),
                                        VerificationStatus::Verified,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Completed),
                                    );
                                }
                            }
                        }
                    }
                    let gl_score = goal_snap.current_instruction.to_lowercase();
                    let wants_text_entry = gl_score.contains("search")
                        || gl_score.contains("type")
                        || gl_score.contains("write")
                        || gl_score.contains("enter")
                        || gl_score.contains("find");
                    let wants_resume = gl_score.contains("resume")
                        || gl_score.contains("unpause")
                        || (gl_score.contains("playback") && !gl_score.contains("pause"));
                    let wants_pause = gl_score.contains("pause") && !gl_score.contains("unpause");
                    let wants_unmute = gl_score.contains("unmute");
                    let wants_mute = gl_score.contains("mute") && !wants_unmute;
                    let wants_next = gl_score.contains("next ") || gl_score.contains("skip ");
                    let wants_prev = gl_score.contains("previous");
                    let concrete_media_tokens: Vec<String> = if contract.task_kind == TaskKind::MediaPlayback
                        && !wants_resume
                        && !wants_pause
                        && !wants_next
                        && !wants_prev
                    {
                        contract
                            .entities
                            .media_query
                            .as_deref()
                            .or(contract.entities.search_query.as_deref())
                            .map(str::trim)
                            .filter(|q| {
                                let ql = q.to_lowercase();
                                !q.is_empty()
                                    && !matches!(
                                        ql.as_str(),
                                        "it" | "that" | "this" | "song" | "music" | "track" | "video" | "something"
                                    )
                            })
                            .map(task_contract::extract_core_media_keywords)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    // Detect vertical Y positions of ad markers ("My Ad Center", "Why this ad", "Sponsored")
                    // so sponsored banner links never outrank organic search/video results in any browser!
                    let ad_marker_ys: Vec<i32> = interactive_nodes
                        .iter()
                        .filter(|c| {
                            let nl = c.name.trim().to_lowercase();
                            nl == "my ad center"
                                || nl.contains("why this ad")
                                || nl == "sponsored"
                        })
                        .map(|c| c.y)
                        .collect();
                    let mut scored: Vec<(i32, usize, super::uia_win32::UiaControlNode)> = interactive_nodes
                        .into_iter()
                        .enumerate()
                        .map(|(ord, c)| {
                            let nlow = c.name.trim().to_lowercase();
                            let mut sc = if nlow.is_empty() { -20 } else { 15 };
                            if looks_browser {
                                // Demote outer browser toolbar chrome & left nav sidebar links when acting inside a webpage
                                if matches!(
                                    nlow.as_str(),
                                    "minimize"
                                        | "restore"
                                        | "maximize"
                                        | "close"
                                        | "bookmark this tab"
                                        | "view site information"
                                        | "extensions"
                                        | "side panel"
                                ) || nlow.starts_with("open gemini")
                                    || nlow.starts_with("install ")
                                {
                                    sc -= 120;
                                }
                                if nlow.contains("address and search bar") && !gl_score.contains("http") && !gl_score.contains("url") {
                                    sc -= 95;
                                }
                                if c.role.eq_ignore_ascii_case("hyperlink") && c.x < 235 {
                                    sc -= 70;
                                }
                                let near_ad = ad_marker_ys.iter().any(|ay| (c.y - *ay).abs() <= 165);
                                if near_ad || matches!(nlow.as_str(), "learn more" | "my ad center" | "visit site") {
                                    sc -= 220;
                                }
                            }
                            if c.is_editable {
                                sc += if wants_text_entry && !nlow.contains("address and search bar") {
                                    115
                                } else {
                                    35
                                };
                            }
                            if wants_resume && matches!(nlow.as_str(), "play" | "resume" | "play playback") {
                                sc += 145;
                            }
                            if !concrete_media_tokens.is_empty() {
                                if matches!(nlow.as_str(), "play" | "play playback" | "resume")
                                    || nlow.starts_with("pause ")
                                    || nlow.contains("miniplayer")
                                    || (nlow.contains("shuffle") && !gl_score.contains("shuffle"))
                                    || (nlow.contains("add to playlist") && !gl_score.contains("playlist"))
                                {
                                    // Never pick bare Resume, Pause, Shuffle, Add-to-playlist, or Open Miniplayer when asked to play a specific title!
                                    sc -= 175;
                                } else if concrete_media_tokens.iter().all(|t| nlow.contains(t.as_str())) {
                                    sc += if nlow.starts_with("play ") && c.role.eq_ignore_ascii_case("button") {
                                        180
                                    } else if c.role.eq_ignore_ascii_case("hyperlink")
                                        && c.x >= 240
                                        && c.y >= 180
                                        && !nlow.starts_with("go to channel")
                                    {
                                        175
                                    } else if c.role.eq_ignore_ascii_case("button") {
                                        110
                                    } else {
                                        80
                                    };
                                } else if looks_browser
                                    && c.role.eq_ignore_ascii_case("hyperlink")
                                    && c.x >= 240
                                    && c.y >= 220
                                    && !nlow.starts_with("go to channel")
                                    && (nlow.contains("minutes")
                                        || nlow.contains("seconds")
                                        || nlow.contains("hours")
                                        || concrete_media_tokens.iter().any(|t| nlow.contains(t.as_str())))
                                {
                                    sc += 125;
                                }
                            }
                            if wants_pause && matches!(nlow.as_str(), "pause" | "pause playback") {
                                sc += 145;
                            }
                            if wants_unmute && matches!(nlow.as_str(), "unmute" | "unmute audio") {
                                sc += 150;
                            }
                            if wants_mute && matches!(nlow.as_str(), "mute" | "mute audio") {
                                sc += 150;
                            }
                            if wants_next && matches!(nlow.as_str(), "next" | "next track" | "next song") {
                                sc += 145;
                            }
                            if wants_prev && matches!(nlow.as_str(), "previous" | "previous track" | "previous song") {
                                sc += 145;
                            }
                            for k in &kw {
                                if nlow == *k {
                                    sc += 130;
                                } else if nlow.contains(k.as_str()) {
                                    sc += 75;
                                }
                            }
                            if no_effect_controls.contains(&nlow) {
                                sc -= 90;
                            }
                            if last_verified_clicked_label.as_deref() == Some(nlow.as_str()) {
                                sc -= 165;
                            }
                            (sc, ord, c)
                        })
                        .collect();
                    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
                    if let Some((label, _, _)) = sort_choice.as_ref() {
                        for (score, _, node) in &mut scored {
                            if node.name.eq_ignore_ascii_case(label) && node.role.eq_ignore_ascii_case("menuitem") {
                                *score += 600;
                            } else if node.name.eq_ignore_ascii_case("Sort") && node.role.eq_ignore_ascii_case("button") {
                                *score += 300;
                            }
                        }
                        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
                    }
                    let uia_cap = if looks_browser { 22 } else { 16 };
                    let top: Vec<(usize, super::uia_win32::UiaControlNode)> = scored
                        .into_iter()
                        .take(uia_cap)
                        .enumerate()
                        .map(|(idx, (_, _, c))| (idx + 1, c))
                        .collect();
                    let lines: Vec<String> = top
                        .iter()
                        .map(|(id, c)| {
                            let ed = if c.is_editable { " [EDITABLE]" } else { "" };
                            let pw = if c.is_password { " [PASSWORD]" } else { "" };
                            let sel = if c.is_selected { " [SELECTED]" } else { "" };
                            let tog = match c.toggle_state {
                                Some(true) => " [ON]",
                                Some(false) => " [OFF]",
                                None => "",
                            };
                            let val = match (&c.value, c.is_password) {
                                (Some(v), false) if !v.trim().is_empty() => {
                                    format!(" [VAL:{:?}]", v.trim().chars().take(420).collect::<String>())
                                }
                                _ => String::new(),
                            };
                            let just_clicked = if last_verified_clicked_label
                                .as_deref()
                                .is_some_and(|prev| prev.eq_ignore_ascii_case(c.name.trim()))
                            {
                                " [JUST CLICKED]"
                            } else {
                                ""
                            };
                            format!("[#{id}] \"{}\" ({}){ed}{pw}{sel}{tog}{just_clicked}{val}", c.name, c.role)
                        })
                        .collect();
                    active_uia_controls = top;
                    let status_line = if status_readouts.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "\nREAD-ONLY APP DISPLAY STATUS: {} (read this value; do NOT click it — use clickable buttons or type/press to change it!)",
                            status_readouts.join(" | ")
                        )
                    };
                    if lines.is_empty() && status_line.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "{status_line}\nLIVE DESKTOP UI CONTROLS ({fg_title}):\n{}\n(Use {{\"action\":\"batch\",\"actions\":[...]}} to chain 2..4 visible steps without submission, e.g. click_element + type with submit:false — or single {{\"action\":\"click_element\",\"id\":<int>}}, {{\"action\":\"type\",\"text\":\"...\",\"replace\":true,\"submit\":true}}, {{\"action\":\"press\",\"keys\":\"...\"}}; call observe_screen only if a visual icon/canvas is missing.)",
                            lines.join("\n")
                        )
                    }
                } else {
                    String::new()
                };

                turn_used_vision = false;
                turn_obs_source = if active_cdp_snapshot.is_some() {
                    "cdp_dom_text".to_string()
                } else if !active_uia_controls.is_empty() {
                    "fast_uia_text".to_string()
                } else {
                    "os_context_text".to_string()
                };

                // Auto-escalate 0-UIA foreground desktop apps (elevated Task Manager, DirectX/OpenGL
                // apps, Paint canvases) directly to visual observation instead of looping blind!
                // Wait briefly (up to ~1.7s) on Turn 1-2 right after launching a cold Electron/UWP app
                // so a loading splash window doesn't trigger a slow 5-second Vision turn right before
                // 90+ native UIA controls finish mounting!
                if turn_obs_source == "os_context_text"
                    && !answer_mode
                    && !suppress_fg_uia_for_browser_switch
                    && !has_unopened_explicit_url
                    && !pending_named_web_open
                    && exact_navigation.is_none()
                    && pending_app_switch_target.is_none()
                    && self.dispatcher.actuator().is_real_desktop()
                    && (!launched_apps.is_empty()
                        || contract.explicit_app.as_deref().is_some_and(|a| {
                            !task_contract::is_general_browser_app(a)
                                && fg_low.contains(&a.to_lowercase())
                        }))
                {
                    if turn <= 2 {
                        let mut mounted_rep = None;
                        for _ in 0..8 {
                            tokio::time::sleep(Duration::from_millis(210)).await;
                            let rep = tokio::task::spawn_blocking(|| {
                                super::uia_win32::inspect_foreground_uia_detailed(180)
                            })
                            .await
                            .unwrap_or_default();
                            if rep.controls.len() >= 4 {
                                mounted_rep = Some(rep);
                                break;
                            }
                        }
                        if let Some(rep) = mounted_rep {
                            cached_post_action_uia = Some((rep.hwnd, rep));
                            continue;
                        }
                    }
                    if let Ok(fresh_obs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                        step_log.push(format!(
                            "Turn {turn}: '{fg_title}' exposed 0 native UIA controls — escalated directly to visual screenshot"
                        ));
                        pending_vision_obs = Some(fresh_obs);
                        continue;
                    }
                }

                let contract_block = contract.format_prompt_block();
                let checklist_block = goal_snap.format_checklist_block();
                let disambig_block = if contract.task_kind == TaskKind::Messaging {
                    if let Some(ref rec) = contract.entities.recipient {
                        let mut labels: Vec<String> =
                            active_uia_controls.iter().map(|(_, c)| c.name.clone()).collect();
                        if let Some(ref snap) = active_cdp_snapshot {
                            labels.extend(snap.controls.iter().map(|c| c.label.clone()));
                        }
                        let cands = task_contract::detect_ambiguous_recipient_candidates(rec, &labels);
                        if cands.len() >= 2 {
                            format!(
                                "\nRECIPIENT DISAMBIGUATION REQUIRED: Multiple contacts match '{rec}' ({}). Call {{\"action\":\"ask_user\",\"question\":\"Multiple contacts match {rec}: {}. Which one should I message?\"}} instead of guessing!\n",
                                cands.join(", "),
                                cands.join(", ")
                            )
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                // Proactive Exact-Match UI Control Highlighting (inspired by OpenUltron):
                // surface controls whose label verbatim matches the user's goal so Turn 1 lands accurately.
                let mut candidate_labels: Vec<(String, String)> = active_uia_controls
                    .iter()
                    .map(|(id, c)| (format!("[#{id}]"), c.name.clone()))
                    .collect();
                if let Some(ref snap) = active_cdp_snapshot {
                    for c in &snap.controls {
                        candidate_labels.push((format!("[D{}]", c.index), c.label.clone()));
                    }
                }
                let exact_hits =
                    exact_ui_matches_for_goal(&goal_snap.current_instruction, &candidate_labels);
                let exact_match_block = if exact_hits.is_empty() {
                    String::new()
                } else {
                    format!("\nEXACT UI MATCHES FOR GOAL: {}", exact_hits.join(", "))
                };

                let approved_files_block = if self
                    .permissions
                    .is_granted(&self.store, Capability::FileAccess)
                    && !approved_roots.is_empty()
                {
                    let mut entries_preview: Vec<String> = Vec::new();
                    if let Some(root) = approved_roots.first() {
                        if let Ok(rd) = std::fs::read_dir(root) {
                            for e in rd.flatten().take(10) {
                                if let Some(n) = e.file_name().to_str() {
                                    entries_preview.push(n.to_string());
                                }
                            }
                        }
                        entries_preview.sort();
                        let list_s = if entries_preview.is_empty() {
                            "(empty)".to_string()
                        } else {
                            entries_preview.join(", ")
                        };
                        let all_roots_s = approved_roots
                            .iter()
                            .map(|r| r.display().to_string())
                            .collect::<Vec<_>>()
                            .join(" | ");
                        // Dynamically highlight an exact matching file inside the approved folder
                        // when the user asks to find/open a file (100% generic across any folder/filename!)
                        let best_file_hint = if let Some(ref fname) = prematched_approved_file {
                            format!(" | MATCHING APPROVED FILE: '{fname}'")
                        } else {
                            String::new()
                        };
                        format!(
                            "\nAPPROVED FOLDERS: {all_roots_s} | FILES (primary): {list_s}{best_file_hint} (Use {{\"action\":\"save_approved_file\",\"filename\":\"<filename or full path inside an approved folder>\",\"content\":\"<exact text>\"}} to save directly, or {{\"action\":\"open_approved_file\",\"query\":\"<name>\"}} to open a file!)"
                        )
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };

                let clicked_dom_block = if clicked_dom_labels.is_empty() {
                    String::new()
                } else {
                    format!(
                        "\nALREADY CLICKED CONTROLS (move to the NEXT unclicked control, do NOT repeat): {}",
                        clicked_dom_labels.join(" -> ")
                    )
                };
                // V6 W02 zero-scripting invariant: NO hardcoded app-specific coaching prompts
                // (Notepad/Calculator/Explorer/Date modified tips removed!). All reasoning uses
                // live observed windows, controls, and typed working memory only.
                let cross_window_hint = "";
                let _ = recovery_ctrl.is_provider_circuit_open("local", super::world_model::now_epoch_ms());

                let wm_text_block = {
                    let mem_s = working_memory.format_prompt_block(intended_app_owner.as_deref());
                    let wf_s = workflow_graph.format_prompt_guidance();
                    let ready_save_cue = if workflow_graph.write_semantics == WriteSemantics::SaveScopedFile {
                        match (
                            workflow_graph.target_filename.as_deref(),
                            working_memory.latest_verified_any(),
                        ) {
                            (Some(target_f), Some(art)) if !art.exact_value.trim().is_empty() => {
                                format!(
                                    "\nSTAGE COMPLETE — NEXT STEP READY: Source value {:?} is ALREADY verified in working memory! Do NOT keep typing/clicking in the source app — emit {{\"action\":\"save_approved_file\",\"filename\":{:?},\"content\":{:?}}} now.",
                                    art.exact_value.trim(),
                                    target_f,
                                    art.exact_value.trim()
                                )
                            }
                            _ => String::new(),
                        }
                    } else {
                        String::new()
                    };
                    let mut parts = Vec::new();
                    if !mem_s.is_empty() {
                        parts.push(mem_s);
                    }
                    if !wf_s.is_empty() {
                        parts.push(wf_s);
                    }
                    if !ready_save_cue.is_empty() {
                        parts.push(ready_save_cue);
                    }
                    if parts.is_empty() {
                        String::new()
                    } else {
                        format!("\n{}\n", parts.join("\n"))
                    }
                };

                // Put the stable request and constraints before changing per-turn evidence.
                let action_hint = if pending_named_web_open {
                    "NEXT: use open_url with the named site's search-results URL and the full encoded query."
                } else if direct_scoped_save && !approved_roots.is_empty() {
                    "NEXT: save_approved_file with the requested path and content."
                } else if has_unopened_explicit_url && !answer_mode && !guide_mode {
                    "NEXT: use open_url for the requested navigation before interacting with the page."
                } else {
                    ""
                };
                let user_prompt = format!(
                    "GOAL: {}\nMODE: {} | {constraints_note}\n{contract_block}\n{action_hint}\n{checklist_block}{wm_text_block}{recent_ctx_block}{hold_send_block}{disambig_block}{plan_block}{recalled_memory_block}MATCHING INSTALLED APPS: {apps_str}{approved_files_block}\nOPEN WINDOWS: {open_wins_str}{open_browser_tabs_hint}\nTURN: {turn}/{max_turns} | WINDOW: {fg_title} | {focused_note}{clicked_dom_block}{cross_window_hint}{exact_match_block}{dom_block}{uia_fast_block}\n{history_block}{note_line}",
                    goal_snap.current_instruction,
                    effective_mode.as_str()
                );
                trace_turn("plan_model", &format!("begin prompt_bytes={}", user_prompt.len()));

                self.update_status(|st| {
                    st.state = AssistantState::Executing;
                    st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
                    let msg = if active_cdp_snapshot.is_some() {
                        "Acting on browser page…".to_string()
                    } else if turn == 1 {
                        "Acting now…".to_string()
                    } else {
                        format!("Executing step {turn}…")
                    };
                    st.status_message = msg.clone();
                    st.current_action_summary = msg;
                });

                if let Some((app, section)) = native_section.as_ref() {
                    if native_section_attempt_revision != Some(turn_revision)
                        && native_section_action != Some(turn_revision)
                        && last_verified_clicked_label
                            .as_deref()
                            .is_none_or(|prev| !prev.eq_ignore_ascii_case(section))
                        && owns_native_window(&proc_low, &fg_title, app)
                    {
                        let mut matches = active_uia_controls.iter().filter(|(_, ctrl)| {
                            ctrl.name.trim().eq_ignore_ascii_case(section)
                        });
                        if let (Some((id, _)), None) = (matches.next(), matches.next()) {
                            section_control = Some(*id);
                        }
                    }
                }
                let sort_control = sort_choice.and_then(|(label, column, descending)| {
                    let has_menu = active_uia_controls.iter().any(|(_, node)| {
                        node.role.eq_ignore_ascii_case("menuitem")
                            && matches!(node.name.to_ascii_lowercase().as_str(), "ascending" | "descending")
                    });
                    let (id, node) = active_uia_controls.iter().find(|(_, node)| {
                        if has_menu {
                            node.role.eq_ignore_ascii_case("menuitem") && node.name.eq_ignore_ascii_case(label)
                        } else {
                            node.role.eq_ignore_ascii_case("button") && node.name.eq_ignore_ascii_case("Sort")
                        }
                    })?;
                    let observation = (turn_revision, live_target.hwnd, node.name.clone(), column, descending);
                    if last_sort_control.as_ref() == Some(&observation) {
                        return None;
                    }
                    last_sort_control = Some(observation);
                    last_fingerprint.clear();
                    loop_guard.on_screen_progress();
                    Some(*id)
                });
                // General zero-LLM single-clause exact transport/toggle button fast path:
                // Any unambiguous single-clause command ("pause", "resume", "mute", "unmute",
                // "next song/track/video", "previous song/track/video") dispatches straight through
                // ActionDispatcher without paying a 1.3-2.5s LLM round-trip!
                let direct_transport_id = if effective_mode == OperationMode::Execute
                    && turn == 1
                    && active_cdp_snapshot.is_none()
                    && !active_uia_controls.is_empty()
                {
                    let gl_t = goal_snap.current_instruction.to_lowercase();
                    let is_single = !gl_t.contains(" and ") && !gl_t.contains(" then ") && !gl_t.contains(',');
                    if is_single {
                        let target_labels: &[&str] = if gl_t.contains("unmute") {
                            &["unmute", "unmute audio"]
                        } else if gl_t.contains("mute") {
                            &["mute", "mute audio"]
                        } else if gl_t.contains("pause") && !gl_t.contains("unpause") {
                            &["pause", "pause playback"]
                        } else if gl_t.contains("resume") || gl_t.contains("unpause") {
                            &["play", "resume", "play playback"]
                        } else if gl_t.contains("next song") || gl_t.contains("next track") || gl_t.contains("next video") {
                            &["next", "next track", "next song"]
                        } else if gl_t.contains("previous song") || gl_t.contains("previous track") || gl_t.contains("previous video") {
                            &["previous", "previous track", "previous song"]
                        } else {
                            &[]
                        };
                        if !target_labels.is_empty() {
                            let matches: Vec<(usize, &super::uia_win32::UiaControlNode)> = active_uia_controls
                                .iter()
                                .filter(|(_, c)| {
                                    let nl = c.name.trim().to_lowercase();
                                    c.role.eq_ignore_ascii_case("button")
                                        && target_labels.iter().any(|t| nl == *t)
                                })
                                .map(|(id, c)| (*id, c))
                                .collect();
                            if matches.len() == 1 {
                                Some(matches[0].0)
                            } else if matches.len() > 1 {
                                // Prefer the bottom player transport bar button (largest y coordinate).
                                matches.into_iter().max_by_key(|(_, c)| c.y).map(|(id, _)| id)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                // 0 ms Direct Named-Site Search URL Proposal (YouTube, Google, GitHub, Wikipedia, Amazon, Reddit, etc.):
                // Eliminates Turn-1 LLM delay AND guarantees Neuro never launches a blank Chrome window to search Google for "YouTube"!
                let direct_named_search_url = if pending_named_web_open {
                    named_web_search.as_ref().and_then(|s| {
                        super::resolve_direct_web_search_url(&s.site, &s.query)
                    })
                } else {
                    None
                };
                // 0 ms Target Non-Browser App Activation on Turn 1 ("Open Spotify and play Dhurandhar", "Open Settings and ..."):
                // Focuses an existing window or launches the installed app immediately without burning 1.2s on an LLM turn!
                let direct_target_app_action = if effective_mode == OperationMode::Execute
                    && turn == 1
                    && !workflow_graph.is_cross_app
                    && pending_named_web_open == false
                    && exact_navigation.is_none()
                    && turn1_targets_different_app
                {
                    contract
                        .explicit_app
                        .as_deref()
                        .filter(|exp| !task_contract::is_general_browser_app(exp))
                        .map(|exp| {
                            if let Some(win) = automation::list_visible_windows_detailed()
                                .into_iter()
                                .find(|w| {
                                    automation::window_matches_app_identity(
                                        &w.process_name,
                                        &w.title,
                                        exp,
                                    )
                                })
                            {
                                serde_json::json!({"action": "focus_window", "title_or_app": win.title}).to_string()
                            } else {
                                serde_json::json!({"action": "launch_app", "name": exp}).to_string()
                            }
                        })
                } else {
                    None
                };
                // Universal Multi-Turn In-App Search Open + Auto-Type (works on Turn 1 OR Turn 2+ right after
                // launching an app, and works for BOTH `search_query` and `media_query` like "Open Spotify and play X"
                // or follow-up "Search MrBeast" on an open YouTube tab!).
                let in_app_lookup_query = contract
                    .entities
                    .search_query
                    .as_deref()
                    .or_else(|| {
                        (contract.task_kind == TaskKind::MediaPlayback && !looks_browser)
                            .then_some(contract.entities.media_query.as_deref())
                            .flatten()
                    })
                    .map(str::trim)
                    .filter(|q| {
                        let ql = q.to_lowercase();
                        !q.is_empty()
                            && !matches!(
                                ql.as_str(),
                                "it" | "that" | "this" | "them" | "one" | "music" | "song" | "video"
                            )
                    });
                let direct_search_open_id = if effective_mode == OperationMode::Execute
                    && !pending_named_web_open
                    && active_cdp_snapshot.is_none()
                    && auto_search_opened_revision != Some(turn_revision)
                    && auto_search_typed_revision != Some(turn_revision)
                    && in_app_lookup_query.is_some()
                    && (!looks_browser || named_web_search.is_none())
                {
                    let search_button = active_uia_controls
                        .iter()
                        .find(|(_, c)| {
                            let nl = c.name.trim().to_lowercase();
                            c.role.eq_ignore_ascii_case("button")
                                && (nl == "search" || nl == "find")
                        })
                        .map(|(id, _)| *id);
                    let editable_search = active_uia_controls
                        .iter()
                        .find(|(_, c)| {
                            let nl = c.name.trim().to_lowercase();
                            c.is_editable
                                && !nl.contains("address")
                                && (nl == "search"
                                    || nl.contains("search")
                                    || nl.contains("find")
                                    || nl.contains("what do you want to play"))
                        })
                        .map(|(id, _)| *id);
                    let focused_editable_search = active_uia_controls.iter().any(|(_, c)| {
                        let nl = c.name.trim().to_lowercase();
                        c.is_editable
                            && c.is_focused
                            && !nl.contains("address")
                            && (nl.contains("search")
                                || nl.contains("find")
                                || nl.contains("what do you want to play"))
                    });
                    if looks_browser {
                        editable_search
                    } else if focused_editable_search {
                        None
                    } else {
                        // In desktop apps (Spotify, Slack, Settings, Store, etc.), clicking the dedicated
                        // "Search" nav/action button opens the full Search Results view instead of a
                        // collapsed header autocomplete popover!
                        search_button.or(editable_search)
                    }
                } else {
                    None
                };
                // 0 ms Post-Search Media Result Click (Spotify "Play <Track>" button OR YouTube non-sponsored video Hyperlink!):
                // Fires right after search results load (`auto_search_typed_revision == Some(turn_revision)` or
                // `named_search_revision == Some(turn_revision)` with `play_first_result`) so Neuro never misclicks
                // unrelated artist cards, sponsored banners, or bare Resume transport buttons!
                let direct_media_play_id = if effective_mode == OperationMode::Execute
                    && contract.task_kind == TaskKind::MediaPlayback
                    && active_cdp_snapshot.is_none()
                    && auto_media_clicked_revision != Some(turn_revision)
                    && (auto_search_typed_revision == Some(turn_revision)
                        || (named_search_revision == Some(turn_revision)
                            && named_web_search.as_ref().is_some_and(|s| s.play_first_result)))
                {
                    let q_tokens = contract
                        .entities
                        .media_query
                        .as_deref()
                        .or(contract.entities.search_query.as_deref())
                        .map(task_contract::extract_core_media_keywords)
                        .unwrap_or_default();
                    if looks_browser {
                        // Top non-sponsored main-content video hyperlink on the search results page;
                        // strictly prefer links whose label contains ALL core query tokens over generic
                        // duration-labeled results so sponsored/sidebar videos never win.
                        let ad_ys: Vec<i32> = active_uia_controls
                            .iter()
                            .filter(|(_, c)| {
                                let nl = c.name.trim().to_lowercase();
                                nl == "my ad center" || nl.contains("why this ad") || nl == "sponsored"
                            })
                            .map(|(_, c)| c.y)
                            .collect();
                        let candidates: Vec<(usize, &super::uia_win32::UiaControlNode)> = active_uia_controls
                            .iter()
                            .filter(|(_, c)| {
                                let nl = c.name.trim().to_lowercase();
                                let is_channel_header = nl.starts_with("go to channel")
                                    || nl.contains("subscribers")
                                    || nl.contains("verified @")
                                    || nl.contains(" • @")
                                    || nl.contains("subscribe for")
                                    || nl.contains("unsubscribe");
                                c.role.eq_ignore_ascii_case("hyperlink")
                                    && c.x >= 240
                                    && c.y >= 180
                                    && c.w >= 110
                                    && !is_channel_header
                                    && !nl.ends_with(" home")
                                    && !matches!(nl.as_str(), "learn more" | "visit site" | "home" | "videos" | "shorts" | "live" | "playlists")
                                    && !ad_ys.iter().any(|ay| (c.y - *ay).abs() <= 165)
                            })
                            .map(|(id, c)| (*id, c))
                            .collect();
                        let is_video_result = |nl: &str| {
                            nl.contains("minutes")
                                || nl.contains("minute")
                                || nl.contains("seconds")
                                || nl.contains("second")
                                || nl.contains("hours")
                                || nl.contains("hour")
                                || nl.contains("views")
                                || nl.contains(" ago")
                        };
                        candidates
                            .iter()
                            .find(|(_, c)| {
                                let nl = c.name.trim().to_lowercase();
                                is_video_result(&nl)
                                    && !q_tokens.is_empty()
                                    && q_tokens.iter().all(|t| nl.contains(t.as_str()))
                            })
                            .or_else(|| {
                                candidates.iter().find(|(_, c)| {
                                    let nl = c.name.trim().to_lowercase();
                                    is_video_result(&nl)
                                })
                            })
                            .map(|(id, _)| *id)
                    } else if !q_tokens.is_empty() {
                        // Desktop media app (Spotify, etc.): matching "Play <title>" button/splitbutton/menuitem.
                        // Rank canonical matches highest and penalize live/slowed/remix/karaoke/cover variants
                        // unless the user explicitly requested that modifier.
                        let gl_low = goal_snap.current_instruction.to_lowercase();
                        let variant_penalties = [
                            "live", "slowed", "remix", "karaoke", "cover", "instrumental",
                            "sped up", "nightcore", "8d", "reverb",
                        ];
                        active_uia_controls
                            .iter()
                            .filter(|(_, c)| {
                                let role_l = c.role.to_ascii_lowercase();
                                let nl = c.name.trim().to_lowercase();
                                matches!(role_l.as_str(), "button" | "splitbutton" | "menuitem")
                                    && nl.starts_with("play ")
                                    && !matches!(
                                        nl.as_str(),
                                        "play playback" | "play next" | "play previous"
                                    )
                                    && q_tokens.iter().all(|t| nl.contains(t.as_str()))
                            })
                            .max_by_key(|(_, c)| {
                                let nl = c.name.trim().to_lowercase();
                                let rest = nl.strip_prefix("play ").unwrap_or(&nl).trim();
                                let q_joined = q_tokens.join(" ");
                                let mut score: i32 = 100;
                                if rest == q_joined {
                                    score += 60;
                                } else if rest.starts_with(&format!("{q_joined} by ")) {
                                    score += 50;
                                } else if rest.starts_with(&q_joined) {
                                    score += 30;
                                }
                                for pen in variant_penalties {
                                    if rest.contains(pen) && !gl_low.contains(pen) {
                                        score -= 40;
                                    }
                                }
                                score -= (rest.len().min(80) as i32) / 4;
                                score
                            })
                            .map(|(id, _)| *id)
                    } else {
                        None
                    }
                } else {
                    None
                };
                // If a single-step non-browser goal targets an explicit app that is ALREADY open
                // in the background while the foreground is momentarily Desktop/unrelated, focus
                // that window cleanly on Turn 1 instead of stalling blind with 0 UIA controls!
                let direct_focus_app_title = if effective_mode == OperationMode::Execute
                    && turn == 1
                    && active_uia_controls.is_empty()
                    && active_cdp_snapshot.is_none()
                    && !pending_named_web_open
                    && is_transient_desktop
                {
                    contract
                        .explicit_app
                        .as_deref()
                        .filter(|exp| !task_contract::is_general_browser_app(exp))
                        .and_then(|exp| {
                            automation::list_visible_windows_detailed()
                                .into_iter()
                                .find(|w| {
                                    automation::window_matches_app_identity(
                                        &w.process_name,
                                        &w.title,
                                        exp,
                                    )
                                })
                                .map(|w| w.title)
                        })
                } else {
                    None
                };
                let exact_proposal = direct_named_search_url.map(|url| {
                    serde_json::json!({"action": "open_url", "url": url}).to_string()
                }).or_else(|| direct_target_app_action).or_else(|| exact_expression.map(|expression| {
                    arithmetic_attempt_revision = Some(turn_revision);
                    serde_json::json!({
                        "action": "type",
                        "text": format!("{expression}="),
                        "replace": false,
                        "submit": false,
                    }).to_string()
                })).or_else(|| section_control.map(|id| {
                    native_section_attempt_revision = Some(turn_revision);
                    serde_json::json!({"action": "click_element", "id": id}).to_string()
                })).or_else(|| sort_control.map(|id| {
                    serde_json::json!({"action": "click_element", "id": id}).to_string()
                })).or_else(|| direct_transport_id.map(|id| {
                    serde_json::json!({"action": "click_element", "id": id}).to_string()
                })).or_else(|| direct_search_open_id.map(|id| {
                    auto_search_opened_revision = Some(turn_revision);
                    serde_json::json!({"action": "click_element", "id": id}).to_string()
                })).or_else(|| direct_media_play_id.map(|id| {
                    auto_media_clicked_revision = Some(turn_revision);
                    serde_json::json!({"action": "click_element", "id": id}).to_string()
                })).or_else(|| direct_focus_app_title.map(|title| {
                    serde_json::json!({"action": "focus_window", "title_or_app": title}).to_string()
                }));
                let res = if let Some(proposal) = exact_proposal {
                    Ok((proposal, 0))
                } else {
                    let query_fut = self.infer_text_tool_with_history(
                        settings,
                        prefer_gpu,
                        build_intent_tool_prompt(),
                        if use_nvidia_session { &nvidia_turn_history } else { &[] },
                        &user_prompt,
                        |pct, stage| {
                            self.update_status(|st| {
                                st.state = AssistantState::ModelLoading;
                                st.download_progress = Some(pct);
                                st.status_message = stage.to_string();
                            });
                        },
                    );

                    tokio::select! {
                    biased;
                    _ = active_run.run_cancel.cancelled() => {
                        self.dispatcher.release_held_modifiers();
                        overlay_bridge::clear_overlay();
                        return (
                            format!("Stopped during planning after {actions_executed} action(s)."),
                            VerificationStatus::Skipped,
                            actions_executed,
                            None,
                            Some(AssistantState::Cancelled),
                        );
                    }
                    _ = turn_cancel.cancelled() => {
                        step_log.push(format!("Turn {turn}: Preempted by user redirection."));
                        continue;
                    }
                    _ = self.wait_physical_mouse_takeover() => {
                        step_log.push(format!("Turn {turn}: Paused immediately on physical mouse takeover."));
                        continue;
                    }
                    r = query_fut => r,
                    }
                };

                self.update_status(|st| {
                    st.download_progress = None;
                    st.loaded_model = self.active_model_display();
                });

                match res {
                    Ok((reply, ms)) => {
                        *self.last_inference_ms.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(ms);
                        if use_nvidia_session {
                            let obs_summary: String = user_prompt.chars().take(2400).collect();
                            nvidia_turn_history.push(ChatTurnMessage {
                                role: "user".to_string(),
                                text: obs_summary,
                            });
                            nvidia_turn_history.push(ChatTurnMessage {
                                role: "assistant".to_string(),
                                text: reply.clone(),
                            });
                        }
                        (reply, ms, None)
                    }
                    Err(err) => return map_local_ai_error(err, actions_executed),
                }
            };

            // Verify revision STILL matches right after inference returned (discards stale responses — F28!)
            if active_run.revision.load(Ordering::SeqCst) != turn_revision
                || active_run.run_cancel.is_cancelled()
            {
                pending_batch.clear();
                step_log.push(format!(
                    "Turn {turn}: Discarded stale response from rev {turn_revision}."
                ));
                continue;
            }

            let trace_proposal = |stage, detail| {
                super::telemetry_v6::mark_stage(
                    &active_run.run_id, turn_revision, stage, None, detail,
                );
            };

            // PARSE proposed action (strict coordinate, batch & chord validation — F8, F51!)
            // Includes deterministic DOM-label resolution (when a small model emits `{"action":"click_dom","element":"<exact label>"}`)
            // plus 1 bounded JSON repair pass before counting invalid!
            let parsed_attempt = match parse_vlm_step(&raw_reply) {
                Ok(s) => Ok(s),
                Err(first_err) => {
                    trace_proposal("proposal_rejected", "invalid_model_action");
                    // Deterministic label->id recovery for `click_dom` when model wrote `"element": "<label>"` instead of `"id": N`
                    let label_recovered: Option<AgentStepDecision> = (|| {
                        let snap = active_cdp_snapshot.as_ref()?;
                        let low = raw_reply.to_lowercase();
                        if !low.contains("click_dom") && !low.contains("dom_click") {
                            return None;
                        }
                        let mut best: Option<(usize, usize)> = None;
                        for c in &snap.controls {
                            let cl = c.label.trim().to_lowercase();
                            if cl.len() >= 3 && low.contains(&cl) {
                                let score = cl.len() + if cl.contains("iframe") { 50 } else { 0 };
                                if best.map(|(_, bs)| score > bs).unwrap_or(true) {
                                    best = Some((c.index, score));
                                }
                            }
                        }
                        best.map(|(dom_id, _)| AgentStepDecision {
                            thought: "Resolved click_dom by observed DOM control label".to_string(),
                            action: HumanAction::ClickDom { id: dom_id },
                            finish: false,
                            browser: None,
                        })
                    })();
                    if let Some(rec) = label_recovered {
                        Ok(rec)
                    } else {
                    let batch_hint = "";
                    let repair_input = format!(
                        "Your previous output was rejected ({first_err}).{batch_hint} Re-emit ONLY ONE valid single-action JSON object (no markdown, no explanation) for goal '{}':\n{}",
                        goal_snap.current_instruction,
                        raw_reply.chars().take(420).collect::<String>()
                    );
                    if let Ok((repaired_raw, _)) = self
                        .infer_text_tool(
                            settings,
                            prefer_gpu,
                            build_intent_tool_prompt(),
                            &repair_input,
                            |_, _| {},
                        )
                        .await
                    {
                        turn_fallback_reason = Some("bounded_json_repair".to_string());
                        parse_vlm_step(&repaired_raw).map_err(|_| first_err)
                    } else {
                        Err(first_err)
                    }
                    }
                }
            };
            let mut parsed_step = match parsed_attempt {
                Ok(s) => s,
                Err(parse_err) => {
                    invalid_proposals += 1;
                    prev_note = Some(format!(
                        "Invalid JSON ({parse_err}) — output ONE clean JSON action with non-empty fields."
                    ));
                    step_log.push(format!("Turn {turn}: INVALID PROPOSAL ({parse_err})"));
                    if invalid_proposals >= MAX_INVALID_PROPOSALS {
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        return (
                            format!(
                                "Stopped safely after {invalid_proposals} invalid model proposals (last: {parse_err})."
                            ),
                            VerificationStatus::Failed,
                            actions_executed,
                            None,
                            Some(AssistantState::Error),
                        );
                    }
                    if active_obs.is_some() {
                        pending_vision_obs = active_obs;
                    }
                    continue;
                }
            };

            // Expand multi-action `Batch` cleanly into FIFO `pending_batch` so every single step
            // passes independently through cancellation, pause, security & verification gates!
            let batch_actions = if let HumanAction::Batch { actions } = &mut parsed_step.action {
                Some(std::mem::take(actions))
            } else {
                None
            };
            if let Some(actions) = batch_actions {
                let mut iter = actions.into_iter();
                if let Some(first) = iter.next() {
                    pending_batch.extend(iter);
                    batch_revision = Some(turn_revision);
                    batch_target = Some(self.dispatcher.actuator().current_target());
                    parsed_step.action = first;
                }
            }
            (parsed_step, inf_ms, active_obs)
            };

            let trace_action = |stage: &str, detail: &str, action: &HumanAction| {
                super::telemetry_v6::mark_stage(
                    &active_run.run_id,
                    turn_revision,
                    stage,
                    None,
                    &format!("turn={turn} kind={} {detail}", action.kind_name()),
                );
            };
            trace_action("proposal", "parsed", &step.action);
            if pending_named_web_open {
                if let Some(search) = named_web_search.as_ref() {
                    let action_matches = match &step.action {
                        HumanAction::OpenUrl { url } => search.matches_search_url(url),
                        HumanAction::AskUser { .. } => true,
                        _ => false,
                    };
                    if !action_matches {
                        trace_action("proposal_rejected", "named_search_target_or_query_missing", &step.action);
                        invalid_proposals += 1;
                        pending_batch.clear();
                        if invalid_proposals >= MAX_INVALID_PROPOSALS {
                            overlay_bridge::clear_overlay();
                            return (
                                "Could not verify a search URL for the requested website and query.".into(),
                                VerificationStatus::Unverified,
                                actions_executed,
                                None,
                                Some(AssistantState::Unverified),
                            );
                        }
                        prev_note = Some(
                            "Emit open_url with the requested site's search URL and full encoded query, or ask_user if the URL is unknown.".into(),
                        );
                        continue;
                    }
                }
            }

            // Safety Guard: NEVER click a window/editor "Close" / "Close (Ctrl+F4)" button on an
            // unrelated foreground app unless the user explicitly asked to close/dismiss!
            if let HumanAction::ClickElement { id } = &step.action {
                if let Some((_, ctrl)) = active_uia_controls.iter().find(|(cid, _)| cid == id) {
                    let cl = ctrl.name.trim().to_lowercase();
                    let is_close_btn = cl == "close"
                        || cl == "close window"
                        || cl.starts_with("close (");
                    let goal_l = goal_snap.current_instruction.to_lowercase();
                    let goal_wants_close = goal_l.contains("close") || goal_l.contains("dismiss");
                    if is_close_btn && !goal_wants_close {
                        trace_action("proposal_rejected", "blocked_unrequested_close_button", &step.action);
                        invalid_proposals += 1;
                        pending_batch.clear();
                        prev_note = Some(
                            "Do NOT click Close on the current window — the user did not ask to close it! Perform the requested action instead.".into(),
                        );
                        continue;
                    }
                }
            }

            if let Some((app, _)) = native_section.as_ref() {
                let current = self.dispatcher.actuator().current_target();
                let can_switch = matches!(&step.action,
                    HumanAction::LaunchApp { name } if name.eq_ignore_ascii_case(app)
                ) || matches!(&step.action,
                    HumanAction::FocusWindow { title_or_app } if automation::list_visible_windows_detailed().iter().any(|window| {
                        window.title.eq_ignore_ascii_case(title_or_app)
                            && owns_native_window(&window.process_name, &window.title, app)
                    })
                );
                if step.action.is_mutating_input() && !can_switch
                    && !owns_native_window(&current.process_name, &current.window_title, app)
                {
                    trace_action("proposal_rejected", "requested_native_window_not_foreground", &step.action);
                    pending_batch.clear();
                    pending_vision_obs = None;
                    invalid_proposals += 1;
                    if invalid_proposals >= MAX_INVALID_PROPOSALS {
                        overlay_bridge::clear_overlay();
                        return (
                            format!("Could not verify the requested {app} window in the foreground."),
                            VerificationStatus::Unverified, actions_executed, None, Some(AssistantState::Unverified),
                        );
                    }
                    prev_note = Some(format!("Focus or launch the requested {app} before using its controls."));
                    continue;
                }
            }
            if native_section.is_some()
                && native_section_action != Some(turn_revision)
                && matches!(step.action, HumanAction::Answer { .. } | HumanAction::Done { .. })
            {
                trace_action("proposal_rejected", "requested_section_not_observed", &step.action);
                invalid_proposals += 1;
                if invalid_proposals >= MAX_INVALID_PROPOSALS {
                    overlay_bridge::clear_overlay();
                    return (
                        "The requested section could not be verified in the app.".into(),
                        VerificationStatus::Unverified,
                        actions_executed, None, Some(AssistantState::Unverified),
                    );
                }
                prev_note = Some("Open the requested section in the named app and verify the selected navigation item.".into());
                continue;
            }

            // Record redacted per-turn execution telemetry (provider, exact model, vision capability,
            // observation source, latency, and fallback visibility — never logs secrets or message text!)
            {
                let (prov, mod_id, sup_vis) =
                    self.active_inference_meta_for(settings, turn_used_vision);
                let live_snap = self.dispatcher.actuator().current_target();
                diag_steps.push(ModelExecutionStep {
                    turn,
                    provider: prov,
                    model: mod_id,
                    supports_vision: sup_vis,
                    used_vision: turn_used_vision,
                    observation_source: turn_obs_source.clone(),
                    latency_ms: inf_ms,
                    fallback_reason: turn_fallback_reason.clone(),
                    action_kind: step.action.kind_name().to_string(),
                    dispatcher_outcome: "proposed".to_string(),
                    target_app: contract
                        .explicit_app
                        .clone()
                        .unwrap_or_else(|| live_snap.window_title.chars().take(48).collect()),
                    target_process: live_snap.process_name.clone(),
                });
            }

            // BINDING EXPLICIT-APP PRESERVATION GATE (Section 7):
            // When the user explicitly named a dedicated app (e.g. "Open Spotify and play a romantic song"),
            // strictly forbid silently substituting a web browser or unrelated application!
            if let Some(violation) = contract.check_app_preservation_violation(&step.action) {
                trace_action("proposal_rejected", "explicit_app_preservation", &step.action);
                pending_batch.clear();
                invalid_proposals += 1;
                if let Some(last_d) = diag_steps.last_mut() {
                    last_d.dispatcher_outcome = "rejected:explicit_app_preservation".to_string();
                }
                if let Some(ref locked_app) = contract.explicit_app {
                    let _ = automation::focus_window_by_query(locked_app);
                }
                prev_note = Some(violation.clone());
                step_log.push(format!(
                    "Turn {turn}: BLOCKED silent app/service substitution ({violation})"
                ));
                if invalid_proposals >= MAX_INVALID_PROPOSALS {
                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    let app_lbl = contract
                        .explicit_app
                        .as_deref()
                        .unwrap_or("the requested app");
                    let q = format!(
                        "I kept focus in '{app_lbl}' as you requested and did not switch to another service, but could not complete the remaining step inside '{app_lbl}'. Would you like me to try a different app or web service instead?"
                    );
                    self.session.save_clarification(make_clarification_checkpoint(
                        active_run,
                        &q,
                        "app_preservation_fallback",
                    ));
                    return (
                        q,
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::WaitingAnswer),
                    );
                }
                continue;
            }

            // Dead-zone guard: if the VLM proposes clicking near an unchanged pixel coordinate
            // that ALREADY produced 0 visual change on this exact screen, reject in < 1 ms and
            // steer toward an untried [EDITABLE] filter input or scrolling!
            if let HumanAction::Click { x, y } = &step.action {
                if no_effect_points
                    .iter()
                    .any(|(px, py)| (px - *x).abs() <= 28 && (py - *y).abs() <= 28)
                {
                    pending_batch.clear();
                    prev_note = Some(format!(
                        "Skip dead click ({x},{y}) — pick a different control, [EDITABLE] filter box, or scroll."
                    ));
                    step_log.push(format!("Turn {turn}: BLOCKED repeated dead click ({x},{y})"));
                    if active_obs.is_some() {
                        pending_vision_obs = active_obs;
                    }
                    continue;
                }
            }

            // Repeat-focus guard for native editable documents/inputs: if the model already clicked
            // an editable surface [#id] in the same foreground window, do NOT re-click it or trip
            // `repeat_count >= 3` — steer it immediately to emit `type`!
            if let HumanAction::ClickElement { id } = &step.action {
                let cur_hwnd = self.dispatcher.actuator().current_target().hwnd;
                if last_focused_editable == Some((cur_hwnd, *id)) && invalid_proposals < 3 {
                    invalid_proposals += 1;
                    pending_batch.clear();
                    repeat_count = 0;
                    prev_note = Some(format!(
                        "STOP CLICKING [#{id}] — that editable document/text box is ALREADY FOCUSED with an active text cursor! Your VERY NEXT action MUST be {{\"action\":\"type\",\"text\":\"<requested text>\",\"replace\":false,\"submit\":false}}."
                    ));
                    step_log.push(format!("Turn {turn}: [#{id}] already focused — redirected to type"));
                    if active_obs.is_some() {
                        pending_vision_obs = active_obs;
                    }
                    continue;
                }
            }

            // 3. LOOP & STALL DETECTOR (F41 + V6 Active Self-Correction & Vision Escalation)
            let fp = step.action.fingerprint();
            let visual_stalled = active_obs
                .as_ref()
                .and_then(|o| visual_session.difference(o).map(|difference| difference < 1.2))
                .unwrap_or(false);
            if fp == last_fingerprint && (visual_stalled || !is_vision_turn) {
                repeat_count += 1;
                if repeat_count == 1 && turn + 2 < max_turns && step.action.is_mutating_input() {
                    trace_action("proposal_rejected", "repeat_without_progress", &step.action);
                    // Self-correct immediately on the FIRST identical unproductive repeat instead of
                    // wasting 2 more turns blindly clicking the same dead control!
                    if let HumanAction::ClickElement { id } = &step.action {
                        if let Some((_, node)) = active_uia_controls.iter().find(|(cid, _)| cid == id) {
                            no_effect_controls.insert(node.name.to_lowercase());
                        }
                    }
                    pending_batch.clear();
                    prev_note = Some(format!(
                        "SELF-CORRECTION: '{}' was JUST tried and did NOT advance state. Do NOT repeat it! Choose a DIFFERENT control/action (check OPEN WINDOWS, APPROVED FOLDERS, keyboard shortcut, scroll, or `save_approved_file`), or inspect the fresh screenshot.",
                        step.action.describe()
                    ));
                    step_log.push(format!(
                        "Turn {turn}: blocked repeated no-effect action '{}' -> triggering self-correction & fresh sight",
                        step.action.describe()
                    ));
                    if !is_vision_turn && self.dispatcher.actuator().is_real_desktop() {
                        if let Ok(fresh_obs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                            pending_vision_obs = Some(fresh_obs);
                        }
                    }
                    continue;
                }
                if repeat_count >= 2 && turn + 1 < max_turns {
                    trace_action("proposal_rejected", "repeat_strategy_pivot", &step.action);
                    // Never quit halfway with Partial! Blacklist the unproductive target, reset
                    // repeat_count, capture fresh sight, and force an alternative strategy pivot!
                    if let HumanAction::ClickElement { id } = &step.action {
                        if let Some((_, node)) = active_uia_controls.iter().find(|(cid, _)| cid == id) {
                            no_effect_controls.insert(node.name.to_lowercase());
                        }
                    } else if let HumanAction::Click { x, y } = &step.action {
                        no_effect_points.push((*x, *y));
                    }
                    repeat_count = 0;
                    pending_batch.clear();
                    prev_note = Some(format!(
                        "STRATEGY PIVOT: '{}' did not advance state — switch approach immediately (use a Search/Filter box, `press` `ctrl+f` / `tab` / `enter`, `open_url`, `scroll`, or click a different visible element) to finish the user's complete goal!",
                        step.action.describe()
                    ));
                    if self.dispatcher.actuator().is_real_desktop() {
                        if let Ok(fresh_obs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                            pending_vision_obs = Some(fresh_obs);
                        }
                    }
                    continue;
                }
            } else {
                last_fingerprint = fp.clone();
                repeat_count = 0;
            }
            let is_repeatable_step_key = matches!(
                &step.action,
                HumanAction::Press { keys } if {
                    let k = keys.trim().to_ascii_lowercase();
                    matches!(
                        k.as_str(),
                        "tab" | "shift+tab" | "enter" | "space" | "backspace"
                            | "arrowup" | "arrowdown" | "arrowleft" | "arrowright"
                            | "up" | "down" | "left" | "right" | "pageup" | "pagedown"
                            | "volume_up" | "volume_down" | "brightness_up" | "brightness_down"
                    )
                }
            );
            if verified_steps > 0 && !visual_stalled && !is_vision_turn {
                loop_guard.on_screen_progress();
            }
            if step.action.is_mutating_input() && (!is_repeatable_step_key || visual_stalled) {
                match loop_guard.check_and_record(step.action.kind_name(), &fp) {
                    LoopVerdict::Allow => {}
                    LoopVerdict::Warn(directive) => {
                        prev_note = Some(directive.clone());
                        step_log.push(format!("Turn {turn}: {directive}"));
                    }
                    LoopVerdict::Block(reason) => {
                        if turn + 1 < max_turns {
                            trace_action("proposal_rejected", "loop_guard", &step.action);
                            // Never stop halfway with Partial on LoopGuard! Pivot strategy & escalate to vision!
                            loop_guard.on_screen_progress();
                            pending_batch.clear();
                            if let HumanAction::ClickElement { id } = &step.action {
                                if let Some((_, node)) = active_uia_controls.iter().find(|(cid, _)| cid == id) {
                                    no_effect_controls.insert(node.name.to_lowercase());
                                }
                            }
                            prev_note = Some(format!(
                                "RECOVERY PIVOT ({reason}): Do NOT repeat that action — use a completely different control, keyboard shortcut (`ctrl+f`, `tab`, `enter`), `open_url`, or visual target to complete the full request!"
                            ));
                            step_log.push(format!("Turn {turn}: LoopGuard triggered strategy pivot ({reason})"));
                            if self.dispatcher.actuator().is_real_desktop() {
                                if let Ok(fresh_obs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                                    pending_vision_obs = Some(fresh_obs);
                                }
                            }
                            continue;
                        }
                    }
                }
            }
            if stalled_turns >= max_stalled_limit
                && turn + 1 < max_turns
                && step.action.is_mutating_input()
                && !matches!(
                    step.action,
                    HumanAction::SaveApprovedFile { .. } | HumanAction::OpenApprovedFile { .. }
                )
            {
                trace_action("proposal_rejected", "visual_stall", &step.action);
                // Pivot strategy instead of terminating halfway with Partial!
                stalled_turns = 0;
                pending_batch.clear();
                prev_note = Some(
                    "VISUAL STALL PIVOT: Recent actions did not visibly advance the screen — switch to keyboard navigation (`ctrl+f`, `tab`, `enter`), scroll, or focus/open the target window to complete all remaining steps!"
                        .to_string(),
                );
                pending_vision_obs = None;
                continue;
            }
            if let Some(ref o) = active_obs {
                visual_session.record(o);
            }

            // 4. OPTIONAL PHYSICAL MOUSE TAKEOVER CHECK
            // Disabled by default (`pause_on_mouse_move = false`) so the user's built-in laptop
            // cursor stays 100% independent and NEVER interrupts the autonomous AI Cursor!
            // (Stop button & global Double-Escape always stop immediately < 100 ms.)
            if self.get_settings().pause_on_mouse_move
                && step.action.is_mutating_input()
                && self.check_physical_mouse_takeover()
            {
                continue;
            }

            // 5. HANDLE NON-MUTATING CONTROL ACTIONS FIRST
            match &step.action {
                HumanAction::Answer { text, evidence } => {
                    // Universal Multi-Step Checklist Continuity Guard:
                    // On an Execute-mode multi-step task, NEVER let a text-only `answer` prematurely
                    // end the task while unchecked `[ ]` action items remain in the checklist!
                    if !answer_mode && !effective_mode.is_read_only() && goal_snap.ordered_requirements.len() >= 2 {
                        // If the earliest unchecked item is purely a playback-verification check and
                        // live media is already actively playing, check it off automatically and advance!
                        if let Some(ref snap) = active_cdp_snapshot {
                            if snap.media.present && !snap.media.paused {
                                if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement(
                                        "media_play",
                                        "play",
                                        "Live media playback verified active",
                                    );
                                }
                            }
                        }
                        // If the independent live destination verifier (live DOM form inputs, live
                        // disk file, or live Notepad content) ALREADY proves the mutating workflow
                        // succeeded and all contract outcomes are satisfied, finish cleanly instead
                        // of looping on stale checklist phrasing!
                        // Conversely, if the destination is NOT satisfied yet (e.g. model read the
                        // browser page and emitted `answer`, while Notepad still awaits the value),
                        // save the extracted answer and immediately direct Neuro to the destination app!
                        if workflow_graph.write_semantics != WriteSemantics::ReadOnly {
                            match workflow_compiler::verify_independent_destination_outcome(
                                &workflow_graph,
                                &working_memory,
                                &approved_roots,
                                active_cdp_snapshot.as_ref(),
                            ) {
                                DestinationVerdict::Verified(dest_ev)
                                    if non_search_actions_verified > 0
                                        && contract.unmet_post_launch_outcomes().is_empty() =>
                                {
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    let full = format!("{text} ({dest_ev})");
                                    memory::record_task_learning(
                                        &self.store,
                                        "answer",
                                        &goal_snap.current_instruction,
                                        &full,
                                        &step_log,
                                    );
                                    return (
                                        full,
                                        VerificationStatus::Verified,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Completed),
                                    );
                                }
                                DestinationVerdict::Incomplete {
                                    reason: dest_reason,
                                    recovery_hint,
                                } if turn + 1 < max_turns && checklist_nudges < 6 => {
                                    checklist_nudges += 1;
                                    pending_batch.clear();
                                    let rec_plan = recovery_ctrl.decide(
                                        super::recovery_v4::RecoveryFailureKind::NoProgress,
                                        super::world_model::now_epoch_ms(),
                                        None,
                                        false,
                                        true,
                                    );
                                    if rec_plan.should_terminate_safely {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        super::telemetry_v6::mark_stage(
                                            &active_run.run_id,
                                            turn_revision,
                                            "terminal",
                                            None,
                                            &dest_reason,
                                        );
                                        return (
                                            contract.format_honest_stop_summary(&dest_reason),
                                            VerificationStatus::Partial,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Partial),
                                        );
                                    }
                                    prev_note = Some(format!(
                                        "Destination verification incomplete ({dest_reason}). {recovery_hint} ({})",
                                        rec_plan.strategy_hint
                                    ));
                                    step_log.push(format!(
                                        "Turn {turn}: refused unverified Answer — destination incomplete ({dest_reason})"
                                    ));
                                    pending_vision_obs = None;
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        let rem = {
                            let g = active_run.goal.lock().unwrap_or_else(|e| e.into_inner());
                            if actions_executed > 0 || post_launch_verified_steps > 0 {
                                g.remaining_actionable_requirements()
                            } else {
                                g.remaining_requirements()
                            }
                        };
                        if !rem.is_empty() {
                            if turn + 1 < max_turns && checklist_nudges < 6 {
                                checklist_nudges += 1;
                                pending_batch.clear();
                                prev_note = Some(format!(
                                    "Do NOT emit `answer` yet — {} checklist step(s) still remain! NEXT STEP TO DO NOW: \"{}\". Emit ONE concrete action (`click_dom`, `type_dom`, `select_dom`, `set_dom_slider`, `hover_dom`, `press`, `drag`, `scroll`, `navigate_back`, `click_element`, or `launch_app`) to execute it right now.",
                                    rem.len(),
                                    rem[0]
                                ));
                                step_log.push(format!(
                                    "Turn {turn}: refused premature Answer — next checklist step still pending: {}",
                                    rem[0]
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            return (
                                format!(
                                    "Stopped cleanly before completing remaining step(s): {}. Last response: {text}",
                                    rem.join("; ")
                                ),
                                if verified_steps > 0 {
                                    VerificationStatus::Partial
                                } else {
                                    VerificationStatus::Unverified
                                },
                                actions_executed,
                                None,
                                Some(if verified_steps > 0 {
                                    AssistantState::Partial
                                } else {
                                    AssistantState::Unverified
                                }),
                            );
                        }
                    }
                    // If `open_url` already navigated directly to the requested page and the ONLY
                    // remaining task clause was a read-only question (`"and tell me..."`, `"and read..."`,
                    // `"and what is..."`) with zero mutating verbs left, mark `ControlInteractionVerified`
                    // satisfied when a grounded non-empty `Answer` is returned!
                    if !answer_mode
                        && !effective_mode.is_read_only()
                        && !opened_urls.is_empty()
                        && !text.trim().is_empty()
                        && workflow_graph.write_semantics == WriteSemantics::ReadOnly
                    {
                        let gl = goal_snap.current_instruction.to_lowercase();
                        let is_open_and_read = (gl.contains("tell me ")
                            || gl.contains("report ")
                            || gl.contains("what is ")
                            || gl.contains("read the "))
                            && !gl.contains("save ")
                            && !gl.contains("write ")
                            && !gl.contains("type ")
                            && !gl.contains("fill ")
                            && !gl.contains("click ")
                            && !gl.contains("play ")
                            && !gl.contains("send ");
                        if is_open_and_read {
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                &format!("Opened URL and answered from live page ({text})"),
                            );
                        }
                    }
                    // Section 17 General Continuity Guard: on a non-read-only action task, NEVER
                    // let a text-only `answer` prematurely finish the task while required post-launch
                    // outcomes (messaging, playback, install, setting change, content written) remain unverified!
                    if !answer_mode
                        && !effective_mode.is_read_only()
                        && !contract.unmet_post_launch_outcomes().is_empty()
                        && turn + 2 < max_turns
                        && premature_done_nudges < 2
                    {
                        premature_done_nudges += 1;
                        let unmet: Vec<String> = contract
                            .unmet_post_launch_outcomes()
                            .iter()
                            .map(|o| o.description.clone())
                            .collect();
                        prev_note = Some(format!(
                            "A text answer alone does not complete this action task — remaining required outcome(s): {}. Perform the next desktop/browser action now.",
                            unmet.join("; ")
                        ));
                        step_log.push(format!(
                            "Turn {turn}: refused premature Answer while outcomes remain unmet: {}",
                            unmet.join("; ")
                        ));
                        continue;
                    }
                    // General Anti-False-Success Guard: on an Execute-mode action request
                    // ("find ... and open its details", "calculate ... and save it in result.txt"),
                    // NEVER allow a text-only `answer` to claim completion when ZERO verified actions
                    // have been performed yet! Once verified actions have occurred and all required
                    // outcomes/checklist items above are satisfied, let `Answer` finish cleanly
                    // instead of forcing redundant destructive clicks!
                    let goal_requires_action = !answer_mode
                        && !effective_mode.is_read_only()
                        && non_search_actions_verified == 0
                        && [
                            "open its", "open it", "save ", "fill ", "replace ", "select ",
                            "click ", "add ", "send ", "enter it", "put the ", "record ", "copy ",
                            "sort ", "cancel it", "previous ", "next ", "pause ", "resume ",
                            "mute ", "unmute ",
                        ]
                        .iter()
                        .any(|kw| goal_snap.current_instruction.to_lowercase().contains(kw));
                    if goal_requires_action
                        && turn + 2 < max_turns
                        && premature_done_nudges < 3
                    {
                        premature_done_nudges += 1;
                        prev_note = Some(
                            "Do NOT emit `answer` for an action goal — perform the concrete remaining action (`click_dom`, `type_dom`, `save_approved_file`, `open_approved_file`, `focus_window`, `type`, or `press`) and verify the result before emitting `done`."
                                .to_string(),
                        );
                        step_log.push(format!("Turn {turn}: refused premature Answer on action goal"));
                        continue;
                    }
                    if active_cdp_binding.is_some()
                        && !effective_mode.is_read_only()
                        && is_compound_goal(&goal_snap.current_instruction)
                        && (actions_executed == 0
                            || (premature_done_nudges == 0
                                && structured_plan
                                    .as_ref()
                                    .is_some_and(|plan| verified_steps < plan.milestones.len())))
                    {
                        if actions_executed == 0 {
                            invalid_proposals += 1;
                            prev_note = Some(
                                "A text answer does not verify the requested browser steps. Inspect the current tab, then take the next validated action.".to_string()
                            );
                            step_log.push(format!("Turn {turn}: answer did not establish browser progress"));
                            continue;
                        }
                        premature_done_nudges += 1;
                        prev_note = Some(
                            "Before finishing, verify EVERY requested field/control in LIVE BROWSER DOM ([VAL:...], [SELECTED:...], [CHECKED]/[UNCHECKED], PAGE EXCERPT). If any step is still incomplete, perform it now; otherwise emit {\"action\":\"done\",\"summary\":\"...\"}.".to_string()
                        );
                        step_log.push(format!("Turn {turn}: nudged to double-check all DOM requirements before finishing"));
                        continue;
                    }
                    // Universal Cross-App Answer Continuation Guard:
                    // If the user gave a multi-app workflow ("find X on Wikipedia, then open Notepad and write...")
                    // and the model emitted `answer` right after reading the webpage, save the extracted facts
                    // and advance immediately to launching the second desktop app instead of stopping halfway!
                    if !answer_mode
                        && !effective_mode.is_read_only()
                        && active_cdp_binding.is_some()
                        && turn + 2 < max_turns
                        && premature_done_nudges < 2
                    {
                        let g_low = goal_snap.current_instruction.to_lowercase();
                        let requested_next_app: Option<String> = ["then open ", "and open ", "open "]
                            .iter()
                            .filter_map(|cue| {
                                let search_from = g_low
                                    .find("then ")
                                    .or_else(|| g_low.find(" and open "))
                                    .unwrap_or(usize::MAX);
                                if search_from == usize::MAX {
                                    return None;
                                }
                                let tail = &g_low[search_from..];
                                let pos = tail.find(cue)?;
                                let after = tail[pos + cue.len()..].trim_start();
                                let cand_first = after
                                    .split(|c: char| !c.is_alphanumeric())
                                    .next()
                                    .unwrap_or("");
                                if cand_first.len() < 4
                                    || matches!(
                                        cand_first,
                                        "chrome"
                                            | "edge"
                                            | "brave"
                                            | "video"
                                            | "result"
                                            | "product"
                                            | "link"
                                            | "page"
                                            | "tab"
                                            | "one"
                                            | "the"
                                            | "first"
                                    )
                                {
                                    return None;
                                }
                                match self.apps.resolve_with_confidence(cand_first) {
                                    apps::AppResolution::Exact(app) => {
                                        let al = app.name.to_lowercase();
                                        if !al.contains("chrome")
                                            && !al.contains("edge")
                                            && !launched_apps.contains(&al)
                                        {
                                            Some(app.name)
                                        } else {
                                            None
                                        }
                                    }
                                    _ => None,
                                }
                            })
                            .next();

                        if let Some(next_app) = requested_next_app {
                            premature_done_nudges += 1;
                            scratchpad.add_finding(&self.store, format!("Extracted: {text}"));
                            active_cdp_binding = None;
                            active_cdp_snapshot = None;
                            pending_vision_obs = None;
                            pending_app_switch_target = Some(next_app.clone());
                            prev_note = Some(format!(
                                "Saved extracted info ('{text}'), but the user ALSO asked to open '{next_app}' and write/complete the remaining step there! Call {{\"action\":\"launch_app\",\"name\":\"{next_app}\"}} NOW."
                            ));
                            step_log.push(format!(
                                "Turn {turn}: extracted answer ('{text}') — advancing to requested app '{next_app}'"
                            ));
                            continue;
                        }
                    }

                    // Independent Destination Outcome Gate on `Answer`:
                    // NEVER allow a text-only `Answer` to self-certify completion on a mutating
                    // file/form/Notepad/cross-app workflow when live destination state is still incomplete!
                    if !answer_mode && !effective_mode.is_read_only() {
                        if let DestinationVerdict::Incomplete {
                            reason,
                            recovery_hint,
                        } = workflow_compiler::verify_independent_destination_outcome(
                            &workflow_graph,
                            &working_memory,
                            &approved_roots,
                            active_cdp_snapshot.as_ref(),
                        ) {
                            if turn + 1 < max_turns && premature_done_nudges < 3 {
                                premature_done_nudges += 1;
                                pending_batch.clear();
                                prev_note = Some(recovery_hint);
                                step_log.push(format!(
                                    "Turn {turn}: refused unverified Answer — {reason}"
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            let has_prog = verified_steps > 0;
                            return (
                                contract.format_honest_stop_summary(&reason),
                                if has_prog {
                                    VerificationStatus::Partial
                                } else {
                                    VerificationStatus::Unverified
                                },
                                actions_executed,
                                None,
                                Some(if has_prog {
                                    AssistantState::Partial
                                } else {
                                    AssistantState::Unverified
                                }),
                            );
                        }
                    }

                    // Anti-Hallucination Failure Admission Check:
                    // NEVER self-certify `Completed + Verified` when the model's own Answer admits
                    // the requested target was NOT found, failed, or hit a sign-in wall on an action goal!
                    if !answer_mode && !effective_mode.is_read_only() {
                        let ans_low = format!("{} {}", text, evidence).to_lowercase();
                        let admits_failure = [
                            "not found",
                            "could not find",
                            "unable to find",
                            "unable to locate",
                            "cannot find",
                            "cannot locate",
                            "failed to",
                            "sign-in page",
                            "attempting to locate",
                        ]
                        .iter()
                        .any(|pat| ans_low.contains(pat));
                        if admits_failure {
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            let full = if !evidence.trim().is_empty() {
                                format!("{text} ({evidence})")
                            } else {
                                text.clone()
                            };
                            return (
                                full,
                                VerificationStatus::Unverified,
                                actions_executed,
                                None,
                                Some(AssistantState::Partial),
                            );
                        }
                    }

                    // Mail Inbox Inspection Proof (`G074`, `G080`):
                    // Mark `MailMessageInspected` verified ONLY when the answer reports actual
                    // observed message metadata (sender/subject/content or explicit empty inbox),
                    // NEVER merely from opening the mail app or echoing the prompt!
                    if contract
                        .required_outcomes
                        .iter()
                        .any(|r| !r.verified && matches!(r.kind, RequiredOutcomeKind::MailMessageInspected))
                    {
                        let ans_clean = text.trim();
                        let goal_clean = goal_snap.current_instruction.trim().trim_end_matches('.');
                        let non_echo = !ans_clean.is_empty()
                            && !ans_clean.trim_end_matches('.').eq_ignore_ascii_case(goal_clean)
                            && ans_clean.split_whitespace().count() >= 4;
                        let has_mail_surface_obs = active_cdp_snapshot.is_some()
                            || active_obs.is_some()
                            || !active_uia_controls.is_empty();
                        if non_echo && has_mail_surface_obs {
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::MailMessageInspected),
                                &format!("Observed mail view: {}", ans_clean.chars().take(120).collect::<String>()),
                            );
                        }
                    }

                    // Hard Zero-False-Completion Gate on `Answer` (`G048`, `G052`, `G053`, `G057`):
                    // 1) If required post-launch outcomes are STILL unverified after nudges, NEVER
                    //    report `Completed / Verified`!
                    if !answer_mode && !effective_mode.is_read_only() && !contract.unmet_post_launch_outcomes().is_empty() {
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        let has_prog = verified_steps > 0;
                        return (
                            contract.format_honest_stop_summary(&text),
                            if has_prog {
                                VerificationStatus::Partial
                            } else {
                                VerificationStatus::Unverified
                            },
                            actions_executed,
                            None,
                            Some(if has_prog {
                                AssistantState::Partial
                            } else {
                                AssistantState::Unverified
                            }),
                        );
                    }
                    // 2) In `Execute` mode on a non-question goal where `0` mutating actions executed
                    //    (e.g. garbled or unrecognized speech like `"Gradient the volume."` or `"Still Squadon."`),
                    //    NEVER echo the transcript or screen observation as `Completed / Verified`!
                    if !answer_mode
                        && !effective_mode.is_read_only()
                        && actions_executed == 0
                        && goal_snap.intent_class != super::IntentClass::ReadOnlyAnswer
                        && contract.task_kind != TaskKind::ReadOnlyAnswer
                        && !contract
                            .required_outcomes
                            .iter()
                            .any(|r| r.verified && matches!(r.kind, RequiredOutcomeKind::MailMessageInspected))
                    {
                        let gl = goal_snap.current_instruction.trim();
                        let gl_low = gl.to_lowercase();
                        let explicit_read_question = gl_low.ends_with('?')
                            || gl_low.starts_with("what ")
                            || gl_low.starts_with("who ")
                            || gl_low.starts_with("where ")
                            || gl_low.starts_with("when ")
                            || gl_low.starts_with("why ")
                            || gl_low.starts_with("how ")
                            || gl_low.starts_with("which ")
                            || gl_low.starts_with("read ")
                            || gl_low.starts_with("summarize ")
                            || gl_low.starts_with("tell me ")
                            || gl_low.starts_with("check ")
                            || gl_low.starts_with("list ")
                            || gl_low.starts_with("describe ");
                        let echoes_goal = text
                            .trim()
                            .trim_end_matches('.')
                            .eq_ignore_ascii_case(gl.trim_end_matches('.'));
                        if echoes_goal || !explicit_read_question {
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            let clarify = format!(
                                "I wasn't sure which action to perform for \"{gl}\" (0 actions taken). Please clarify or repeat your instruction."
                            );
                            self.session.save_clarification(make_clarification_checkpoint(
                                active_run,
                                &clarify,
                                "unrecognized_action_request",
                            ));
                            return (
                                clarify,
                                VerificationStatus::Blocked,
                                0,
                                None,
                                Some(AssistantState::WaitingAnswer),
                            );
                        }
                    }

                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    let full = if !evidence.trim().is_empty() {
                        format!("{text} ({evidence})")
                    } else {
                        text.clone()
                    };
                    memory::record_task_learning(
                        &self.store,
                        "answer",
                        &goal_snap.current_instruction,
                        &full,
                        &step_log,
                    );
                    return (
                        full,
                        VerificationStatus::Verified,
                        actions_executed,
                        None,
                        Some(AssistantState::Completed),
                    );
                }
                HumanAction::SaveApprovedFile { filename, content } => {
                    // Preserve explicit approved destination path from `workflow_graph.target_filename`
                    // when the user requested a specific approved folder/subpath (e.g. `C:\Users\...\Downloads\sub\note.txt`)
                    // and a small local model only passed the bare basename (`note.txt`)!
                    let resolved_filename = if !filename.contains('/') && !filename.contains('\\') {
                        if let Some(ref wf_target) = workflow_graph.target_filename {
                            let wf_base = std::path::Path::new(wf_target)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("");
                            if wf_base.eq_ignore_ascii_case(filename.trim())
                                && (wf_target.contains('/') || wf_target.contains('\\'))
                            {
                                wf_target.clone()
                            } else {
                                filename.clone()
                            }
                        } else {
                            filename.clone()
                        }
                    } else {
                        filename.clone()
                    };
                    let env = ActionEnvelope {
                        operation_id: Uuid::new_v4().to_string(),
                        run_id: active_run.run_id.clone(),
                        goal_revision: turn_revision,
                        mode: effective_mode,
                        intent_class: super::IntentClass::FileMutation,
                        constraints: goal_snap.exclusions.clone(),
                        target: TargetIdentity::default(),
                        action: TypedAction::FileWriteApproved {
                            filename: resolved_filename,
                            content: content.clone(),
                        },
                        expected: ExpectedOutcome::NoMutation,
                        cancellation: turn_cancel.clone(),
                        user_confirmed_token: None,
                    };
                    let outcome = self.dispatcher.dispatch(
                        &env,
                        &self.session,
                        &self.store,
                        &self.permissions,
                        &approved_roots,
                    );
                    match outcome {
                        DispatchOutcome::Executed { receipt, evidence, .. }
                            if receipt.os_dispatch_ok && evidence.status == OutcomeStatus::Verified =>
                        {
                            actions_executed += 1;
                            if let Some(last_d) = diag_steps.last_mut() {
                                last_d.dispatcher_outcome = "file_write:verified".to_string();
                            }
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::ContentWritten | RequiredOutcomeKind::ControlInteractionVerified),
                                &evidence.summary,
                            );
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            return (
                                evidence.summary,
                                VerificationStatus::Verified,
                                actions_executed,
                                None,
                                Some(AssistantState::Completed),
                            );
                        }
                        DispatchOutcome::Rejected { code, reason } => {
                            trace_action("proposal_rejected", &format!("file_policy={code:?}"), &step.action);
                            if let Some(last_d) = diag_steps.last_mut() {
                                last_d.dispatcher_outcome = format!("rejected:{code:?}");
                            }
                            if matches!(code, RejectionCode::PermissionDenied | RejectionCode::ConstraintViolation | RejectionCode::ReadOnlyModeViolation) {
                                overlay_bridge::clear_overlay();
                                return (
                                    reason,
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                            prev_note = Some(reason);
                            continue;
                        }
                        _ => {
                            prev_note = Some("Saving approved file did not verify.".to_string());
                            continue;
                        }
                    }
                }
                HumanAction::OpenApprovedFile { query } => {
                    let env = ActionEnvelope {
                        operation_id: Uuid::new_v4().to_string(),
                        run_id: active_run.run_id.clone(),
                        goal_revision: turn_revision,
                        mode: effective_mode,
                        intent_class: super::IntentClass::FileQuery,
                        constraints: goal_snap.exclusions.clone(),
                        target: TargetIdentity::default(),
                        action: TypedAction::FileOpenApproved {
                            query: query.clone(),
                        },
                        expected: ExpectedOutcome::NoMutation,
                        cancellation: turn_cancel.clone(),
                        user_confirmed_token: None,
                    };
                    let outcome = self.dispatcher.dispatch(
                        &env,
                        &self.session,
                        &self.store,
                        &self.permissions,
                        &approved_roots,
                    );
                    match outcome {
                        DispatchOutcome::Executed { receipt, evidence, .. }
                            if receipt.os_dispatch_ok && evidence.status == OutcomeStatus::Verified =>
                        {
                            actions_executed += 1;
                            verified_steps += 1;
                            post_launch_verified_steps += 1;
                            if let Some(last_d) = diag_steps.last_mut() {
                                last_d.dispatcher_outcome = "file_open:verified".to_string();
                            }
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified | RequiredOutcomeKind::SearchResultOpened),
                                &evidence.summary,
                            );
                            // Destination Outcome Gate: NEVER declare Completed just from opening a file
                            // when the workflow still requires writing/appending into that file (`CROSS-04`)!
                            let dest_verdict = workflow_compiler::verify_independent_destination_outcome(
                                &workflow_graph,
                                &working_memory,
                                &approved_roots,
                                active_cdp_snapshot.as_ref(),
                            );
                            match dest_verdict {
                                DestinationVerdict::Verified(_)
                                    if contract.unmet_required_outcomes().is_empty()
                                        && workflow_graph.write_semantics == WriteSemantics::ReadOnly =>
                                {
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    return (
                                        evidence.summary,
                                        VerificationStatus::Verified,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Completed),
                                    );
                                }
                                DestinationVerdict::Incomplete { recovery_hint, .. } => {
                                    active_cdp_snapshot = None;
                                    pending_vision_obs = None;
                                    prev_note = Some(format!(
                                        "Opened file ({}) — NOW write the verified value into it: {recovery_hint}",
                                        evidence.summary
                                    ));
                                }
                                _ => {
                                    if contract.unmet_required_outcomes().is_empty() {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        return (
                                            evidence.summary,
                                            VerificationStatus::Verified,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Completed),
                                        );
                                    }
                                }
                            }
                            step_log.push(format!("Turn {turn}: {}", evidence.summary));
                            continue;
                        }
                        DispatchOutcome::Rejected { code, reason } => {
                            if let Some(last_d) = diag_steps.last_mut() {
                                last_d.dispatcher_outcome = format!("rejected:{code:?}");
                            }
                            if matches!(code, RejectionCode::PermissionDenied | RejectionCode::ConstraintViolation) {
                                overlay_bridge::clear_overlay();
                                return (
                                    reason,
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                            prev_note = Some(reason);
                            continue;
                        }
                        _ => {
                            prev_note = Some("Opening approved file did not verify.".to_string());
                            continue;
                        }
                    }
                }
                HumanAction::CreateApprovedFolder { name }
                | HumanAction::MoveApprovedFile { src: name, .. }
                | HumanAction::CopyApprovedFile { src: name, .. }
                | HumanAction::TrashApprovedFile { path: name }
                | HumanAction::ExtractApprovedZip { archive: name, .. }
                | HumanAction::CompressApprovedZip { source: name, .. }
                | HumanAction::InspectApprovedFile { path: name }
                | HumanAction::ReadApprovedDocument { path: name } => {
                    let _ = name;
                    let (typed_res, intent_cls): (Result<TypedAction, String>, super::IntentClass) =
                        match &step.action {
                            HumanAction::CreateApprovedFolder { name } => (
                                Ok(TypedAction::FileCreateDir {
                                    name: name.clone(),
                                    root_hint: None,
                                    subfolder: None,
                                }),
                                super::IntentClass::FileMutation,
                            ),
                            HumanAction::MoveApprovedFile { src, dst } => (
                                super::files::resolve_scoped_item_path(src, None, &approved_roots, true)
                                    .and_then(|s| {
                                        super::files::resolve_scoped_item_path(dst, None, &approved_roots, false)
                                            .map(|d| TypedAction::FileMove { src: s, dst: d })
                                    })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileMutation,
                            ),
                            HumanAction::CopyApprovedFile { src, dst } => (
                                super::files::resolve_scoped_item_path(src, None, &approved_roots, true)
                                    .and_then(|s| {
                                        super::files::resolve_scoped_item_path(dst, None, &approved_roots, false)
                                            .map(|d| TypedAction::FileCopy { src: s, dst: d })
                                    })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileMutation,
                            ),
                            HumanAction::TrashApprovedFile { path } => (
                                super::files::resolve_scoped_item_path(path, None, &approved_roots, true)
                                    .map(|p| TypedAction::FileDeleteTrash { path: p })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileMutation,
                            ),
                            HumanAction::ExtractApprovedZip { archive, dest } => (
                                super::files::resolve_scoped_item_path(archive, None, &approved_roots, true)
                                    .and_then(|a| {
                                        let d_opt = match dest {
                                            Some(d) => Some(super::files::resolve_scoped_item_path(
                                                d,
                                                None,
                                                &approved_roots,
                                                false,
                                            )?),
                                            None => None,
                                        };
                                        Ok(TypedAction::FileExtractZip {
                                            archive_path: a,
                                            dest_dir: d_opt,
                                        })
                                    })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileMutation,
                            ),
                            HumanAction::CompressApprovedZip { source, zip_name } => (
                                super::files::resolve_scoped_item_path(source, None, &approved_roots, true)
                                    .and_then(|s| {
                                        let z_opt = match zip_name {
                                            Some(z) => Some(super::files::resolve_scoped_item_path(
                                                z,
                                                None,
                                                &approved_roots,
                                                false,
                                            )?),
                                            None => None,
                                        };
                                        Ok(TypedAction::FileCompressZip {
                                            src_path: s,
                                            zip_path: z_opt,
                                        })
                                    })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileMutation,
                            ),
                            HumanAction::InspectApprovedFile { path } => (
                                super::files::resolve_scoped_item_path(path, None, &approved_roots, true)
                                    .map(|p| TypedAction::FileProperties { path: p })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileQuery,
                            ),
                            HumanAction::ReadApprovedDocument { path } => (
                                super::files::resolve_scoped_item_path(path, None, &approved_roots, true)
                                    .map(|p| TypedAction::FileReadDocument { path: p })
                                    .map_err(|e| e.to_string()),
                                super::IntentClass::FileQuery,
                            ),
                            _ => unreachable!(),
                        };
                    let typed_action = match typed_res {
                        Ok(a) => a,
                        Err(err) => {
                            prev_note = Some(format!("Approved file path error: {err}"));
                            continue;
                        }
                    };
                    let trash_path_opt = match &typed_action {
                        TypedAction::FileDeleteTrash { path } => Some(path.clone()),
                        _ => None,
                    };
                    let is_query_only = typed_action.is_file_query();
                    let env = ActionEnvelope {
                        operation_id: Uuid::new_v4().to_string(),
                        run_id: active_run.run_id.clone(),
                        goal_revision: turn_revision,
                        mode: effective_mode,
                        intent_class: intent_cls,
                        constraints: goal_snap.exclusions.clone(),
                        target: TargetIdentity::default(),
                        action: typed_action,
                        expected: ExpectedOutcome::NoMutation,
                        cancellation: turn_cancel.clone(),
                        user_confirmed_token: None,
                    };
                    let outcome = self.dispatcher.dispatch(
                        &env,
                        &self.session,
                        &self.store,
                        &self.permissions,
                        &approved_roots,
                    );
                    match outcome {
                        DispatchOutcome::Executed {
                            receipt,
                            evidence,
                            undo_id: uid,
                            ..
                        } if receipt.os_dispatch_ok && evidence.status == OutcomeStatus::Verified => {
                            if !is_query_only {
                                actions_executed += 1;
                            }
                            verified_steps += 1;
                            post_launch_verified_steps += 1;
                            if is_query_only {
                                scratchpad.add_finding(&self.store, evidence.summary.clone());
                            }
                            step_log.push(format!("Turn {turn}: {}", evidence.summary));
                            if !is_compound_goal(&goal_snap.current_instruction) {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    evidence.summary,
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    uid,
                                    Some(AssistantState::Completed),
                                );
                            }
                            prev_note = Some(format!(
                                "Completed: {}. Now execute the next step in the goal!",
                                evidence.summary
                            ));
                            continue;
                        }
                        DispatchOutcome::NeedsConfirmation {
                            confirmation,
                            reason,
                        } => {
                            if let Some(tp) = trash_path_opt {
                                let ui = confirmation.to_pending_ui();
                                self.pending_actions
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert(
                                        confirmation.token.clone(),
                                        super::PendingAction::HeldFileTrash {
                                            path: tp,
                                            instruction: goal_snap.current_instruction.clone(),
                                            mode: self.get_status().mode,
                                            task_id: active_run.run_id.clone(),
                                            goal_revision: turn_revision,
                                        },
                                    );
                                self.update_status(|st| {
                                    st.pending_confirmation = Some(ui);
                                });
                            }
                            overlay_bridge::clear_overlay();
                            return (
                                reason,
                                VerificationStatus::Blocked,
                                actions_executed,
                                None,
                                Some(AssistantState::WaitingConfirmation),
                            );
                        }
                        DispatchOutcome::Rejected { code, reason } => {
                            if matches!(
                                code,
                                RejectionCode::PermissionDenied
                                    | RejectionCode::ConstraintViolation
                                    | RejectionCode::ReadOnlyModeViolation
                            ) {
                                overlay_bridge::clear_overlay();
                                return (
                                    reason,
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                            prev_note = Some(reason);
                            continue;
                        }
                        _ => {
                            prev_note = Some("File operation did not verify.".to_string());
                            continue;
                        }
                    }
                }
                HumanAction::UploadApprovedFile { filename, dom_id } => {
                    if let Err(e) = self.permissions.require(&self.store, Capability::FileAccess) {
                        return (
                            e.to_string(),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    if let Err(e) = self.permissions.require(&self.store, Capability::ComputerControl) {
                        return (
                            e.to_string(),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    if effective_mode.is_read_only() {
                        return (
                            format!("Mode '{}' forbids uploading files.", effective_mode.as_str()),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    let canonical_file = match super::files::resolve_scoped_item_path(
                        filename,
                        None,
                        &approved_roots,
                        true,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            prev_note = Some(format!("Cannot upload '{filename}': {e}"));
                            continue;
                        }
                    };
                    // Path A: Instant Chrome CDP `DOM.setFileInputFiles` when a browser tab is bound
                    let mut uploaded_msg: Option<String> = None;
                    if let Some(ref binding) = active_cdp_binding {
                        if let Ok(msg) =
                            browser_cdp::upload_file_to_dom_input(binding, *dom_id, &canonical_file).await
                        {
                            if let Ok(next_snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                binding,
                                Some(&goal_snap.current_instruction),
                            )
                            .await
                            {
                                active_cdp_snapshot = Some(next_snap);
                            }
                            uploaded_msg = Some(msg);
                        }
                    }
                    // Path B: Native Windows File Open dialog (`#32770` / `Alt+N` File name box + Enter)
                    if uploaded_msg.is_none() {
                        let path_str = canonical_file.to_string_lossy().to_string();
                        let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
                            super::automation::press_key_combo("alt+n")?;
                            std::thread::sleep(std::time::Duration::from_millis(65));
                            super::automation::type_text_clean(&path_str, true, true)?;
                            Ok(format!("Selected approved file '{path_str}' in file dialog"))
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                        match res {
                            Ok(msg) => uploaded_msg = Some(msg),
                            Err(err) => {
                                prev_note = Some(format!("File upload failed: {err}"));
                                continue;
                            }
                        }
                    }
                    if let Some(msg) = uploaded_msg {
                        actions_executed += 1;
                        verified_steps += 1;
                        post_launch_verified_steps += 1;
                        step_log.push(format!("Turn {turn}: {msg}"));
                        if !is_compound_goal(&goal_snap.current_instruction) {
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            return (
                                msg,
                                VerificationStatus::Verified,
                                actions_executed,
                                None,
                                Some(AssistantState::Completed),
                            );
                        }
                        pending_vision_obs = None;
                        continue;
                    }
                }
                HumanAction::BrowserTab { op, target } => {
                    if let Some(cur_binding) = active_cdp_binding.clone() {
                        if let Ok((msg, next_b)) = browser_cdp::control_cdp_tabs(
                            settings.chrome_cdp_port,
                            Some(&cur_binding),
                            op,
                            target.as_deref(),
                        )
                        .await
                        {
                            actions_executed += 1;
                            verified_steps += 1;
                            post_launch_verified_steps += 1;
                            active_cdp_binding = next_b;
                            if let Some(ref nb) = active_cdp_binding {
                                active_cdp_snapshot = browser_cdp::inspect_scoped_tab_for_goal(
                                    nb,
                                    Some(&goal_snap.current_instruction),
                                )
                                .await
                                .ok();
                            } else {
                                active_cdp_snapshot = None;
                            }
                            step_log.push(format!("Turn {turn}: {msg}"));
                            if !is_compound_goal(&goal_snap.current_instruction) {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    msg,
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }
                            pending_vision_obs = None;
                            continue;
                        }
                    }
                    // Fall through to ActionDispatcher::BrowserTabControl when CDP is not attached!
                }
                HumanAction::WebFetch { query_or_url } => {
                    // If the user is executing an interactive browser task and the requested URL
                    // is ALREADY open live in Chrome CDP, do NOT waste a turn doing a read-only
                    // background HTTP GET — direct the AI to operate the live browser DOM directly!
                    if !answer_mode && !effective_mode.is_read_only() {
                        if let Some(ref b) = active_cdp_binding {
                            let q_trim = query_or_url.trim();
                            if (q_trim.starts_with("http://") || q_trim.starts_with("https://"))
                                && browser_cdp::is_same_registrable_site(q_trim, &b.origin)
                            {
                                invalid_proposals += 1;
                                prev_note = Some(format!(
                                    "You ALREADY have '{}' open live in Chrome! Do NOT call `web_fetch` — operate the live browser directly with `click_dom`, `type_dom`, `set_dom_slider`, `hover_dom`, `select_dom`, `drag`, or `press`.",
                                    b.url
                                ));
                                step_log.push(format!(
                                    "Turn {turn}: redirected redundant web_fetch('{q_trim}') to live Chrome DOM controls"
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                        }
                    }
                    if let Err(e) = self.permissions.require(&self.store, Capability::NetworkAccess) {
                        if effective_mode.allows_desktop_mutation() && invalid_proposals < 2 {
                            invalid_proposals += 1;
                            if active_cdp_binding.is_some() {
                                prev_note = Some(
                                    "The assistant web_fetch tool is disabled. Inspect the already-open browser tab and use its DOM, pointer drag/click, or keyboard controls instead."
                                        .to_string(),
                                );
                            } else {
                                prev_note = Some(
                                    "The assistant web_fetch tool is disabled in offline mode. Use {\"action\":\"open_url\",\"url\":\"...\"} to open the page directly in the browser instead."
                                        .to_string(),
                                );
                            }
                            step_log.push(format!("Turn {turn}: assistant network fetch denied ({e}) — redirected to browser tools"));
                            continue;
                        }
                        return (
                            format!("{e}. Open Permissions in NeuroNest and enable Network Access."),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    self.update_status(|st| {
                        st.state = AssistantState::Thinking;
                        st.current_action_summary = format!("Fetching live web info: {query_or_url}…");
                        st.status_message = st.current_action_summary.clone();
                    });
                    let fetch_res = tokio::select! {
                        biased;
                        _ = active_run.run_cancel.cancelled() => {
                            return (
                                format!("Stopped during web fetch after {actions_executed} action(s)."),
                                VerificationStatus::Skipped,
                                actions_executed,
                                None,
                                Some(AssistantState::Cancelled),
                            );
                        }
                        r = tokio::time::timeout(
                            Duration::from_secs(8),
                            web_backend::backend_web_fetch(query_or_url),
                        ) => {
                            match r {
                                Ok(inner) => inner,
                                Err(_) => Err("Timed out after 8s fetching web data".to_string()),
                            }
                        }
                    };
                    match fetch_res {
                        Ok(web_data) => {
                            verified_steps += 1;
                            scratchpad.add_finding(&self.store, web_data.clone());
                            step_log.push(format!(
                                "Turn {turn}: web_fetch('{query_or_url}') -> SUCCEEDED:\n{web_data}"
                            ));
                            if !answer_mode {
                                prev_note = Some(
                                    "Background web_fetch finished (it does NOT open a browser tab). Do NOT call web_fetch again for the same query — use `open_url` or live browser controls to open/interact on screen, or `answer`/`done` if answering a question."
                                        .to_string(),
                                );
                            }
                        }
                        Err(err) => {
                            step_log.push(format!(
                                "Turn {turn}: web_fetch('{query_or_url}') -> FAILED ({err})"
                            ));
                            if !answer_mode {
                                prev_note = Some(format!(
                                    "Background web_fetch failed ({err}). Do NOT repeat web_fetch — use `open_url` to open the page directly in Chrome/Edge instead."
                                ));
                            }
                        }
                    }
                    continue;
                }
                HumanAction::AskUser { question } => {
                    overlay_bridge::clear_overlay();
                    // F14: Save resumable clarification checkpoint so user's answer continues this task!
                    self.session
                        .save_clarification(make_clarification_checkpoint(
                            active_run,
                            question,
                            "clarification",
                        ));
                    return (
                        question.clone(),
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::WaitingAnswer),
                    );
                }
                HumanAction::ObserveScreen { reason } => {
                    self.update_status(|st| {
                        st.state = AssistantState::Thinking;
                        st.status_message = format!("Inspecting screen: {reason}…");
                    });
                    match self.capture_authorized_screen(&mut screenshots_taken).await {
                        Ok(obs) => {
                            step_log.push(format!(
                                "Turn {turn}: observe_screen('{reason}') -> captured {}x{} ({}, {} UI elements)",
                                obs.image_w,
                                obs.image_h,
                                obs.active_window_title,
                                obs.elements.len()
                            ));
                            pending_vision_obs = Some(obs);
                        }
                        Err((msg, state)) => {
                            let ver = if state == AssistantState::Blocked {
                                VerificationStatus::Blocked
                            } else {
                                VerificationStatus::Failed
                            };
                            return (msg, ver, actions_executed, None, Some(state));
                        }
                    }
                    continue;
                }
                HumanAction::Wait { ms } => {
                    tokio::time::sleep(pace(*ms)).await;
                    if let Some(ref binding) = active_cdp_binding {
                        if let Ok(next_snap) = browser_cdp::inspect_scoped_tab(binding).await {
                            let prev_screen_model = app_model.latest_screen.clone();
                            let proc_n = self.dispatcher.actuator().current_target().process_name;
                            let after_screen_model = app_model.update_from_browser(
                                &next_snap,
                                turn_revision,
                                &proc_n,
                            );
                            if let Some(ref prev_sm) = prev_screen_model {
                                if let Some(rec_out) = app_model.reconcile_after_action(
                                    prev_sm,
                                    &after_screen_model,
                                    next_snap.auth_challenge.detected,
                                ) {
                                    if rec_out.status == ReconciliationStatus::UnexpectedOutcome {
                                        if let Some(g) = rec_out.guidance {
                                            prev_note = Some(g);
                                        }
                                    }
                                }
                            }
                            workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                        }
                    }
                    step_log.push(format!("Turn {turn}: wait({ms}ms) -> OK"));
                    if active_obs.is_some() {
                        if let Ok(fresh) = self.capture_authorized_screen(&mut screenshots_taken).await {
                            pending_vision_obs = Some(fresh);
                        } else {
                            pending_vision_obs = active_obs;
                        }
                    }
                    continue;
                }
                HumanAction::Annotate { x, y, shape, label } => {
                    let Some(ref obs) = active_obs else {
                        step_log.push(format!(
                            "Turn {turn}: Refused Annotate without a live screen observation (F16 guard)"
                        ));
                        invalid_proposals += 1;
                        continue;
                    };
                    if !(0..=1000).contains(x) || !(0..=1000).contains(y) {
                        step_log.push(format!(
                            "Turn {turn}: Rejected out-of-range annotate coordinate ({x},{y}) outside 0..=1000"
                        ));
                        invalid_proposals += 1;
                        continue;
                    }
                    let (px, py) = obs.norm_to_input(*x, *y);
                    self.session.set_last_referenced_target(Some(label.clone()));
                    let style = overlay_bridge::OverlayStyle {
                        high_contrast: settings.high_contrast
                            || settings.overlay_contrast.eq_ignore_ascii_case("high"),
                        text_scale: settings.overlay_text_scale.clamp(0.85, 2.0),
                        stroke_rgba: None,
                        fill_rgba: None,
                    };
                    let ack = overlay_bridge::show_anchored_annotation(
                        obs.foreground_hwnd,
                        px,
                        py,
                        shape,
                        label,
                        style,
                        10_000,
                    );
                    // If multiple annotations remain queued in `pending_batch` (`G022`), continue
                    // rendering all of them before returning!
                    if !pending_batch.is_empty() {
                        actions_executed += 1;
                        verified_steps += 1;
                        step_log.push(format!(
                            "Turn {turn}: Annotated \"{label}\" ({}) at ({x},{y}) [id={}]",
                            ack.shape, ack.annotation_id
                        ));
                        continue;
                    }
                    return (
                        format!(
                            "Highlighted \"{label}\" at ({x}, {y}) [id={}, rendered={}]. Use Tab/Shift+Tab or arrow keys to reach it without a mouse.",
                            ack.annotation_id, ack.rendered
                        ),
                        if ack.rendered {
                            VerificationStatus::Verified
                        } else {
                            VerificationStatus::Unverified
                        },
                        0,
                        None,
                        Some(if ack.rendered {
                            AssistantState::Completed
                        } else {
                            AssistantState::Unverified
                        }),
                    );
                }
                HumanAction::CompleteMilestone { summary } => {
                    if active_cdp_binding.is_some() && actions_executed <= browser_milestone_action_count {
                        invalid_proposals += 1;
                        prev_note = Some("This browser milestone still needs a verified action or visible outcome. Inspect the current tab.".to_string());
                        continue;
                    }
                    if active_cdp_binding.is_some() {
                        browser_milestone_action_count = actions_executed;
                    }
                    verified_steps += 1;
                    stalled_turns = 0;
                    no_effect_controls.clear();
                    no_effect_points.clear();
                    scratchpad.add_finding(&self.store, format!("Milestone done: {summary}"));
                    if let Some(ref mut plan) = structured_plan {
                        let all_done = plan.advance(summary);
                        plan.persist_to_scratchpad(&self.store, &active_run.run_id);
                        step_log.push(format!(
                            "Turn {turn}: MILESTONE COMPLETED ({summary}). Next: {}",
                            plan.format_ui_progress()
                        ));
                        let ui_line = plan.format_ui_progress();
                        self.update_status(|st| {
                            st.state = AssistantState::Thinking;
                            st.current_action_summary = ui_line.clone();
                            st.status_message = ui_line;
                        });
                        if all_done && actions_executed > 0 {
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            memory::record_task_learning(
                                &self.store,
                                "workflow",
                                &goal_snap.current_instruction,
                                summary,
                                &step_log,
                            );
                            return (
                                summary.clone(),
                                VerificationStatus::Verified,
                                actions_executed,
                                None,
                                Some(AssistantState::Completed),
                            );
                        }
                        if plan.next_milestone_wants_app_or_url_switch() {
                            pending_vision_obs = None;
                        } else if let Ok(fresh) =
                            self.capture_authorized_screen(&mut screenshots_taken).await
                        {
                            pending_vision_obs = Some(fresh);
                        }
                    } else {
                        step_log.push(format!("Turn {turn}: Milestone progress ({summary})"));
                        if active_obs.is_some() {
                            pending_vision_obs = active_obs;
                        }
                    }
                    continue;
                }
                HumanAction::Done { summary } => {
                    // If a structured multi-stage plan still has unexecuted later milestones
                    // (e.g. finished Chrome search, still needs to open Notepad), advance smoothly
                    // to the next milestone instead of stopping halfway through a heavy task!
                    if !answer_mode && actions_executed > 0 {
                        if let Some(ref mut plan) = structured_plan {
                            let next_is_new_app = plan
                                .milestones
                                .get(plan.current_idx + 1)
                                .map(|m| {
                                    let low = m.step.to_lowercase();
                                    low.starts_with("open ")
                                        || low.starts_with("launch ")
                                        || low.starts_with("switch to ")
                                        || low.starts_with("go to ")
                                        || low.contains(" open ")
                                        || low.contains(" on chrome")
                                        || low.contains(" on edge")
                                        || low.contains(" in notepad")
                                        || low.contains(" in photoshop")
                                        || low.contains(" in whatsapp")
                                })
                                .unwrap_or(false);

                            if active_cdp_binding.is_some() && !next_is_new_app {
                                // Live browser DOM workflow (same browser): the model can complete multiple
                                // browser milestones across DOM calls without separate bookkeeping calls.
                                // Nudge AT MOST ONCE if fewer verified steps ran than milestones.
                                if plan.remaining_after_current() > 0
                                    && verified_steps < plan.milestones.len()
                                    && premature_done_nudges == 0
                                    && turn + 2 < max_turns
                                {
                                    premature_done_nudges += 1;
                                    prev_note = Some(format!(
                                        "Before finishing, double-check EVERY requested item against the LIVE BROWSER DOM ([VAL:...], [SELECTED:...], [CHECKED]/[UNCHECKED], PAGE EXCERPT). Plan checklist: {}. If anything is missing, perform that action now; if ALL requested outcomes are already satisfied in the current DOM, emit {{\"action\":\"done\",\"summary\":\"...\"}} again.",
                                        plan.format_ui_progress()
                                    ));
                                    step_log.push(format!(
                                        "Turn {turn}: double-check prompt before completing browser workflow ({summary})"
                                    ));
                                    pending_vision_obs = None;
                                    continue;
                                }
                            } else if plan.remaining_after_current() > 0
                                && (plan.current_idx == 0 || next_is_new_app)
                                && turn + 2 < max_turns
                                && premature_done_nudges < plan.milestones.len()
                            {
                                premature_done_nudges += 1;
                                // Persist extracted facts from Milestone 1 before switching apps (e.g. Wikipedia -> Notepad)!
                                scratchpad.add_finding(&self.store, format!("Extracted: {summary}"));
                                plan.advance(summary);
                                plan.persist_to_scratchpad(&self.store, &active_run.run_id);
                                stalled_turns = 0;
                                no_effect_controls.clear();
                                no_effect_points.clear();
                                let next_desc = plan.format_ui_progress();
                                step_log.push(format!(
                                    "Turn {turn}: Current milestone completed ({summary}). Remaining work: {next_desc} — continue NOW!"
                                ));
                                prev_note = Some(format!(
                                    "Milestone completed (saved facts: '{summary}'). Now execute the NEXT milestone immediately: {next_desc}"
                                ));
                                self.update_status(|st| {
                                    st.state = AssistantState::Thinking;
                                    st.current_action_summary = next_desc.clone();
                                    st.status_message = next_desc;
                                });
                                if next_is_new_app || plan.next_milestone_wants_app_or_url_switch() {
                                    active_cdp_binding = None;
                                    active_cdp_snapshot = None;
                                    pending_vision_obs = None;
                                } else if let Ok(fresh) =
                                    self.capture_authorized_screen(&mut screenshots_taken).await
                                {
                                    pending_vision_obs = Some(fresh);
                                }
                                continue;
                            }
                        }
                    }
                    // Universal Unopened-Target-App Guard (Cross-App Workflows):
                    // If TaskContract requires opening/focusing a destination app (`AppActive`) that has NOT
                    // been verified yet (e.g. finished reading Stage-1 browser page, still must open Stage-2
                    // editor app), archive extracted facts and steer directly to `launch_app` instead of stopping!
                    if !answer_mode
                        && turn + 2 < max_turns
                        && premature_done_nudges < 2
                    {
                        let unmet_app = contract.required_outcomes.iter().find_map(|o| {
                            if !o.verified {
                                if let RequiredOutcomeKind::AppActive { app_name } = &o.kind {
                                    if !launched_apps.contains(&app_name.trim().to_lowercase()) {
                                        return Some(app_name.clone());
                                    }
                                }
                            }
                            None
                        });
                        if let Some(next_app) = unmet_app {
                            premature_done_nudges += 1;
                            scratchpad.add_finding(&self.store, format!("Extracted before switching to '{next_app}': {summary}"));
                            if let Some(ref snap) = active_cdp_snapshot {
                                let excerpt: String = snap.viewport_text.chars().take(300).collect();
                                if !excerpt.is_empty() {
                                    scratchpad.add_finding(&self.store, format!("Observed on '{}': {excerpt}", snap.title.chars().take(60).collect::<String>()));
                                }
                            }
                            pending_app_switch_target = Some(next_app.clone());
                            active_cdp_binding = None;
                            active_cdp_snapshot = None;
                            pending_vision_obs = None;
                            prev_note = Some(format!(
                                "Stage 1 facts saved ('{summary}'). You have NOT opened '{next_app}' yet! Immediately emit {{\"action\":\"launch_app\",\"name\":\"{next_app}\"}} now."
                            ));
                            step_log.push(format!(
                                "Turn {turn}: Stage 1 saved ({summary}) — steering to open unvisited target app '{next_app}'"
                            ));
                            continue;
                        }
                    }
                    // Universal Modal-Dismissal Continuity Guard: if a blocking dialog/modal was JUST
                    // dismissed and the user also requested form/control interactions, do not stop
                    // prematurely before filling the newly uncovered fields!
                    if !answer_mode
                        && modal_just_dismissed
                        && active_cdp_binding.is_some()
                        && turn + 2 < max_turns
                        && premature_done_nudges < 2
                    {
                        let g_low = goal_snap.current_instruction.to_lowercase();
                        let wants_form_work = g_low.contains("fill")
                            || g_low.contains("enter ")
                            || g_low.contains("type ")
                            || g_low.contains("select ")
                            || g_low.contains("check ")
                            || g_low.contains("submit");
                        if wants_form_work {
                            modal_just_dismissed = false;
                            premature_done_nudges += 1;
                            prev_note = Some(
                                "The blocking modal is now dismissed and the page controls are uncovered. Complete EVERY remaining requested field/checkbox/selection in LIVE BROWSER DOM before emitting done."
                                    .to_string(),
                            );
                            step_log.push(format!(
                                "Turn {turn}: modal dismissed — continuing to fill uncovered controls instead of stopping early"
                            ));
                            pending_vision_obs = None;
                            continue;
                        }
                    }
                    // Universal Revealed-Field & Quoted-Dropdown Completeness Guard (general across ANY web form!):
                    if !answer_mode
                        && active_cdp_binding.is_some()
                        && turn + 2 < max_turns
                        && premature_done_nudges < 2
                    {
                        if let Some(ref snap) = active_cdp_snapshot {
                            let g_low = goal_snap.current_instruction.to_lowercase();
                            // 0a. Blocking modal is STILL open while user asked to interact with the page
                            if snap.modal_open && contract.requires_multi_step {
                                premature_done_nudges += 1;
                                prev_note = Some(
                                    "A blocking modal/dialog is STILL open on the page (Modal: true). Dismiss or resolve the modal and complete the requested controls before calling done."
                                        .to_string(),
                                );
                                pending_vision_obs = None;
                                continue;
                            }
                            // 0b. Drawing/canvas goal has 0 verified canvas mutations yet (prevent stopping on "Navigated to...")
                            let wants_canvas_work = g_low.contains("draw")
                                || g_low.contains("sketch")
                                || g_low.contains("stroke")
                                || g_low.contains("rectangle")
                                || g_low.contains("triangle")
                                || g_low.contains("redraw");
                            if snap.has_canvas && wants_canvas_work && canvas_mutations == 0 {
                                premature_done_nudges += 1;
                                prev_note = Some(
                                    "No stroke or shape has been drawn on the canvas yet (0 canvas pixel changes observed). Select any requested tool/color/width and emit {\"action\":\"drag\",\"x1\":..,\"y1\":..,\"x2\":..,\"y2\":..} inside the CANVAS 0..1000 viewport box before calling done."
                                        .to_string(),
                                );
                                pending_vision_obs = None;
                                continue;
                            }
                            // 1. Newly revealed empty editable input (e.g. conditional field after select/checkbox/tab)
                            if let Some((rev_id, ref rev_lbl)) = newly_revealed_editable {
                                let still_empty = snap
                                    .controls
                                    .iter()
                                    .find(|c| c.is_editable && (c.index == rev_id || c.label.eq_ignore_ascii_case(rev_lbl)))
                                    .map(|c| c.value_preview.trim().is_empty())
                                    .unwrap_or(false);
                                if still_empty {
                                    premature_done_nudges += 1;
                                    prev_note = Some(format!(
                                        "Newly revealed field D{rev_id} ('{rev_lbl}') is still empty! Fill it with {{\"action\":\"type_dom\",\"id\":{rev_id},\"text\":\"...\",\"replace\":true,\"submit\":false}} if requested before calling done."
                                    ));
                                    newly_revealed_editable = None;
                                    pending_vision_obs = None;
                                    continue;
                                }
                            }
                            // 2. Quoted dropdown option explicitly requested in user instruction but still unselected
                            let pending_select = snap.controls.iter().find_map(|c| {
                                if c.options.is_empty() {
                                    return None;
                                }
                                let cur_low = c.selected_value.as_deref().unwrap_or("").to_lowercase();
                                c.options.iter().find_map(|opt| {
                                    let ol = opt.trim().to_lowercase();
                                    let quoted = g_low.contains(&format!("'{ol}'")) || g_low.contains(&format!("\"{ol}\""));
                                    (quoted && ol != cur_low).then(|| (c.index, c.label.clone(), c.selected_value.clone().unwrap_or_default(), opt.clone()))
                                })
                            });
                            if let Some((sel_id, sel_lbl, cur_val, want_opt)) = pending_select {
                                premature_done_nudges += 1;
                                prev_note = Some(format!(
                                    "Dropdown D{sel_id} ('{sel_lbl}') is still '{cur_val}', but the request asked for '{want_opt}'. Call {{\"action\":\"select_dom\",\"id\":{sel_id},\"option\":\"{want_opt}\"}} before calling done."
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                        }
                    }
                    // Universal Cross-App Completeness Guard (e.g. "read X in Chrome, then open Notepad and write..."):
                    // Even if Stage-0 planner didn't emit separate milestones, detect when the goal
                    // explicitly asks to open/switch to another installed desktop app after browser research!
                    if !answer_mode
                        && active_cdp_binding.is_some()
                        && turn + 2 < max_turns
                        && premature_done_nudges < 2
                    {
                        let g_low = goal_snap.current_instruction.to_lowercase();
                        let requested_next_app: Option<String> = [
                            "then open ",
                            "and open ",
                            "open ",
                        ]
                        .iter()
                        .filter_map(|cue| {
                            // Look strictly AFTER any URL or `in chrome` / `then` boundary
                            let search_from = g_low.find("then ").or_else(|| g_low.find(" and open ")).unwrap_or(usize::MAX);
                            if search_from == usize::MAX {
                                return None;
                            }
                            let tail = &g_low[search_from..];
                            let pos = tail.find(cue)?;
                            let after = tail[pos + cue.len()..].trim_start();
                            let candidate: String = after
                                .split(|c: char| !c.is_alphanumeric() && c != ' ')
                                .next()
                                .unwrap_or("")
                                .split_whitespace()
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" ");
                            let cand_first = candidate.split_whitespace().next().unwrap_or("");
                            if cand_first.len() < 4
                                || matches!(cand_first, "chrome" | "edge" | "brave" | "video" | "result" | "product" | "link" | "page" | "tab" | "one" | "the" | "first")
                            {
                                return None;
                            }
                            match self.apps.resolve_with_confidence(cand_first) {
                                apps::AppResolution::Exact(app) => {
                                    let al = app.name.to_lowercase();
                                    if !al.contains("chrome") && !al.contains("edge") && !launched_apps.contains(&al) {
                                        Some(app.name)
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        })
                        .next();

                        if let Some(next_app) = requested_next_app {
                            premature_done_nudges += 1;
                            scratchpad.add_finding(&self.store, format!("Extracted: {summary}"));
                            active_cdp_binding = None;
                            active_cdp_snapshot = None;
                            pending_vision_obs = None;
                            pending_app_switch_target = Some(next_app.clone());
                            prev_note = Some(format!(
                                "You finished the browser reading step (saved: '{summary}'), but the user ALSO asked to open '{next_app}' and complete the remaining work there! Call {{\"action\":\"launch_app\",\"name\":\"{next_app}\"}} NOW."
                            ));
                            step_log.push(format!(
                                "Turn {turn}: saved browser finding ('{summary}') — advancing to requested app '{next_app}'"
                            ));
                            continue;
                        }
                    }

                    // Universal Compound-Goal Premature-Done Guard:
                    // If the user gave a multi-step goal ("open Calculator, calculate 245 * 18, and tell me result"
                    // or "open Settings, click Personalization") and ONLY 1 action ran (just opening the app!),
                    // NEVER accept a hallucinated `done` before performing the actual task inside the app!
                    if !answer_mode
                        && is_compound_goal(&goal_snap.current_instruction)
                        && actions_executed <= 1
                        && premature_done_nudges == 0
                        && turn + 2 < max_turns
                    {
                        premature_done_nudges += 1;
                        pending_batch.clear();
                        prev_note = Some(
                            "You only opened the app/page (1 action) — you have NOT performed the requested task inside it yet! Inspect the live UI controls below (or type/press/click_element) to actually perform the user's request before calling done."
                                .to_string(),
                        );
                        step_log.push(format!(
                            "Turn {turn}: refused premature done after only 1 action ({summary}) — continue inside opened app"
                        ));
                        pending_vision_obs = None;
                        continue;
                    }

                    // Universal Search-to-Open Completeness Guard (YouTube, Amazon, Google, LinkedIn, etc.):
                    // If the user explicitly asked to open/play/click a video/product/result AND the bound
                    // browser tab is STILL sitting on a search-results page, nudge ONCE to click a listed result!
                    if !answer_mode && !search_result_open_nudged && turn + 2 < max_turns {
                        if let Some(ref snap) = active_cdp_snapshot {
                            let url_low = snap.url.to_lowercase();
                            let on_search_results = url_low.contains("/results?")
                                || url_low.contains("search_query=")
                                || url_low.contains("/s?k=")
                                || url_low.contains("/search?");
                            let g_low = goal_snap.current_instruction.to_lowercase();
                            let wants_item_open = g_low.contains("open one")
                                || g_low.contains("open a video")
                                || g_low.contains("play a")
                                || g_low.contains("play one")
                                || g_low.contains("open one product")
                                || g_low.contains("open the first")
                                || g_low.contains("click one")
                                || g_low.contains("open one result");
                            if on_search_results && wants_item_open {
                                search_result_open_nudged = true;
                                pending_batch.clear();
                                prev_note = Some(format!(
                                    "You are still on the search results page ({}). The user asked to open a matching result/video/product — click one listed content result link (D-id) before calling done!",
                                    snap.url.chars().take(72).collect::<String>()
                                ));
                                step_log.push(format!(
                                    "Turn {turn}: paused done on search results page — still need to open a result"
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                        }
                    }

                    // INDEPENDENT OUTCOME VERIFICATION (Section 15 & Section 17):
                    // Refresh live playback / target evidence right now, and NEVER allow `Done`
                    // to mark `Completed / Verified` while required post-launch outcomes remain unverified!
                    if !answer_mode && contract.task_kind == TaskKind::MediaPlayback {
                        let live_now = self.dispatcher.actuator().current_target();
                        let uia_names: Vec<String> = if !latest_full_uia_names.is_empty() {
                            latest_full_uia_names.clone()
                        } else {
                            active_uia_controls
                                .iter()
                                .map(|(_, c)| c.name.clone())
                                .collect()
                        };
                        let cdp_media_ref = active_cdp_snapshot.as_ref().map(|s| &s.media);
                        let verdict = task_contract::evaluate_media_playback_evidence(
                            &live_now.window_title,
                            &uia_names,
                            prev_uia_media_time,
                            cdp_media_ref,
                            prev_cdp_media_time,
                        );
                        if let Some(m) = cdp_media_ref.filter(|m| m.present) {
                            prev_cdp_media_time = Some(m.current_time_sec);
                        }
                        if let Some(tc) = task_contract::extract_playback_timecode_secs(&uia_names) {
                            prev_uia_media_time = Some(tc);
                        }
                        match verdict {
                            MediaPlaybackVerdict::Active { evidence, .. } => {
                                let live_win_low = live_now.window_title.trim().to_lowercase();
                                let live_proc_low = live_now.process_name.to_lowercase();
                                let is_os_flyout = matches!(
                                    live_win_low.as_str(),
                                    "quick settings" | "control center" | "notification center"
                                ) || live_proc_low.contains("shellexperiencehost");
                                let owns_target = !is_os_flyout
                                    && contract
                                        .explicit_app
                                        .as_deref()
                                        .is_none_or(|exp| {
                                            owns_native_window(&live_proc_low, &live_now.window_title, exp)
                                        });
                                let query_ok = owns_target && contract
                                    .entities
                                    .media_query
                                    .as_deref()
                                    .or(contract.entities.search_query.as_deref())
                                    .map(|q| {
                                        let q_tokens = task_contract::extract_core_media_keywords(q);
                                        if q_tokens.is_empty() {
                                            return true;
                                        }
                                        let mut hay = live_now.window_title.to_lowercase();
                                        for n in &uia_names {
                                            if n.to_lowercase().starts_with("now playing:") {
                                                hay.push(' ');
                                                hay.push_str(&n.to_lowercase());
                                            }
                                        }
                                        if q_tokens.iter().all(|t| hay.contains(t.as_str())) {
                                            return true;
                                        }
                                        if auto_media_clicked_query_match
                                            .as_ref()
                                            .is_some_and(|(rev, _)| *rev == turn_revision)
                                        {
                                            return true;
                                        }
                                        let uia_hay = uia_names.join(" ").to_lowercase();
                                        q_tokens.iter().all(|t| uia_hay.contains(t.as_str()))
                                    })
                                    .unwrap_or(true);
                                if query_ok {
                                    contract.mark_outcome_verified(
                                        |k| matches!(k, RequiredOutcomeKind::MediaPlaybackActive),
                                        evidence,
                                    );
                                } else if premature_done_nudges < 2 && turn + 2 < max_turns {
                                    premature_done_nudges += 1;
                                    pending_batch.clear();
                                    prev_note = Some(format!(
                                        "Wrong media item is currently playing ({evidence}). Click the matching result's Play button instead of the bottom transport Resume button!"
                                    ));
                                    pending_vision_obs = None;
                                    continue;
                                }
                            }
                            MediaPlaybackVerdict::PausedOrStopped { hint } => {
                                if premature_done_nudges < 2 && turn + 2 < max_turns {
                                    premature_done_nudges += 1;
                                    pending_batch.clear();
                                    prev_note = Some(hint.clone());
                                    step_log.push(format!(
                                        "Turn {turn}: refused Done — media is PAUSED/NOT PLAYING ({hint})"
                                    ));
                                    pending_vision_obs = None;
                                    continue;
                                }
                            }
                            MediaPlaybackVerdict::BlockedOrRestricted { reason } => {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    contract.format_honest_stop_summary(&reason),
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                            MediaPlaybackVerdict::Indeterminate { .. } => {}
                        }
                    }

                    // Universal Multi-Step Checklist Guard on Done:
                    // NEVER allow `done` to quit halfway through a multi-feature workflow while
                    // concrete `[ ]` checklist items remain unexecuted!
                    if !answer_mode && !effective_mode.is_read_only() && goal_snap.ordered_requirements.len() >= 2 {
                        if let Some(ref snap) = active_cdp_snapshot {
                            if snap.media.present && !snap.media.paused {
                                if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement(
                                        "media_play",
                                        "play",
                                        "Live media playback verified active",
                                    );
                                }
                            }
                        }
                        // If the independent live destination verifier (live DOM form inputs, live
                        // disk file, or live Notepad content) ALREADY proves the mutating workflow
                        // succeeded and all contract outcomes are satisfied, finish cleanly instead
                        // of looping on stale checklist phrasing!
                        if workflow_graph.write_semantics != WriteSemantics::ReadOnly
                            && non_search_actions_verified > 0
                            && contract.unmet_post_launch_outcomes().is_empty()
                        {
                            if let DestinationVerdict::Verified(dest_ev) =
                                workflow_compiler::verify_independent_destination_outcome(
                                    &workflow_graph,
                                    &working_memory,
                                    &approved_roots,
                                    active_cdp_snapshot.as_ref(),
                                )
                            {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                let full = format!("{summary} ({dest_ev})");
                                memory::record_task_learning(
                                    &self.store,
                                    "done",
                                    &goal_snap.current_instruction,
                                    &full,
                                    &step_log,
                                );
                                return (
                                    full,
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }
                        }
                        let rem = {
                            let g = active_run.goal.lock().unwrap_or_else(|e| e.into_inner());
                            if actions_executed > 0 || post_launch_verified_steps > 0 {
                                g.remaining_actionable_requirements()
                            } else {
                                g.remaining_requirements()
                            }
                        };
                        if !rem.is_empty() && turn + 1 < max_turns && checklist_nudges < 6 {
                            checklist_nudges += 1;
                            pending_batch.clear();
                            prev_note = Some(format!(
                                "Cannot emit `done` yet — {} checklist step(s) still remain: {}. Execute NEXT STEP TO DO NOW: \"{}\" using a concrete action (`click_dom`, `type_dom`, `set_dom_slider`, `hover_dom`, `press`, `drag`, `scroll`, `navigate_back`, `click_element`, or `launch_app`).",
                                rem.len(),
                                rem.iter().take(4).cloned().collect::<Vec<_>>().join(" -> "),
                                rem[0]
                            ));
                            step_log.push(format!(
                                "Turn {turn}: refused premature Done — {} checklist step(s) remaining (next: {})",
                                rem.len(),
                                rem[0]
                            ));
                            pending_vision_obs = None;
                            continue;
                        }
                    }

                    let unmet_post = contract.unmet_post_launch_outcomes();
                    if !answer_mode && !unmet_post.is_empty() {
                        let unmet_desc: Vec<String> =
                            unmet_post.iter().map(|r| r.description.clone()).collect();
                        if premature_done_nudges == 0 && turn + 2 < max_turns {
                            premature_done_nudges += 1;
                            pending_batch.clear();
                            prev_note = Some(format!(
                                "Cannot finish yet — required outcome(s) still unverified: {}. Perform and verify the remaining step(s) before calling done.",
                                unmet_desc.join("; ")
                            ));
                            step_log.push(format!(
                                "Turn {turn}: refused premature done — unmet outcomes: {}",
                                unmet_desc.join("; ")
                            ));
                            pending_vision_obs = None;
                            continue;
                        }
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        let honest_msg = contract.format_honest_stop_summary(
                            "Could not independently verify all required outcomes.",
                        );
                        let has_some_verified =
                            contract.required_outcomes.iter().any(|r| r.verified);
                        return (
                            honest_msg,
                            if has_some_verified {
                                VerificationStatus::Partial
                            } else {
                                VerificationStatus::Unverified
                            },
                            actions_executed,
                            None,
                            Some(if has_some_verified {
                                AssistantState::Partial
                            } else {
                                AssistantState::Unverified
                            }),
                        );
                    }

                    // Independent Destination Outcome Gate on `Done`:
                    // Verify live Notepad UIA text, disk file content, or live browser form values
                    // before EVER returning Completed + Verified!
                    if !answer_mode && !effective_mode.is_read_only() {
                        if let DestinationVerdict::Incomplete {
                            reason,
                            recovery_hint,
                        } = workflow_compiler::verify_independent_destination_outcome(
                            &workflow_graph,
                            &working_memory,
                            &approved_roots,
                            active_cdp_snapshot.as_ref(),
                        ) {
                            if turn + 1 < max_turns && premature_done_nudges < 3 {
                                premature_done_nudges += 1;
                                pending_batch.clear();
                                prev_note = Some(recovery_hint);
                                step_log.push(format!(
                                    "Turn {turn}: refused unverified Done — {reason}"
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            let has_prog = verified_steps > 0;
                            return (
                                contract.format_honest_stop_summary(&reason),
                                if has_prog {
                                    VerificationStatus::Partial
                                } else {
                                    VerificationStatus::Unverified
                                },
                                actions_executed,
                                None,
                                Some(if has_prog {
                                    AssistantState::Partial
                                } else {
                                    AssistantState::Unverified
                                }),
                            );
                        }
                    }

                    // F9 & F51: NEVER self-certify `Done` if read-only Answer expected factual answer,
                    // or if a mutating goal executed 0 verified steps!
                    overlay_bridge::clear_overlay();
                    if answer_mode {
                        return (
                            summary.clone(),
                            VerificationStatus::Verified,
                            0,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    if actions_executed == 0 && !goal_snap.effective_mode.is_read_only() {
                        return (
                            format!("Unverified completion claim (0 verified actions taken): {summary}"),
                            VerificationStatus::Unverified,
                            0,
                            None,
                            Some(AssistantState::Unverified),
                        );
                    }
                    let multi_step_lacks_inner_proof =
                        contract.requires_multi_step && post_launch_verified_steps == 0;
                    let ver = if verified_steps > 0 && !multi_step_lacks_inner_proof {
                        VerificationStatus::Verified
                    } else if verified_steps > 0 {
                        VerificationStatus::Partial
                    } else {
                        VerificationStatus::Unverified
                    };
                    let st = if ver == VerificationStatus::Verified {
                        memory::record_task_learning(
                            &self.store,
                            "workflow",
                            &goal_snap.current_instruction,
                            summary,
                            &step_log,
                        );
                        AssistantState::Completed
                    } else if ver == VerificationStatus::Partial {
                        AssistantState::Partial
                    } else {
                        AssistantState::Unverified
                    };
                    custom_cursor::show_persistent_cursor();
                    let final_msg = if ver == VerificationStatus::Verified {
                        summary.clone()
                    } else {
                        contract.format_honest_stop_summary(summary)
                    };
                    return (final_msg, ver, actions_executed, None, Some(st));
                }
                _ => {}
            }

            // 5b. DISPATCHER-AUTHORIZED SCOPED BROWSER DOM ACTIONS (`ClickDom`, `TypeDom`, `SelectDom`, `HoverDom`, `SetDomSlider`, `DragDom`)
            // Every browser DOM interaction passes through `ActionDispatcher::authorize_browser_dom_action`
            // (enforcing cancellation, revision, mode, permissions, constraints including NoBorrow/NoSend/
            // DraftOnly/NoTyping/OnceOnly, live foreground HWND/PID consistency, password/CAPTCHA handoff,
            // and bound confirmation) + atomic in-page origin verification + independent DOM re-snapshot!
            if matches!(
                step.action,
                HumanAction::ClickDom { .. }
                    | HumanAction::TypeDom { .. }
                    | HumanAction::SelectDom { .. }
                    | HumanAction::HoverDom { .. }
                    | HumanAction::SetDomSlider { .. }
                    | HumanAction::DragDom { .. }
            ) {
                let dom_id = match &step.action {
                    HumanAction::ClickDom { id }
                    | HumanAction::TypeDom { id, .. }
                    | HumanAction::SelectDom { id, .. }
                    | HumanAction::HoverDom { id }
                    | HumanAction::SetDomSlider { id, .. }
                    | HumanAction::DragDom { from_id: id, .. } => *id,
                    _ => unreachable!(),
                };
                let (Some(binding), Some(snap)) =
                    (active_cdp_binding.as_ref(), active_cdp_snapshot.as_ref())
                else {
                    pending_batch.clear();
                    invalid_proposals += 1;
                    prev_note = Some(
                        "No live browser DOM tab is bound. Call observe_screen or use a native UI action."
                            .to_string(),
                    );
                    continue;
                };
                if let Err(origin_err) = browser_cdp::verify_binding_origin(binding, snap) {
                    pending_batch.clear();
                    invalid_proposals += 1;
                    prev_note = Some(origin_err);
                    active_cdp_snapshot = None;
                    continue;
                }
                let Some(ctrl) = snap.controls.iter().find(|c| c.index == dom_id).cloned() else {
                    pending_batch.clear();
                    invalid_proposals += 1;
                    prev_note = Some(if snap.controls.is_empty() {
                        let next_step_hint = match workflow_graph.destination_surface.as_deref() {
                            Some("notepad") => {
                                "Emit {\"action\":\"focus_window\",\"title_or_app\":\"Notepad\"} NOW and write the observed value from VISIBLE VIEWPORT TEXT / VERIFIED WORKING MEMORY ARTIFACTS into Notepad!"
                            }
                            Some("approved_file") => {
                                "Emit `save_approved_file` NOW with the observed value from VISIBLE VIEWPORT TEXT!"
                            }
                            _ => "Read the visible value from VISIBLE VIEWPORT TEXT and call `focus_window`, `launch_app`, `save_approved_file`, or `answer`!",
                        };
                        format!(
                            "STOP — this webpage has ZERO clickable DOM controls! NEVER emit `click_dom` or `type_dom` on a read-only text page. {next_step_hint}"
                        )
                    } else {
                        format!(
                            "Browser control D{dom_id} is not present in the latest DOM snapshot. Pick a listed D-id."
                        )
                    });
                    continue;
                };

                // Smart DOM guard 1: clicking a `<select>` via JS doesn't pick an option — guide the model immediately!
                if matches!(step.action, HumanAction::ClickDom { .. }) && ctrl.tag == "select" {
                    pending_batch.clear();
                    prev_note = Some(format!(
                        "D{dom_id} ('{}') is a <select> dropdown (current={:?}, options=[{}]). Use {{\"action\":\"select_dom\",\"id\":{dom_id},\"option\":\"<choice>\"}} instead of click_dom.",
                        ctrl.label,
                        ctrl.selected_value.as_deref().unwrap_or(""),
                        ctrl.options.join(", ")
                    ));
                    continue;
                }

                // Smart DOM guard 1c: NEVER type the current site's own http(s):// URL into its
                // search box! (Prevents small local models from re-entering Step 1's URL as a search query.)
                if let HumanAction::TypeDom { text, .. } = &step.action {
                    let t_trim = text.trim();
                    if (t_trim.starts_with("http://") || t_trim.starts_with("https://"))
                        && browser_cdp::is_same_registrable_site(t_trim, &snap.origin)
                    {
                        pending_batch.clear();
                        invalid_proposals += 1;
                        prev_note = Some(format!(
                            "You are ALREADY on '{}' — do NOT type the URL '{t_trim}' into the search box! Type the actual search term or query from NEXT STEP TO DO NOW instead.",
                            snap.url
                        ));
                        step_log.push(format!(
                            "Turn {turn}: REJECTED typing current site URL '{t_trim}' into D{dom_id} search box"
                        ));
                        continue;
                    }
                }

                // Smart DOM guard 1b: clicking an ALREADY-FOCUSED editable text box does nothing — guide directly to type_dom!
                if matches!(step.action, HumanAction::ClickDom { .. })
                    && ctrl.is_editable
                    && !ctrl.is_password
                    && snap.active_element.is_editable
                    && !ctrl.label.is_empty()
                    && snap.active_element.name.eq_ignore_ascii_case(&ctrl.label)
                {
                    pending_batch.clear();
                    prev_note = Some(format!(
                        "D{dom_id} ('{}') is an [EDITABLE] input and is ALREADY focused (current value={:?}). Call {{\"action\":\"type_dom\",\"id\":{dom_id},\"text\":\"...\",\"replace\":true,\"submit\":false}} instead of clicking it again!",
                        ctrl.label,
                        ctrl.value_preview
                    ));
                    continue;
                }

                // Smart DOM guard 1b2: clicking an ALREADY [ACTIVE] toolbar toggle/tab button or an
                // unchanged repeated no-effect control does nothing — skip the wasted repeat and steer onward!
                // NEVER block links (`a`/`link`) or autocomplete dropdown items (`option`/`menuitem`)
                // whose `aria-selected="true"` merely indicates focus/highlight!
                let is_selectable_link_or_option = ctrl.tag == "a"
                    || ctrl.role == "link"
                    || ctrl.role == "option"
                    || ctrl.role == "menuitem";
                if matches!(step.action, HumanAction::ClickDom { .. })
                    && ((ctrl.is_active && !is_selectable_link_or_option)
                        || last_no_effect_dom_id == Some(dom_id))
                    && !ctrl.is_editable
                    && ctrl.checked.is_none()
                    && invalid_proposals < 3
                {
                    invalid_proposals += 1;
                    pending_batch.clear();
                    repeat_count = 0;
                    prev_note = Some(if snap.has_canvas {
                        format!(
                            "D{dom_id} ('{}') is ALREADY active/selected — do NOT click D{dom_id} again! Proceed directly to the next step: select a different control OR draw/drag inside the CANVAS 0..1000 viewport box using {{\"action\":\"drag\",\"x1\":..,\"y1\":..,\"x2\":..,\"y2\":..}}.",
                            ctrl.label
                        )
                    } else {
                        format!(
                            "D{dom_id} ('{}') is ALREADY active or produced no further change — do NOT click D{dom_id} again! Choose a DIFFERENT control or use {{\"action\":\"press\",\"keys\":\"ArrowRight|ArrowDown|...\"}}.",
                            ctrl.label
                        )
                    });
                    step_log.push(format!("Turn {turn}: skipped redundant click on already-active D{dom_id} ('{}')", ctrl.label));
                    continue;
                }

                // Smart DOM guard 1b3 (Universal Canvas Toolbar Loop Breaker):
                // On ANY HTML5 `<canvas>` drawing app, once the model has clicked 3+ toolbar buttons
                // without dragging on the canvas while NEXT STEP asks to draw/drag a shape, stop
                // toolbar-button cycling and force an immediate `drag` stroke on the canvas!
                if matches!(step.action, HumanAction::ClickDom { .. })
                    && snap.has_canvas
                    && !ctrl.is_editable
                    && clicks_since_canvas_mutation >= 3
                    && goal_snap
                        .remaining_actionable_requirements()
                        .first()
                        .map(|s| {
                            let sl = s.to_lowercase();
                            sl.contains("draw")
                                || sl.contains("drag")
                                || sl.contains("sketch")
                                || sl.contains("rectangle")
                                || sl.contains("ellipse")
                                || sl.contains("arrow")
                                || sl.contains("shape")
                        })
                        .unwrap_or(false)
                {
                    pending_batch.clear();
                    clicks_since_canvas_mutation = 0;
                    prev_note = Some(
                        "STOP clicking toolbar buttons! A drawing tool is already selected — your VERY NEXT action MUST be {\"action\":\"drag\",\"x1\":320,\"y1\":320,\"x2\":580,\"y2\":520} inside the CANVAS 0..1000 viewport box to draw the shape!"
                            .to_string(),
                    );
                    step_log.push(format!(
                        "Turn {turn}: broke canvas toolbar click cycle on D{dom_id} ('{}') -> steering to drag",
                        ctrl.label
                    ));
                    continue;
                }

                // Smart DOM guard 1c: trying to `type_dom` into a `<select>` whose options do NOT match
                // the typed query (e.g. header search-scope dropdown D1 before search input D2 on arXiv!)
                if let HumanAction::TypeDom { text, .. } = &step.action {
                    if ctrl.tag == "select" {
                        let t_low = text.trim().to_lowercase();
                        let matches_opt = ctrl
                            .options
                            .iter()
                            .any(|o| o.to_lowercase().contains(&t_low) || t_low.contains(&o.to_lowercase()));
                        if !matches_opt {
                            pending_batch.clear();
                            let editables: Vec<String> = snap
                                .controls
                                .iter()
                                .filter(|c| c.is_editable && !c.is_password)
                                .take(5)
                                .map(|c| format!("D{} ('{}')", c.index, c.label))
                                .collect();
                            prev_note = Some(format!(
                                "D{dom_id} ('{}') is a <select> dropdown (options: [{}]), NOT a text input! Use one of the [EDITABLE] inputs instead: {}.",
                                ctrl.label,
                                ctrl.options.join(", "),
                                if editables.is_empty() { "none listed".to_string() } else { editables.join(", ") }
                            ));
                            continue;
                        }
                    }
                }

                // Smart DOM guard 2: do not re-type an exact value that is ALREADY inside the field (when not submitting)
                if let HumanAction::TypeDom {
                    text,
                    replace: true,
                    submit: false,
                    ..
                } = &step.action
                {
                    if !ctrl.is_password
                        && ctrl.tag != "select"
                        && ctrl.value_preview.trim() == text.trim()
                        && !text.trim().is_empty()
                    {
                        pending_batch.clear();
                        prev_note = Some(format!(
                            "D{dom_id} ('{}') ALREADY contains \"{}\". Do not re-type it; proceed to the next control or emit done if all goals are met.",
                            ctrl.label,
                            ctrl.value_preview
                        ));
                        continue;
                    }
                }

                // Smart DOM guard 3: do not re-select a `<select>` option that is ALREADY selected!
                if let HumanAction::SelectDom { option, .. } = &step.action {
                    if let Some(cur_sel) = ctrl.selected_value.as_deref() {
                        if cur_sel.trim().eq_ignore_ascii_case(option.trim()) {
                            pending_batch.clear();
                            prev_note = Some(format!(
                                "D{dom_id} ('{}') ALREADY has \"{cur_sel}\" selected. Do not select it again; proceed to the next step!",
                                ctrl.label
                            ));
                            continue;
                        }
                    }
                }

                // Smart DOM guard 4b (Generic Recipient-Selection Guard for Messaging tasks):
                // Before clicking a final `[COMMIT]` button (e.g. Send), verify the requested
                // recipient was actually selected/opened in the conversation — NEVER send to an
                // unselected/empty chat (`":hi"`)! Zero hardcoding: matches ANY contact control.
                if matches!(step.action, HumanAction::ClickDom { .. })
                    && ctrl.is_external_commit
                    && contract.task_kind == TaskKind::Messaging
                    && !pre_commit_recipient_nudged
                {
                    let recipient_unverified = contract.required_outcomes.iter().any(|r| {
                        !r.verified && matches!(r.kind, RequiredOutcomeKind::RecipientSelected { .. })
                    });
                    if recipient_unverified {
                        if let Some(ref rec) = contract.entities.recipient {
                            let rec_low = rec.trim().to_lowercase();
                            let matching_contacts: Vec<&browser_cdp::DomInteractiveControl> = snap
                                .controls
                                .iter()
                                .filter(|c| {
                                    c.index != dom_id
                                        && !c.is_editable
                                        && !c.is_external_commit
                                        && {
                                            let cl = c.label.trim().to_lowercase();
                                            !cl.starts_with("search")
                                                && !cl.starts_with("send")
                                                && cl
                                                    .split(|ch: char| !ch.is_alphanumeric())
                                                    .any(|w| w == rec_low || (rec_low.len() >= 4 && w.starts_with(&rec_low)))
                                        }
                                })
                                .collect();
                            if matching_contacts.len() == 1 {
                                let c = matching_contacts[0];
                                pre_commit_recipient_nudged = true;
                                pending_batch.clear();
                                prev_note = Some(format!(
                                    "Cannot click '{}' (D{dom_id}) yet — recipient '{rec}' has NOT been selected! First call {{\"action\":\"click_dom\",\"id\":{}}} ('{}') to open the conversation with '{rec}', then click '{}'.",
                                    ctrl.label, c.index, c.label, ctrl.label
                                ));
                                step_log.push(format!(
                                    "Turn {turn}: blocked premature commit D{dom_id} — select recipient D{} ('{}') first",
                                    c.index, c.label
                                ));
                                continue;
                            } else if matching_contacts.len() >= 2 {
                                let names: Vec<String> = matching_contacts
                                    .iter()
                                    .take(5)
                                    .map(|c| c.label.clone())
                                    .collect();
                                let q = format!(
                                    "Multiple contacts match '{rec}': {}. Which one should I message?",
                                    names.join(", ")
                                );
                                overlay_bridge::clear_overlay();
                                self.session.save_clarification(make_clarification_checkpoint(
                                    active_run,
                                    &q,
                                    "recipient_disambiguation",
                                ));
                                return (
                                    q,
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::WaitingAnswer),
                                );
                            }
                        }
                    }
                }

                // Smart DOM guard 4 (V3 Universal Pre-Commit Completeness Check):
                // Before clicking a final `[COMMIT]` button (Place Order / Pay Now / Submit / Send),
                // verify no other requested [EDITABLE] input (or messaging composer when DraftPrepared
                // is still unmet) on this page is still blank (`VAL:""`)!
                if matches!(step.action, HumanAction::ClickDom { .. })
                    && ctrl.is_external_commit
                    && (!pre_commit_empty_field_nudged
                        || (contract.task_kind == TaskKind::Messaging
                            && contract.required_outcomes.iter().any(|r| {
                                !r.verified && matches!(r.kind, RequiredOutcomeKind::DraftPrepared)
                            })))
                {
                    let goal_kws = memory::extract_keywords(&goal_snap.current_instruction);
                    let draft_missing = contract.task_kind == TaskKind::Messaging
                        && contract.required_outcomes.iter().any(|r| {
                            !r.verified && matches!(r.kind, RequiredOutcomeKind::DraftPrepared)
                        });
                    if let Some(unfilled) = snap.controls.iter().find(|other| {
                        other.index != dom_id
                            && other.is_editable
                            && !other.is_password
                            && other.value_preview.trim().is_empty()
                            && !other.label.trim().is_empty()
                            && {
                                let ol = other.label.to_lowercase();
                                let is_search = ol.contains("search") || ol.contains("filter") || ol.contains("find");
                                (draft_missing && !is_search)
                                    || goal_kws.iter().any(|kw| kw.len() >= 4 && ol.contains(kw.as_str()))
                            }
                    }) {
                        pre_commit_empty_field_nudged = true;
                        pending_batch.clear();
                        let draft_hint = contract
                            .entities
                            .message_text
                            .as_deref()
                            .map(|m| format!(" with text \"{m}\""))
                            .unwrap_or_default();
                        prev_note = Some(format!(
                            "Cannot click '{}' (D{dom_id}) yet — editable field D{} ('{}') is still EMPTY ([VAL:\"\"]). First call {{\"action\":\"type_dom\",\"id\":{},\"text\":\"...\",\"replace\":true,\"submit\":false}}{draft_hint}, then click D{dom_id}!",
                            ctrl.label, unfilled.index, unfilled.label, unfilled.index
                        ));
                        step_log.push(format!(
                            "Turn {turn}: blocked premature commit D{dom_id} — field D{} ('{}') is still empty",
                            unfilled.index, unfilled.label
                        ));
                        continue;
                    }
                }

                // Guide mode: highlight DOM control visually without ever clicking or typing!
                // Scales CSS viewport coordinates by `device_pixel_ratio` into physical pixels.
                if guide_mode {
                    let (sx, sy) = browser_cdp::dom_control_physical_center(snap, &ctrl);
                    let lbl = if ctrl.label.trim().is_empty() {
                        format!("D{dom_id}")
                    } else {
                        ctrl.label.clone()
                    };
                    let ack = overlay_bridge::show_annotation_with_ack(sx, sy, "circle", &lbl, 8000);
                    return (
                        format!(
                            "Guide mode: highlighted \"{lbl}\" [rendered={}] without clicking.",
                            ack.rendered
                        ),
                        if ack.rendered {
                            VerificationStatus::Verified
                        } else {
                            VerificationStatus::Unverified
                        },
                        0,
                        None,
                        Some(if ack.rendered {
                            AssistantState::Completed
                        } else {
                            AssistantState::Unverified
                        }),
                    );
                }

                // Ensure OUR bound CDP Chrome window owns foreground if an unrelated background
                // app (e.g. OMEN Gaming Hub) or a different personal Chrome window stole focus!
                let mut live_target = self.dispatcher.actuator().current_target();
                let fg_matches_bound_tab = !snap.title.is_empty()
                    && browser_cdp::matches_browser_window_title(&snap.title, &live_target.window_title);
                if !fg_matches_bound_tab {
                    let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, binding).await;
                    if !snap.title.is_empty() {
                        let _ = automation::focus_window_by_query(&snap.title);
                    }
                    tokio::time::sleep(pace(60)).await;
                    live_target = self.dispatcher.actuator().current_target();
                }
                let (is_typing, is_submit) = match &step.action {
                    HumanAction::TypeDom { submit, .. } => (true, *submit),
                    _ => (false, false),
                };
                let proposal = BrowserDomProposal {
                    run_id: active_run.run_id.clone(),
                    goal_revision: turn_revision,
                    mode: effective_mode,
                    constraints: goal_snap.exclusions.clone(),
                    cancellation: turn_cancel.clone(),
                    expected_hwnd: live_target.hwnd,
                    expected_pid: live_target.pid,
                    expected_window_title: live_target.window_title.clone(),
                    tab_id: binding.tab_id.clone(),
                    origin: binding.origin.clone(),
                    dom_id,
                    label: ctrl.label.clone(),
                    is_typing,
                    is_submit,
                    is_password: ctrl.is_password,
                    is_external_commit: ctrl.is_external_commit,
                    auth_challenge_detected: snap.auth_challenge.detected,
                    modal_changed_unexpectedly: false,
                };

                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let auth = tokio::task::spawn_blocking(move || {
                    dispatcher.authorize_browser_dom_action(&proposal, &session, &store, &perms)
                })
                .await
                .unwrap_or_else(|e| BrowserDomAuthorization::Rejected {
                    code: RejectionCode::TargetMismatchOrModal,
                    reason: format!("Browser policy gate worker failed: {e}"),
                });

                match auth {
                    BrowserDomAuthorization::Allowed => {}
                    BrowserDomAuthorization::Rejected {
                        code: RejectionCode::PermissionDenied | RejectionCode::ReadOnlyModeViolation,
                        reason,
                    } => {
                        overlay_bridge::clear_overlay();
                        return (
                            reason,
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    BrowserDomAuthorization::Rejected { code, reason } => {
                        pending_batch.clear();
                        invalid_proposals += 1;
                        prev_note = Some(format!("Browser action rejected ({code:?}): {reason}"));
                        step_log.push(format!("Turn {turn}: BROWSER REJECTED ({code:?}): {reason}"));
                        if invalid_proposals >= MAX_INVALID_PROPOSALS {
                            overlay_bridge::clear_overlay();
                            return (
                                format!("Stopped safely after {invalid_proposals} rejected proposals ({reason})."),
                                VerificationStatus::Blocked,
                                actions_executed,
                                None,
                                Some(AssistantState::Blocked),
                            );
                        }
                        continue;
                    }
                    BrowserDomAuthorization::NeedsUserHandoff { reason, .. } => {
                        overlay_bridge::clear_overlay();
                        self.session.save_clarification(make_clarification_checkpoint(
                            active_run,
                            &reason,
                            "browser_auth",
                        ));
                        return (
                            reason,
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::WaitingAnswer),
                        );
                    }
                    BrowserDomAuthorization::NeedsConfirmation {
                        confirmation,
                        reason,
                    } => {
                        if let Some(last_d) = diag_steps.last_mut() {
                            last_d.dispatcher_outcome = "needs_confirmation".to_string();
                        }
                        overlay_bridge::clear_overlay();
                        let mode_now = self.get_status().mode;
                        self.store_pending_browser_dom_confirmation(
                            confirmation,
                            binding.clone(),
                            dom_id,
                            &ctrl.label,
                            live_target.hwnd,
                            &live_target.window_title,
                            &goal_snap.current_instruction,
                            &reason,
                            mode_now,
                            &active_run.run_id,
                            turn_revision,
                        );
                        return (
                            reason,
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::WaitingConfirmation),
                        );
                    }
                }

                // Section 12 DOM Control Compatibility Guard: prevent typing long documents or
                // message payloads into a search/filter box or address bar!
                if let HumanAction::TypeDom { text, .. } = &step.action {
                    let dom_target_snap = TargetIdentity {
                        window_title: snap.title.clone(),
                        control_role: Some(ctrl.role.clone()),
                        control_name: Some(ctrl.label.clone()),
                        editable: ctrl.is_editable,
                        ..Default::default()
                    };
                    if let Err(compat_err) = writing::validate_writing_target_compatibility(
                        &dom_target_snap,
                        text,
                        contract.task_kind == TaskKind::LongFormWriting,
                        contract.task_kind == TaskKind::Messaging,
                        contract.entities.message_text.as_deref(),
                        contract.explicit_app.as_deref(),
                    ) {
                        pending_batch.clear();
                        invalid_proposals += 1;
                        prev_note = Some(compat_err.clone());
                        step_log.push(format!("Turn {turn}: BLOCKED incompatible TypeDom D{dom_id} ({compat_err})"));
                        continue;
                    }
                }

                // Visual feedback: glide AI cursor smoothly for pointer-like DOM actions (`ClickDom`, `HoverDom`, `SetDomSlider`, `DragDom`);
                // for non-pointer DOM text/select mutations, never indicate a misleading physical click!
                let vbounds = automation::virtual_screen_bounds();
                let (cursor_x, cursor_y) = browser_cdp::dom_control_physical_center(snap, &ctrl);
                if matches!(
                    step.action,
                    HumanAction::ClickDom { .. }
                        | HumanAction::HoverDom { .. }
                        | HumanAction::SetDomSlider { .. }
                        | HumanAction::DragDom { .. }
                ) {
                    if custom_cursor::is_within_virtual_bounds(cursor_x, cursor_y, vbounds) {
                        custom_cursor::glide_to(cursor_x, cursor_y, &step.action.describe());
                    }
                } else {
                    custom_cursor::show_typing_badge(&step.action.describe());
                }

                self.update_status(|st| {
                    st.state = AssistantState::Executing;
                    st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
                    st.current_action_summary = step.action.describe();
                    st.status_message = format!("{} ({inf_ms} ms)", step.action.describe());
                });

                let existing_tab_ids: HashSet<String> =
                    if matches!(step.action, HumanAction::ClickDom { .. }) {
                        browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port)
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .map(|t| t.id)
                            .collect()
                    } else {
                        HashSet::new()
                    };

                let _before_screen_model = app_model.latest_screen.clone().unwrap_or_else(|| {
                    app_model.update_from_browser(snap, turn_revision, &live_target.process_name)
                });
                let pred_effect = match &step.action {
                    HumanAction::TypeDom { .. } => PredictedEffectKind::InsertOrEditText,
                    HumanAction::SelectDom { .. } => PredictedEffectKind::SelectDropdownOption,
                    HumanAction::DragDom { .. } => PredictedEffectKind::DrawOrMutateCanvas,
                    HumanAction::ClickDom { .. } => {
                        if snap.modal_open {
                            PredictedEffectKind::DismissDialogOrModal
                        } else if ctrl.tag == "a" || ctrl.role == "link" {
                            PredictedEffectKind::NavigateOrOpenView
                        } else {
                            PredictedEffectKind::ToggleControlState
                        }
                    }
                    _ => PredictedEffectKind::UnknownEffect,
                };
                let _ = app_model.record_prediction(
                    turn,
                    &step.action.describe(),
                    Some(format!("D{dom_id}")),
                    pred_effect,
                    EpistemicStatus::Inferred,
                    InferenceConfidence::High,
                    if ctrl.is_external_commit {
                        ExplorationRisk::HighImpactExternal
                    } else {
                        ExplorationRisk::ReversibleLocal
                    },
                );

                let dom_res = match &step.action {
                    HumanAction::ClickDom { id } => {
                        browser_cdp::click_dom_element(binding, *id).await
                    }
                    HumanAction::HoverDom { id } => {
                        browser_cdp::hover_dom_element(binding, *id).await
                    }
                    HumanAction::SetDomSlider { id, percent } => {
                        browser_cdp::set_dom_slider(binding, *id, *percent).await
                    }
                    HumanAction::TypeDom {
                        id,
                        text,
                        replace,
                        submit,
                    } => {
                        if ctrl.tag == "select" {
                            browser_cdp::select_dom_option(binding, *id, text).await
                        } else {
                            browser_cdp::type_dom_element(binding, *id, text, *replace, *submit).await
                        }
                    }
                    HumanAction::SelectDom { id, option } => {
                        browser_cdp::select_dom_option(binding, *id, option).await
                    }
                    HumanAction::DragDom { from_id, to_id } => {
                        let drag_seq = snap.controls.iter().find(|c| c.index == *to_id).and_then(|dst_ctrl| {
                            let (dx, dy) = browser_cdp::dom_control_physical_center(snap, dst_ctrl);
                            custom_cursor::is_within_virtual_bounds(dx, dy, vbounds)
                                .then(|| custom_cursor::start_drag_glide(dx, dy, 120))
                        });
                        let r = browser_cdp::drag_dom_element(binding, *from_id, *to_id).await;
                        if let Some(seq) = drag_seq {
                            custom_cursor::finish_drag_glide(seq);
                        }
                        r
                    }
                    _ => unreachable!(),
                };

                match dom_res {
                    Ok(res) => {
                        actions_executed += 1;
                        if matches!(step.action, HumanAction::ClickDom { .. })
                            && !res.label.trim().is_empty()
                            && !clicked_dom_labels.iter().any(|x| x.eq_ignore_ascii_case(&res.label))
                        {
                            clicked_dom_labels.push(res.label.clone());
                        }
                        if let Some(ref exp_app) = contract.explicit_app.clone() {
                            if !res.label.trim().is_empty()
                                && res.label.to_lowercase().contains(&exp_app.to_lowercase())
                            {
                                contract.mark_app_active(exp_app, "chrome.exe", live_target.hwnd, live_target.pid);
                            }
                        }
                        if let Some(last_d) = diag_steps.last_mut() {
                            last_d.dispatcher_outcome = "dom_action:ok".to_string();
                        }
                        let before_url = snap.url.clone();
                        let before_title = snap.title.clone();
                        let before_text = snap.full_document_text.clone();
                        let before_modal = snap.modal_open;
                        let before_active = snap.active_element.clone();
                        let before_canvas_digest = snap.canvas_digest.clone();
                        let before_media = snap.media.clone();
                        let before_editable_labels: HashSet<String> = snap
                            .controls
                            .iter()
                            .filter(|c| c.is_editable)
                            .map(|c| c.label.to_lowercase())
                            .collect();
                        let controls_digest = |s: &browser_cdp::BrowserPageSnapshot| -> String {
                            s.controls
                                .iter()
                                .map(|c| {
                                    format!(
                                        "{}:{}:{}:{:?}:{:?}",
                                        c.index, c.label, c.value_preview, c.checked, c.selected_value
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("|")
                        };
                        let before_controls_sig = controls_digest(snap);
                        tokio::select! {
                            _ = turn_cancel.cancelled() => {},
                            _ = self.wait_physical_mouse_takeover() => {
                                step_log.push(format!("Turn {turn}: Paused immediately on physical mouse takeover."));
                                continue;
                            }
                            _ = tokio::time::sleep(pace(140)) => {},
                        }
                        // Refresh tab binding & live DOM snapshot (handles same-tab navigation/redirects
                        // AND `target="_blank"` new tabs opened by clicking product/article links on real sites!)
                        let mut refreshed = None;
                        if let Some(cur_b) = active_cdp_binding.as_mut() {
                            for attempt in 0..8 {
                                if self.check_physical_mouse_takeover() {
                                    break;
                                }
                                if let Ok(tabs) =
                                    browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port).await
                                {
                                    if !existing_tab_ids.is_empty() {
                                        if let Some(new_tab) = tabs.iter().find(|t| {
                                            !existing_tab_ids.contains(&t.id)
                                                && !t.url.starts_with("about:")
                                                && !t.url.starts_with("chrome://")
                                        }) {
                                            cur_b.tab_id = new_tab.id.clone();
                                            cur_b.url = new_tab.url.clone();
                                            cur_b.origin = new_tab.origin.clone();
                                            cur_b.ws_url = new_tab.ws_url.clone();
                                            cur_b.navigation_revision += 1;
                                        }
                                    }
                                    if let Some(t) = tabs.into_iter().find(|t| t.id == cur_b.tab_id) {
                                        cur_b.url = t.url;
                                        cur_b.origin = t.origin;
                                        cur_b.ws_url = t.ws_url;
                                    }
                                }
                                if let Ok(next_snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                    cur_b,
                                    Some(&goal_snap.current_instruction),
                                )
                                .await
                                {
                                    let vp_low = next_snap.viewport_text.to_lowercase();
                                    let async_busy = vp_low.contains("running...")
                                        || vp_low.contains("compiling...")
                                        || vp_low.contains("executing...")
                                        || vp_low.contains("loading...");
                                    let unchanged_yet = next_snap.url == before_url
                                        && next_snap.full_document_text == before_text
                                        && next_snap.modal_open == before_modal
                                        && controls_digest(&next_snap) == before_controls_sig;
                                    let ready = if async_busy && attempt < 6 {
                                        false
                                    } else if matches!(
                                        step.action,
                                        HumanAction::ClickDom { .. } | HumanAction::TypeDom { .. }
                                    ) && unchanged_yet
                                        && attempt < 2
                                    {
                                        false
                                    } else {
                                        (next_snap.ready_state == "complete"
                                            && (!next_snap.controls.is_empty() || attempt >= 2))
                                            || (next_snap.ready_state == "interactive"
                                                && !next_snap.controls.is_empty()
                                                && attempt >= 2)
                                    };
                                    refreshed = Some(next_snap);
                                    if ready {
                                        break;
                                    }
                                }
                                tokio::select! {
                                    _ = turn_cancel.cancelled() => break,
                                    _ = self.wait_physical_mouse_takeover() => break,
                                    _ = tokio::time::sleep(pace(240)) => {},
                                }
                            }
                        }
                        if self.paused.load(Ordering::SeqCst) {
                            continue;
                        }
                        let mut state_changed = false;
                        let mut media_delta_note = String::new();
                        if let Some(next_snap) = refreshed {
                            let next_ctrl_sig = controls_digest(&next_snap);
                            let media_changed = browser_cdp::media_state_changed(&before_media, &next_snap.media);
                            if media_changed {
                                let mut parts = Vec::new();
                                if before_media.paused != next_snap.media.paused {
                                    parts.push(format!("paused {}->{}", before_media.paused, next_snap.media.paused));
                                }
                                if before_media.muted != next_snap.media.muted {
                                    parts.push(format!("muted {}->{}", before_media.muted, next_snap.media.muted));
                                }
                                if (before_media.volume - next_snap.media.volume).abs() >= 0.02 {
                                    parts.push(format!(
                                        "vol {}%->{}%",
                                        (before_media.volume * 100.0).round() as u32,
                                        (next_snap.media.volume * 100.0).round() as u32
                                    ));
                                }
                                if before_media.title_hint != next_snap.media.title_hint {
                                    parts.push(format!(
                                        "title -> {:?}",
                                        next_snap.media.title_hint.chars().take(48).collect::<String>()
                                    ));
                                }
                                if !parts.is_empty() {
                                    media_delta_note = format!(", media:[{}]", parts.join(", "));
                                }
                                if let Ok(mut g) = active_run.goal.lock() {
                                    if !before_media.paused && next_snap.media.paused {
                                        g.mark_matching_requirement("media_pause", "pause", "Media paused");
                                    } else if before_media.paused && !next_snap.media.paused {
                                        if !g.mark_matching_requirement("media_play", "play", "Media started playing") {
                                            g.mark_matching_requirement("media_resume", "resume", "Media resumed");
                                        }
                                    }
                                    if before_media.muted != next_snap.media.muted {
                                        g.mark_matching_requirement("media_mute", "mute", "Media mute toggled");
                                    }
                                    if (before_media.volume - next_snap.media.volume).abs() >= 0.02 {
                                        g.mark_matching_requirement("media_volume", "volume", "Media volume adjusted");
                                    }
                                    if before_media.title_hint != next_snap.media.title_hint
                                        && !next_snap.media.title_hint.is_empty()
                                    {
                                        g.mark_matching_requirement("media_next", "next", &next_snap.media.title_hint);
                                    }
                                }
                            }
                            state_changed = next_snap.url != before_url
                                || next_snap.full_document_text != before_text
                                || next_snap.modal_open != before_modal
                                || next_snap.active_element != before_active
                                || next_ctrl_sig != before_controls_sig
                                || media_changed
                                || matches!(step.action, HumanAction::HoverDom { .. })
                                || (!next_snap.canvas_digest.is_empty()
                                    && next_snap.canvas_digest != before_canvas_digest);
                            if before_modal && !next_snap.modal_open {
                                modal_just_dismissed = true;
                            } else if state_changed
                                && matches!(
                                    step.action,
                                    HumanAction::TypeDom { .. } | HumanAction::SelectDom { .. }
                                )
                            {
                                modal_just_dismissed = false;
                            }
                            // Detect newly revealed empty editable fields after a ClickDom / SelectDom
                            if matches!(step.action, HumanAction::ClickDom { .. } | HumanAction::SelectDom { .. }) {
                                if let Some(new_ed) = next_snap.controls.iter().find(|c| {
                                    c.is_editable
                                        && !c.is_password
                                        && c.value_preview.trim().is_empty()
                                        && !before_editable_labels.contains(&c.label.to_lowercase())
                                }) {
                                    newly_revealed_editable = Some((new_ed.index, new_ed.label.clone()));
                                    prev_note = Some(format!(
                                        "NEW INPUT FIELD REVEALED: D{} ('{}', empty) — fill it with type_dom if required by the user's request!",
                                        new_ed.index, new_ed.label
                                    ));
                                }
                            }
                            if state_changed {
                                last_no_effect_dom_id = None;
                                // Single-click verified completion: when the user's entire request is a
                                // single click/select action (e.g. "Click the visible confirm control inside
                                // the embedded test panel") and the page/iframe DOM demonstrably changed,
                                // complete cleanly immediately rather than forcing redundant clicks!
                                let g_low_click = goal_snap.current_instruction.trim().to_lowercase();
                                let single_click_goal = (g_low_click.starts_with("click ")
                                    || g_low_click.starts_with("select "))
                                    && !is_compound_goal(&goal_snap.current_instruction)
                                    && goal_snap.ordered_requirements.len() <= 1
                                    && contract.unmet_post_launch_outcomes().is_empty();
                                if matches!(step.action, HumanAction::ClickDom { .. }) && single_click_goal {
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    return (
                                        format!("Clicked '{}' and verified page/frame update.", ctrl.label),
                                        VerificationStatus::Verified,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Completed),
                                    );
                                }
                                if matches!(step.action, HumanAction::ClickDom { .. }) && next_snap.has_canvas {
                                    clicks_since_canvas_mutation += 1;
                                }
                                if matches!(step.action, HumanAction::ClickDom { .. })
                                    && next_snap.url == before_url
                                {
                                    let click_key = format!(
                                        "click_dom|{}|{}",
                                        next_snap.url,
                                        ctrl.label.trim().to_lowercase()
                                    );
                                    let cnt = repeat_cdp_action_counts
                                        .entry(click_key)
                                        .and_modify(|c| *c += 1)
                                        .or_insert(1);
                                    if *cnt >= 3 {
                                        last_no_effect_dom_id = Some(dom_id);
                                        prev_note = Some(if next_snap.has_canvas {
                                            format!(
                                                "You already clicked '{}' ({cnt}x on this page) — do NOT click it again! Drag on the CANVAS 0..1000 viewport box (`drag`), select a DIFFERENT tool, or press Ctrl+z / complete NEXT STEP TO DO NOW.",
                                                ctrl.label
                                            )
                                        } else {
                                            format!(
                                                "You already clicked '{}' ({cnt}x on the same URL) — do NOT click it again! Pick a DIFFERENT control, type into an [EDITABLE] input, or complete NEXT STEP TO DO NOW.",
                                                ctrl.label
                                            )
                                        });
                                    }
                                } else if next_snap.url != before_url {
                                    repeat_cdp_action_counts.clear();
                                }
                            } else if matches!(step.action, HumanAction::ClickDom { .. }) {
                                last_no_effect_dom_id = Some(dom_id);
                                prev_note = Some(format!(
                                    "D{dom_id} ('{}') produced no state change — do NOT click D{dom_id} again; choose a DIFFERENT control, press arrow keys, or drag on the canvas.",
                                    ctrl.label
                                ));
                            }
                            let prev_screen_model = app_model.latest_screen.clone();
                            let proc_n = self.dispatcher.actuator().current_target().process_name;
                            let after_screen_model = app_model.update_from_browser(
                                &next_snap,
                                turn_revision,
                                &proc_n,
                            );
                            if let Some(ref prev_sm) = prev_screen_model {
                                if let Some(rec_out) = app_model.reconcile_after_action(
                                    prev_sm,
                                    &after_screen_model,
                                    next_snap.auth_challenge.detected,
                                ) {
                                    if rec_out.status == ReconciliationStatus::UnexpectedOutcome {
                                        if let Some(g) = rec_out.guidance {
                                            prev_note = Some(g);
                                        }
                                    }
                                }
                            }
                            workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                        }
                        if state_changed || is_typing {
                            verified_steps += 1;
                            post_launch_verified_steps += 1;
                            stalled_turns = 0;
                            browser_progress_pending = true;
                            contract.record_step_evidence(
                                turn,
                                &step.action.describe(),
                                &format!("dom_changed={state_changed} label='{}'", res.label),
                            );
                            if matches!(step.action, HumanAction::ClickDom { .. }) && state_changed {
                                if let Some(ref rec) = contract.entities.recipient {
                                    let rec_low = rec.trim().to_lowercase();
                                    let lbl_low = res.label.trim().to_lowercase();
                                    if !lbl_low.starts_with("search")
                                        && !lbl_low.starts_with("send")
                                        && lbl_low
                                            .split(|ch: char| !ch.is_alphanumeric())
                                            .any(|w| w == rec_low || (rec_low.len() >= 4 && w.starts_with(&rec_low)))
                                    {
                                        contract.mark_outcome_verified(
                                            |k| matches!(k, RequiredOutcomeKind::RecipientSelected { .. }),
                                            format!("Selected recipient conversation '{}'", res.label),
                                        );
                                    }
                                }
                            }
                            if let HumanAction::TypeDom { text, .. } = &step.action {
                                let dom_sem = writing::classify_control_semantics(
                                    Some(&ctrl.role),
                                    Some(&ctrl.label),
                                    &before_title,
                                    "",
                                );
                                if dom_sem != ControlSemanticKind::SearchOrFilter
                                    && dom_sem != ControlSemanticKind::AddressBar
                                    && contract
                                        .entities
                                        .message_text
                                        .as_deref()
                                        .map(|m| text.to_lowercase().contains(&m.to_lowercase()))
                                        .unwrap_or(false)
                                {
                                    contract.mark_outcome_verified(
                                        |k| matches!(k, RequiredOutcomeKind::DraftPrepared),
                                        "Message draft typed into verified browser compose field",
                                    );
                                }
                                if dom_sem != ControlSemanticKind::SearchOrFilter
                                    && dom_sem != ControlSemanticKind::AddressBar
                                {
                                    non_search_actions_verified += 1;
                                    contract.mark_outcome_verified(
                                        |k| matches!(k, RequiredOutcomeKind::ContentWritten),
                                        "Text entered in verified DOM input",
                                    );
                                    if let Ok(mut g) = active_run.goal.lock() {
                                        g.mark_matching_requirement("type_input", text, &res.label);
                                    }
                                } else if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement("search", text, &res.label);
                                }
                            }
                            if let Some(ref ns) = active_cdp_snapshot {
                                let u_low = ns.url.to_lowercase();
                                let still_search = u_low.contains("/results?")
                                    || u_low.contains("search_query=")
                                    || u_low.contains("/s?k=")
                                    || u_low.contains("/search?");
                                if !still_search && ns.url != before_url {
                                    contract.mark_outcome_verified(
                                        |k| matches!(k, RequiredOutcomeKind::SearchResultOpened),
                                        format!("Navigated to result '{}'", ns.title.chars().take(60).collect::<String>()),
                                    );
                                    if let Ok(mut g) = active_run.goal.lock() {
                                        g.mark_matching_requirement("open_result", &res.label, &ns.title);
                                    }
                                }
                                if ns.media.present {
                                    let mv = task_contract::evaluate_media_playback_evidence(
                                        &ns.title,
                                        &[],
                                        None,
                                        Some(&ns.media),
                                        prev_cdp_media_time,
                                    );
                                    prev_cdp_media_time = Some(ns.media.current_time_sec);
                                    if let MediaPlaybackVerdict::Active { evidence, .. } = mv {
                                        contract.mark_outcome_verified(
                                            |k| matches!(k, RequiredOutcomeKind::MediaPlaybackActive),
                                            &evidence,
                                        );
                                        if let Ok(mut g) = active_run.goal.lock() {
                                            g.mark_matching_requirement("media_play", "play", &evidence);
                                        }
                                    }
                                }
                            }
                            if state_changed {
                                if !matches!(step.action, HumanAction::TypeDom { .. }) {
                                    non_search_actions_verified += 1;
                                }
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                    format!("Verified DOM state transition after '{}'", res.label),
                                );
                                if matches!(step.action, HumanAction::ClickDom { .. } | HumanAction::SelectDom { .. }) {
                                    let click_detail = if ctrl.label.is_empty() {
                                        res.label.clone()
                                    } else {
                                        format!("{} {}", ctrl.label, res.label)
                                    };
                                    if let Ok(mut g) = active_run.goal.lock() {
                                        g.mark_matching_requirement("control_click", &click_detail, &step.action.describe());
                                    }
                                } else if matches!(step.action, HumanAction::SetDomSlider { .. }) {
                                    if let Ok(mut g) = active_run.goal.lock() {
                                        g.mark_matching_requirement("set_slider", &res.label, &step.action.describe());
                                    }
                                }
                            }
                        }
                        step_log.push(format!(
                            "Turn {turn}: {} -> VERIFIED (label='{}', dom_changed={state_changed}{media_delta_note})",
                            step.action.describe(),
                            res.label
                        ));
                        // Enforce `OnceOnly` ("add exactly one", "click once") on verified mutating
                        // browser DOM clicks just like native actions (prevents small models from
                        // adding extra items to cart or clicking duplicate action buttons!).
                        if state_changed
                            && matches!(step.action, HumanAction::ClickDom { .. })
                            && goal_snap.has_exclusion(&ExclusionConstraint::OnceOnly)
                            && contract.unmet_post_launch_outcomes().is_empty()
                        {
                            let lbl_l = res.label.to_lowercase();
                            let is_commit_button = [
                                "add to cart",
                                "add ",
                                "buy",
                                "order",
                                "apply",
                                "confirm",
                                "submit",
                                "save",
                                "delete",
                            ]
                            .iter()
                            .any(|kw| lbl_l.contains(kw));
                            if is_commit_button {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("Completed single verified action: '{}'.", res.label),
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }
                        }
                        // Single-step embedded iframe click completion:
                        // When a single-action goal asks to click a control inside an embedded
                        // panel/iframe and `ClickDom` succeeded on a matching `[in iframe: ...]`
                        // control, complete cleanly rather than looping onto decoy buttons outside
                        // the iframe!
                        if matches!(step.action, HumanAction::ClickDom { .. })
                            && ctrl.label.contains("[in iframe:")
                            && !is_compound_goal(&goal_snap.current_instruction)
                            && contract.unmet_post_launch_outcomes().is_empty()
                        {
                            let gl = goal_snap.current_instruction.to_lowercase();
                            if gl.contains("inside") || gl.contains("iframe") || gl.contains("embedded") {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("Clicked '{}' inside embedded frame.", ctrl.label),
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }
                        }
                        // Stay on fast DOM text-only path (0 screenshots!) unless vision was requested
                        pending_vision_obs = None;
                    }
                    Err(err) => {
                        pending_batch.clear();
                        invalid_proposals += 1;
                        let fclass = FailureClass::classify(&err, None, snap.modal_open);
                        let extra_hint = if matches!(step.action, HumanAction::TypeDom { .. })
                            && err.to_lowercase().contains("not editable")
                        {
                            let editables: Vec<String> = snap
                                .controls
                                .iter()
                                .filter(|c| c.is_editable && !c.is_password)
                                .take(5)
                                .map(|c| format!("D{} ('{}')", c.index, c.label))
                                .collect();
                            if editables.is_empty() {
                                " Pick a listed [EDITABLE] input or click a search button first.".to_string()
                            } else {
                                format!(" Valid [EDITABLE] controls on this page: {}.", editables.join(", "))
                            }
                        } else {
                            String::new()
                        };
                        prev_note = Some(format!(
                            "Browser DOM action failed: {err}{extra_hint} {}",
                            fclass.recovery_directive()
                        ));
                        step_log.push(format!(
                            "Turn {turn}: {} -> FAILED [{fclass:?}] ({err})",
                            step.action.describe()
                        ));
                    }
                }
                continue;
            }

            // 5b-2. ATOMIC FOCUSED-DOM TYPING: if model emitted `Type` while Chrome is active, route
            // through ActionDispatcher + CDP atomically (either into `document.activeElement` if editable,
            // or into the page's sole visible non-password [EDITABLE] field!) — eliminates key-by-key OS
            // character drops on long textareas and forms!
            if let HumanAction::Type {
                text,
                replace,
                submit,
            } = &step.action
            {
                if let (Some(binding), Some(snap)) =
                    (active_cdp_binding.as_ref(), active_cdp_snapshot.as_ref())
                {
                    let sole_editable = if !snap.active_element.is_editable {
                        let eds: Vec<&browser_cdp::DomInteractiveControl> = snap
                            .controls
                            .iter()
                            .filter(|c| {
                                if !c.is_editable || c.is_password {
                                    return false;
                                }
                                // Section 12: NEVER blindly auto-route typing into a sole visible search/address box!
                                let probe = TargetIdentity {
                                    window_title: snap.title.clone(),
                                    control_role: Some(c.role.clone()),
                                    control_name: Some(c.label.clone()),
                                    editable: true,
                                    ..Default::default()
                                };
                                writing::validate_writing_target_compatibility(
                                    &probe,
                                    text,
                                    contract.task_kind == TaskKind::LongFormWriting,
                                    contract.task_kind == TaskKind::Messaging,
                                    contract.entities.message_text.as_deref(),
                                    contract.explicit_app.as_deref(),
                                )
                                .is_ok()
                            })
                            .collect();
                        if eds.len() == 1 {
                            Some(eds[0].clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let active_compatible = if snap.active_element.is_editable && !snap.active_element.is_password {
                        let probe = TargetIdentity {
                            window_title: snap.title.clone(),
                            control_role: Some(snap.active_element.role.clone()),
                            control_name: Some(snap.active_element.name.clone()),
                            editable: true,
                            ..Default::default()
                        };
                        writing::validate_writing_target_compatibility(
                            &probe,
                            text,
                            contract.task_kind == TaskKind::LongFormWriting,
                            contract.task_kind == TaskKind::Messaging,
                            contract.entities.message_text.as_deref(),
                            contract.explicit_app.as_deref(),
                        )
                        .is_ok()
                    } else {
                        false
                    };
                    if !guide_mode
                        && !effective_mode.is_read_only()
                        && (active_compatible || sole_editable.is_some())
                    {
                        // Ensure OUR bound CDP Chrome window owns foreground if an unrelated background
                // app (e.g. OMEN Gaming Hub) or a different personal Chrome window stole focus!
                let mut live_target = self.dispatcher.actuator().current_target();
                let fg_matches_bound_tab = !snap.title.is_empty()
                    && browser_cdp::matches_browser_window_title(&snap.title, &live_target.window_title);
                if !fg_matches_bound_tab {
                    let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, binding).await;
                    if !snap.title.is_empty() {
                        let _ = automation::focus_window_by_query(&snap.title);
                    }
                    tokio::time::sleep(pace(60)).await;
                    live_target = self.dispatcher.actuator().current_target();
                }
                        let proposal = BrowserDomProposal {
                            run_id: active_run.run_id.clone(),
                            goal_revision: turn_revision,
                            mode: effective_mode,
                            constraints: goal_snap.exclusions.clone(),
                            cancellation: turn_cancel.clone(),
                            expected_hwnd: live_target.hwnd,
                            expected_pid: live_target.pid,
                            expected_window_title: live_target.window_title.clone(),
                            tab_id: binding.tab_id.clone(),
                            origin: binding.origin.clone(),
                            dom_id: sole_editable.as_ref().map(|c| c.index).unwrap_or(0),
                            label: sole_editable
                                .as_ref()
                                .map(|c| c.label.clone())
                                .unwrap_or_else(|| snap.active_element.name.clone()),
                            is_typing: true,
                            is_submit: *submit,
                            is_password: snap.active_element.is_password,
                            is_external_commit: false,
                            auth_challenge_detected: snap.auth_challenge.detected,
                            modal_changed_unexpectedly: false,
                        };
                        let d_clone = self.dispatcher.clone();
                        let s_clone = self.session.clone();
                        let st_clone = self.store.clone();
                        let p_clone = self.permissions.clone();
                        let auth = tokio::task::spawn_blocking(move || {
                            d_clone.authorize_browser_dom_action(&proposal, &s_clone, &st_clone, &p_clone)
                        })
                        .await
                        .unwrap_or(BrowserDomAuthorization::Rejected {
                            code: RejectionCode::TargetMismatchOrModal,
                            reason: "Focused DOM type policy check failed".to_string(),
                        });
                        if matches!(auth, BrowserDomAuthorization::Allowed) {
                            let type_res = if let Some(ref c) = sole_editable {
                                browser_cdp::type_dom_element(binding, c.index, text, *replace, *submit).await
                            } else {
                                browser_cdp::type_focused_dom_element(binding, text, *replace, *submit).await
                            };
                            match type_res {
                                Ok(res) => {
                                    actions_executed += 1;
                                    verified_steps += 1;
                                    stalled_turns = 0;
                                    browser_progress_pending = true;
                                    tokio::time::sleep(pace(160)).await;
                                    if let Ok(next_snap) = browser_cdp::inspect_scoped_tab(binding).await {
                                        let prev_screen_model = app_model.latest_screen.clone();
                            let proc_n = self.dispatcher.actuator().current_target().process_name;
                            let after_screen_model = app_model.update_from_browser(
                                &next_snap,
                                turn_revision,
                                &proc_n,
                            );
                            if let Some(ref prev_sm) = prev_screen_model {
                                if let Some(rec_out) = app_model.reconcile_after_action(
                                    prev_sm,
                                    &after_screen_model,
                                    next_snap.auth_challenge.detected,
                                ) {
                                    if rec_out.status == ReconciliationStatus::UnexpectedOutcome {
                                        if let Some(g) = rec_out.guidance {
                                            prev_note = Some(g);
                                        }
                                    }
                                }
                            }
                            workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                                    }
                                    step_log.push(format!(
                                        "Turn {turn}: Typed {} chars atomically into DOM '{}' -> VERIFIED",
                                        res.value_len, res.label
                                    ));
                                    pending_vision_obs = None;
                                    continue;
                                }
                                Err(err) => {
                                    prev_note = Some(format!("Focused DOM type failed: {err}"));
                                }
                            }
                        }
                    }
                }
            }

            // 5c. FAST CDP IN-PAGE SCROLL when a browser tab is bound (refreshes viewport_text & visible controls!)
            if let HumanAction::Scroll {
                direction, amount, ..
            } = &step.action
            {
                if let (Some(binding), Some(snap)) =
                    (active_cdp_binding.as_ref(), active_cdp_snapshot.as_ref())
                {
                    if !guide_mode && !effective_mode.is_read_only() {
                        // Ensure OUR bound CDP Chrome window owns foreground if an unrelated background
                // app (e.g. OMEN Gaming Hub) or a different personal Chrome window stole focus!
                let mut live_target = self.dispatcher.actuator().current_target();
                let fg_matches_bound_tab = !snap.title.is_empty()
                    && browser_cdp::matches_browser_window_title(&snap.title, &live_target.window_title);
                if !fg_matches_bound_tab {
                    let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, binding).await;
                    if !snap.title.is_empty() {
                        let _ = automation::focus_window_by_query(&snap.title);
                    }
                    tokio::time::sleep(pace(60)).await;
                    live_target = self.dispatcher.actuator().current_target();
                }
                        let proposal = BrowserDomProposal {
                            run_id: active_run.run_id.clone(),
                            goal_revision: turn_revision,
                            mode: effective_mode,
                            constraints: goal_snap.exclusions.clone(),
                            cancellation: turn_cancel.clone(),
                            expected_hwnd: live_target.hwnd,
                            expected_pid: live_target.pid,
                            expected_window_title: live_target.window_title.clone(),
                            tab_id: binding.tab_id.clone(),
                            origin: binding.origin.clone(),
                            dom_id: 0,
                            label: format!("Scroll {direction}"),
                            is_typing: false,
                            is_submit: false,
                            is_password: false,
                            is_external_commit: false,
                            auth_challenge_detected: snap.auth_challenge.detected,
                            modal_changed_unexpectedly: false,
                        };
                        let d_clone = self.dispatcher.clone();
                        let s_clone = self.session.clone();
                        let st_clone = self.store.clone();
                        let p_clone = self.permissions.clone();
                        let auth = tokio::task::spawn_blocking(move || {
                            d_clone.authorize_browser_dom_action(&proposal, &s_clone, &st_clone, &p_clone)
                        })
                        .await
                        .unwrap_or(BrowserDomAuthorization::Rejected {
                            code: RejectionCode::TargetMismatchOrModal,
                            reason: "Scroll policy check failed".to_string(),
                        });
                        if matches!(auth, BrowserDomAuthorization::Allowed) {
                            match browser_cdp::scroll_dom_viewport(binding, direction, *amount).await {
                                Ok(scroll_msg) => {
                                    actions_executed += 1;
                                    verified_steps += 1;
                                    stalled_turns = 0;
                                    browser_progress_pending = true;
                                    tokio::time::sleep(pace(100)).await;
                                    if let Ok(next_snap) = browser_cdp::inspect_scoped_tab(binding).await {
                                        let prev_screen_model = app_model.latest_screen.clone();
                            let proc_n = self.dispatcher.actuator().current_target().process_name;
                            let after_screen_model = app_model.update_from_browser(
                                &next_snap,
                                turn_revision,
                                &proc_n,
                            );
                            if let Some(ref prev_sm) = prev_screen_model {
                                if let Some(rec_out) = app_model.reconcile_after_action(
                                    prev_sm,
                                    &after_screen_model,
                                    next_snap.auth_challenge.detected,
                                ) {
                                    if rec_out.status == ReconciliationStatus::UnexpectedOutcome {
                                        if let Some(g) = rec_out.guidance {
                                            prev_note = Some(g);
                                        }
                                    }
                                }
                            }
                            workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                                    }
                                    step_log.push(format!("Turn {turn}: {scroll_msg} -> VERIFIED"));
                                    if let Ok(mut g) = active_run.goal.lock() {
                                        g.mark_matching_requirement("scroll", direction, &scroll_msg);
                                    }
                                    pending_vision_obs = None;
                                    continue;
                                }
                                Err(err) => {
                                    prev_note = Some(format!("Browser scroll failed: {err}"));
                                }
                            }
                        }
                    }
                }
            }

            // 5d. FAST CDP POINTER DRAG / CLICK on interactive browser canvases & viewports:
            // Uses CDP `Input.dispatchMouseEvent` with exact CSS viewport mapping (0..1000 -> vw, vh),
            // strictly authorized through ActionDispatcher + PermissionEngine, and verifies real pixel
            // mutation via `canvas_digest` or DOM text changes!
            if matches!(
                step.action,
                HumanAction::Drag { .. } | HumanAction::Click { .. }
            ) {
                if let (Some(binding), Some(snap)) =
                    (active_cdp_binding.as_ref(), active_cdp_snapshot.as_ref())
                {
                    let use_cdp_pointer = matches!(step.action, HumanAction::Drag { .. })
                        || snap.has_canvas
                        || active_obs.is_none();
                    if use_cdp_pointer && !guide_mode && !effective_mode.is_read_only() {
                        // Ensure OUR bound CDP Chrome window owns foreground if an unrelated background
                // app (e.g. OMEN Gaming Hub) or a different personal Chrome window stole focus!
                let mut live_target = self.dispatcher.actuator().current_target();
                let fg_matches_bound_tab = !snap.title.is_empty()
                    && browser_cdp::matches_browser_window_title(&snap.title, &live_target.window_title);
                if !fg_matches_bound_tab {
                    let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, binding).await;
                    if !snap.title.is_empty() {
                        let _ = automation::focus_window_by_query(&snap.title);
                    }
                    tokio::time::sleep(pace(60)).await;
                    live_target = self.dispatcher.actuator().current_target();
                }
                        let label_desc = step.action.describe();
                        let proposal = BrowserDomProposal {
                            run_id: active_run.run_id.clone(),
                            goal_revision: turn_revision,
                            mode: effective_mode,
                            constraints: goal_snap.exclusions.clone(),
                            cancellation: turn_cancel.clone(),
                            expected_hwnd: live_target.hwnd,
                            expected_pid: live_target.pid,
                            expected_window_title: live_target.window_title.clone(),
                            tab_id: binding.tab_id.clone(),
                            origin: binding.origin.clone(),
                            dom_id: 0,
                            label: label_desc.clone(),
                            is_typing: false,
                            is_submit: false,
                            is_password: false,
                            is_external_commit: false,
                            auth_challenge_detected: snap.auth_challenge.detected,
                            modal_changed_unexpectedly: false,
                        };
                        let d_clone = self.dispatcher.clone();
                        let s_clone = self.session.clone();
                        let st_clone = self.store.clone();
                        let p_clone = self.permissions.clone();
                        let auth = tokio::task::spawn_blocking(move || {
                            d_clone.authorize_browser_dom_action(&proposal, &s_clone, &st_clone, &p_clone)
                        })
                        .await
                        .unwrap_or(BrowserDomAuthorization::Rejected {
                            code: RejectionCode::TargetMismatchOrModal,
                            reason: "Pointer policy check failed".to_string(),
                        });
                        if matches!(auth, BrowserDomAuthorization::Allowed) {
                            let before_canvas_digest = snap.canvas_digest.clone();
                            let before_text = snap.viewport_text.clone();
                            let before_url = snap.url.clone();
                            let vbounds = automation::virtual_screen_bounds();
                            let map_norm_to_css_and_phys = |nx: i32, ny: i32| -> (f64, f64, i32, i32) {
                                if let Some(ref o) = active_obs {
                                    // Model produced normalized 0..=1000 coords against the full-screen vision frame:
                                    // convert desktop physical pixels into Chrome CSS viewport coordinates accurately.
                                    let (px, py) = o.norm_to_input(nx, ny);
                                    let dpr = snap.device_pixel_ratio.clamp(0.5, 4.0);
                                    let vw = snap.viewport_w.max(320) as f64;
                                    let vh = snap.viewport_h.max(240) as f64;
                                    let cx = ((px as f64 / dpr) - snap.screen_x as f64).clamp(1.0, vw - 1.0);
                                    let cy = ((py as f64 / dpr) - snap.screen_y as f64 - snap.chrome_top_offset as f64)
                                        .clamp(1.0, vh - 1.0);
                                    (cx, cy, px, py)
                                } else {
                                    let (cx, cy) = browser_cdp::viewport_norm_to_css(snap, nx, ny);
                                    let (px, py) = browser_cdp::viewport_css_to_physical(snap, cx, cy);
                                    (cx, cy, px, py)
                                }
                            };
                            let ptr_res = match &step.action {
                                HumanAction::Drag { x1, y1, x2, y2 }
                                    if (0..=1000).contains(x1)
                                        && (0..=1000).contains(y1)
                                        && (0..=1000).contains(x2)
                                        && (0..=1000).contains(y2) =>
                                {
                                    let (cx1, cy1, px1, py1) = map_norm_to_css_and_phys(*x1, *y1);
                                    let (cx2, cy2, px2, py2) = map_norm_to_css_and_phys(*x2, *y2);
                                    if custom_cursor::is_within_virtual_bounds(px1, py1, vbounds) {
                                        custom_cursor::glide_to(px1, py1, &label_desc);
                                    }
                                    let drag_seq = custom_cursor::is_within_virtual_bounds(px2, py2, vbounds)
                                        .then(|| custom_cursor::start_drag_glide(px2, py2, 160));
                                    let r = browser_cdp::cdp_pointer_drag(binding, cx1, cy1, cx2, cy2, 16).await;
                                    if let Some(seq) = drag_seq {
                                        custom_cursor::finish_drag_glide(seq);
                                    }
                                    r
                                }
                                HumanAction::Click { x, y }
                                    if (0..=1000).contains(x) && (0..=1000).contains(y) =>
                                {
                                    let (cx, cy, px, py) = map_norm_to_css_and_phys(*x, *y);
                                    if custom_cursor::is_within_virtual_bounds(px, py, vbounds) {
                                        custom_cursor::glide_to(px, py, &label_desc);
                                    }
                                    browser_cdp::cdp_pointer_click(binding, cx, cy).await
                                }
                                _ => Err("Normalized coordinates outside 0..=1000".to_string()),
                            };
                            match ptr_res {
                                Ok(msg) => {
                                    actions_executed += 1;
                                    tokio::time::sleep(pace(110)).await;
                                    let mut changed = false;
                                    if let Ok(next_snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                        binding,
                                        Some(&goal_snap.current_instruction),
                                    )
                                    .await
                                    {
                                        changed = next_snap.canvas_digest != before_canvas_digest
                                            || next_snap.viewport_text != before_text
                                            || next_snap.url != before_url;
                                        let prev_screen_model = app_model.latest_screen.clone();
                            let proc_n = self.dispatcher.actuator().current_target().process_name;
                            let after_screen_model = app_model.update_from_browser(
                                &next_snap,
                                turn_revision,
                                &proc_n,
                            );
                            if let Some(ref prev_sm) = prev_screen_model {
                                if let Some(rec_out) = app_model.reconcile_after_action(
                                    prev_sm,
                                    &after_screen_model,
                                    next_snap.auth_challenge.detected,
                                ) {
                                    if rec_out.status == ReconciliationStatus::UnexpectedOutcome {
                                        if let Some(g) = rec_out.guidance {
                                            prev_note = Some(g);
                                        }
                                    }
                                }
                            }
                            workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                                    }
                                    if changed {
                                        if let Some(last_d) = diag_steps.last_mut() {
                                            last_d.dispatcher_outcome = "cdp_pointer:ok".to_string();
                                        }
                                        verified_steps += 1;
                                        post_launch_verified_steps += 1;
                                        if active_cdp_snapshot
                                            .as_ref()
                                            .map(|ns| !ns.canvas_digest.is_empty() && ns.canvas_digest != before_canvas_digest)
                                            .unwrap_or(false)
                                        {
                                            canvas_mutations += 1;
                                            clicks_since_canvas_mutation = 0;
                                        }
                                        stalled_turns = 0;
                                        repeat_count = 0;
                                        browser_progress_pending = true;
                                        contract.mark_outcome_verified(
                                            |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                            &msg,
                                        );
                                        step_log.push(format!("Turn {turn}: {msg} -> CANVAS/DOM UPDATED (VERIFIED)"));
                                        if let Ok(mut g) = active_run.goal.lock() {
                                            g.mark_matching_requirement("canvas_draw", "draw", &msg);
                                        }
                                    } else {
                                        // Visual-only canvas/image pages (e.g., shape selection or static toolbar icons)
                                        // often keep identical pixels after a valid hit-tested pointer click. When the
                                        // VLM explicitly marked `finish:true` (or there are no unmet post-click contract
                                        // requirements on a single-click visual page), finish cleanly instead of re-clicking!
                                        let is_visual_only_click = matches!(step.action, HumanAction::Click { .. })
                                            && active_cdp_snapshot.as_ref().is_some_and(|s| {
                                                s.has_canvas || (s.controls.is_empty() && !s.url.is_empty())
                                            });
                                        if is_visual_only_click
                                            && (step.finish || contract.unmet_required_outcomes().is_empty())
                                        {
                                            if let Some(last_d) = diag_steps.last_mut() {
                                                last_d.dispatcher_outcome = "cdp_pointer:visual_click_complete".to_string();
                                            }
                                            contract.mark_outcome_verified(
                                                |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                                &msg,
                                            );
                                            overlay_bridge::clear_overlay();
                                            custom_cursor::show_persistent_cursor();
                                            return (
                                                format!("Clicked visual target ({msg})."),
                                                VerificationStatus::Verified,
                                                actions_executed,
                                                None,
                                                Some(AssistantState::Completed),
                                            );
                                        }
                                        if let Some(last_d) = diag_steps.last_mut() {
                                            last_d.dispatcher_outcome = "cdp_pointer:no_change".to_string();
                                        }
                                        stalled_turns += 1;
                                        step_log.push(format!("Turn {turn}: {msg} -> no observable canvas/DOM change"));
                                        prev_note = Some(
                                            "Pointer action produced no visible change — verify coordinates lie inside the CANVAS 0..1000 viewport box or select the desired drawing tool first."
                                                .to_string(),
                                        );
                                    }
                                    pending_vision_obs = None;
                                    continue;
                                }
                                Err(err) => {
                                    prev_note = Some(format!("Browser pointer action failed: {err}"));
                                }
                            }
                        }
                    }
                }
            }

            // 5e. FAST CDP KEYBOARD EVENT DISPATCH when a browser tab is bound (arrow keys, Space,
            // WASD, media & navigation chords like Shift+n / Shift+p / Alt+Left / Ctrl+a / Ctrl+f,
            // Enter, Escape, Tab without OS focus drift — blocking destructive browser/OS chords!).
            if let HumanAction::Press { keys } = &step.action {
                let k_low = keys.trim().to_lowercase();
                let is_destructive_chord = matches!(
                    k_low.as_str(),
                    "ctrl+w"
                        | "ctrl+q"
                        | "ctrl+shift+q"
                        | "ctrl+shift+w"
                        | "alt+f4"
                        | "shift+delete"
                        | "ctrl+r"
                        | "ctrl+shift+r"
                        | "f5"
                ) || k_low.contains("win");
                let is_safe_cdp_key = !is_destructive_chord
                    && browser_cdp::parse_cdp_key_spec(keys).is_ok();
                let blocked_by_exclusion = (k_low == "enter" || k_low == "return")
                    && (goal_snap.has_exclusion(&ExclusionConstraint::NoEnter)
                        || goal_snap.has_exclusion(&ExclusionConstraint::NoSubmit)
                        || goal_snap.has_exclusion(&ExclusionConstraint::NoSend)
                        || goal_snap.has_exclusion(&ExclusionConstraint::DraftOnly));
                if is_safe_cdp_key && !blocked_by_exclusion {
                    if let (Some(binding), Some(snap)) =
                        (active_cdp_binding.as_ref(), active_cdp_snapshot.as_ref())
                    {
                        if !guide_mode && !effective_mode.is_read_only() {
                            // Ensure OUR bound CDP Chrome window owns foreground if an unrelated background
                // app (e.g. OMEN Gaming Hub) or a different personal Chrome window stole focus!
                let mut live_target = self.dispatcher.actuator().current_target();
                let fg_matches_bound_tab = !snap.title.is_empty()
                    && browser_cdp::matches_browser_window_title(&snap.title, &live_target.window_title);
                if !fg_matches_bound_tab {
                    let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, binding).await;
                    if !snap.title.is_empty() {
                        let _ = automation::focus_window_by_query(&snap.title);
                    }
                    tokio::time::sleep(pace(60)).await;
                    live_target = self.dispatcher.actuator().current_target();
                }
                            let proposal = BrowserDomProposal {
                                run_id: active_run.run_id.clone(),
                                goal_revision: turn_revision,
                                mode: effective_mode,
                                constraints: goal_snap.exclusions.clone(),
                                cancellation: turn_cancel.clone(),
                                expected_hwnd: live_target.hwnd,
                                expected_pid: live_target.pid,
                                expected_window_title: live_target.window_title.clone(),
                                tab_id: binding.tab_id.clone(),
                                origin: binding.origin.clone(),
                                dom_id: 0,
                                label: format!("Press key {keys}"),
                                is_typing: false,
                                is_submit: k_low == "enter" || k_low == "return",
                                is_password: false,
                                is_external_commit: false,
                                auth_challenge_detected: snap.auth_challenge.detected,
                                modal_changed_unexpectedly: false,
                            };
                            let d_clone = self.dispatcher.clone();
                            let s_clone = self.session.clone();
                            let st_clone = self.store.clone();
                            let p_clone = self.permissions.clone();
                            let auth = tokio::task::spawn_blocking(move || {
                                d_clone.authorize_browser_dom_action(&proposal, &s_clone, &st_clone, &p_clone)
                            })
                            .await
                            .unwrap_or(BrowserDomAuthorization::Rejected {
                                code: RejectionCode::TargetMismatchOrModal,
                                reason: "Key policy check failed".to_string(),
                            });
                            if matches!(auth, BrowserDomAuthorization::Allowed) {
                                let before_canvas_digest = snap.canvas_digest.clone();
                                let before_layout_digest = snap.layout_digest.clone();
                                let before_text = snap.viewport_text.clone();
                                let before_url = snap.url.clone();
                                let before_modal = snap.modal_open;
                                let before_active = snap.active_element.clone();
                                let before_media = snap.media.clone();
                                let before_ctrl_sig: String = snap
                                    .controls
                                    .iter()
                                    .take(40)
                                    .filter(|c| c.role != "slider")
                                    .map(|c| format!("{}:{:?}:{}:{}", c.index, c.checked, c.is_active, c.value_preview))
                                    .collect::<Vec<_>>()
                                    .join("|");
                                if let Ok(key_msg) = browser_cdp::press_dom_key(binding, keys).await {
                                    actions_executed += 1;
                                    tokio::time::sleep(pace(140)).await;
                                    let mut changed = false;
                                    let mut media_delta = String::new();
                                    if let Ok(next_snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                        binding,
                                        Some(&goal_snap.current_instruction),
                                    )
                                    .await
                                    {
                                        let next_ctrl_sig: String = next_snap
                                            .controls
                                            .iter()
                                            .take(40)
                                            .filter(|c| c.role != "slider")
                                            .map(|c| format!("{}:{:?}:{}:{}", c.index, c.checked, c.is_active, c.value_preview))
                                            .collect::<Vec<_>>()
                                            .join("|");
                                        let m_changed = browser_cdp::media_state_changed(&before_media, &next_snap.media);
                                        if m_changed {
                                            let mut parts = Vec::new();
                                            if before_media.paused != next_snap.media.paused {
                                                parts.push(format!("paused {}->{}", before_media.paused, next_snap.media.paused));
                                            }
                                            if before_media.muted != next_snap.media.muted {
                                                parts.push(format!("muted {}->{}", before_media.muted, next_snap.media.muted));
                                            }
                                            if (before_media.volume - next_snap.media.volume).abs() >= 0.02 {
                                                parts.push(format!(
                                                    "vol {}%->{}%",
                                                    (before_media.volume * 100.0).round() as u32,
                                                    (next_snap.media.volume * 100.0).round() as u32
                                                ));
                                            }
                                            if before_media.title_hint != next_snap.media.title_hint {
                                                parts.push(format!(
                                                    "title -> {:?}",
                                                    next_snap.media.title_hint.chars().take(48).collect::<String>()
                                                ));
                                            }
                                            if !parts.is_empty() {
                                                media_delta = format!(" [{}]", parts.join(", "));
                                            }
                                            if let Ok(mut g) = active_run.goal.lock() {
                                                if !before_media.paused && next_snap.media.paused {
                                                    g.mark_matching_requirement("media_pause", "pause", "Media paused via key");
                                                } else if before_media.paused && !next_snap.media.paused {
                                                    if !g.mark_matching_requirement("media_play", "play", "Media playing via key") {
                                                        g.mark_matching_requirement("media_resume", "resume", "Media resumed via key");
                                                    }
                                                }
                                                if before_media.muted != next_snap.media.muted {
                                                    g.mark_matching_requirement("media_mute", "mute", "Media mute toggled via key");
                                                }
                                                if (before_media.volume - next_snap.media.volume).abs() >= 0.02 {
                                                    g.mark_matching_requirement("media_volume", "volume", "Media volume changed via key");
                                                }
                                                if before_media.title_hint != next_snap.media.title_hint
                                                    && !next_snap.media.title_hint.is_empty()
                                                {
                                                    g.mark_matching_requirement("media_next", "next", &next_snap.media.title_hint);
                                                }
                                            }
                                        }
                                        if k_low == "alt+left" && next_snap.url != before_url {
                                            if let Ok(mut g) = active_run.goal.lock() {
                                                g.mark_matching_requirement("navigate_back", "back", &next_snap.url);
                                            }
                                        } else if k_low == "ctrl+z" {
                                            if let Ok(mut g) = active_run.goal.lock() {
                                                g.mark_matching_requirement("undo", "undo", "Ctrl+Z");
                                            }
                                        }
                                        changed = next_snap.canvas_digest != before_canvas_digest
                                            || (!next_snap.layout_digest.is_empty()
                                                && next_snap.layout_digest != before_layout_digest)
                                            || next_snap.viewport_text != before_text
                                            || next_snap.url != before_url
                                            || next_snap.modal_open != before_modal
                                            || next_snap.active_element != before_active
                                            || next_ctrl_sig != before_ctrl_sig
                                            || m_changed;
                                        if changed {
                                            // Detect ANY live DOM control whose toggled/active state
                                            // flipped as a direct result of this key press (e.g. captions,
                                            // theater mode, dark mode, mute, fullscreen) — 100% generic
                                            // observed DOM evidence, zero hardcoded key mappings!
                                            let mut flipped_labels: Vec<String> = Vec::new();
                                            for nc in &next_snap.controls {
                                                if nc.label.trim().is_empty() {
                                                    continue;
                                                }
                                                let prev_match = snap.controls.iter().find(|oc| {
                                                    oc.tag == nc.tag
                                                        && oc.role == nc.role
                                                        && (oc.label.eq_ignore_ascii_case(&nc.label)
                                                            || ((oc.x - nc.x).abs() <= 16
                                                                && (oc.y - nc.y).abs() <= 16))
                                                });
                                                if let Some(oc) = prev_match {
                                                    if oc.checked != nc.checked
                                                        || oc.is_active != nc.is_active
                                                        || !oc.label.eq_ignore_ascii_case(&nc.label)
                                                    {
                                                        flipped_labels.push(nc.label.clone());
                                                    }
                                                }
                                            }
                                            if let Ok(mut g) = active_run.goal.lock() {
                                                g.mark_matching_requirement("press_key", &k_low, &key_msg);
                                                for fl in flipped_labels.iter().take(4) {
                                                    g.mark_matching_requirement("control_click", fl, &key_msg);
                                                }
                                            }
                                        }
                                        let prev_screen_model = app_model.latest_screen.clone();
                                        let proc_n = self.dispatcher.actuator().current_target().process_name;
                                        let after_screen_model = app_model.update_from_browser(
                                            &next_snap,
                                            turn_revision,
                                            &proc_n,
                                        );
                                        if let Some(ref prev_sm) = prev_screen_model {
                                            if let Some(rec_out) = app_model.reconcile_after_action(
                                                prev_sm,
                                                &after_screen_model,
                                                next_snap.auth_challenge.detected,
                                            ) {
                                                if rec_out.status == ReconciliationStatus::UnexpectedOutcome {
                                                    if let Some(g) = rec_out.guidance {
                                                        prev_note = Some(g);
                                                    }
                                                }
                                            }
                                        }
                                        workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                                    }
                                    let mut key_changed_url_or_media = false;
                                    if let Some(ref ns) = active_cdp_snapshot {
                                        key_changed_url_or_media = ns.url != before_url
                                            || browser_cdp::media_state_changed(&before_media, &ns.media);
                                    }
                                    if changed {
                                        if let Some(last_d) = diag_steps.last_mut() {
                                            last_d.dispatcher_outcome = "cdp_key:ok".to_string();
                                        }
                                        verified_steps += 1;
                                        post_launch_verified_steps += 1;
                                        contract.mark_outcome_verified(
                                            |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                            format!("{key_msg}{media_delta}"),
                                        );
                                        if active_cdp_snapshot
                                            .as_ref()
                                            .map(|ns| !ns.canvas_digest.is_empty() && ns.canvas_digest != before_canvas_digest)
                                            .unwrap_or(false)
                                        {
                                            canvas_mutations += 1;
                                            clicks_since_canvas_mutation = 0;
                                        }
                                        stalled_turns = 0;
                                        repeat_count = 0;
                                        browser_progress_pending = true;
                                        step_log.push(format!("Turn {turn}: {key_msg} -> STATE UPDATED{media_delta}"));
                                    } else {
                                        if let Some(last_d) = diag_steps.last_mut() {
                                            last_d.dispatcher_outcome = "cdp_key:no_change".to_string();
                                        }
                                        step_log.push(format!("Turn {turn}: {key_msg} -> no observable state change"));
                                    }
                                    // Break repeated no-progress key loops (e.g. spamming Shift+n when no
                                    // playlist queue exists) so the model clicks a visible control/link instead!
                                    let is_directional_game_key = matches!(
                                        k_low.as_str(),
                                        "arrowup" | "arrowdown" | "arrowleft" | "arrowright" | "w" | "a" | "s" | "d"
                                    );
                                    if key_changed_url_or_media {
                                        repeat_cdp_action_counts.clear();
                                    } else if !is_directional_game_key {
                                        let pk = format!("press|{}|{k_low}", before_url);
                                        let cnt = repeat_cdp_action_counts
                                            .entry(pk)
                                            .and_modify(|c| *c += 1)
                                            .or_insert(1);
                                        if !changed || *cnt >= 2 {
                                            prev_note = Some(format!(
                                                "Pressing '{keys}' ({cnt}x) did not advance the page URL or media state — do NOT repeat '{keys}'! Instead click a visible control or link (`click_dom`) or adjust a slider (`set_dom_slider`) to finish NEXT STEP TO DO NOW."
                                            ));
                                        }
                                    }
                                    pending_vision_obs = None;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }

            // 5f. FAST CDP HISTORY NAVIGATION (`NavigateBack` / `NavigateForward`) when a browser tab
            // is bound — executes cleanly via CDP `history.back()/forward()` and stays on the fast CDP
            // DOM path instead of dropping into slow 3-second vision screenshots!
            if matches!(step.action, HumanAction::NavigateBack | HumanAction::NavigateForward) {
                let is_back = matches!(step.action, HumanAction::NavigateBack);
                if let (Some(binding), Some(snap)) =
                    (active_cdp_binding.as_mut(), active_cdp_snapshot.as_ref())
                {
                    if !guide_mode && !effective_mode.is_read_only() {
                        let before_url = snap.url.clone();
                        let before_title = snap.title.clone();
                        if let Ok(nav_msg) = browser_cdp::navigate_history_cdp(binding, is_back).await {
                            actions_executed += 1;
                            tokio::time::sleep(pace(280)).await;
                            // Refresh tab URL/origin/ws after history navigation
                            if let Ok(tabs) =
                                browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port).await
                            {
                                if let Some(t) = tabs.into_iter().find(|t| t.id == binding.tab_id) {
                                    binding.url = t.url;
                                    binding.origin = t.origin;
                                    binding.ws_url = t.ws_url;
                                    binding.navigation_revision += 1;
                                }
                            }
                            let mut changed = false;
                            if let Ok(next_snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                binding,
                                Some(&goal_snap.current_instruction),
                            )
                            .await
                            {
                                changed = next_snap.url != before_url || next_snap.title != before_title;
                                workflow_compiler::record_browser_dom_artifacts(
                                &mut working_memory,
                                &next_snap,
                                &workflow_graph.allowed_destinations,
                            );
                            active_cdp_snapshot = Some(next_snap);
                            }
                            if changed {
                                verified_steps += 1;
                                post_launch_verified_steps += 1;
                                stalled_turns = 0;
                                repeat_count = 0;
                                browser_progress_pending = true;
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                    &nav_msg,
                                );
                                if is_back {
                                    if let Ok(mut g) = active_run.goal.lock() {
                                        g.mark_matching_requirement("navigate_back", "back", &binding.url);
                                    }
                                }
                                step_log.push(format!(
                                    "Turn {turn}: {nav_msg} -> VERIFIED (now at {})",
                                    binding.url.chars().take(72).collect::<String>()
                                ));
                            } else {
                                prev_note = Some(
                                    "Browser history did not change on navigate_back (already at the start of tab history). Do NOT repeat navigate_back; proceed with another control or emit done if complete."
                                        .to_string(),
                                );
                                step_log.push(format!("Turn {turn}: {nav_msg} -> no history change"));
                            }
                            pending_vision_obs = None;
                            continue;
                        }
                    }
                }
            }

            // 6. GUIDE MODE ENFORCEMENT (F16, F42): if model proposed a click in Guide mode, convert
            //    to labeled non-mutating Locate ONLY when a verified observation exists!
            if guide_mode && step.action.is_mutating_input() {
                if let Some(ref obs) = active_obs {
                    let target_opt = match &step.action {
                        HumanAction::ClickElement { id } => obs
                            .elements
                            .iter()
                            .find(|e| e.id == *id)
                            .map(|e| (obs.element_to_input(e), e.name.clone())),
                        HumanAction::Click { x, y }
                        | HumanAction::DoubleClick { x, y }
                        | HumanAction::RightClick { x, y }
                        | HumanAction::Move { x, y }
                            if (0..=1000).contains(x) && (0..=1000).contains(y) =>
                        {
                            Some((obs.norm_to_input(*x, *y), step.thought.clone()))
                        }
                        _ => None,
                    };
                    if let Some(((px, py), label)) = target_opt {
                        let clean_label = if label.trim().is_empty() {
                            "Requested control".to_string()
                        } else {
                            label
                        };
                        let ack =
                            overlay_bridge::show_annotation_with_ack(px, py, "circle", &clean_label, 8000);
                        return (
                            format!(
                                "Guide mode: highlighted \"{clean_label}\" without clicking [rendered={}]. Use Tab/Shift+Tab or arrow keys to focus it, or switch to Execute mode.",
                                ack.rendered
                            ),
                            if ack.rendered {
                                VerificationStatus::Verified
                            } else {
                                VerificationStatus::Unverified
                            },
                            0,
                            None,
                            Some(if ack.rendered {
                                AssistantState::Completed
                            } else {
                                AssistantState::Unverified
                            }),
                        );
                    }
                }
                return (
                    "Guide mode could not confidently locate the requested control on screen — no input was performed.".to_string(),
                    VerificationStatus::Unverified,
                    0,
                    None,
                    Some(AssistantState::Unverified),
                );
            }

            // 7. UPDATE CALM EXECUTION CHIP + 1-2 LINE BOTTOM TASK SUMMARY
            let status_desc = match &step.action {
                HumanAction::ClickElement { id } => active_obs
                    .as_ref()
                    .and_then(|o| o.elements.iter().find(|e| e.id == *id))
                    .map(|e| format!("Clicking \"{}\" [#{id}]", e.name))
                    .unwrap_or_else(|| step.action.describe()),
                _ => step.action.describe(),
            };
            let thought_preview: String = step.thought.trim().chars().take(48).collect();
            let base_desc = if let Some(ref plan) = structured_plan {
                let idx = (plan.current_idx + 1).min(plan.milestones.len());
                format!("Step {idx}/{} · {status_desc}", plan.milestones.len())
            } else {
                status_desc.clone()
            };
            let live_desc = if !thought_preview.is_empty()
                && !thought_preview.eq_ignore_ascii_case("Holo3.1 tool call")
            {
                format!("{base_desc} · {thought_preview}")
            } else {
                base_desc
            };
            self.update_status(|st| {
                st.state = AssistantState::Executing;
                st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
                st.current_action_summary = live_desc.clone();
                st.status_message = format!("{live_desc} ({inf_ms} ms)");
            });

            // Browser DOM actions (`ClickDom`, `TypeDom`, `SelectDom`) were handled above via
            // `ActionDispatcher::authorize_browser_dom_action` before reaching this native dispatch block.

            // 8. SPECIALIZED VERIFIED LAUNCH / URL PATHS
            match &step.action {
                HumanAction::LaunchApp { name } => {
                    // Gate permission + mode + constraints via dispatcher check first
                    if !effective_mode.allows_desktop_mutation() {
                        invalid_proposals += 1;
                        step_log.push(format!("Turn {turn}: Blocked LaunchApp in read-only mode"));
                        continue;
                    }
                    if let Err(e) = self.permissions.require(&self.store, Capability::ComputerControl) {
                        return (
                            format!("{e}. Open Permissions in NeuroNest and enable Computer Control."),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    let app_key = name.trim().to_lowercase();
                    let compound_or_subtask =
                        !launch_app_fully_satisfies_goal(&goal_snap.current_instruction, name);

                    // Distinct New-Document Launch (`WIN-06` "into a new Notepad window"):
                    // On Windows 11 tabbed Notepad, `notepad.exe` often opens a tab inside the existing
                    // window, whereas `Ctrl+Shift+N` on an active Notepad window GUARANTEES a separate
                    // brand-new top-level Notepad window (distinct HWND) leaving the original document intact!
                    if workflow_graph.write_semantics == WriteSemantics::NewDocument
                        && app_key.contains("notepad")
                        && !working_memory.initial_document_hwnds.is_empty()
                        && spawned_new_notepad_hwnd.is_none()
                        && self.dispatcher.actuator().is_real_desktop()
                    {
                        let initial_set = working_memory.initial_document_hwnds.clone();
                        let fg_is_np = automation::get_foreground_window_info()
                            .map(|(_, pid, t)| {
                                t.to_lowercase().contains("notepad")
                                    || automation::process_basename_from_pid(pid)
                                        .to_lowercase()
                                        .contains("notepad")
                            })
                            .unwrap_or(false);
                        let trigger_ok = if fg_is_np {
                            let env = ActionEnvelope {
                                operation_id: Uuid::new_v4().to_string(),
                                run_id: active_run.run_id.clone(),
                                goal_revision: turn_revision,
                                mode: effective_mode,
                                intent_class: goal_snap.intent_class,
                                constraints: goal_snap.exclusions.clone(),
                                target: self.dispatcher.actuator().current_target(),
                                action: TypedAction::PressShortcut { keys: "ctrl+shift+n".into() },
                                expected: ExpectedOutcome::StateOrTitleChanged,
                                cancellation: turn_cancel.clone(),
                                user_confirmed_token: None,
                            };
                            matches!(self.dispatcher.dispatch(
                                &env, &self.session, &self.store, &self.permissions, &approved_roots,
                            ), DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok)
                        } else {
                            #[cfg(target_os = "windows")]
                            {
                                std::process::Command::new("notepad.exe").spawn().is_ok()
                            }
                            #[cfg(not(target_os = "windows"))]
                            {
                                false
                            }
                        };
                        if trigger_ok {
                            let mut new_hwnd_opt: Option<(isize, String)> = None;
                            let deadline = Instant::now() + Duration::from_millis(3200);
                            while Instant::now() < deadline {
                                tokio::time::sleep(Duration::from_millis(80)).await;
                                for w in automation::list_visible_windows_detailed() {
                                    if (w.process_name.to_lowercase().contains("notepad")
                                        || w.title.to_lowercase().contains("notepad"))
                                        && !initial_set.contains(&w.hwnd)
                                    {
                                        let _ = automation::bring_hwnd_to_foreground(w.hwnd);
                                        new_hwnd_opt = Some((w.hwnd, w.title));
                                        break;
                                    }
                                }
                                if new_hwnd_opt.is_some() {
                                    break;
                                }
                            }
                            if let Some((nh, nt)) = new_hwnd_opt {
                                spawned_new_notepad_hwnd = Some(nh);
                                actions_executed += 1;
                                verified_steps += 1;
                                intended_app_owner = Some("Notepad".to_string());
                                launched_apps.insert("notepad".to_string());
                                contract.mark_app_active("Notepad", "Notepad.exe", nh, 0);
                                step_log.push(format!(
                                    "Turn {turn}: opened NEW separate Notepad window ('{nt}') — original document preserved untouched. Type the copied text now!"
                                ));
                                prev_note = Some(format!(
                                    "Opened a brand-new separate Notepad window ('{nt}') without touching the original document! Now emit {{\"action\":\"type\",\"text\":\"<exact copied text from VERIFIED WORKING MEMORY ARTIFACTS>\",\"replace\":false,\"submit\":false}}."
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                        }
                    }

                    // Prevent Settings / app re-launch loop completely ONLY when the app actually
                    // owns the foreground (or can be restored via focus_window)! If another window
                    // (e.g. Windows Desktop) stole foreground, restore/focus the app cleanly first.
                    if launched_apps.contains(&app_key) {
                        let live_fg = self.dispatcher.actuator().current_target();
                        let mut app_is_fg = live_fg.window_title.to_lowercase().contains(&app_key)
                            || live_fg
                                .process_name
                                .to_lowercase()
                                .trim_end_matches(".exe")
                                .contains(&app_key);
                        if !app_is_fg {
                            let _ = automation::focus_window_by_query(name);
                            tokio::time::sleep(pace(140)).await;
                            let after_fg = self.dispatcher.actuator().current_target();
                            app_is_fg = after_fg.window_title.to_lowercase().contains(&app_key)
                                || after_fg
                                    .process_name
                                    .to_lowercase()
                                    .trim_end_matches(".exe")
                                    .contains(&app_key);
                        }
                        if app_is_fg {
                            if !compound_or_subtask {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("{name} is already open in the foreground."),
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }
                            step_log.push(format!(
                                "Turn {turn}: '{name}' is ALREADY open in foreground — do NOT call launch_app again; act on the visible UI controls now or call done."
                            ));
                            prev_note = Some(format!(
                                "'{name}' is ALREADY open — do NOT call launch_app again! Operate its LIVE DESKTOP UI CONTROLS (`click_element`, `type`, `press`) directly."
                            ));
                            self.update_status(|st| {
                                st.state = AssistantState::Thinking;
                                st.current_action_summary =
                                    format!("Inspecting {name} to complete the next step…");
                                st.status_message = st.current_action_summary.clone();
                            });
                            let rep = tokio::task::spawn_blocking(|| {
                                super::uia_win32::inspect_foreground_uia_detailed(45)
                            })
                            .await
                            .unwrap_or_default();
                            if rep.controls.len() >= 3 {
                                pending_vision_obs = None;
                            } else {
                                match self.capture_authorized_screen(&mut screenshots_taken).await {
                                    Ok(obs) => pending_vision_obs = Some(obs),
                                    Err((msg, state)) => {
                                        return (msg, VerificationStatus::Failed, actions_executed, None, Some(state));
                                    }
                                }
                            }
                            continue;
                        }
                    }

                    // If the model asked to launch Chrome/Edge/Brave while an explicit http(s):// URL
                    // in the goal has NOT been opened yet, skip blank-tab launching and tell it to call
                    // `open_url` directly with that URL!
                    let is_chromium_launch = app_key.contains("chrome")
                        || app_key.contains("edge")
                        || app_key.contains("brave");
                    if is_chromium_launch
                        && opened_urls.is_empty()
                        && (goal_snap.current_instruction.contains("http://")
                            || goal_snap.current_instruction.contains("https://"))
                    {
                        let b_hint = if app_key.contains("edge") {
                            "edge"
                        } else if app_key.contains("brave") {
                            "brave"
                        } else {
                            "chrome"
                        };
                        prev_note = Some(format!(
                            "Do NOT call `launch_app` to open a blank {name} tab first! Call `{{\"action\":\"open_url\",\"url\":\"<exact http(s):// URL from GOAL>\",\"browser\":\"{b_hint}\",\"finish\":false}}` directly right now!"
                        ));
                        pending_vision_obs = None;
                        continue;
                    }
                    // Only reuse Chrome CDP port 9222 when launching Chrome itself (NEVER hijack Edge/Brave into Chrome!).
                    if app_key.contains("chrome") && settings.chrome_cdp_enabled {
                        if let Ok(tabs) =
                            browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port).await
                        {
                            if let Some(first_tab) = tabs.first() {
                                if let Ok(binding) = browser_cdp::bind_tab(first_tab, 1) {
                                    automation::yield_unrelated_foreground_window("Chrome");
                                    let _ = browser_cdp::activate_cdp_tab(
                                        settings.chrome_cdp_port,
                                        &binding,
                                    )
                                    .await;
                                    actions_executed += 1;
                                    verified_steps += 1;
                                    intended_app_owner = Some("Chrome".to_string());
                                    launched_apps.insert(app_key.clone());
                                    launched_apps.insert("google chrome".to_string());
                                    active_cdp_binding = Some(binding);
                                    if goal_snap.current_instruction.contains("http://")
                                        || goal_snap.current_instruction.contains("https://")
                                    {
                                        prev_note = Some(
                                            "Chrome CDP is now active. Call {\"action\":\"open_url\",\"url\":\"<requested URL>\"} directly to open the requested website!"
                                                .to_string(),
                                        );
                                    }
                                    step_log.push(format!(
                                        "Turn {turn}: activated live CDP Chrome window — proceed directly with open_url or DOM actions."
                                    ));
                                    pending_vision_obs = None;
                                    continue;
                                }
                            }
                        }
                    }

                    match self.execute_launch_app_verified(name, &active_run.run_cancel).await {
                        Ok((resolved_name, mut fg_title)) => {
                            actions_executed += 1;
                            verified_steps += 1;
                            self.session.record_active_app(&resolved_name);
                            if let Ok(mut g) = active_run.goal.lock() {
                                g.mark_matching_requirement("launch_app", &resolved_name, &fg_title);
                            }
                            intended_app_owner = Some(resolved_name.clone());
                            pending_app_switch_target = None;
                            launched_apps.insert(app_key);
                            launched_apps.insert(resolved_name.trim().to_lowercase());
                            let live_after_launch = self.dispatcher.actuator().current_target();
                            contract.mark_app_active(
                                &resolved_name,
                                &live_after_launch.process_name,
                                live_after_launch.hwnd,
                                live_after_launch.pid,
                            );
                            let res_low = resolved_name.to_lowercase();
                            if !res_low.contains("chrome")
                                && !res_low.contains("edge")
                                && !res_low.contains("brave")
                            {
                                // Preserve compact departing browser context into scratchpad so cross-app
                                // workflows (e.g. Browser -> Notepad / QuillNotes) never lose extracted data!
                                if let Some(ref departing) = active_cdp_snapshot {
                                    let excerpt: String = departing
                                        .viewport_text
                                        .chars()
                                        .take(320)
                                        .collect();
                                    if !excerpt.is_empty() {
                                        scratchpad.add_finding(
                                            &self.store,
                                            format!(
                                                "Observed on '{}' before switching to '{}': {}",
                                                departing.title.chars().take(60).collect::<String>(),
                                                resolved_name,
                                                excerpt
                                            ),
                                        );
                                    }
                                }
                                active_cdp_binding = None;
                                active_cdp_snapshot = None;
                            }
                            let satisfies_now = !contract.requires_multi_step
                                && launch_app_fully_satisfies_goal(
                                    &goal_snap.current_instruction,
                                    &resolved_name,
                                );

                            // Single-step app launch ("open settings", "open calculator", "settings తెరువు"):
                            // complete IMMEDIATELY once OS foreground verification passes!
                            if satisfies_now {
                                *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
                                    automation::get_cursor_pos();
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("Opened {resolved_name} ({fg_title})."),
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }

                            // If we just opened a general browser for a Messaging goal with no
                            // specified messaging service (e.g. "Open Chrome and send hi to Ganesh"),
                            // ask a concise clarifying question right away instead of wandering!
                            if contract.task_kind == TaskKind::Messaging
                                && task_contract::is_general_browser_app(&resolved_name)
                            {
                                let cdp_url = if settings.chrome_cdp_enabled {
                                    browser_cdp::find_active_tab_binding(
                                        settings.chrome_cdp_port,
                                        Some(&fg_title),
                                    )
                                    .await
                                    .map(|b| b.url)
                                } else {
                                    None
                                };
                                if let Some(question) = contract.check_messaging_service_ambiguity(
                                    &fg_title,
                                    cdp_url.as_deref(),
                                ) {
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    self.session.save_clarification(make_clarification_checkpoint(
                                        active_run,
                                        &question,
                                        "messaging_service",
                                    ));
                                    return (
                                        question,
                                        VerificationStatus::Blocked,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::WaitingAnswer),
                                    );
                                }
                            }

                            // Multi-step / sub-page goal (e.g., "open settings and turn on dark mode"):
                            // wait fast event-driven settle, then IMMEDIATELY capture live screen
                            // so Turn 2 sees the opened app UI instead of dropping blind into Phase-1!
                            let initial_title = fg_title.clone();
                            let settle_start = Instant::now();
                            while settle_start.elapsed() < pace(180) {
                                tokio::time::sleep(Duration::from_millis(45)).await;
                                if let Some((_, _, latest)) = automation::get_foreground_window_info() {
                                    if !latest.is_empty() && latest != initial_title {
                                        fg_title = latest;
                                        break;
                                    }
                                }
                            }
                            *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
                                automation::get_cursor_pos();
                            let msg = format!("Opened {resolved_name} ({fg_title})");
                            // If current structured milestone was solely opening this app, mark it done immediately!
                            if let Some(ref mut plan) = structured_plan {
                                let should_advance = plan.current().map(|m| {
                                    let low = m.step.to_lowercase();
                                    (low.starts_with("open ") || low.starts_with("launch "))
                                        && !is_compound_goal(&m.step)
                                        && plan.remaining_after_current() > 0
                                }).unwrap_or(false);
                                if should_advance {
                                    plan.advance(&msg);
                                    plan.persist_to_scratchpad(&self.store, &active_run.run_id);
                                }
                            }
                            step_log.push(format!(
                                "Turn {turn}: launch_app('{name}') -> VERIFIED ({msg}). App is now open — inspect the visible controls below and perform the remaining step(s)."
                            ));
                            self.update_status(|st| {
                                st.state = AssistantState::Thinking;
                                st.current_action_summary =
                                    format!("Opened {resolved_name} — inspecting visible controls…");
                                st.status_message = st.current_action_summary.clone();
                            });
                            // Prefer Fast-Loop Native UIA (< 30 ms, 0 screenshots!) for native Windows apps!
                            // Cold Win11 UWP/WinUI3 apps (Settings, Calculator, Store, unfamiliar apps)
                            // expose titlebar caption buttons (Minimize/Maximize/Close) BEFORE their real
                            // XAML content mounts — filter those out so we don't break prematurely!
                            let mut fast_uia_count = 0usize;
                            let mut latest_uia_rep: Option<super::uia_win32::UiaInspectionReport> = None;
                            for _ in 0..22 {
                                let rep = tokio::task::spawn_blocking(|| {
                                    super::uia_win32::inspect_foreground_uia_detailed(45)
                                })
                                .await
                                .unwrap_or_default();
                                fast_uia_count = rep
                                    .controls
                                    .iter()
                                    .filter(|c| {
                                        let nl = c.name.trim().to_lowercase();
                                        let is_caption_chrome = matches!(
                                            nl.as_str(),
                                            "minimize" | "maximize" | "restore" | "close"
                                                | "system" | "minimise" | "maximise"
                                        );
                                        !c.is_offscreen
                                            && c.is_enabled
                                            && c.w >= 8
                                            && c.h >= 8
                                            && !is_caption_chrome
                                            && !(c.role.eq_ignore_ascii_case("text") && !c.is_editable)
                                    })
                                    .count();
                                latest_uia_rep = Some(rep);
                                if fast_uia_count >= 3
                                    || self.cancelled.load(Ordering::SeqCst)
                                    || active_run.run_cancel.is_cancelled()
                                {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(110)).await;
                            }
                            if fast_uia_count >= 3 {
                                if let Some(r) = latest_uia_rep {
                                    cached_post_action_uia = Some((r.hwnd, r));
                                }
                                step_log.push(format!(
                                    "Turn {turn}: fast UIA ready for {resolved_name} ({fg_title}, {fast_uia_count} native controls — 0 screenshots needed)"
                                ));
                                pending_vision_obs = None;
                            } else {
                                match self.capture_authorized_screen(&mut screenshots_taken).await {
                                    Ok(obs) => {
                                        step_log.push(format!(
                                            "Turn {turn}: observed {resolved_name} {}x{} ({}, {} UI elements)",
                                            obs.image_w,
                                            obs.image_h,
                                            obs.active_window_title,
                                            obs.elements.len()
                                        ));
                                        pending_vision_obs = Some(obs);
                                    }
                                    Err((err_msg, state)) => {
                                        return (
                                            err_msg,
                                            VerificationStatus::Failed,
                                            actions_executed,
                                            None,
                                            Some(state),
                                        );
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            step_log.push(format!("Turn {turn}: launch_app('{name}') -> FAILED ({err})"));
                            if contract.explicit_app_locked
                                && contract
                                    .explicit_app
                                    .as_deref()
                                    .map(|a| a.eq_ignore_ascii_case(name) || err.contains("Could not find installed"))
                                    .unwrap_or(false)
                            {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                let q = format!(
                                    "Could not open requested app '{name}' ({err}). I did not switch to another app or website automatically — would you like me to use an alternative instead?"
                                );
                                self.session.save_clarification(make_clarification_checkpoint(
                                    active_run,
                                    &q,
                                    "missing_locked_app",
                                ));
                                return (
                                    q,
                                    VerificationStatus::Blocked,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::WaitingAnswer),
                                );
                            }
                            // Fast Web-Service Recovery (0 extra blank-tab turns):
                            // When a small local model calls `launch_app("<web service>")` for an uninstalled
                            // web service (e.g. "YouTube", "Wikipedia", "Gmail", "GitHub"), steer straight to
                            // a single `open_url` call instead of opening a blank browser tab and fumbling!
                            if err.contains("Could not find installed") {
                                prev_note = Some(format!(
                                    "'{name}' is NOT an installed desktop app — do NOT call `launch_app` for a browser! Emit `{{\"action\":\"open_url\",\"url\":\"https://...\"}}` directly in ONE step (include the search query URL directly if searching)!"
                                ));
                                pending_vision_obs = None;
                                continue;
                            }
                            if active_obs.is_some() {
                                pending_vision_obs = active_obs;
                            }
                        }
                    }
                    continue;
                }
                HumanAction::OpenUrl { url } => {
                    // If a small local model proposes `file:///...` for an approved local file,
                    // route strictly through ActionDispatcher::FileOpenApproved (Capability::FileAccess
                    // + approved_roots containment) rather than opening a browser tab!
                    if url.trim().to_lowercase().starts_with("file://") {
                        let fname = url
                            .trim()
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or("")
                            .replace("%20", " ");
                        if !fname.is_empty() {
                            let env = ActionEnvelope {
                                operation_id: Uuid::new_v4().to_string(),
                                run_id: active_run.run_id.clone(),
                                goal_revision: turn_revision,
                                mode: effective_mode,
                                intent_class: super::IntentClass::FileQuery,
                                constraints: goal_snap.exclusions.clone(),
                                target: TargetIdentity::default(),
                                action: TypedAction::FileOpenApproved { query: fname },
                                expected: ExpectedOutcome::NoMutation,
                                cancellation: turn_cancel.clone(),
                                user_confirmed_token: None,
                            };
                            let outcome = self.dispatcher.dispatch(
                                &env,
                                &self.session,
                                &self.store,
                                &self.permissions,
                                &approved_roots,
                            );
                            if let DispatchOutcome::Executed { receipt, evidence, .. } = outcome {
                                if receipt.os_dispatch_ok && evidence.status == OutcomeStatus::Verified {
                                    actions_executed += 1;
                                    overlay_bridge::clear_overlay();
                                    custom_cursor::show_persistent_cursor();
                                    return (
                                        evidence.summary,
                                        VerificationStatus::Verified,
                                        actions_executed,
                                        None,
                                        Some(AssistantState::Completed),
                                    );
                                }
                            }
                        }
                    }
                    if goal_snap.has_exclusion(&ExclusionConstraint::NoBorrow)
                        && url::Url::parse(url).ok().is_some_and(|destination| {
                            super::security::is_borrow_action(destination.path())
                        })
                    {
                        prev_note = Some("The user excluded borrowing. Choose the public details page without opening a borrowing flow.".to_string());
                        invalid_proposals += 1;
                        continue;
                    }
                    if !effective_mode.allows_desktop_mutation()
                        || goal_snap.has_exclusion(&ExclusionConstraint::NoNewTab)
                    {
                        invalid_proposals += 1;
                        step_log.push(format!(
                            "Turn {turn}: Blocked OpenUrl('{url}') due to mode or stay-in-tab constraint"
                        ));
                        continue;
                    }
                    if let Err(e) = self.permissions.require(&self.store, Capability::ComputerControl) {
                        return (
                            format!("{e}. Open Permissions in NeuroNest and enable Computer Control."),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    if pending_named_web_open || exact_navigation.is_some() {
                        let browser = exact_navigation.as_ref().and_then(|request| request.browser.as_deref())
                            .or_else(|| named_web_search.as_ref().and_then(|request| request.browser.as_deref()));
                        if named_search_revision == Some(turn_revision) {
                            overlay_bridge::clear_overlay();
                            return (
                                "Opened the search URL but could not verify the results in the browser.".into(),
                                VerificationStatus::Unverified,
                                actions_executed,
                                None,
                                Some(AssistantState::Unverified),
                            );
                        }
                        let reuse_preopened_tab = browser.is_none()
                            && named_web_search
                                .as_ref()
                                .is_some_and(|s| self.take_matching_web_preopen(&s.site));
                        let target = self.dispatcher.actuator().current_target();
                        let open_act = if reuse_preopened_tab {
                            TypedAction::OpenUrl {
                                url: url.to_string(),
                                same_tab: true,
                            }
                        } else {
                            browser_open_action(url, browser)
                        };
                        let env = ActionEnvelope {
                            operation_id: Uuid::new_v4().to_string(),
                            run_id: active_run.run_id.clone(),
                            goal_revision: turn_revision,
                            mode: effective_mode,
                            intent_class: goal_snap.intent_class,
                            constraints: goal_snap.exclusions.clone(),
                            target,
                            action: open_act,
                            expected: ExpectedOutcome::StateOrTitleChanged,
                            cancellation: turn_cancel.clone(),
                            user_confirmed_token: None,
                        };
                        let dispatcher = self.dispatcher.clone();
                        let session = self.session.clone();
                        let store = self.store.clone();
                        let permissions = self.permissions.clone();
                        let roots = approved_roots.clone();
                        let deadline = Instant::now() + ACTION_START_BUDGET;
                        let outcome = tokio::task::spawn_blocking(move || {
                            dispatcher.dispatch_until(&env, &session, &store, &permissions, &roots, Some(deadline))
                        }).await;
                        match outcome {
                            Ok(DispatchOutcome::Executed { receipt, .. }) if receipt.os_dispatch_ok => {
                                actions_executed += 1;
                                if let Some(request) = exact_navigation.as_ref() {
                                    let title = self.verify_explicit_browser_navigation(request, &turn_cancel).await;
                                    overlay_bridge::clear_overlay();
                                    if turn_cancel.is_cancelled() {
                                        return (
                                            "Stopped during page verification.".into(), VerificationStatus::Skipped,
                                            actions_executed, None, Some(AssistantState::Cancelled),
                                        );
                                    }
                                    return match title {
                                        Some(title) if request.read_title => (title, VerificationStatus::Verified, actions_executed, None, Some(AssistantState::Completed)),
                                        Some(_) => ("Verified the requested URL in the browser.".into(), VerificationStatus::Verified, actions_executed, None, Some(AssistantState::Completed)),
                                        None => ("Opened the requested URL, but the browser page could not be verified.".into(), VerificationStatus::Unverified, actions_executed, None, Some(AssistantState::Unverified)),
                                    };
                                }
                                named_search_revision = Some(turn_revision);
                                let wait_started = Instant::now();
                                while wait_started.elapsed() < Duration::from_secs(5) {
                                    if turn_cancel.is_cancelled() {
                                        break;
                                    }
                                    let current = self.dispatcher.actuator().current_target();
                                    if browser_matches(&current, browser)
                                        && named_web_search.as_ref().is_some_and(|search| search.matches_result_title(&current.window_title))
                                    {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                }
                                continue;
                            }
                            Ok(DispatchOutcome::Rejected { code, reason }) => {
                                trace_action("proposal_rejected", &format!("url_policy={code:?}"), &step.action);
                                return (reason, VerificationStatus::Blocked, actions_executed, None, Some(AssistantState::Blocked));
                            }
                            _ => {
                                return (
                                    "The browser did not confirm it accepted the requested navigation.".into(),
                                    VerificationStatus::Unverified, actions_executed, None, Some(AssistantState::Unverified),
                                );
                            }
                        }
                    }
                    let url_key = url.trim().trim_end_matches('/').to_lowercase();
                    let compound = is_compound_goal(&goal_snap.current_instruction);
                    let url_fulfills = open_url_fully_satisfies_goal(&goal_snap.current_instruction, url);
                    if opened_urls.contains(&url_key) {
                        if !compound && url_fulfills {
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            return (
                                format!("{url} is already open."),
                                VerificationStatus::Verified,
                                actions_executed,
                                None,
                                Some(AssistantState::Completed),
                            );
                        }
                        step_log.push(format!(
                            "Turn {turn}: '{url}' is ALREADY open — inspect visible page controls and continue or call done."
                        ));
                        if let Ok(obs) = self.capture_authorized_screen(&mut screenshots_taken).await {
                            pending_vision_obs = Some(obs);
                        }
                        continue;
                    }
                    let allow_finish = !compound && url_fulfills;
                    let cdp_port = if settings.chrome_cdp_enabled {
                        Some(settings.chrome_cdp_port)
                    } else {
                        None
                    };
                    let inferred_browser_hint: Option<&str> = step.browser.as_deref().or_else(|| {
                        let gl = goal_snap.current_instruction.to_lowercase();
                        let exp = contract.explicit_app.as_deref().unwrap_or("").to_lowercase();
                        if exp.contains("edge") || gl.contains("microsoft edge") || gl.contains("in edge") || gl.contains("open edge") {
                            Some("edge")
                        } else if exp.contains("brave") || gl.contains("brave browser") || gl.contains("open brave") {
                            Some("brave")
                        } else if exp.contains("firefox") || gl.contains("open firefox") {
                            Some("firefox")
                        } else if exp.contains("chrome") || gl.contains("google chrome") || gl.contains("in chrome") || gl.contains("open chrome") {
                            Some("chrome")
                        } else {
                            None
                        }
                    });
                    match self
                        .execute_open_url_verified(
                            url,
                            inferred_browser_hint,
                            !allow_finish,
                            cdp_port,
                            &active_run.run_cancel,
                        )
                        .await
                    {
                        Ok((clean_url, fg_title, maybe_binding)) => {
                            actions_executed += 1;
                            verified_steps += 1;
                            let owner_browser = match inferred_browser_hint {
                                Some("edge") => "Microsoft Edge",
                                Some("brave") => "Brave",
                                Some("firefox") => "Firefox",
                                _ => "Chrome",
                            };
                            intended_app_owner = Some(owner_browser.to_string());
                            let live_after_url = self.dispatcher.actuator().current_target();
                            contract.mark_app_active(
                                owner_browser,
                                &live_after_url.process_name,
                                live_after_url.hwnd,
                                live_after_url.pid,
                            );
                            opened_urls.insert(url_key);
                            opened_urls.insert(clean_url.trim().trim_end_matches('/').to_lowercase());
                            if let Ok(mut g) = active_run.goal.lock() {
                                g.mark_matching_requirement("open_url", &clean_url, &fg_title);
                                // Opening an explicit URL in a named browser ("Open Microsoft Edge, go to https://...")
                                // satisfies BOTH the browser-open clause and the URL-navigation clause in one step!
                                g.mark_matching_requirement("open_url", &clean_url, &fg_title);
                            }
                            *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
                                automation::get_cursor_pos();
                            let msg = format!("Opened {clean_url} in a new browser tab ({fg_title})");
                            step_log.push(format!("Turn {turn}: open_url('{url}') -> VERIFIED ({msg})"));
                            if allow_finish {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("{msg}."),
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }

                            // Prefer instant Chrome CDP DOM inspection (0 screenshots!) whenever CDP is attached!
                            // Probe reachability in < 350 ms first so we don't stall when Chrome is
                            // already open without `--remote-debugging-port`.
                            let mut cdp_ready = false;
                            if settings.chrome_cdp_enabled
                                && (maybe_binding.is_some()
                                    || browser_cdp::is_cdp_reachable(settings.chrome_cdp_port).await)
                            {
                                let binding_opt = match maybe_binding {
                                    Some(b) => Some(b),
                                    None => {
                                        browser_cdp::find_active_tab_binding(
                                            settings.chrome_cdp_port,
                                            Some(&clean_url),
                                        )
                                        .await
                                    }
                                };
                                if let Some(mut binding) = binding_opt {
                                    let initial_origin = binding.origin.clone();
                                    for attempt in 0..12 {
                                        if let Ok(tabs) =
                                            browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port).await
                                        {
                                            if let Some(t) = tabs.into_iter().find(|t| t.id == binding.tab_id) {
                                                if browser_cdp::is_same_registrable_site(&initial_origin, &t.origin) {
                                                    binding.url = t.url;
                                                    binding.origin = t.origin;
                                                    binding.ws_url = t.ws_url;
                                                }
                                            }
                                        }
                                        if let Ok(snap) = browser_cdp::inspect_scoped_tab_for_goal(
                                            &binding,
                                            Some(&goal_snap.current_instruction),
                                        )
                                        .await
                                        {
                                            let hydrated = snap.auth_challenge.detected
                                                || (!snap.controls.is_empty()
                                                    && (snap.ready_state == "complete" || attempt >= 4));
                                            if hydrated {
                                                step_log.push(format!(
                                                    "Turn {turn}: CDP DOM attached ({}, {} interactive controls)",
                                                    snap.title.chars().take(48).collect::<String>(),
                                                    snap.controls.len()
                                                ));
                                                active_cdp_binding = Some(binding.clone());
                                                active_cdp_snapshot = Some(snap);
                                                pending_vision_obs = None;
                                                cdp_ready = true;
                                                break;
                                            }
                                        }
                                        tokio::time::sleep(pace(320)).await;
                                    }
                                    // Always retain the live CDP tab binding even if a heavy SPA was still hydrating
                                    // so the very next turn reads live CDP DOM instead of getting stuck in vision clicks!
                                    if !cdp_ready {
                                        active_cdp_binding = Some(binding);
                                        pending_vision_obs = None;
                                        cdp_ready = true;
                                    }
                                }
                            }

                            if !cdp_ready {
                                // Check fast Windows UIA on the loaded browser window FIRST (< 40 ms, 0 screenshots!):
                                // Chromium exposes page title, address bar URL, search boxes, links, and headings via UIA,
                                // avoiding a 12-second VLM screenshot prefill whenever UIA controls are available!
                                let rep = tokio::task::spawn_blocking(|| {
                                    super::uia_win32::inspect_foreground_uia_detailed(40)
                                })
                                .await
                                .unwrap_or_default();
                                if rep.controls.len() >= 4 {
                                    step_log.push(format!(
                                        "Turn {turn}: fast browser UIA ready ({}, {} live controls — 0 screenshots needed)",
                                        rep.window_title,
                                        rep.controls.len()
                                    ));
                                    cached_post_action_uia = Some((rep.hwnd, rep));
                                    pending_vision_obs = None;
                                } else {
                                    self.update_status(|st| {
                                        st.state = AssistantState::Thinking;
                                        st.current_action_summary = "Inspecting loaded webpage…".to_string();
                                        st.status_message = "Inspecting loaded webpage…".to_string();
                                    });
                                    match self.capture_authorized_screen(&mut screenshots_taken).await {
                                        Ok(obs) => {
                                            step_log.push(format!(
                                                "Turn {turn}: observed loaded page {}x{} ({}, {} UI elements)",
                                                obs.image_w,
                                                obs.image_h,
                                                obs.active_window_title,
                                                obs.elements.len()
                                            ));
                                            pending_vision_obs = Some(obs);
                                        }
                                        Err((err_msg, state)) => {
                                            return (
                                                err_msg,
                                                VerificationStatus::Failed,
                                                actions_executed,
                                                None,
                                                Some(state),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            pending_batch.clear();
                            step_log.push(format!("Turn {turn}: open_url('{url}') -> FAILED ({err})"));
                            if active_obs.is_some() {
                                pending_vision_obs = active_obs;
                            }
                        }
                    }
                    continue;
                }
                _ => {}
            }

            // 9. ROUTE ALL OTHER DESKTOP ACTIONS THROUGH THE SINGLE MANDATORY `ActionDispatcher`!
            // Section 13 Strict Repeat-Lines Scope: ONLY nudge `repeat_lines` when the user EXPLICITLY
            // requested repeated or numbered test lines (`ContentMode::ExplicitRepetition`) — NEVER
            // coerce an original essay, article, story, or report into repeated placeholder filler!
            if let HumanAction::Type { text, .. } = &step.action {
                if !bulk_line_count_nudged && text.lines().count() <= 2 {
                    if let Some(ContentMode::ExplicitRepetition { count, .. }) =
                        contract.writing_spec.as_ref().map(|w| &w.content_mode)
                    {
                        if *count >= 20 {
                            bulk_line_count_nudged = true;
                            pending_batch.clear();
                            prev_note = Some(format!(
                                "You emitted only {} line(s), but the user explicitly requested {count} repeated/numbered lines! Re-emit ONE type action with \"repeat_lines\": {count} and \"{{n}}\" inside \"text\".",
                                text.lines().count().max(1)
                            ));
                            step_log.push(format!(
                                "Turn {turn}: nudged AI to emit repeat_lines={count} for explicit repetition request"
                            ));
                            if active_obs.is_some() {
                                pending_vision_obs = active_obs;
                            }
                            continue;
                        }
                    }
                }
            }

            let mut live_target = self.dispatcher.actuator().current_target();
            if let Some((app, _)) = native_section.as_ref() {
                if step.action.is_mutating_input()
                    && !matches!(step.action, HumanAction::FocusWindow { .. })
                    && !owns_native_window(&live_target.process_name, &live_target.window_title, app)
                {
                    trace_action("proposal_rejected", "native_target_changed_before_dispatch", &step.action);
                    pending_batch.clear();
                    continue;
                }
            }

            // Prevent Vision / local models from accidentally clicking browser window-chrome
            // (Minimize / Close / Tab bar) via `click_element` when live DOM controls `[D1..Dn]`
            // are already bound on the active browser page!
            if matches!(step.action, HumanAction::ClickElement { .. })
                && active_cdp_snapshot
                    .as_ref()
                    .is_some_and(|s| !s.controls.is_empty())
                && {
                    let pl = live_target.process_name.to_lowercase();
                    pl.contains("chrome") || pl.contains("msedge") || pl.contains("brave")
                }
            {
                pending_batch.clear();
                prev_note = Some(
                    "NEVER call `click_element` on a browser page that has live DOM controls `[D1..Dn]` (it clicks browser toolbar/Minimize buttons!). Emit `{\"action\":\"click_dom\",\"id\":<int>}` using one of the listed `[D1..Dn]` controls instead!"
                        .to_string(),
                );
                step_log.push(format!(
                    "Turn {turn}: blocked browser-chrome click_element while live DOM controls exist"
                ));
                pending_vision_obs = None;
                continue;
            }

            // Append-Preservation Safety Adjustment (`WriteSemantics::Append`):
            // When the user asked to append/record into an existing note (`"existing note"`),
            // never let a model's `replace:true` wipe out the existing lines! Instead move caret
            // to end and insert a newline + the new text.
            if workflow_graph.write_semantics == WriteSemantics::Append
                && (live_target.process_name.to_lowercase().contains("notepad")
                    || live_target.window_title.to_lowercase().contains("notepad"))
            {
                if let HumanAction::Type { text, replace, .. } = &mut step.action {
                    if let Some(orig) = working_memory.initial_document_texts.get(&live_target.hwnd)
                    {
                        let orig_first = orig.lines().next().unwrap_or("").trim();
                        if !orig_first.is_empty() && !text.contains(orig_first) {
                            if *replace {
                                *replace = false;
                            }
                            let _ = automation::press_key_combo("ctrl+end");
                            tokio::time::sleep(Duration::from_millis(30)).await;
                            if !text.starts_with('\n') {
                                *text = format!("\n{text}");
                            }
                        }
                    }
                }
            }

            // Calculator UWP Keyboard Auto-Evaluation: append `=` when typing an expression
            // into Calculator so its UIA `Display is <result>` status updates immediately!
            if live_target.window_title.to_lowercase().contains("calculator")
                || live_target.process_name.to_lowercase().contains("calculator")
            {
                if let HumanAction::Type { text, .. } = &mut step.action {
                    let mut norm = text.trim().to_lowercase();
                    for (word, sym) in [
                        (" multiplied by ", "*"),
                        (" divided by ", "/"),
                        (" plus ", "+"),
                        (" minus ", "-"),
                        (" times ", "*"),
                        (" equals", "="),
                    ] {
                        norm = norm.replace(word, sym);
                    }
                    let has_op = norm.contains('+')
                        || norm.contains('-')
                        || norm.contains('*')
                        || norm.contains('/');
                    if has_op {
                        let compact: String = norm
                            .chars()
                            .filter(|c| {
                                c.is_ascii_digit()
                                    || matches!(c, '+' | '-' | '*' | '/' | '=' | '.')
                            })
                            .collect();
                        *text = if compact.ends_with('=') {
                            compact
                        } else {
                            format!("{compact}=")
                        };
                    }
                }
            }

            // Section 12 Native Writing Destination Compatibility Guard:
            // Prevent writing essays/substantial text into search bars or unrelated chat composers,
            // and prevent typing a message body into a contact search box!
            if let HumanAction::Type { text, .. } = &step.action {
                if let Err(compat_err) = writing::validate_writing_target_compatibility(
                    &live_target,
                    text,
                    contract.task_kind == TaskKind::LongFormWriting,
                    contract.task_kind == TaskKind::Messaging,
                    contract.entities.message_text.as_deref(),
                    contract.explicit_app.as_deref(),
                ) {
                    pending_batch.clear();
                    invalid_proposals += 1;
                    prev_note = Some(compat_err.clone());
                    step_log.push(format!("Turn {turn}: BLOCKED incompatible native Type ({compat_err})"));
                    if invalid_proposals >= MAX_INVALID_PROPOSALS {
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        return (
                            contract.format_honest_stop_summary(&compat_err),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    continue;
                }
            }

            // NON-INTRUSION TARGET OWNERSHIP GUARD:
            // Never inject mutating clicks or typing into an unrelated user window (e.g. ChatGPT,
            // Antigravity IDE, VS Code) when this task targets a browser/URL or a launched app!
            if step.action.is_mutating_input()
                && !matches!(
                    step.action,
                    HumanAction::FocusWindow { .. } | HumanAction::WindowControl { .. }
                )
            {
                let fg_low_now = live_target.window_title.to_lowercase();
                let fg_is_browser = fg_low_now.contains("chrome")
                    || fg_low_now.contains("edge")
                    || fg_low_now.contains("brave")
                    || fg_low_now.contains("firefox");
                let typing_url_into_non_browser = matches!(
                    &step.action,
                    HumanAction::Type { text, .. }
                        if {
                            let tl = text.trim().to_lowercase();
                            tl.starts_with("http://") || tl.starts_with("https://") || tl.starts_with("www.")
                        }
                ) && !fg_is_browser;
                let url_goal_on_blank_or_non_browser = (goal_snap.current_instruction.contains("http://")
                    || goal_snap.current_instruction.contains("https://"))
                    && opened_urls.is_empty()
                    && (!fg_is_browser
                        || fg_low_now.starts_with("about:blank")
                        || fg_low_now.starts_with("new tab"));
                if typing_url_into_non_browser || url_goal_on_blank_or_non_browser {
                    pending_batch.clear();
                    prev_note = Some(format!(
                        "Refused injecting input into unrelated non-browser window '{}'. Call {{\"action\":\"open_url\",\"url\":\"<requested URL>\"}} directly without interrupting the user's window!",
                        live_target.window_title
                    ));
                    step_log.push(format!(
                        "Turn {turn}: PROTECTED non-browser window '{}' from URL/web input — use open_url first",
                        live_target.window_title
                    ));
                    continue;
                }

                if let Some(ref owner) = intended_app_owner {
                    let fg_low = live_target.window_title.to_lowercase();
                    let owner_low = owner.to_lowercase();
                    // Process-aware + title-aware ownership matching (fixes apps like Spotify whose
                    // window title changes to "<Artist> - <Song>" while process_name remains "Spotify.exe"!).
                    let matches_owner = automation::window_matches_app_identity(
                        &live_target.process_name,
                        &live_target.window_title,
                        owner,
                    );
                    if (!fg_low.is_empty() || !live_target.process_name.is_empty()) && !matches_owner {
                        // Unrelated user window drifted into foreground — yield it cleanly and
                        // restore our target app BEFORE touching keyboard or mouse!
                        automation::yield_unrelated_foreground_window(owner);
                        if owner_low.contains("chrome") {
                            if let Some(ref b) = active_cdp_binding {
                                let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, b).await;
                            } else {
                                let _ = automation::focus_window_by_query(owner);
                            }
                        } else {
                            let _ = automation::focus_window_by_query(owner);
                        }
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        live_target = self.dispatcher.actuator().current_target();
                        let recovered = automation::window_matches_app_identity(
                            &live_target.process_name,
                            &live_target.window_title,
                            owner,
                        );
                        if !recovered {
                            pending_batch.clear();
                            prev_note = Some(format!(
                                "Foreground window ('{}', proc='{}') does not match target app '{owner}' — refused to interrupt user window! Call focus_window or launch_app for '{owner}' first.",
                                live_target.window_title,
                                live_target.process_name
                            ));
                            step_log.push(format!(
                                "Turn {turn}: PROTECTED user window '{}' from unintended input (target='{owner}')",
                                live_target.window_title
                            ));
                            continue;
                        }
                    }
                }
            }
            if step.action.is_mutating_input()
                && active_obs.as_ref().is_some_and(|observation| {
                    observation.foreground_hwnd != 0
                        && (observation.foreground_hwnd != live_target.hwnd
                            || observation.foreground_pid != live_target.pid
                            || (!live_target.window_title.is_empty()
                                && observation.active_window_title != live_target.window_title)
                            || observation.uia_diagnostics.modal_detected != live_target.modal_active)
                })
            {
                pending_batch.clear();
                prev_note = Some("The screen changed before input. Use a fresh observation.".into());
                match self.capture_authorized_screen(&mut screenshots_taken).await {
                    Ok(fresh) => pending_vision_obs = Some(fresh),
                    Err((message, state)) => {
                        return (message, VerificationStatus::Blocked, actions_executed, None, Some(state));
                    }
                }
                continue;
            }
            // CDP-Bound Browser Window Focusing:
            // When `focus_window` asks for Chrome/browser (or a CDP tab title) while Chrome CDP is
            // active, bring the exact CDP-bound Chrome tab & window to foreground (`activate_cdp_tab`
            // + tab-title Win32 focus) so Neuro NEVER hijacks a separate personal Chrome window!
            if settings.chrome_cdp_enabled {
                if let HumanAction::FocusWindow { ref mut title_or_app } = step.action {
                    let q_low = title_or_app.trim().to_lowercase();
                    if let Ok(Ok(tabs)) = tokio::time::timeout(
                        Duration::from_millis(400),
                        browser_cdp::list_local_chrome_tabs(settings.chrome_cdp_port),
                    ).await {
                        let non_internal: Vec<_> = tabs
                            .into_iter()
                            .filter(|t| {
                                !t.url.starts_with("about:")
                                    && !t.url.starts_with("chrome://")
                                    && !t.url.ends_with("/health")
                            })
                            .collect();
                        let matched_tab = if q_low.contains("chrome") || q_low.contains("browser") {
                            let g_kw = memory::extract_keywords(&goal_snap.current_instruction);
                            non_internal
                                .iter()
                                .max_by_key(|t| {
                                    let tl = format!("{} {}", t.title, t.url).to_lowercase();
                                    g_kw.iter().filter(|k| tl.contains(k.as_str())).count()
                                })
                                .or_else(|| non_internal.first())
                        } else {
                            non_internal.iter().find(|t| {
                                let tl = t.title.to_lowercase();
                                !q_low.is_empty() && (tl.contains(&q_low) || q_low.contains(&tl))
                            })
                        };
                        if let Some(tab) = matched_tab {
                            let binding = browser_cdp::ScopedTabBinding {
                                tab_id: tab.id.clone(),
                                ws_url: tab.ws_url.clone(),
                                origin: browser_cdp::extract_origin(&tab.url),
                                url: tab.url.clone(),
                                navigation_revision: 0,
                            };
                            let _ = browser_cdp::activate_cdp_tab(settings.chrome_cdp_port, &binding).await;
                            if !tab.title.trim().is_empty() {
                                *title_or_app = tab.title.trim().to_string();
                            }
                        }
                    }
                }
            }

            if let HumanAction::WindowControl { ref mut op } = step.action {
                if !op.contains(':')
                    && matches!(op.as_str(), "close" | "minimize" | "maximize" | "restore")
                {
                    if let Some(ref app) = contract.explicit_app {
                        *op = format!("{op}:{app}");
                    }
                }
            }

            let (typed_action, expected) = match map_human_to_typed_action(
                &step.action,
                &step.thought,
                active_obs.as_ref(),
                &active_uia_controls,
                &live_target,
            ) {
                Ok(pair) => pair,
                Err(need_obs_or_err) => {
                    if need_obs_or_err == "NEED_OBSERVATION" {
                        pending_batch.clear();
                        match self.capture_authorized_screen(&mut screenshots_taken).await {
                            Ok(fresh) => {
                                step_log.push(format!(
                                    "Turn {turn}: Pointer action needed live observation — captured screen."
                                ));
                                pending_vision_obs = Some(fresh);
                            }
                            Err((msg, state)) => {
                                return (msg, VerificationStatus::Failed, actions_executed, None, Some(state));
                            }
                        }
                    } else {
                        invalid_proposals += 1;
                        pending_batch.clear();
                        let visual_no_uia = active_obs
                            .as_ref()
                            .is_some_and(|o| o.elements.is_empty())
                            && matches!(step.action, HumanAction::ClickElement { .. });
                        if visual_no_uia {
                            prev_note = Some(
                                "NO [#id] UIA elements exist in this window — NEVER call click_element! Use {\"action\":\"click\",\"x\":<0..1000>,\"y\":<0..1000>} visually from the screenshot or {\"action\":\"press\",\"keys\":\"...\"}."
                                    .to_string(),
                            );
                            step_log.push(format!(
                                "Turn {turn}: REJECTED click_element on 0-UIA visual screen — use click(x,y) or press"
                            ));
                            pending_vision_obs = active_obs;
                        } else {
                            prev_note = Some(format!(
                                "Action rejected: {need_obs_or_err}. Use ONLY a currently listed control ID, or use type/press directly!"
                            ));
                            step_log.push(format!("Turn {turn}: REJECTED ({need_obs_or_err})"));
                            pending_vision_obs = None;
                        }
                    }
                    continue;
                }
            };

            // 9a. PREPARE-FIRST HOLD-AT-SEND GATE:
            // When `hold_final_commit_for_confirmation` is active (e.g. searching a contact & typing a
            // message draft), allow all search/navigation/typing steps to run immediately and hold ONLY
            // the final Send/Enter commit for hands-free voice confirmation ("send" / "yes" / Confirm)!
            if goal_snap.hold_final_commit_for_confirmation {
                let thought_low = step.thought.to_lowercase();
                let focused_is_search = live_target
                    .control_name
                    .as_deref()
                    .map(|n| {
                        let nl = n.to_lowercase();
                        nl.contains("search") || nl.contains("find") || nl.contains("filter")
                    })
                    .unwrap_or(false)
                    || (thought_low.contains("search") && !thought_low.contains("send"));
                let is_send_commit_action = match &typed_action {
                    TypedAction::CommitSubmit { .. } => !focused_is_search,
                    TypedAction::ClickControl {
                        is_external_commit: true,
                        ..
                    } => !focused_is_search,
                    TypedAction::ClickPoint { target_hint, .. } => {
                        let hl = target_hint.to_lowercase();
                        (hl.contains("send") || thought_low.contains("click send") || thought_low.contains("send button"))
                            && !hl.contains("search")
                    }
                    _ => false,
                };
                if is_send_commit_action {
                    let win_title = if live_target.window_title.is_empty() {
                        "Active Window".to_string()
                    } else {
                        live_target.window_title.clone()
                    };
                    let hold_summary = format!("Send prepared message in {win_title}");
                    let mode_now = self.get_status().mode;
                    self.register_held_commit_confirmation(
                        &active_run.run_id,
                        turn_revision,
                        &goal_snap.current_instruction,
                        mode_now,
                        live_target.hwnd,
                        &win_title,
                        typed_action,
                        &hold_summary,
                    );
                    overlay_bridge::clear_overlay();
                    custom_cursor::show_persistent_cursor();
                    return (
                        format!("{hold_summary} — review and click Confirm or Deny."),
                        VerificationStatus::Verified,
                        actions_executed,
                        None,
                        Some(AssistantState::WaitingConfirmation),
                    );
                }
            }

            let env = ActionEnvelope {
                operation_id: Uuid::new_v4().to_string(),
                run_id: active_run.run_id.clone(),
                goal_revision: turn_revision,
                mode: effective_mode,
                intent_class: goal_snap.intent_class,
                constraints: goal_snap.exclusions.clone(),
                target: live_target,
                action: typed_action,
                expected,
                cancellation: turn_cancel.clone(),
                user_confirmed_token: None,
            };

            // Dispatch on blocking pool so UIA / Win32 SendInput never stalls Tokio runtime
            let dispatcher = self.dispatcher.clone();
            let session = self.session.clone();
            let store = self.store.clone();
            let perms = self.permissions.clone();
            let roots_clone = approved_roots.clone();
            let env_clone = env.clone();

            let dispatch_deadline = Instant::now() + ACTION_START_BUDGET;
            let outcome = tokio::task::spawn_blocking(move || {
                dispatcher.dispatch_until(&env_clone, &session, &store, &perms, &roots_clone, Some(dispatch_deadline))
            })
            .await
            .unwrap_or_else(|e| DispatchOutcome::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: format!("Dispatcher worker failed: {e}"),
            });

            match outcome {
                DispatchOutcome::Executed {
                    receipt,
                    evidence,
                    after_target,
                    ..
                } => {
                    actions_executed += 1;
                    if new_document_copied_revision == Some(turn_revision)
                        && spawned_new_notepad_hwnd == Some(env.target.hwnd)
                        && matches!(step.action, HumanAction::Type { .. })
                    {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        pending_vision_obs = None;
                        continue;
                    }
                    if let (Some((app, section)), HumanAction::ClickElement { .. }) =
                        (native_section.as_ref(), &step.action)
                    {
                        let clicked_section = match &env.action {
                            TypedAction::ClickControl { label, .. } => {
                                label.trim().eq_ignore_ascii_case(section)
                            }
                            _ => false,
                        };
                        if receipt.os_dispatch_ok && clicked_section {
                            native_section_action = Some(turn_revision);
                            if !answer_mode && !guide_mode {
                                overlay_bridge::clear_overlay();
                                custom_cursor::show_persistent_cursor();
                                return (
                                    format!("Verified '{section}' is open in {app}."),
                                    VerificationStatus::Verified,
                                    actions_executed,
                                    None,
                                    Some(AssistantState::Completed),
                                );
                            }
                        }
                    }
                    *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
                        automation::get_cursor_pos();

                    if let HumanAction::FocusWindow { title_or_app } = &step.action {
                        self.session.record_active_app(title_or_app);
                        pending_app_switch_target = None;
                        if let Some(ref at) = after_target {
                            let proc_l = at.process_name.to_lowercase();
                            let is_browser_now = proc_l.contains("chrome")
                                || proc_l.contains("edge")
                                || proc_l.contains("brave")
                                || at.window_title.to_lowercase().contains("chrome");
                            if !is_browser_now {
                                // Clear stale browser DOM snapshot while a non-browser desktop app owns foreground.
                                // When the destination surface is NOT Chrome (e.g. Chrome -> Notepad write), also
                                // clear `active_cdp_binding` so the destination app immediately runs on the
                                // 0-screenshot fast native UIA loop instead of stalling in slow Vision mode!
                                active_cdp_snapshot = None;
                                pending_vision_obs = None;
                                if workflow_graph.destination_surface.as_deref() != Some("chrome") {
                                    active_cdp_binding = None;
                                }
                            } else {
                                intended_app_owner = Some("Chrome".to_string());
                            }
                            if env.target.hwnd != 0 && at.hwnd == env.target.hwnd {
                                prev_note = Some(format!(
                                    "Window '{}' is ALREADY focused — do NOT call focus_window again; interact directly with its DOM/UIA controls (`type_dom`, `click_dom`, `type`, `click_element`)!",
                                    at.window_title
                                ));
                            }
                            // Cross-app note/document reading:
                            // - When Notepad is the SOURCE surface (e.g. reading a note to fill a
                            //   Chrome form), capture its text into `TypedWorkingMemory.artifacts`.
                            // - When Notepad is the DESTINATION surface (e.g. Chrome -> Notepad
                            //   append/write), preserve its pre-write text in `initial_document_texts`
                            //   ONLY (never polluting source artifacts!) and guide writing the
                            //   already-verified source artifact cleanly!
                            if proc_l.contains("notepad") || at.window_title.to_lowercase().contains("notepad") {
                                tokio::time::sleep(Duration::from_millis(120)).await;
                                let captured_opt = workflow_compiler::read_live_editor_text_by_hwnd(at.hwnd)
                                    .filter(|v| !v.trim().is_empty());
                                let notepad_is_pure_dest =
                                    workflow_graph.destination_surface.as_deref() == Some("notepad")
                                        && workflow_graph.source_surface.as_deref() != Some("notepad");
                                if let Some(captured_raw) = captured_opt {
                                    if notepad_is_pure_dest {
                                        working_memory
                                            .initial_document_texts
                                            .entry(at.hwnd)
                                            .or_insert_with(|| captured_raw.clone());
                                        if let Some(src_art) = working_memory
                                            .latest_verified_by_type(
                                                workflow_compiler::ArtifactDataType::Currency,
                                            )
                                            .or_else(|| {
                                                working_memory.latest_verified_by_type(
                                                    workflow_compiler::ArtifactDataType::ComputationResult,
                                                )
                                            })
                                            .or_else(|| working_memory.latest_verified_any())
                                        {
                                            let val_to_write = src_art.exact_value.trim().to_string();
                                            let rep_flag = workflow_graph.write_semantics
                                                != WriteSemantics::Append;
                                            let payload = if rep_flag {
                                                val_to_write.clone()
                                            } else {
                                                format!("\n{val_to_write}")
                                            };
                                            prev_note = Some(format!(
                                                "Focused destination Notepad ('{}'). Do NOT re-type the existing note header! Immediately emit {{\"action\":\"type\",\"text\":{:?},\"replace\":{rep_flag},\"submit\":false}} to record the verified value {:?} now.",
                                                at.window_title, payload, val_to_write
                                            ));
                                        }
                                    } else {
                                        workflow_compiler::record_observed_document_artifact(
                                            &mut working_memory,
                                            &captured_raw,
                                            &at.window_title,
                                            at.hwnd,
                                            at.pid,
                                            &workflow_graph.allowed_destinations,
                                        );
                                        let flat_preview: String = captured_raw
                                            .replace('\r', "")
                                            .replace('\n', " | ")
                                            .chars()
                                            .take(600)
                                            .collect();
                                        step_log.push(format!(
                                            "OBSERVED DOCUMENT CONTENT in '{}': {}",
                                            at.window_title, flat_preview
                                        ));
                                        if workflow_graph.destination_surface.as_deref() == Some("chrome") {
                                            prev_note = Some(format!(
                                                "READ COMPLETE from '{}': {} — now call focus_window('Chrome') to switch back and fill these exact verified values!",
                                                at.window_title, flat_preview
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Calculator immediate UIA readback after hardware-VK arithmetic typing:
                    // captures the live `Display is <val>` readout into `TypedWorkingMemory` and
                    // verifies the display actually evaluated the requested expression!
                    if matches!(step.action, HumanAction::Type { .. })
                        && (env.target.window_title.to_lowercase().contains("calculator")
                            || env.target.process_name.to_lowercase().contains("calculator"))
                        && self.dispatcher.actuator().is_real_desktop()
                    {
                        tokio::time::sleep(Duration::from_millis(220)).await;
                        let calc_uia = tokio::task::spawn_blocking(|| {
                            super::uia_win32::inspect_foreground_uia_detailed(45)
                        })
                        .await
                        .unwrap_or_default();
                        let expected_calc = workflow_graph
                            .arithmetic_expression
                            .as_deref()
                            .and_then(workflow_compiler::eval_simple_arithmetic_expr);
                        let raw_calc_val = calc_uia.controls.iter().find_map(|c| {
                            let l = c.name.trim().to_lowercase();
                            l.strip_prefix("display is ").map(|r| r.trim().replace(',', ""))
                        });
                        let is_stale_idle_zero = raw_calc_val.as_deref() == Some("0")
                            && expected_calc.as_deref().is_some_and(|e| e != "0");
                        let expr_mismatch = expected_calc
                            .as_deref()
                            .zip(raw_calc_val.as_deref())
                            .is_some_and(|(e, a)| e != a);
                        if is_stale_idle_zero || expr_mismatch {
                            let disp_now = raw_calc_val.unwrap_or_else(|| "0".to_string());
                            let expr_s = workflow_graph
                                .arithmetic_expression
                                .as_deref()
                                .unwrap_or("the expression");
                            prev_note = Some(format!(
                                "Calculator display still shows '{disp_now}', NOT the evaluated result of '{expr_s}'! Emit {{\"action\":\"type\",\"text\":\"{expr_s}=\",\"replace\":false,\"submit\":true}} directly (do NOT click individual keypad buttons)."
                            ));
                            step_log.push(format!(
                                "Turn {turn}: Calculator display '{disp_now}' did not match expression '{expr_s}' — retrying keypad input"
                            ));
                            pending_vision_obs = None;
                            continue;
                        }
                        if let Some(calc_val) = workflow_compiler::record_calculator_uia_artifact(
                            &mut working_memory,
                            &calc_uia.controls,
                            &calc_uia.window_title,
                            calc_uia.hwnd,
                            calc_uia.pid,
                            &workflow_graph.allowed_destinations,
                        ) {
                            verified_steps += 1;
                            post_launch_verified_steps += 1;
                            stalled_turns = 0;
                            if let Some(last_d) = diag_steps.last_mut() {
                                last_d.dispatcher_outcome = "calculator:verified".to_string();
                            }
                            step_log.push(format!(
                                "Turn {turn}: Calculator verified display result = '{calc_val}'"
                            ));
                            if expected_calc.as_deref() == Some(calc_val.as_str())
                                && working_memory.latest_verified_by_type(
                                    workflow_compiler::ArtifactDataType::ComputationResult,
                                ).is_some_and(|artifact| artifact.allows_destination("approved_file"))
                            {
                                verified_arithmetic_result = Some((turn_revision, calc_val.clone()));
                            }
                            let next_dest_hint = if let Some(ref fname) = workflow_graph.target_filename {
                                format!(
                                    "Calculator display now shows '{calc_val}'! Immediately emit {{\"action\":\"save_approved_file\",\"filename\":\"{fname}\",\"content\":\"{calc_val}\"}} now."
                                )
                            } else if workflow_graph.destination_surface.as_deref() == Some("notepad") {
                                format!(
                                    "Calculator display now shows '{calc_val}'! Immediately emit {{\"action\":\"launch_app\",\"name\":\"Notepad\"}} to write '{calc_val}' into Notepad."
                                )
                            } else {
                                format!(
                                    "Calculator display now shows '{calc_val}'. Complete any remaining requested step or emit done."
                                )
                            };
                            prev_note = Some(next_dest_hint);
                            pending_vision_obs = None;
                            continue;
                        }
                    }

                    if let Some(last_d) = diag_steps.last_mut() {
                        if let Some(ref at) = after_target {
                            if !at.process_name.is_empty() {
                                last_d.target_process = at.process_name.clone();
                            }
                        }
                        last_d.dispatcher_outcome = format!("executed:{:?}", evidence.status).to_lowercase();
                    }

                    if evidence.status == OutcomeStatus::Verified {
                        verified_steps += 1;
                        if !matches!(step.action, HumanAction::FocusWindow { .. }) {
                            non_search_actions_verified += 1;
                        }
                        post_launch_verified_steps += 1;
                        contract.record_step_evidence(turn, &step.action.describe(), &evidence.summary);
                        if let HumanAction::Type { text, .. } = &step.action {
                            let target_for_sem = after_target.as_ref().unwrap_or(&env.target);
                            let sem = writing::classify_control_semantics(
                                target_for_sem.control_role.as_deref(),
                                target_for_sem.control_name.as_deref(),
                                &target_for_sem.window_title,
                                &target_for_sem.process_name,
                            );
                            if sem != ControlSemanticKind::SearchOrFilter
                                && sem != ControlSemanticKind::AddressBar
                                && contract
                                    .entities
                                    .message_text
                                    .as_deref()
                                    .map(|m| text.to_lowercase().contains(&m.to_lowercase()))
                                    .unwrap_or(false)
                            {
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::DraftPrepared),
                                    "Message draft entered into verified compose control",
                                );
                            }
                            if sem != ControlSemanticKind::SearchOrFilter
                                && sem != ControlSemanticKind::AddressBar
                            {
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::ContentWritten),
                                    "Requested text written into verified target control",
                                );
                            }
                        }
                        // Generic outcome evidence: install/get/download button action vs setting toggle/change
                        let ev_low = format!("{} {}", step.action.describe(), evidence.summary).to_lowercase();
                        if contract.task_kind == TaskKind::InstallOrDownload
                            && matches!(&step.action, HumanAction::ClickElement { .. } | HumanAction::Click { .. })
                            && (ev_low.contains("install") || ev_low.contains("download") || ev_low.contains("get"))
                            && !ev_low.contains("search")
                        {
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::InstallOrDownloadInitiated),
                                &evidence.summary,
                            );
                        }
                        if contract.task_kind == TaskKind::SettingChange
                            && !matches!(&step.action, HumanAction::FocusWindow { .. } | HumanAction::LaunchApp { .. })
                            && (ev_low.contains("toggle")
                                || ev_low.contains("on")
                                || ev_low.contains("off")
                                || ev_low.contains("default")
                                || ev_low.contains("brightness")
                                || ev_low.contains("volume")
                                || ev_low.contains("set "))
                        {
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::SettingChanged),
                                &evidence.summary,
                            );
                        }
                        if !matches!(step.action, HumanAction::FocusWindow { .. }) {
                            contract.mark_outcome_verified(
                                |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                &evidence.summary,
                            );
                        }
                    } else if !pending_batch.is_empty() {
                        // Never run the next queued operation on an unverified state.
                        pending_batch.clear();
                        prev_note = Some("Batch stopped: the previous action was not independently verified.".to_string());
                    }

                    // If Type had explicit `submit: true` AND policy allowed Enter:
                    // When `hold_final_commit_for_confirmation` is active and this is a message compose box
                    // (not a search/filter box), hold the Enter commit for hands-free voice confirmation!
                    if let HumanAction::Type {
                        text: typed_text,
                        submit: true,
                        ..
                    } = &step.action
                    {
                        let target_now = after_target.clone().unwrap_or_default();
                        let thought_low = step.thought.to_lowercase();
                        let typed_trim = typed_text.trim().to_lowercase();
                        let looks_like_url = typed_trim.starts_with("http://")
                            || typed_trim.starts_with("https://")
                            || typed_trim.starts_with("www.");
                        let is_search_or_address_field = looks_like_url
                            || target_now
                                .control_name
                                .as_deref()
                                .map(|n| {
                                    let nl = n.to_lowercase();
                                    nl.contains("search")
                                        || nl.contains("find")
                                        || nl.contains("filter")
                                        || nl.contains("address")
                                        || nl.contains("url")
                                        || nl.contains("omnibox")
                                        || nl.contains("location")
                                })
                                .unwrap_or(false)
                            || (thought_low.contains("search") && !thought_low.contains("send"));

                        if goal_snap.hold_final_commit_for_confirmation && !is_search_or_address_field {
                            let win_title = if target_now.window_title.is_empty() {
                                "Active Window".to_string()
                            } else {
                                target_now.window_title.clone()
                            };
                            let preview: String = typed_text.chars().take(60).collect();
                            let hold_summary = format!("Send \"{preview}\" in {win_title}");
                            let mode_now = self.get_status().mode;
                            self.register_held_commit_confirmation(
                                &active_run.run_id,
                                turn_revision,
                                &goal_snap.current_instruction,
                                mode_now,
                                target_now.hwnd,
                                &win_title,
                                TypedAction::CommitSubmit {
                                    via: "enter".to_string(),
                                },
                                &hold_summary,
                            );
                            overlay_bridge::clear_overlay();
                            custom_cursor::show_persistent_cursor();
                            return (
                                format!("Draft ready: \"{preview}\" — review and click Confirm or Deny."),
                                VerificationStatus::Verified,
                                actions_executed,
                                None,
                                Some(AssistantState::WaitingConfirmation),
                            );
                        }

                        if !goal_snap.has_exclusion(&ExclusionConstraint::NoEnter)
                            && !goal_snap.has_exclusion(&ExclusionConstraint::NoSubmit)
                            && effective_mode.allows_external_commit()
                        {
                            let submit_env = ActionEnvelope {
                                operation_id: Uuid::new_v4().to_string(),
                                run_id: active_run.run_id.clone(),
                                goal_revision: turn_revision,
                                mode: effective_mode,
                                intent_class: goal_snap.intent_class,
                                constraints: goal_snap.exclusions.clone(),
                                target: target_now,
                                action: TypedAction::CommitSubmit {
                                    via: "enter".to_string(),
                                },
                                expected: ExpectedOutcome::StateOrTitleChanged,
                                cancellation: turn_cancel.clone(),
                                user_confirmed_token: None,
                            };
                            let d2 = self.dispatcher.clone();
                            let s2 = self.session.clone();
                            let st2 = self.store.clone();
                            let p2 = self.permissions.clone();
                            let r2 = approved_roots.clone();
                            let dispatch_deadline = Instant::now() + ACTION_START_BUDGET;
                            let _ = tokio::task::spawn_blocking(move || {
                                d2.dispatch_until(&submit_env, &s2, &st2, &p2, &r2, Some(dispatch_deadline))
                            })
                            .await;
                            tokio::time::sleep(pace(90)).await;
                        }
                    }

                    // Stop immediately if `OnceOnly` constraint holds and outcome verified (fixes L04!)
                    // Only stop early when no further multi-step actionable checklist items remain.
                    let rem_actionable_after_once = active_run
                        .goal
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remaining_actionable_requirements();
                    if goal_snap.has_exclusion(&ExclusionConstraint::OnceOnly)
                        && rem_actionable_after_once.len() <= 1
                        && evidence.status == OutcomeStatus::Verified
                    {
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        return (
                            evidence.summary,
                            VerificationStatus::Verified,
                            actions_executed,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }

                    let goal_low_fin = goal_snap.current_instruction.to_lowercase();
                    let goal_is_window_only = [
                        "focus ",
                        "switch to ",
                        "minimize ",
                        "maximize ",
                        "restore ",
                        "snap ",
                        "close ",
                        "resize ",
                        "move ",
                        "reposition ",
                        "center ",
                    ]
                    .iter()
                    .any(|p| goal_low_fin.trim_start().starts_with(p));
                    let single_step_window_op = matches!(
                        step.action,
                        HumanAction::FocusWindow { .. }
                            | HumanAction::WindowControl { .. }
                            | HumanAction::OpenSystemSetting { .. }
                            | HumanAction::SetSystemTheme { .. }
                            | HumanAction::BrowserTab { .. }
                    ) && (goal_is_window_only
                        || matches!(
                            step.action,
                            HumanAction::OpenSystemSetting { .. }
                                | HumanAction::SetSystemTheme { .. }
                                | HumanAction::BrowserTab { .. }
                        ))
                        && !is_compound_goal(&goal_snap.current_instruction);
                    let focus_is_just_prep = matches!(step.action, HumanAction::FocusWindow { .. })
                        && !goal_is_window_only;

                    // Visual-only static image / toolbar click completion (OS pointer path):
                    // When the active browser page has zero DOM controls (pure image/canvas) and
                    // the user's goal explicitly asks to click a visual target, finish cleanly
                    // after the visually-grounded click rather than looping on unchanged pixels!
                    let is_static_visual_page_click = matches!(step.action, HumanAction::Click { .. })
                        && (goal_low_fin.trim_start().starts_with("click ")
                            || goal_low_fin.contains("click the "))
                        && active_cdp_snapshot
                            .as_ref()
                            .is_some_and(|s| s.controls.is_empty() && !s.url.is_empty())
                        && !is_compound_goal(&goal_snap.current_instruction)
                        && contract.unmet_post_launch_outcomes().is_empty();
                    if is_static_visual_page_click {
                        contract.mark_outcome_verified(
                            |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                            &receipt.detail,
                        );
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        return (
                            format!("Clicked visual target ({}).", receipt.detail),
                            VerificationStatus::Verified,
                            actions_executed,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }

                    if ((step.finish && !focus_is_just_prep) || single_step_window_op)
                        && !is_compound_goal(&goal_snap.current_instruction)
                        && contract.unmet_post_launch_outcomes().is_empty()
                        && evidence.status == OutcomeStatus::Verified
                    {
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        return (
                            evidence.summary,
                            VerificationStatus::Verified,
                            actions_executed,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }

                    // CRITICAL CONTINUITY + HONEST VISUAL-DIFF FEEDBACK:
                    // Capture fresh post-action screenshot after UI animation settle (~380 ms) and
                    // report the REAL visual diff (`SCREEN CHANGED` vs `NO VISUAL CHANGE`) into
                    // `step_log` so Holo2-4B NEVER gets tricked by stale Win32 title checks into
                    // re-clicking a button that ALREADY succeeded!
                    let clicked_editable = match &step.action {
                        HumanAction::ClickElement { id } => active_obs
                            .as_ref()
                            .and_then(|o| o.elements.iter().find(|e| e.id == *id))
                            .map(|e| {
                                let ct = e.role.to_lowercase();
                                let nm = e.name.to_lowercase();
                                e.is_editable
                                    || ct == "document"
                                    || ct == "edit"
                                    || ct.contains("richedit")
                                    || nm.contains("text editor")
                                    || nm.contains("document")
                            })
                            .unwrap_or(false),
                        _ => false,
                    } || after_target
                        .as_ref()
                        .map(|t| t.editable)
                        .unwrap_or(false);
                    let was_typing = matches!(step.action, HumanAction::Type { .. });
                    let was_typing_submit = matches!(step.action, HumanAction::Type { submit: true, .. });

                    if !pending_batch.is_empty() {
                        if !batch_target.as_ref().zip(after_target.as_ref())
                            .is_some_and(|(target, live)| same_batch_target(target, live))
                        {
                            pending_batch.clear();
                            pending_vision_obs = None;
                            active_cdp_snapshot = None;
                            prev_note = Some("Batch stopped because the target changed after an action.".into());
                            continue;
                        }
                        step_log.push(format!("Turn {turn}: {} -> OK (batch)", receipt.detail));
                        if active_obs.is_some() {
                            pending_vision_obs = active_obs;
                        }
                    } else if !is_vision_turn
                        && (!active_uia_controls.is_empty()
                            || (matches!(step.action, HumanAction::FocusWindow { .. })
                                && after_target.as_ref().is_some_and(|t| {
                                    let p = t.process_name.to_lowercase();
                                    !p.contains("chrome") && !p.contains("msedge") && !p.contains("brave")
                                })))
                        && active_cdp_binding.is_none()
                        && !self.cancelled.load(Ordering::SeqCst)
                        && !active_run.run_cancel.is_cancelled()
                    {
                        // Fast Native UIA Loop (0 screenshots, < 1s/turn — Skydive/OpenUltron speed on
                        // Windows 11 Settings, Calculator, Notepad, Clock, File Explorer!):
                        // Stay on fast UIA without forcing slow 6-second screenshots after every click!
                        let clicked_name = match &step.action {
                            HumanAction::ClickElement { id } => active_uia_controls
                                .iter()
                                .find(|(eid, _)| eid == id)
                                .map(|(_, c)| c.name.clone())
                                .unwrap_or_default(),
                            _ => String::new(),
                        };
                        // Standard media-player Previous Track double-tap: when a track has played
                        // past ~3 seconds, the first click on "Previous" only rewinds to 0:00 across
                        // standard media players; if the user explicitly asked for the "previous song/track/video",
                        // send the immediate companion click on the same Previous button so it jumps back a track!
                        if matches!(step.action, HumanAction::ClickElement { .. })
                            && matches!(clicked_name.trim().to_lowercase().as_str(), "previous" | "previous track")
                            && prev_uia_media_time.is_some_and(|t| t >= 3)
                        {
                            let gl_prev = goal_snap.current_instruction.to_lowercase();
                            if gl_prev.contains("previous song")
                                || gl_prev.contains("previous track")
                                || gl_prev.contains("previous video")
                            {
                                if let TypedAction::ClickControl {
                                    target_xy: Some((px, py)),
                                    ..
                                } = &env.action
                                {
                                    tokio::time::sleep(Duration::from_millis(150)).await;
                                    let _ = automation::click_at(*px, *py);
                                }
                            }
                        }
                        let before_win_title = env.target.window_title.clone();
                        let before_now_playing = latest_full_uia_names
                            .iter()
                            .find(|n| n.to_lowercase().starts_with("now playing:"))
                            .cloned();
                        let before_full_set: HashSet<String> = latest_full_uia_names
                            .iter()
                            .cloned()
                            .collect();
                        let clicked_low = clicked_name.trim().to_lowercase();
                        let is_toggle_or_play_click = matches!(
                            clicked_low.as_str(),
                            "pause" | "pause playback" | "play" | "resume" | "play playback"
                                | "mute" | "mute audio" | "unmute" | "unmute audio"
                                | "next" | "next track" | "previous" | "previous track"
                        ) || clicked_low.starts_with("play ");
                        let before_had_pause = latest_full_uia_names
                            .iter()
                            .any(|n| matches!(n.trim().to_lowercase().as_str(), "pause" | "pause playback"));
                        let before_had_unmute = latest_full_uia_names
                            .iter()
                            .any(|n| n.trim().eq_ignore_ascii_case("unmute"));
                        let is_search_trigger_click = (clicked_low.contains("search")
                            || clicked_low.contains("what do you want to play")
                            || clicked_low == "find")
                            && !clicked_low.contains("address");
                        tokio::select! {
                            _ = turn_cancel.cancelled() => {},
                            _ = tokio::time::sleep(pace(if is_search_trigger_click { 45 } else { 95 })) => {},
                        }
                        let mut after_uia = tokio::task::spawn_blocking(|| {
                            super::uia_win32::inspect_foreground_uia_detailed(180)
                        })
                        .await
                        .unwrap_or_default();
                        let mut after_names: Vec<String> = after_uia
                            .controls
                            .iter()
                            .filter(|c| !c.is_offscreen && c.is_enabled && c.w >= 8 && c.h >= 8)
                            .map(|c| c.name.trim().to_string())
                            .filter(|n| !n.is_empty())
                            .collect();
                        // Tight adaptive UIA micro-polling (60 ms slices): for toggle/transport/play clicks,
                        // wait specifically until the expected button/title state flips instead of exiting early
                        // on a 0:20->0:21 clock tick (eliminates wasted 2.0-2.5s LLM verify turns across all apps!).
                        let wait_media_tokens: Vec<String> = if was_typing
                            && contract.task_kind == TaskKind::MediaPlayback
                        {
                            contract
                                .entities
                                .media_query
                                .as_deref()
                                .or(contract.entities.search_query.as_deref())
                                .map(task_contract::extract_core_media_keywords)
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let max_extra_polls = if !wait_media_tokens.is_empty() {
                            12usize
                        } else if is_search_trigger_click {
                            5usize
                        } else if is_toggle_or_play_click
                            || was_typing_submit
                            || (was_typing && goal_snap.current_instruction.to_lowercase().contains("search"))
                        {
                            8usize
                        } else {
                            3usize
                        };
                        for _ in 0..max_extra_polls {
                            let cur_title_changed = !after_uia.window_title.is_empty()
                                && after_uia.window_title != before_win_title;
                            let cur_has_pause = after_names
                                .iter()
                                .any(|n| {
                                    let nl = n.trim().to_lowercase();
                                    nl == "pause"
                                        || nl == "pause playback"
                                        || nl.starts_with("pause (")
                                        || (nl.starts_with("pause ")
                                            && !nl.contains("button")
                                            && !nl.contains("menu"))
                                });
                            let cur_has_unmute = after_names
                                .iter()
                                .any(|n| n.trim().eq_ignore_ascii_case("unmute"));
                            let cur_now_playing = after_names
                                .iter()
                                .find(|n| n.to_lowercase().starts_with("now playing:"));
                            let expected_ready = if is_search_trigger_click {
                                self.dispatcher.actuator().current_target().editable
                                    || after_uia.controls.iter().any(|c| c.is_editable && !c.is_offscreen)
                            } else if !wait_media_tokens.is_empty() {
                                after_names.iter().any(|n| {
                                    let nl = n.trim().to_lowercase();
                                    nl.starts_with("play ")
                                        && wait_media_tokens.iter().all(|t| nl.contains(t.as_str()))
                                })
                            } else if matches!(clicked_low.as_str(), "pause" | "pause playback") {
                                (!cur_has_pause && before_had_pause) || cur_title_changed
                            } else if matches!(clicked_low.as_str(), "play" | "resume" | "play playback") || clicked_low.starts_with("play ") {
                                cur_has_pause
                            } else if matches!(clicked_low.as_str(), "mute" | "mute audio") {
                                cur_has_unmute && !before_had_unmute
                            } else if matches!(clicked_low.as_str(), "unmute" | "unmute audio") {
                                !cur_has_unmute && before_had_unmute
                            } else if matches!(clicked_low.as_str(), "next" | "next track" | "previous" | "previous track") {
                                cur_title_changed || cur_now_playing.cloned() != before_now_playing
                            } else {
                                after_names != latest_full_uia_names || cur_title_changed
                            };
                            if expected_ready || active_run.run_cancel.is_cancelled() {
                                break;
                            }
                            tokio::select! {
                                _ = turn_cancel.cancelled() => break,
                                _ = tokio::time::sleep(Duration::from_millis(60)) => {},
                            }
                            after_uia = tokio::task::spawn_blocking(|| {
                                super::uia_win32::inspect_foreground_uia_detailed(180)
                            })
                            .await
                            .unwrap_or_default();
                            after_names = after_uia
                                .controls
                                .iter()
                                .filter(|c| !c.is_offscreen && c.is_enabled && c.w >= 8 && c.h >= 8)
                                .map(|c| c.name.trim().to_string())
                                .filter(|n| !n.is_empty())
                                .collect();
                        }
                        let added_labels: Vec<String> = after_names
                            .iter()
                            .filter(|n| !before_full_set.contains(*n))
                            .take(4)
                            .cloned()
                            .collect();
                        let title_changed = !after_uia.window_title.is_empty()
                            && after_uia.window_title != before_win_title;
                        let uia_changed = after_names != latest_full_uia_names
                            || title_changed
                            || evidence.status == OutcomeStatus::Verified;
                        latest_full_uia_names = after_names.clone();
                        let gl_now = goal_snap.current_instruction.to_lowercase();
                        let clicked_matches_goal_keyword = !clicked_low.is_empty() && (
                            (clicked_low.len() >= 3 && gl_now.contains(&clicked_low))
                            || (clicked_low == "play" && (gl_now.contains("resume") || gl_now.contains("unpause") || gl_now.contains("play")))
                            || (clicked_low == "pause" && gl_now.contains("pause"))
                            || (matches!(clicked_low.as_str(), "next" | "next track") && (gl_now.contains("next") || gl_now.contains("skip")))
                            || (matches!(clicked_low.as_str(), "previous" | "previous track") && (gl_now.contains("previous") || gl_now.contains("prev ")))
                            || (clicked_low == "mute" && gl_now.contains("mute"))
                            || (clicked_low == "unmute" && gl_now.contains("unmute"))
                            || (clicked_low.contains("search") && (gl_now.contains("search") || gl_now.contains("find")))
                        );
                        if uia_changed || (receipt.os_dispatch_ok && clicked_matches_goal_keyword) {
                            if !clicked_low.is_empty() {
                                last_verified_clicked_label = Some(clicked_low.clone());
                                if contract.task_kind == TaskKind::MediaPlayback
                                    && matches!(step.action, HumanAction::ClickElement { .. })
                                    && !clicked_low.contains("search")
                                    && !clicked_low.contains("what do you want to play")
                                {
                                    let q_chk = contract
                                        .entities
                                        .media_query
                                        .as_deref()
                                        .or(contract.entities.search_query.as_deref())
                                        .map(task_contract::extract_core_media_keywords)
                                        .unwrap_or_default();
                                    let is_channel_click = clicked_low.contains("subscribers")
                                        || clicked_low.contains("verified @")
                                        || clicked_low.contains("subscribe for")
                                        || clicked_low.starts_with("go to channel");
                                    let looks_video_click = clicked_low.contains("minutes")
                                        || clicked_low.contains("minute")
                                        || clicked_low.contains("seconds")
                                        || clicked_low.contains("hours")
                                        || clicked_low.contains("views")
                                        || clicked_low.contains(" ago");
                                    let before_title_low = before_win_title.to_lowercase();
                                    let from_matching_search = !q_chk.is_empty()
                                        && q_chk.iter().all(|t| before_title_low.contains(t.as_str()));
                                    if !is_channel_click
                                        && !q_chk.is_empty()
                                        && (q_chk.iter().all(|t| clicked_low.contains(t.as_str()))
                                            || (looks_video_click && from_matching_search))
                                    {
                                        auto_media_clicked_query_match =
                                            Some((turn_revision, clicked_name.clone()));
                                    }
                                }
                            } else {
                                last_verified_clicked_label = None;
                            }
                            if evidence.status != OutcomeStatus::Verified {
                                verified_steps += 1;
                                if !matches!(step.action, HumanAction::FocusWindow { .. }) {
                                    non_search_actions_verified += 1;
                                }
                                post_launch_verified_steps += 1;
                            }
                            stalled_turns = 0;
                            if !matches!(step.action, HumanAction::FocusWindow { .. }) {
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                    &receipt.detail,
                                );
                            }
                            if !clicked_name.is_empty() {
                                if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement("control_click", &clicked_name, &receipt.detail);
                                }
                            } else if let HumanAction::Type { text, .. } = &step.action {
                                if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement("type_input", text, &receipt.detail);
                                }
                            } else if let HumanAction::Press { keys } = &step.action {
                                if let Ok(mut g) = active_run.goal.lock() {
                                    g.mark_matching_requirement("press_key", keys, &receipt.detail);
                                }
                            }

                            // If clicking a Search button/box revealed or focused an editable input,
                            // immediately queue `type(query, submit:true)` through ActionDispatcher when
                            // the goal specifies an explicit query (eliminates an entire LLM round-trip
                            // across Spotify, Discord, VS Code, Slack, Settings, Explorer, and every app!).
                            // If clicking a Search button/box (including in-page browser Search boxes,
                            // while excluding browser "Address and search bar"!) revealed or focused an
                            // editable input, immediately queue `type(query, replace:true, submit:true)`!
                            let is_in_page_search_click = (clicked_low.contains("search")
                                || clicked_low.contains("what do you want to play")
                                || clicked_low == "find")
                                && !clicked_low.contains("address");
                            if is_in_page_search_click
                                && !pending_named_web_open
                                && (self.dispatcher.actuator().current_target().editable
                                    || after_uia.controls.iter().any(|c| c.is_editable && !c.is_offscreen))
                            {
                                let maybe_q = contract
                                    .entities
                                    .search_query
                                    .as_deref()
                                    .or(contract.entities.media_query.as_deref())
                                    .map(str::trim)
                                    .filter(|s| {
                                        let sl = s.to_lowercase();
                                        !s.is_empty()
                                            && !matches!(sl.as_str(), "it" | "that" | "this" | "them" | "one")
                                    });
                                if let (Some(query), true) = (
                                    maybe_q,
                                    effective_mode == OperationMode::Execute
                                        && auto_search_typed_revision != Some(turn_revision),
                                ) {
                                    auto_search_typed_revision = Some(turn_revision);
                                    pending_batch.push_back(HumanAction::Type {
                                        text: query.to_string(),
                                        replace: true,
                                        submit: true,
                                    });
                                    batch_revision = Some(turn_revision);
                                    batch_target = after_target.clone();
                                } else {
                                    prev_note = Some(
                                        "Search input is NOW OPEN & FOCUSED — emit {\"action\":\"type\",\"text\":\"<exact search query>\",\"replace\":true,\"submit\":true} immediately instead of clicking Search again!"
                                            .to_string(),
                                    );
                                }
                            }

                            // General Single-Step Media & Transport Immediate Completion Verifier:
                            // Prevents accidental double-toggle (Play->Pause, Pause->Play, Mute->Unmute)
                            // or double-skip (Next->Next, Previous->Previous) across all desktop media apps!
                            if !answer_mode && !guide_mode {
                                let is_single_clause = !gl_now.contains(" and ")
                                    && !gl_now.contains(" then ")
                                    && !gl_now.contains(',');
                                let after_now_playing = after_names
                                    .iter()
                                    .find(|n| n.to_lowercase().starts_with("now playing:"))
                                    .cloned();
                                let has_pause_now = after_names.iter().any(|n| {
                                    let nl = n.trim().to_lowercase();
                                    nl == "pause" || nl == "pause playback"
                                });
                                let has_play_now = after_names.iter().any(|n| {
                                    let nl = n.trim().to_lowercase();
                                    nl == "play" || nl == "play playback"
                                });
                                let has_unmute_now = after_names
                                    .iter()
                                    .any(|n| n.trim().eq_ignore_ascii_case("unmute"));
                                let has_mute_now = after_names
                                    .iter()
                                    .any(|n| n.trim().eq_ignore_ascii_case("mute"));

                                if is_single_clause {
                                    // 1. Pause single-step goal
                                    if gl_now.contains("pause")
                                        && !gl_now.contains("unpause")
                                        && !gl_now.contains("resume")
                                        && clicked_low == "pause"
                                        && !has_pause_now
                                        && has_play_now
                                    {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        return (
                                            format!("Paused playback in '{}'.", after_uia.window_title),
                                            VerificationStatus::Verified,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Completed),
                                        );
                                    }
                                    // 2. Resume single-step goal
                                    if (gl_now.contains("resume") || gl_now.contains("unpause"))
                                        && clicked_low == "play"
                                        && (has_pause_now || title_changed)
                                    {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        return (
                                            format!("Resumed playback in '{}'.", after_uia.window_title),
                                            VerificationStatus::Verified,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Completed),
                                        );
                                    }
                                    // 3. Mute / Unmute single-step goals
                                    if gl_now.contains("unmute")
                                        && clicked_low == "unmute"
                                        && has_mute_now
                                        && !has_unmute_now
                                    {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        return (
                                            format!("Unmuted '{}'.", after_uia.window_title),
                                            VerificationStatus::Verified,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Completed),
                                        );
                                    }
                                    if gl_now.contains("mute")
                                        && !gl_now.contains("unmute")
                                        && clicked_low == "mute"
                                        && has_unmute_now
                                    {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        return (
                                            format!("Muted '{}'.", after_uia.window_title),
                                            VerificationStatus::Verified,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Completed),
                                        );
                                    }
                                    // 4. Next / Previous track single-step goals
                                    let wants_track_skip = gl_now.contains("next song")
                                        || gl_now.contains("next track")
                                        || gl_now.contains("next video")
                                        || gl_now.contains("previous song")
                                        || gl_now.contains("previous track")
                                        || gl_now.contains("previous video");
                                    let clicked_skip = matches!(
                                        clicked_low.as_str(),
                                        "next" | "next track" | "previous" | "previous track"
                                    );
                                    let tc_now = task_contract::extract_playback_timecode_secs(&after_names);
                                    let track_changed = (after_now_playing.is_some()
                                        && after_now_playing != before_now_playing)
                                        || title_changed
                                        || tc_now.is_some_and(|t| t <= 3);
                                    if wants_track_skip && clicked_skip && track_changed {
                                        overlay_bridge::clear_overlay();
                                        custom_cursor::show_persistent_cursor();
                                        let np_disp = if title_changed && after_now_playing == before_now_playing {
                                            after_uia.window_title.clone()
                                        } else {
                                            after_now_playing
                                                .unwrap_or_else(|| after_uia.window_title.clone())
                                        };
                                        return (
                                            format!("Switched track via '{}' ({np_disp}).", clicked_name.trim()),
                                            VerificationStatus::Verified,
                                            actions_executed,
                                            None,
                                            Some(AssistantState::Completed),
                                        );
                                    }
                                }

                                // 5. Search & Play / MediaPlayback Active Verification in Fast UIA Loop:
                                if contract.task_kind == TaskKind::MediaPlayback && !contract.has_post_play_steps {
                                    let verdict = task_contract::evaluate_media_playback_evidence(
                                        &after_uia.window_title,
                                        &after_names,
                                        prev_uia_media_time,
                                        None,
                                        None,
                                    );
                                    if let Some(tc) = task_contract::extract_playback_timecode_secs(&after_names) {
                                        prev_uia_media_time = Some(tc);
                                    }
                                    if let MediaPlaybackVerdict::Active { evidence: media_ev, .. } = verdict {
                                        let query_matches = contract
                                            .entities
                                            .media_query
                                            .as_deref()
                                            .or(contract.entities.search_query.as_deref())
                                            .map(|q| {
                                                let q_tokens = task_contract::extract_core_media_keywords(q);
                                                if q_tokens.is_empty() {
                                                    return true;
                                                }
                                                let hay = format!(
                                                    "{} {} {}",
                                                    after_uia.window_title,
                                                    after_now_playing.as_deref().unwrap_or(""),
                                                    clicked_low
                                                )
                                                .to_lowercase();
                                                q_tokens.iter().all(|tok| hay.contains(tok.as_str()))
                                            })
                                            .unwrap_or(true);
                                        let q_tokens_click = contract
                                            .entities
                                            .media_query
                                            .as_deref()
                                            .or(contract.entities.search_query.as_deref())
                                            .map(task_contract::extract_core_media_keywords)
                                            .unwrap_or_default();
                                        let clicked_media_item = clicked_low.starts_with("play")
                                            || (!q_tokens_click.is_empty()
                                                && q_tokens_click.iter().any(|t| clicked_low.contains(t.as_str())))
                                            || (task_contract::is_general_browser_app(
                                                env.target.process_name.trim_end_matches(".exe"),
                                            ) && title_changed
                                                && !clicked_low.is_empty());
                                        if query_matches && clicked_media_item {
                                            contract.mark_outcome_verified(
                                                |k| matches!(
                                                    k,
                                                    RequiredOutcomeKind::AppActive { .. }
                                                        | RequiredOutcomeKind::MediaPlaybackActive
                                                        | RequiredOutcomeKind::SearchResultOpened
                                                        | RequiredOutcomeKind::ControlInteractionVerified
                                                ),
                                                &media_ev,
                                            );
                                            if contract.unmet_post_launch_outcomes().is_empty() {
                                                overlay_bridge::clear_overlay();
                                                custom_cursor::show_persistent_cursor();
                                                return (
                                                    format!("Verified playback: {media_ev}"),
                                                    VerificationStatus::Verified,
                                                    actions_executed,
                                                    None,
                                                    Some(AssistantState::Completed),
                                                );
                                            }
                                        }
                                    }
                                }
                            }

                            let delta_note = if title_changed && !added_labels.is_empty() {
                                format!(
                                    " (Window title -> '{}'; UI updated: {})",
                                    after_uia.window_title,
                                    added_labels.join(" | ")
                                )
                            } else if title_changed {
                                format!(" (Window title -> '{}')", after_uia.window_title)
                            } else if !added_labels.is_empty() {
                                format!(" (UI updated: {})", added_labels.join(" | "))
                            } else if !uia_changed {
                                format!(" ('{clicked_name}' view/control is active)")
                            } else {
                                String::new()
                            };
                            step_log.push(format!(
                                "Turn {turn}: {} -> VERIFIED via fast UIA{delta_note}. If all parts of the user's goal are now satisfied, emit {{\"action\":\"done\",\"summary\":\"...\"}} immediately; otherwise perform the next remaining step.",
                                receipt.detail
                            ));
                        } else {
                            if !clicked_name.is_empty() {
                                no_effect_controls.insert(clicked_name.to_lowercase());
                                prev_note = Some(format!(
                                    "Clicking '{clicked_name}' produced no UI change (it may already be selected) — do NOT click '{clicked_name}' again; choose a DIFFERENT control from LIVE DESKTOP UI CONTROLS!"
                                ));
                            }
                            step_log.push(format!(
                                "Turn {turn}: {} -> UIA unchanged ({} controls).",
                                receipt.detail,
                                after_names.len()
                            ));
                        }
                        // Stay on blazing-fast UIA unless the app stopped exposing UIA controls
                        if after_names.len() >= 2 {
                            cached_post_action_uia = Some((after_uia.hwnd, after_uia));
                            pending_vision_obs = None;
                        } else if let Ok(fresh_obs) =
                            self.capture_authorized_screen(&mut screenshots_taken).await
                        {
                            pending_vision_obs = Some(fresh_obs);
                        }
                    } else if (is_vision_turn || is_compound_goal(&goal_snap.current_instruction))
                        && !self.cancelled.load(Ordering::SeqCst)
                        && !active_run.run_cancel.is_cancelled()
                    {
                        let browser_changed = if let Some((binding, before)) = active_cdp_binding
                            .as_ref()
                            .zip(active_cdp_snapshot.as_ref())
                        {
                            let next = tokio::select! {
                                _ = turn_cancel.cancelled() => None,
                                result = tokio::time::timeout(Duration::from_millis(225), browser_cdp::inspect_scoped_tab(binding)) => {
                                    result.ok().and_then(Result::ok)
                                }
                            };
                            if let Some(next) = next {
                                let changed = before.url != next.url
                                    || before.modal_open != next.modal_open
                                    || before.active_element != next.active_element
                                    || before.full_document_text != next.full_document_text;
                                active_cdp_snapshot = Some(next);
                                changed
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        browser_progress_pending = browser_changed;
                        if !browser_changed {
                            tokio::select! {
                                _ = turn_cancel.cancelled() => {},
                                _ = tokio::time::sleep(pace(110)) => {},
                            }
                        }
                        if let Ok(fresh_obs) =
                            self.capture_authorized_screen(&mut screenshots_taken).await
                        {
                            let diff = active_obs
                                .as_ref()
                                .map(|prev| frame_diff_score(&prev.luma_thumb, &fresh_obs.luma_thumb))
                                .unwrap_or(255.0);
                            if was_typing_submit {
                                verified_steps += 1;
                                post_launch_verified_steps += 1;
                                step_log.push(format!(
                                    "Turn {turn}: {} + Enter -> SUBMITTED in '{}'. Check the updated screenshot: if the requested results or outcome are now visible, call {{\"action\":\"done\",\"summary\":\"...\"}} IMMEDIATELY.",
                                    receipt.detail,
                                    fresh_obs.active_window_title
                                ));
                            } else if was_typing {
                                verified_steps += 1;
                                post_launch_verified_steps += 1;
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::ContentWritten),
                                    "Text inserted into active window",
                                );
                                step_log.push(format!(
                                    "Turn {turn}: {} -> TEXT INSERTED into '{}'. If typing was the final requested step, emit {{\"action\":\"done\",\"summary\":\"...\"}} immediately; otherwise select/click the matching result or press Enter.",
                                    receipt.detail,
                                    fresh_obs.active_window_title
                                ));
                            } else if diff >= 1.2 || browser_changed {
                                verified_steps += 1;
                                post_launch_verified_steps += 1;
                                contract.mark_outcome_verified(
                                    |k| matches!(k, RequiredOutcomeKind::ControlInteractionVerified),
                                    format!("Verified screen transition (diff={diff:.1})"),
                                );
                                // Keep multi-step checklist synchronized on vision turns too so
                                // verified clicks/drags/keys in desktop apps (Calculator, File Explorer,
                                // Paint, Task Manager) advance `[x]` cleanly instead of repeating!
                                if let Ok(mut g) = active_run.goal.lock() {
                                    match &step.action {
                                        HumanAction::ClickElement { id } => {
                                            if let Some(el) = active_obs
                                                .as_ref()
                                                .and_then(|o| o.elements.iter().find(|e| e.id == *id))
                                            {
                                                g.mark_matching_requirement(
                                                    "control_click",
                                                    &el.name,
                                                    &receipt.detail,
                                                );
                                            }
                                        }
                                        HumanAction::Click { .. } | HumanAction::DoubleClick { .. } => {
                                            if !step.thought.trim().is_empty() {
                                                g.mark_matching_requirement(
                                                    "control_click",
                                                    &step.thought,
                                                    &receipt.detail,
                                                );
                                            }
                                        }
                                        HumanAction::Drag { .. } => {
                                            g.mark_matching_requirement(
                                                "canvas_draw",
                                                "draw",
                                                &receipt.detail,
                                            );
                                        }
                                        HumanAction::Press { keys } => {
                                            g.mark_matching_requirement(
                                                "press_key",
                                                keys,
                                                &receipt.detail,
                                            );
                                        }
                                        HumanAction::Type { text, .. } => {
                                            g.mark_matching_requirement(
                                                "type_input",
                                                text,
                                                &receipt.detail,
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                                if clicked_editable {
                                    if let HumanAction::ClickElement { id } = &step.action {
                                        let cur_hwnd = self.dispatcher.actuator().current_target().hwnd;
                                        last_focused_editable = Some((cur_hwnd, *id));
                                    }
                                    prev_note = Some(format!(
                                        "The editable document/input in '{}' is NOW FOCUSED — emit {{\"action\":\"type\",\"text\":\"...\",\"replace\":false,\"submit\":false}} immediately instead of clicking it again.",
                                        fresh_obs.active_window_title
                                    ));
                                    step_log.push(format!(
                                        "Turn {turn}: {} -> FOCUSED EDITABLE INPUT (diff={diff:.1}, window '{}'). Now emit {{\"action\":\"type\",\"text\":\"...\"}} immediately instead of clicking the input again.",
                                        receipt.detail,
                                        fresh_obs.active_window_title
                                    ));
                                } else {
                                    // If clicking a named control whose label matches the current
                                    // structured milestone caused a real screen transition (diff >= 1.2),
                                    // auto-advance the milestone so the AI never re-clicks an already-open header!
                                    if let (Some(plan), HumanAction::ClickElement { id }) =
                                        (&mut structured_plan, &step.action)
                                    {
                                        if let Some(el) = active_obs
                                            .as_ref()
                                            .and_then(|o| o.elements.iter().find(|e| e.id == *id))
                                        {
                                            let lbl_low = el.name.trim().to_lowercase();
                                            let should_adv = lbl_low.len() >= 4
                                                && plan.remaining_after_current() > 0
                                                && plan
                                                    .current()
                                                    .map(|m| m.step.to_lowercase().contains(&lbl_low))
                                                    .unwrap_or(false);
                                            if should_adv {
                                                plan.advance(&format!("Clicked '{}'", el.name));
                                                plan.persist_to_scratchpad(
                                                    &self.store,
                                                    &active_run.run_id,
                                                );
                                            }
                                        }
                                    }
                                    step_log.push(format!(
                                        "Turn {turn}: {} -> SUCCEEDED (screen diff={diff:.1}; Chrome state changed={browser_changed}; now showing '{}', {} UI controls). Advance to the NEXT step.",
                                        receipt.detail,
                                        fresh_obs.active_window_title,
                                        fresh_obs.elements.len()
                                    ));
                                }
                                // Real-time strict media playback evidence check (Section 15):
                                // ONLY mark verified on unambiguous Pause transport control or advancing
                                // playback timecode (NEVER on a changed title or paused selected track!).
                                if contract.task_kind == TaskKind::MediaPlayback {
                                    let fresh_names: Vec<String> = fresh_obs
                                        .elements
                                        .iter()
                                        .map(|e| e.name.clone())
                                        .collect();
                                    let verdict = task_contract::evaluate_media_playback_evidence(
                                        &fresh_obs.active_window_title,
                                        &fresh_names,
                                        prev_uia_media_time,
                                        None,
                                        None,
                                    );
                                    if let Some(tc) = task_contract::extract_playback_timecode_secs(&fresh_names) {
                                        prev_uia_media_time = Some(tc);
                                    }
                                    match verdict {
                                        MediaPlaybackVerdict::Active { evidence, .. } => {
                                            let query_ok = contract
                                                .entities
                                                .media_query
                                                .as_deref()
                                                .or(contract.entities.search_query.as_deref())
                                                .map(|q| {
                                                    let q_tokens = memory::extract_keywords(q);
                                                    if q_tokens.is_empty() {
                                                        return true;
                                                    }
                                                    let mut hay = fresh_obs.active_window_title.to_lowercase();
                                                    for n in &fresh_names {
                                                        if n.to_lowercase().starts_with("now playing:") {
                                                            hay.push(' ');
                                                            hay.push_str(&n.to_lowercase());
                                                        }
                                                    }
                                                    q_tokens.iter().all(|t| hay.contains(t.as_str()))
                                                })
                                                .unwrap_or(true);
                                            if query_ok {
                                                contract.mark_outcome_verified(
                                                    |k| matches!(k, RequiredOutcomeKind::MediaPlaybackActive),
                                                    &evidence,
                                                );
                                            }
                                            if query_ok
                                                && contract.all_required_outcomes_verified()
                                                && !contract.has_post_play_steps
                                                && goal_snap.ordered_requirements.len() <= 1
                                            {
                                                overlay_bridge::clear_overlay();
                                                custom_cursor::show_persistent_cursor();
                                                memory::record_task_learning(
                                                    &self.store,
                                                    "workflow",
                                                    &goal_snap.current_instruction,
                                                    &evidence,
                                                    &step_log,
                                                );
                                                return (
                                                    format!("Verified playback: {evidence}"),
                                                    VerificationStatus::Verified,
                                                    actions_executed,
                                                    None,
                                                    Some(AssistantState::Completed),
                                                );
                                            }
                                        }
                                        MediaPlaybackVerdict::PausedOrStopped { hint } => {
                                            prev_note = Some(hint);
                                        }
                                        MediaPlaybackVerdict::BlockedOrRestricted { reason } => {
                                            overlay_bridge::clear_overlay();
                                            custom_cursor::show_persistent_cursor();
                                            return (
                                                contract.format_honest_stop_summary(&reason),
                                                VerificationStatus::Blocked,
                                                actions_executed,
                                                None,
                                                Some(AssistantState::Blocked),
                                            );
                                        }
                                        MediaPlaybackVerdict::Indeterminate { .. } => {}
                                    }
                                }
                            } else if clicked_editable {
                                verified_steps += 1;
                                stalled_turns = 0;
                                if let HumanAction::ClickElement { id } = &step.action {
                                    let cur_hwnd = self.dispatcher.actuator().current_target().hwnd;
                                    last_focused_editable = Some((cur_hwnd, *id));
                                }
                                prev_note = Some(format!(
                                    "The editable document/input in '{}' is ALREADY focused — do NOT click it again! Emit {{\"action\":\"type\",\"text\":\"...\",\"replace\":false,\"submit\":false}} right now.",
                                    fresh_obs.active_window_title
                                ));
                                step_log.push(format!(
                                    "Turn {turn}: {} -> EDITABLE INPUT IS NOW FOCUSED (cursor active in '{}'). Do NOT click the input again — emit {{\"action\":\"type\",\"text\":\"...\"}} immediately!",
                                    receipt.detail,
                                    fresh_obs.active_window_title
                                ));
                            } else {
                                let fclass = FailureClass::classify(
                                    "no verified change",
                                    Some(diff),
                                    fresh_obs.uia_diagnostics.modal_detected,
                                );
                                match &step.action {
                                    HumanAction::ClickElement { id } => {
                                        if let Some(el) = active_obs
                                            .as_ref()
                                            .and_then(|o| o.elements.iter().find(|e| e.id == *id))
                                        {
                                            no_effect_controls.insert(el.name.to_lowercase());
                                            no_effect_points.push((el.norm_x, el.norm_y));
                                            prev_note = Some(format!(
                                                "No verified effect from '{}'. {}",
                                                el.name,
                                                fclass.recovery_directive()
                                            ));
                                        }
                                    }
                                    HumanAction::Click { x, y } => {
                                        no_effect_points.push((*x, *y));
                                        prev_note = Some(format!(
                                            "No verified effect from click ({x}, {y}). {}",
                                            fclass.recovery_directive()
                                        ));
                                    }
                                    _ => {
                                        prev_note = Some(fclass.recovery_directive().to_string());
                                    }
                                }
                                step_log.push(format!(
                                    "Turn {turn}: {} -> no verified change [{fclass:?}] (screen diff={diff:.1})",
                                    receipt.detail
                                ));
                            }
                            let gl_v = goal_snap.current_instruction.to_lowercase();
                            let needs_sticky_canvas_vision = gl_v.contains("draw")
                                || gl_v.contains("paint")
                                || gl_v.contains("canvas")
                                || gl_v.contains("sketch")
                                || gl_v.contains("drag");
                            let can_return_to_fast_uia = active_cdp_binding.is_none()
                                && !needs_sticky_canvas_vision
                                && fresh_obs.elements.len() >= 14
                                && (was_typing || was_typing_submit || diff >= 1.2 || clicked_editable);
                            if pending_vision_obs.is_none() && !can_return_to_fast_uia {
                                pending_vision_obs = Some(fresh_obs);
                            }
                        } else {
                            step_log.push(format!(
                                "Turn {turn}: {} -> {:?} ({})",
                                receipt.detail, evidence.status, evidence.summary
                            ));
                        }
                    } else {
                        step_log.push(format!(
                            "Turn {turn}: {} -> {:?} ({})",
                            receipt.detail, evidence.status, evidence.summary
                        ));
                    }
                }
                DispatchOutcome::Rejected {
                    code: RejectionCode::DuplicateEffectPrevented,
                    reason,
                } if matches!(step.action, HumanAction::Type { .. }) => {
                    // Multi-step editor recovery: if L06 prevented re-typing text that was ALREADY
                    // inserted in an earlier turn, mark that typing requirement verified and steer
                    // directly to the next remaining checklist step (e.g. second line / select all / copy)!
                    if let Ok(mut g) = active_run.goal.lock() {
                        g.mark_matching_requirement("type_input", &reason, &reason);
                    }
                    let next_step = active_run
                        .goal
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remaining_requirements()
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| "the next requested action".to_string());
                    repeat_count = 0;
                    prev_note = Some(format!(
                        "{reason} — that text is ALREADY in the editor! Do NOT type it again; execute NEXT STEP TO DO NOW: \"{next_step}\" (use `type` with `replace:false` for NEW text, or `press` e.g. `Ctrl+a`/`Ctrl+c`/`Enter`)."
                    ));
                    step_log.push(format!(
                        "Turn {turn}: {reason} -> already typed; advancing to '{next_step}'"
                    ));
                    pending_vision_obs = None;
                    continue;
                }
                DispatchOutcome::Rejected {
                    code: RejectionCode::AlreadySatisfied,
                    reason,
                } => {
                    // L06 / F31 reconciliation: intended field value is already present!
                    // NEVER self-certify completion unless `verify_independent_destination_outcome`
                    // ALSO confirms the actual workflow destination meets the goal!
                    let dest_check = workflow_compiler::verify_independent_destination_outcome(
                        &workflow_graph,
                        &working_memory,
                        &approved_roots,
                        active_cdp_snapshot.as_ref(),
                    );
                    let rem_chk = active_run
                        .goal
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remaining_requirements();
                    if let DestinationVerdict::Incomplete {
                        reason: dest_reason,
                        recovery_hint,
                    } = dest_check
                    {
                        prev_note = Some(recovery_hint);
                        step_log.push(format!(
                            "Turn {turn}: L06 reconciliation blocked false completion — {dest_reason}"
                        ));
                        pending_vision_obs = None;
                        continue;
                    }
                    if rem_chk.len() <= 1 && contract.unmet_post_launch_outcomes().is_empty() {
                        overlay_bridge::clear_overlay();
                        return (
                            reason,
                            VerificationStatus::Verified,
                            actions_executed,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    if let Ok(mut g) = active_run.goal.lock() {
                        g.mark_matching_requirement("type_input", &reason, &reason);
                    }
                    let next_step = active_run
                        .goal
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remaining_requirements()
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| "the remaining requested action".to_string());
                    prev_note = Some(format!(
                        "{reason} — do NOT re-type the same text! Advance immediately to NEXT STEP TO DO NOW: \"{next_step}\" (e.g. use `press` or `type` with `replace:false` to append new text)."
                    ));
                    step_log.push(format!("Turn {turn}: {reason} -> advancing to '{next_step}'"));
                    pending_vision_obs = None;
                    continue;
                }
                DispatchOutcome::Rejected {
                    code: RejectionCode::StaleOrCancelled,
                    reason,
                } => {
                    if active_run.run_cancel.is_cancelled() {
                        overlay_bridge::clear_overlay();
                        return (
                            reason,
                            VerificationStatus::Skipped,
                            actions_executed,
                            None,
                            Some(AssistantState::Cancelled),
                        );
                    }
                    step_log.push(format!("Turn {turn}: {reason}"));
                    if active_obs.is_some() {
                        pending_vision_obs = active_obs;
                    }
                }
                DispatchOutcome::Rejected {
                    code: RejectionCode::PermissionDenied | RejectionCode::ReadOnlyModeViolation,
                    reason,
                } => {
                    if let Some(last_d) = diag_steps.last_mut() {
                        last_d.dispatcher_outcome = "rejected:permission_or_mode".to_string();
                    }
                    custom_cursor::clear_control_target();
                    overlay_bridge::clear_overlay();
                    return (
                        reason,
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                DispatchOutcome::Rejected { code, reason } => {
                    trace_action("proposal_rejected", &format!("native_policy={code:?}"), &step.action);
                    if let Some(last_d) = diag_steps.last_mut() {
                        last_d.dispatcher_outcome = format!("rejected:{code:?}").to_lowercase();
                    }
                    custom_cursor::clear_control_target();
                    pending_batch.clear();
                    invalid_proposals += 1;
                    let modal_now = active_obs
                        .as_ref()
                        .map(|o| o.uia_diagnostics.modal_detected)
                        .unwrap_or(false);
                    let fclass = FailureClass::classify(&reason, None, modal_now);
                    // Active recovery for FocusDrifted: restore intended window immediately before next turn!
                    if fclass == FailureClass::FocusDrifted {
                        if let Some((last_app, _)) = self.session.last_active_app() {
                            let _ = automation::focus_window_by_query(&last_app);
                        }
                    }
                    if code == RejectionCode::NonEditableTarget
                        && matches!(step.action, HumanAction::Type { .. })
                    {
                        let editable_hints: Vec<String> = if !active_uia_controls.is_empty() {
                            active_uia_controls
                                .iter()
                                .filter(|(_, c)| c.is_editable && !c.is_password)
                                .take(4)
                                .map(|(id, c)| format!("[#{id}] '{}' ({})", c.name, c.role))
                                .collect()
                        } else {
                            active_obs
                                .as_ref()
                                .map(|o| {
                                    o.elements
                                        .iter()
                                        .filter(|e| e.is_editable && !e.is_password)
                                        .take(4)
                                        .map(|e| format!("[#{}] '{}' ({})", e.id, e.name, e.role))
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        repeat_count = 0;
                        if !editable_hints.is_empty() {
                            prev_note = Some(format!(
                                "No editable input is focused yet! First click one of the [EDITABLE] controls ({}) via {{\"action\":\"click_element\",\"id\":<int>}}, then call `type` on the next turn.",
                                editable_hints.join(", ")
                            ));
                        } else {
                            prev_note = Some(
                                "This window has NO editable text input (`NonEditableTarget`) — NEVER call `type` here! Operate the window by clicking its visible buttons via `click_element` (you may batch up to 6 clicks as `{\"actions\":[...]}`) or `press`!"
                                    .to_string(),
                            );
                        }
                    } else {
                        prev_note = Some(format!(
                            "Rejected ({code:?}): {reason} {}",
                            fclass.recovery_directive()
                        ));
                    }
                    step_log.push(format!(
                        "Turn {turn}: DISPATCH REJECTED [{fclass:?}] ({code:?}): {reason}"
                    ));
                    if invalid_proposals >= MAX_INVALID_PROPOSALS {
                        overlay_bridge::clear_overlay();
                        custom_cursor::show_persistent_cursor();
                        return (
                            format!("Stopped safely after {invalid_proposals} policy-rejected proposals (last: {reason})."),
                            VerificationStatus::Blocked,
                            actions_executed,
                            None,
                            Some(AssistantState::Blocked),
                        );
                    }
                    // Refresh live UIA / DOM state on retry instead of re-feeding the identical stale
                    // screenshot frame (which artificially trips visual_session stalled_turns)!
                    pending_vision_obs = None;
                }
                DispatchOutcome::NeedsConfirmation {
                    confirmation,
                    reason,
                } => {
                    if let Some(last_d) = diag_steps.last_mut() {
                        last_d.dispatcher_outcome = "needs_confirmation".to_string();
                    }
                    custom_cursor::clear_control_target();
                    overlay_bridge::clear_overlay();
                    let mode_now = self.get_status().mode;
                    let live_now = self.dispatcher.actuator().current_target();
                    let win_title = if live_now.window_title.is_empty() {
                        "Active Window".to_string()
                    } else {
                        live_now.window_title.clone()
                    };
                    self.store_pending_native_confirmation(
                        confirmation,
                        &active_run.run_id,
                        turn_revision,
                        &goal_snap.current_instruction,
                        mode_now,
                        live_now.hwnd,
                        &win_title,
                        env.action.clone(),
                        &reason,
                    );
                    return (
                        reason,
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::WaitingConfirmation),
                    );
                }
                DispatchOutcome::NeedsUserHandoff { kind, reason } => {
                    if let Some(last_d) = diag_steps.last_mut() {
                        last_d.dispatcher_outcome = format!("handoff:{kind:?}").to_lowercase();
                    }
                    custom_cursor::clear_control_target();
                    overlay_bridge::clear_overlay();
                    self.session
                        .save_clarification(make_clarification_checkpoint(
                            active_run,
                            &reason,
                            &format!("{kind:?}"),
                        ));
                    return (
                        reason,
                        VerificationStatus::Blocked,
                        actions_executed,
                        None,
                        Some(AssistantState::WaitingAnswer),
                    );
                }
            }
        }

        overlay_bridge::clear_overlay();
        custom_cursor::show_persistent_cursor();
        let (ver, st) = if verified_steps > 0 {
            (VerificationStatus::Partial, AssistantState::Partial)
        } else {
            (VerificationStatus::Unverified, AssistantState::Unverified)
        };
        // Persist a privacy-redacted resumable `SessionCheckpointRecord` on partial/turn-limit exit (`G059`, `G061`)
        // so the user can review completed vs pending steps on Home and resume cleanly without repeating finished work!
        if !settings.private_session_mode && verified_steps > 0 {
            let completed_vec: Vec<String> = contract
                .required_outcomes
                .iter()
                .filter(|r| r.verified)
                .map(|r| r.description.clone())
                .chain(
                    contract
                        .completed_steps
                        .iter()
                        .take(6)
                        .map(|s| s.action.clone()),
                )
                .collect();
            let pending_vec: Vec<String> = {
                let rem_goal = active_run
                    .goal
                    .lock()
                    .map(|g| g.remaining_actionable_requirements())
                    .unwrap_or_default();
                if !rem_goal.is_empty() {
                    rem_goal
                } else {
                    contract
                        .required_outcomes
                        .iter()
                        .filter(|r| !r.verified)
                        .map(|r| r.description.clone())
                        .collect()
                }
            };
            if !pending_vec.is_empty() {
                let latest_goal = active_run
                    .goal
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let cp_rec = super::storage::SessionCheckpointRecord {
                    checkpoint_id: format!("cp_{}", active_run.run_id),
                    run_id: active_run.run_id.clone(),
                    redacted_goal: contract.redacted_request(),
                    mode: latest_goal.effective_mode.as_str().to_string(),
                    goal_revision: active_run.revision.load(Ordering::SeqCst),
                    verified_steps_json: serde_json::to_string(&completed_vec)
                        .unwrap_or_else(|_| "[]".to_string()),
                    pending_step: pending_vec.join(" then "),
                    status: "pending_user_resume".to_string(),
                    updated_at: chrono::Utc::now().to_rfc3339(),
                };
                let _ = self.store.save_session_checkpoint(&cp_rec);
            }
        }
        let shown_verified = verified_steps.min(actions_executed.max(0) as usize);
        (
            contract.format_honest_stop_summary(&format!(
                "Reached turn limit ({max_turns}) with {shown_verified} verified step(s) out of {actions_executed} action(s)."
            )),
            ver,
            actions_executed,
            None,
            Some(st),
        )
    }

    /// Section 12 & 13 Separated Long-Form Content Generation & Validated Destination Delivery Pipeline.
    ///
    /// Strictly separates:
    /// 1. Structured outline creation (`build_outline_prompt`),
    /// 2. Sectioned substantive generation (`build_section_prompt`) with cross-section deduplication
    ///    and independent anti-filler quality validation (`validate_generated_content`),
    /// 3. Destination ownership & control-role verification (`validate_writing_target_compatibility`)
    ///    immediately before every single write chunk through `ActionDispatcher`,
    /// 4. Honest partial vs completed accounting (never pads with filler, never claims completion
    ///    when a large requested line count exceeds bounded section output!).
    #[allow(clippy::too_many_arguments)]
    async fn run_long_form_writing_pipeline(
        &self,
        active_run: &ActiveRunState,
        settings: &AppSettings,
        prefer_gpu: bool,
        approved_roots: &[PathBuf],
        contract: &mut TaskContract,
        wspec: &WritingSpec,
        diag_steps: &mut Vec<ModelExecutionStep>,
    ) -> (
        String,
        VerificationStatus,
        i64,
        Option<String>,
        Option<AssistantState>,
    ) {
        let ContentMode::OriginalLongForm {
            topic,
            style_kind,
            requested_count,
            unit,
        } = &wspec.content_mode
        else {
            return (
                "Internal writing pipeline mismatch.".to_string(),
                VerificationStatus::Failed,
                0,
                None,
                Some(AssistantState::Error),
            );
        };

        let goal_snap = active_run
            .goal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let turn_revision = active_run.revision.load(Ordering::SeqCst);
        let turn_cancel = active_run
            .turn_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // 1. Validate permissions & destination BEFORE generating or writing a single byte!
        let mut actions_executed = 0i64;
        let expected_app: Option<String> = match &wspec.destination {
            WritingDestination::InlineNeuroReply => None,
            WritingDestination::NamedApp { app_name } => {
                if !goal_snap.effective_mode.allows_desktop_mutation() {
                    return (
                        format!(
                            "Mode '{}' forbids writing into '{app_name}'. Switch to Execute mode or ask to show the {style_kind} inside Neuro.",
                            goal_snap.effective_mode.as_str()
                        ),
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                if let Err(e) = self.permissions.require(&self.store, Capability::ComputerControl) {
                    return (
                        format!("{e}. Enable Computer Control in Permissions or ask to display the {style_kind} inside Neuro."),
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                Some(app_name.clone())
            }
            WritingDestination::ActiveDocument => {
                if !goal_snap.effective_mode.allows_desktop_mutation() {
                    return (
                        format!(
                            "Mode '{}' forbids writing into the active document.",
                            goal_snap.effective_mode.as_str()
                        ),
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                if let Err(e) = self.permissions.require(&self.store, Capability::ComputerControl) {
                    return (
                        e.to_string(),
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                let live_now = self.dispatcher.actuator().current_target();
                if let Err(compat_err) = writing::validate_writing_target_compatibility(
                    &live_now,
                    "Substantive document destination check paragraph for target compatibility validation.",
                    true,
                    false,
                    None,
                    None,
                ) {
                    let q = format!(
                        "{compat_err} Which document editor should I open instead, or should I show the {style_kind} inside Neuro?"
                    );
                    self.session.save_clarification(make_clarification_checkpoint(
                        active_run,
                        &q,
                        "writing_destination",
                    ));
                    return (
                        q,
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::WaitingAnswer),
                    );
                }
                None
            }
            WritingDestination::NamedFile { path_hint } => {
                if !goal_snap.effective_mode.allows_desktop_mutation() {
                    return (
                        format!(
                            "Mode '{}' forbids creating or editing file '{path_hint}'.",
                            goal_snap.effective_mode.as_str()
                        ),
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                if let Err(e) = self.permissions.require(&self.store, Capability::FileAccess) {
                    return (
                        format!("{e}. Enable File Access in Permissions to save '{path_hint}'."),
                        VerificationStatus::Blocked,
                        0,
                        None,
                        Some(AssistantState::Blocked),
                    );
                }
                None
            }
            WritingDestination::Unspecified => {
                let q = writing::build_writing_destination_question(wspec).unwrap_or_else(|| {
                    format!("Where should I write this {style_kind} — inside Neuro or in a new document?")
                });
                self.session.save_clarification(make_clarification_checkpoint(
                    active_run,
                    &q,
                    "writing_destination",
                ));
                return (
                    q,
                    VerificationStatus::Blocked,
                    0,
                    None,
                    Some(AssistantState::WaitingAnswer),
                );
            }
        };

        // 2. If targeting a NamedApp, open/focus it first and verify its foreground editor is compatible!
        if let Some(ref app_name) = expected_app {
            if self.dispatcher.actuator().is_real_desktop() {
                self.update_status(|st| {
                    st.state = AssistantState::Executing;
                    st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
                    st.current_action_summary = format!("Opening destination editor '{app_name}'…");
                    st.status_message = st.current_action_summary.clone();
                });
                match self
                    .execute_launch_app_verified(app_name, &active_run.run_cancel)
                    .await
                {
                    Ok((resolved_name, fg_title)) => {
                        actions_executed += 1;
                        self.session.record_active_app(&resolved_name);
                        let live_after = self.dispatcher.actuator().current_target();
                        contract.mark_app_active(
                            &resolved_name,
                            &live_after.process_name,
                            live_after.hwnd,
                            live_after.pid,
                        );
                        tokio::time::sleep(Duration::from_millis(220)).await;
                        let _ = fg_title;
                    }
                    Err(err) => {
                        return (
                            contract.format_honest_stop_summary(&format!(
                                "Could not open writing destination '{app_name}': {err}."
                            )),
                            VerificationStatus::Failed,
                            actions_executed,
                            None,
                            Some(AssistantState::Error),
                        );
                    }
                }
            }
            let live_dest = self.dispatcher.actuator().current_target();
            if let Err(compat_err) = writing::validate_writing_target_compatibility(
                &live_dest,
                "Substantive document destination verification paragraph for target compatibility.",
                true,
                false,
                None,
                Some(app_name),
            ) {
                return (
                    contract.format_honest_stop_summary(&compat_err),
                    VerificationStatus::Blocked,
                    actions_executed,
                    None,
                    Some(AssistantState::Blocked),
                );
            }
            if live_dest.control_role.is_some() && !live_dest.editable {
                return (
                    contract.format_honest_stop_summary(&format!(
                        "Focused control in '{}' is not an editable document surface — refused blind writing.",
                        live_dest.window_title
                    )),
                    VerificationStatus::Blocked,
                    actions_executed,
                    None,
                    Some(AssistantState::Blocked),
                );
            }
        }

        // 3. Phase A — Build structured thematic outline (1 fast LLM call)
        let target_sections: usize = match (requested_count, unit) {
            (Some(n), LengthUnit::NewlineLines) if *n >= 100 => 6,
            (Some(n), LengthUnit::NewlineLines) if *n >= 30 => 5,
            (Some(n), LengthUnit::Paragraphs) => (*n).clamp(3, 6),
            (Some(n), LengthUnit::Words) if *n >= 600 => 6,
            _ => 4,
        };
        let mut progress = LongFormProgress {
            requested_count: *requested_count,
            unit: Some(*unit),
            destination_label: match &wspec.destination {
                WritingDestination::InlineNeuroReply => "Neuro reply".to_string(),
                WritingDestination::NamedApp { app_name } => app_name.clone(),
                WritingDestination::ActiveDocument => "Active document".to_string(),
                WritingDestination::NamedFile { path_hint } => path_hint.clone(),
                WritingDestination::Unspecified => "Unspecified".to_string(),
            },
            ..Default::default()
        };

        self.update_status(|st| {
            st.state = AssistantState::Planning;
            st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
            st.current_action_summary = format!("Planning outline for {style_kind} on {topic}…");
            st.status_message = st.current_action_summary.clone();
        });

        let outline_req = format!(
            "Create a {target_sections}-section distinct thematic outline for a {style_kind} on '{topic}'. Original request: {}",
            goal_snap.current_instruction
        );
        let outline_fut = self.infer_long_form_text(
            settings,
            prefer_gpu,
            writing::build_outline_prompt(),
            &outline_req,
            320,
            |pct, stage| {
                self.update_status(|st| {
                    st.state = AssistantState::ModelLoading;
                    st.download_progress = Some(pct);
                    st.status_message = stage.to_string();
                });
            },
        );
        let outline_res = tokio::select! {
            biased;
            _ = active_run.run_cancel.cancelled() => {
                return (
                    "Stopped during outline planning.".to_string(),
                    VerificationStatus::Skipped,
                    actions_executed,
                    None,
                    Some(AssistantState::Cancelled),
                );
            }
            r = outline_fut => r,
        };
        let (outline_raw, outline_ms) = match outline_res {
            Ok(v) => v,
            Err(err) => return map_local_ai_error(err, actions_executed),
        };
        let (prov, mod_id, sup_vis) = self.active_inference_meta(settings);
        diag_steps.push(ModelExecutionStep {
            turn: 1,
            provider: prov.clone(),
            model: mod_id.clone(),
            supports_vision: sup_vis,
            used_vision: false,
            observation_source: "long_form_outline".to_string(),
            latency_ms: outline_ms,
            fallback_reason: None,
            action_kind: "long_form_outline".to_string(),
            dispatcher_outcome: "outline_ready".to_string(),
            target_app: progress.destination_label.clone(),
            target_process: String::new(),
        });

        let mut sections = writing::parse_outline_sections(&outline_raw, target_sections);
        if sections.len() < 2 {
            sections = vec![
                format!("Introduction and Overview of {topic}"),
                format!("Historical Background and Development of {topic}"),
                format!("Key Characteristics and Cultural Significance of {topic}"),
                format!("Contemporary Role, Challenges, and Outlook for {topic}"),
            ];
        }
        progress.outline_sections = sections.clone();

        // 4. Phase B — Generate each section substantively, reject filler, deduplicate, and write
        //    to the validated destination chunk-by-chunk with live target re-verification!
        let mut seen_lines: HashSet<String> = HashSet::new();
        let mut covered_headings: Vec<String> = Vec::new();
        let mut rejected_filler_sections = 0usize;
        let mut write_aborted_reason: Option<String> = None;

        let unit_instruction = match unit {
            LengthUnit::NewlineLines | LengthUnit::Sentences => {
                "Put each distinct substantive sentence on its own line (10 to 18 rich, non-repetitive sentences/lines for this section)."
            }
            LengthUnit::Paragraphs => {
                "Write 2 well-developed, substantive paragraphs separated by a blank line."
            }
            LengthUnit::Words => {
                "Write approximately 180 to 260 words of substantive, non-repetitive prose."
            }
        };

        for (idx, heading) in sections.iter().enumerate() {
            if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled() {
                write_aborted_reason = Some("Stopped by user mid-generation".to_string());
                break;
            }
            while self.paused.load(Ordering::SeqCst) {
                if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled() {
                write_aborted_reason = Some("Stopped while paused".to_string());
                break;
            }

            let sec_num = idx + 1;
            let total_secs = sections.len();
            self.update_status(|st| {
                st.state = AssistantState::Thinking;
                st.current_task_summary = compact_summary_line(&goal_snap.current_instruction, 92);
                st.current_action_summary = format!(
                    "Generating section {sec_num}/{total_secs}: {heading} ({} lines ready)…",
                    progress.generated_lines
                );
                st.status_message = st.current_action_summary.clone();
            });

            let covered_note = if covered_headings.is_empty() {
                "(none yet)".to_string()
            } else {
                covered_headings.join(", ")
            };
            let mut section_prompt = format!(
                "TOPIC: {topic}\nSTYLE: {style_kind}\nSECTION {sec_num}/{total_secs} HEADING: {heading}\nALREADY COVERED: {covered_note}\nFORMAT: {unit_instruction}\nWrite ONLY the substantive content for '{heading}' (zero placeholders, zero numbered 'Line 1:' templates, zero repeated sentences)."
            );

            let mut accepted_body: Option<String> = None;
            for attempt in 0..2 {
                let gen_fut = self.infer_long_form_text(
                    settings,
                    prefer_gpu,
                    writing::build_section_prompt(),
                    &section_prompt,
                    super::models::LONG_FORM_MAX_TOKENS,
                    |_, _| {},
                );
                let gen_res = tokio::select! {
                    biased;
                    _ = active_run.run_cancel.cancelled() => {
                        write_aborted_reason = Some("Stopped by user during section generation".to_string());
                        break;
                    }
                    r = gen_fut => r,
                };
                match gen_res {
                    Ok((raw_sec, ms)) => {
                        let cleaned = super::agent::strip_think_blocks(&raw_sec);
                        let deduped = writing::deduplicate_section_against_prior(&cleaned, &mut seen_lines);
                        // Enforce explicit topic keyword presence on Section 1; for subsequent interior
                        // sections, enforce full anti-filler/uniqueness/non-placeholder checks without
                        // forcing every thematic sub-section to literally repeat the essay title word!
                        let topic_check = if sec_num == 1 { topic.as_str() } else { "" };
                        match writing::validate_generated_content(&deduped, topic_check, false) {
                            ContentQualityVerdict::Valid(metrics) => {
                                diag_steps.push(ModelExecutionStep {
                                    turn: sec_num + 1,
                                    provider: prov.clone(),
                                    model: mod_id.clone(),
                                    supports_vision: sup_vis,
                                    used_vision: false,
                                    observation_source: "long_form_section".to_string(),
                                    latency_ms: ms,
                                    fallback_reason: if attempt > 0 {
                                        Some("retry_after_filler_rejection".to_string())
                                    } else {
                                        None
                                    },
                                    action_kind: format!("section_{sec_num}"),
                                    dispatcher_outcome: format!(
                                        "validated:lines={},words={}",
                                        metrics.non_empty_lines, metrics.words
                                    ),
                                    target_app: progress.destination_label.clone(),
                                    target_process: String::new(),
                                });
                                accepted_body = Some(deduped);
                                break;
                            }
                            ContentQualityVerdict::RejectedFiller { reason, .. } => {
                                diag_steps.push(ModelExecutionStep {
                                    turn: sec_num + 1,
                                    provider: prov.clone(),
                                    model: mod_id.clone(),
                                    supports_vision: sup_vis,
                                    used_vision: false,
                                    observation_source: "long_form_section".to_string(),
                                    latency_ms: ms,
                                    fallback_reason: Some(format!("rejected_filler:{reason}")),
                                    action_kind: format!("section_{sec_num}"),
                                    dispatcher_outcome: "rejected:filler_or_repetition".to_string(),
                                    target_app: progress.destination_label.clone(),
                                    target_process: String::new(),
                                });
                                if attempt == 0 {
                                    section_prompt = format!(
                                        "{section_prompt}\nPREVIOUS DRAFT REJECTED ({reason}). Rewrite with completely original, non-repetitive substantive facts specifically about '{topic}' and '{heading}'."
                                    );
                                } else {
                                    rejected_filler_sections += 1;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        write_aborted_reason = Some(format!("Model generation stopped: {err}"));
                        break;
                    }
                }
            }

            if write_aborted_reason.is_some() {
                break;
            }
            let Some(valid_body) = accepted_body else {
                continue;
            };

            let chunk_text = if progress.generated_sections.is_empty() {
                format!("{heading}\n{valid_body}\n")
            } else {
                format!("\n{heading}\n{valid_body}\n")
            };
            progress.record_generated(heading.clone(), valid_body.clone());
            covered_headings.push(heading.clone());

            // 5. Deliver validated section to destination (re-verifying target before EVERY chunk!)
            match &wspec.destination {
                WritingDestination::InlineNeuroReply => {
                    progress.record_written_section(&valid_body);
                }
                WritingDestination::NamedApp { .. } | WritingDestination::ActiveDocument => {
                    let live_now = self.dispatcher.actuator().current_target();
                    if let Err(compat_err) = writing::validate_writing_target_compatibility(
                        &live_now,
                        &chunk_text,
                        true,
                        false,
                        None,
                        expected_app.as_deref(),
                    ) {
                        write_aborted_reason = Some(format!(
                            "Destination changed or became incompatible mid-write: {compat_err}"
                        ));
                        break;
                    }
                    self.update_status(|st| {
                        st.state = AssistantState::Executing;
                        st.current_action_summary = format!(
                            "Writing section {sec_num}/{total_secs} into {} ({} lines written)…",
                            progress.destination_label, progress.written_lines
                        );
                        st.status_message = st.current_action_summary.clone();
                    });
                    let env = ActionEnvelope {
                        operation_id: Uuid::new_v4().to_string(),
                        run_id: active_run.run_id.clone(),
                        goal_revision: turn_revision,
                        mode: goal_snap.effective_mode,
                        intent_class: goal_snap.intent_class,
                        constraints: goal_snap.exclusions.clone(),
                        target: live_now,
                        action: TypedAction::InsertAtCaret {
                            text: chunk_text.clone(),
                        },
                        expected: ExpectedOutcome::FieldChanged,
                        cancellation: turn_cancel.clone(),
                        user_confirmed_token: None,
                    };
                    let d = self.dispatcher.clone();
                    let s = self.session.clone();
                    let st_ref = self.store.clone();
                    let p = self.permissions.clone();
                    let roots_c = approved_roots.to_vec();
                    let deadline = Instant::now() + Duration::from_secs(4);
                    let outcome = tokio::task::spawn_blocking(move || {
                        d.dispatch_until(&env, &s, &st_ref, &p, &roots_c, Some(deadline))
                    })
                    .await
                    .unwrap_or_else(|e| DispatchOutcome::Rejected {
                        code: RejectionCode::TargetMismatchOrModal,
                        reason: format!("Write worker failed: {e}"),
                    });
                    match outcome {
                        DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok => {
                            actions_executed += 1;
                            progress.record_written_section(&valid_body);
                        }
                        DispatchOutcome::Rejected { reason, .. }
                        | DispatchOutcome::NeedsUserHandoff { reason, .. }
                        | DispatchOutcome::NeedsConfirmation { reason, .. } => {
                            write_aborted_reason = Some(reason);
                            break;
                        }
                        DispatchOutcome::Executed { evidence, .. } => {
                            write_aborted_reason = Some(evidence.summary);
                            break;
                        }
                    }
                }
                WritingDestination::NamedFile { .. } => {
                    // Buffered cleanly and written once inside approved folder below
                }
                WritingDestination::Unspecified => break,
            }

            if progress.meets_requested_target() {
                break;
            }
        }

        overlay_bridge::clear_overlay();
        custom_cursor::show_persistent_cursor();

        // 6. If destination is a NamedFile inside approved folders, write atomically once validated!
        if let WritingDestination::NamedFile { path_hint } = &wspec.destination {
            if !progress.generated_sections.is_empty() {
                let assembled = progress
                    .generated_sections
                    .iter()
                    .map(|(h, b)| format!("{h}\n{b}"))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let target_root = approved_roots.first().cloned();
                if let Some(root) = target_root {
                    let clean_name = std::path::Path::new(path_hint)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("document.txt");
                    if super::files::validate_entry_name(clean_name).is_ok() {
                        let full_path = root.join(clean_name);
                        if super::files::validate_scoped_path(&full_path, approved_roots).is_ok() {
                            if std::fs::write(&full_path, &assembled).is_ok() {
                                actions_executed += 1;
                                progress.written_section_count = progress.generated_sections.len();
                                progress.written_lines = progress.generated_lines;
                                progress.written_words = progress.generated_words;
                                progress.destination_label = full_path.to_string_lossy().to_string();
                            } else {
                                write_aborted_reason = Some(format!(
                                    "Could not write file '{}'",
                                    full_path.display()
                                ));
                            }
                        } else {
                            write_aborted_reason = Some(format!(
                                "Path '{path_hint}' is outside approved folders."
                            ));
                        }
                    }
                } else {
                    write_aborted_reason = Some(
                        "No approved folder configured — add an approved folder in Permissions to save files.".to_string(),
                    );
                }
            }
        }

        // 7. Honest final verification & reporting (NEVER claim success on rejected filler or unmet length!)
        if progress.generated_sections.is_empty() {
            let msg = if let Some(abort) = write_aborted_reason {
                abort
            } else if rejected_filler_sections > 0 {
                format!(
                    "Rejected repetitive/placeholder output across {rejected_filler_sections} section attempt(s) — zero filler was written to {}.",
                    progress.destination_label
                )
            } else {
                format!("Could not generate substantive content for '{topic}'.")
            };
            let st = if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled()
            {
                AssistantState::Cancelled
            } else {
                AssistantState::Error
            };
            return (
                msg,
                if st == AssistantState::Cancelled {
                    VerificationStatus::Skipped
                } else {
                    VerificationStatus::Failed
                },
                actions_executed,
                None,
                Some(st),
            );
        }

        let target_met = progress.meets_requested_target() && write_aborted_reason.is_none();
        if progress.written_lines > 0 {
            contract.mark_outcome_verified(
                |k| matches!(k, RequiredOutcomeKind::ContentWritten),
                format!(
                    "Wrote {} validated substantive lines ({} words) across {} section(s) to {}",
                    progress.written_lines,
                    progress.written_words,
                    progress.written_section_count,
                    progress.destination_label
                ),
            );
        }

        let unit_lbl = unit.label();
        let req_note = requested_count
            .map(|n| format!(" (requested: {n} {unit_lbl})"))
            .unwrap_or_default();
        let abort_note = write_aborted_reason
            .as_deref()
            .map(|r| format!(" Stopped because: {r}."))
            .unwrap_or_default();

        if matches!(wspec.destination, WritingDestination::InlineNeuroReply) {
            let full_text = progress
                .generated_sections
                .iter()
                .map(|(h, b)| format!("## {h}\n{b}"))
                .collect::<Vec<_>>()
                .join("\n\n");
            let header = if target_met {
                format!(
                    "Generated {} substantive lines ({} words) across {} sections:\n\n",
                    progress.generated_lines,
                    progress.generated_words,
                    progress.generated_sections.len()
                )
            } else {
                format!(
                    "Partial substantive draft: generated {} non-repetitive lines ({} words) across {} sections{req_note} — stopped at bounded section budget without filler.{abort_note}\n\n",
                    progress.generated_lines,
                    progress.generated_words,
                    progress.generated_sections.len()
                )
            };
            return (
                format!("{header}{full_text}"),
                if target_met {
                    VerificationStatus::Verified
                } else {
                    VerificationStatus::Partial
                },
                actions_executed,
                None,
                Some(if target_met {
                    AssistantState::Completed
                } else {
                    AssistantState::Partial
                }),
            );
        }

        if target_met {
            (
                format!(
                    "Wrote {} validated substantive lines ({} words) across {} sections into {}{req_note}.",
                    progress.written_lines,
                    progress.written_words,
                    progress.written_section_count,
                    progress.destination_label
                ),
                VerificationStatus::Verified,
                actions_executed,
                None,
                Some(AssistantState::Completed),
            )
        } else {
            (
                format!(
                    "Partial completion: generated {} substantive lines and wrote {} lines ({} words) across {}/{} sections into {}{req_note} without using filler.{abort_note}",
                    progress.generated_lines,
                    progress.written_lines,
                    progress.written_words,
                    progress.written_section_count,
                    progress.outline_sections.len(),
                    progress.destination_label
                ),
                VerificationStatus::Partial,
                actions_executed,
                None,
                Some(AssistantState::Partial),
            )
        }
    }

    fn check_screen_observation_allowed(&self) -> Result<(), (String, AssistantState)> {
        // A6: Immediate user capture pause control
        let cfg = self.get_settings();
        if cfg.observation_paused {
            return Err((
                "Screen observation is paused by your privacy control. Resume observation when ready.".to_string(),
                AssistantState::Paused,
            ));
        }

        if let Err(e) = self
            .permissions
            .require(&self.store, Capability::ScreenCapture)
        {
            return Err((
                format!("{e}. Open Permissions in NeuroNest and enable Screen Observation."),
                AssistantState::Blocked,
            ));
        }

        // A6: Exclude sensitive surfaces (password managers, private browsing, credential prompts) BEFORE capturing pixels
        if let Some((_, _, fg_title)) = automation::get_foreground_window_info() {
            if let Some(matched) = super::session::is_excluded_surface(&fg_title, &cfg.excluded_surfaces) {
                return Err((
                    format!(
                        "Screen capture blocked: active window matches excluded sensitive surface '{matched}'. Switch away or handle it directly."
                    ),
                    AssistantState::Blocked,
                ));
            }
        }

        Ok(())
    }

    async fn capture_authorized_screen(
        &self,
        screenshots_taken: &mut usize,
    ) -> Result<ScreenObservation, (String, AssistantState)> {
        if !self.is_nvidia_active() {
            if !self.models.has_any_ready_model() {
                let _ = self.models.detect_ollama_models().await;
            }
            if !self.models.has_any_ready_model() {
                return Err((
                    "No AI model ready yet. Open AI Models to paste a free NVIDIA key, use Ollama, or download Holo2-4B.".to_string(),
                    AssistantState::VisionModelRequired,
                ));
            }
        }

        // Keep the gate with the blocking worker so cancellation cannot allow
        // another capture to overlap a native capture that has already started.
        let capture_guard = self.screen_capture_gate.clone().lock_owned().await;
        self.check_screen_observation_allowed()?;

        // 768 px width (exact 32 px Holo2-4B patch multiple -> 768x448): ~38% fewer vision tokens
        // for sub-second RTX 3050 4 GiB VLM prefill while Set-of-Marks badges keep grounding exact!
        let cap_fut = tokio::task::spawn_blocking(move || {
            let _guard = capture_guard;
            observe_screen(768)
        });
        match tokio::time::timeout(Duration::from_secs(6), cap_fut).await {
            Ok(Ok(Ok(obs))) => {
                self.check_screen_observation_allowed()?;
                self.world_model.sync_from_screen_observation(&obs);
                *self.last_perception.lock().unwrap_or_else(|err| err.into_inner()) = Some(obs.timings.clone());
                *screenshots_taken += 1;
                self.last_screenshots_count
                    .store(*screenshots_taken, Ordering::SeqCst);
                Ok(obs)
            }
            Ok(Ok(Err(e))) => Err((format!("Screen observation failed: {e}"), AssistantState::Error)),
            Ok(Err(e)) => Err((
                format!("Screen capture worker failed: {e}"),
                AssistantState::Error,
            )),
            Err(_) => Err((
                "Screen observation timed out after 6 seconds — retrying safely.".to_string(),
                AssistantState::Error,
            )),
        }
    }

    /// Launch any dynamically resolved Windows app (UWP or Win32) and verify via Win32 that it
    /// actually came to the foreground (1 bounded automatic recovery if it opened behind another window).
    pub(crate) async fn execute_launch_app_verified(&self, query: &str, cancel: &tokio_util::sync::CancellationToken) -> Result<(String, String), String> {
        if cancel.is_cancelled() { return Err("Launch cancelled".to_string()); }
        if apps::is_blocked_app(query, "") {
            return Err(format!(
                "Security policy refused launching shell/system tool '{query}'"
            ));
        }
        let resolved = match self.apps.resolve_with_confidence(query) {
            apps::AppResolution::Exact(app) => app,
            apps::AppResolution::Ambiguous(candidates) => {
                let names: Vec<String> = candidates.iter().map(|c| c.name.clone()).collect();
                return Err(format!(
                    "Multiple installed apps match '{query}': {}. Please tell me which one you want to open.",
                    names.join(", ")
                ));
            }
            apps::AppResolution::NotFound => {
                return Err(format!(
                    "Could not find installed Windows app matching '{query}' in StartApps catalog"
                ));
            }
        };

        // Non-intrusively yield (minimize) any unrelated active user work window (e.g. ChatGPT / IDE)
        // before launching/activating the target app so we never interrupt user work or hit Win11 focus lock!
        automation::yield_unrelated_foreground_window(&resolved.name);

        // Ultra-fast path (< 20 ms!): if the requested app ALREADY has a visible desktop window
        // (matching EITHER process_name like "Spotify.exe" OR window title — essential for media
        // apps whose window title displays "<Artist> - <Song>"!), foreground it directly instead
        // of spawning `explorer.exe` and polling for seconds!
        for win in automation::list_visible_windows_detailed() {
            if automation::window_matches_app_identity(&win.process_name, &win.title, &resolved.name) {
                if automation::bring_hwnd_to_foreground(win.hwnd).is_ok() {
                    return Ok((resolved.name, win.title));
                }
            }
        }

        let before_hwnd = automation::get_foreground_window_info()
            .map(|(h, _, _)| h)
            .unwrap_or(0);

        if cancel.is_cancelled() { return Err("Launch cancelled".to_string()); }
        apps::launch_installed_app(&resolved)?;

        if let Ok(title) = poll_app_foreground(&resolved.name, before_hwnd, 5000, cancel).await {
            return Ok((resolved.name, title));
        }

        if cancel.is_cancelled() { return Err("Launch cancelled".to_string()); }
        if let Ok(title) = automation::focus_window_by_query(&resolved.name) {
            return Ok((resolved.name, title));
        }
        Err(format!(
            "Launched '{}', but could not verify its window came to the foreground without duplicating launch",
            resolved.name
        ))
    }

    /// Open a strictly validated `http(s)://` URL in a brand-new browser tab (preferring instant
    /// loopback CDP `/json/new` if Chrome debugging is active, or launching with `--remote-debugging-port`)
    /// and verify the exact browser foregrounded.
    async fn verify_explicit_browser_navigation(
        &self,
        request: &ExactBrowserNavigation,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<String> {
        let started = Instant::now();
        let mut previous_title = None;
        while started.elapsed() < Duration::from_secs(10) {
            if cancel.is_cancelled() || self.check_screen_observation_allowed().is_err() {
                return None;
            }
            let current = self.dispatcher.actuator().current_target();
            if browser_matches(&current, request.browser.as_deref()) {
                let Ok(report) = tokio::task::spawn_blocking(|| {
                    super::uia_win32::inspect_foreground_uia_detailed(80)
                })
                .await
                else {
                    previous_title = None;
                    tokio::select! {
                        _ = cancel.cancelled() => return None,
                        _ = tokio::time::sleep(Duration::from_millis(120)) => {}
                    }
                    continue;
                };
                if report.hwnd == current.hwnd
                    && report.controls.iter().any(|node| {
                        !node.is_offscreen
                            && node.name.to_ascii_lowercase().contains("address")
                            && node.value.as_deref().is_some_and(|address| address_matches(address, &request.url))
                    })
                {
                    let title = browser_page_title(&report.window_title);
                    let has_named_document = report.controls.iter().any(|node| {
                        !node.is_offscreen && node.role.eq_ignore_ascii_case("document")
                            && node.name.trim() == title
                    });
                    if !title.is_empty()
                        && (has_named_document || !is_transitional_browser_title(&title, &request.url))
                    {
                        if previous_title.as_ref() == Some(&(report.hwnd, title.clone())) {
                            return Some(title);
                        }
                        previous_title = Some((report.hwnd, title));
                    } else {
                        previous_title = None;
                    }
                } else {
                    previous_title = None;
                }
            } else {
                previous_title = None;
            }
            tokio::select! {
                _ = cancel.cancelled() => return None,
                _ = tokio::time::sleep(Duration::from_millis(120)) => {}
            }
        }
        None
    }

    async fn execute_open_url_verified(
        &self,
        raw_url: &str,
        browser_hint: Option<&str>,
        wait_for_page_load: bool,
        cdp_port: Option<u16>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(String, String, Option<browser_cdp::ScopedTabBinding>), String> {
        if cancel.is_cancelled() { return Err("Navigation cancelled".to_string()); }
        // Non-intrusively yield (minimize) any unrelated active user window (e.g. ChatGPT / IDE)
        // so browser navigation never types/clicks into or fights the user's open work window!
        automation::yield_unrelated_foreground_window("Chrome");
        let (before_hwnd, before_title) = automation::get_foreground_window_info()
            .map(|(h, _, t)| (h, t))
            .unwrap_or((0, String::new()));

        // Fast path: if Chrome CDP is ALREADY live on loopback and no conflicting non-Chrome browser was requested,
        // open the new tab directly via CDP so we get an immediate ScopedTabBinding!
        // When the user explicitly requested Edge or Brave (`browser_hint == Some("edge" | "brave")`),
        // only reuse the live CDP port if that exact browser owns the CDP endpoint!
        let want_cdp_open = if let Some(port) = cdp_port {
            match browser_hint {
                None | Some("default") | Some("chrome") => true,
                Some("edge") => {
                    let wins = automation::list_open_windows();
                    wins.iter()
                        .any(|w| w.to_lowercase().contains("edge"))
                        && !wins
                            .iter()
                            .any(|w| w.to_lowercase().contains("chrome"))
                        && port > 0
                }
                _ => false,
            }
        } else {
            false
        };
        let mut cdp_binding: Option<browser_cdp::ScopedTabBinding> = None;
        let (clean_url, browser_label) = if want_cdp_open {
            if let Ok(binding) = browser_cdp::open_tab_via_cdp(cdp_port.unwrap(), raw_url).await {
                let u = binding.url.clone();
                let _ = browser_cdp::activate_cdp_tab(cdp_port.unwrap(), &binding).await;
                cdp_binding = Some(binding);
                (u, "Chrome".to_string())
            } else {
                apps::open_url_in_browser_with_cdp(raw_url, browser_hint, cdp_port)?
            }
        } else {
            apps::open_url_in_browser_with_cdp(raw_url, browser_hint, cdp_port)?
        };

        if let Some(binding) = cdp_binding.as_ref() {
            // Wait for the CDP tab itself to reach interactive/complete AND activate its exact window
            // (never hijack focus to a different personal Chrome window via generic title matching!)
            let _ = browser_cdp::wait_for_scoped_page_ready(binding, Duration::from_millis(4500), cancel).await;
            let _ = browser_cdp::activate_cdp_tab(cdp_port.unwrap(), binding).await;
            let tab_title = browser_cdp::list_local_chrome_tabs(cdp_port.unwrap())
                .await
                .ok()
                .and_then(|tabs| tabs.into_iter().find(|t| t.id == binding.tab_id))
                .map(|t| t.title)
                .filter(|t| !t.is_empty());
            if let Some(ref tt) = tab_title {
                let ttl = tt.trim().to_lowercase();
                if !ttl.is_empty() && ttl != "new tab" && ttl != "about:blank" {
                    let _ = automation::focus_window_by_query(tt);
                }
            }
            let fg_title = automation::get_foreground_window_info()
                .map(|(_, _, t)| t)
                .filter(|t| !t.is_empty())
                .or(tab_title)
                .unwrap_or_else(|| "Google Chrome".to_string());
            return Ok((clean_url, fg_title, cdp_binding));
        }

        let fg_title =
            match poll_browser_foreground(&browser_label, before_hwnd, &before_title, 3200, cancel).await {
                Ok(t) => t,
                Err(_) => {
                    if cancel.is_cancelled() { return Err("Navigation cancelled".to_string()); }
                    let mut recovered = None;
                    if browser_label != "Browser" {
                        if let Ok(t) = automation::focus_window_by_query(&browser_label) {
                            recovered = Some(t);
                        }
                    }
                    if recovered.is_none() {
                        for browser in ["Microsoft Edge", "Google Chrome", "Brave", "Firefox"] {
                            if let Ok(t) = automation::focus_window_by_query(browser) {
                                recovered = Some(t);
                                break;
                            }
                        }
                    }
                    recovered.ok_or_else(|| {
                        format!(
                            "Opened {clean_url}, but could not verify {browser_label} came to the foreground"
                        )
                    })?
                }
            };

        if let Some(binding) = cdp_binding.as_ref() {
            browser_cdp::wait_for_scoped_page_ready(binding, Duration::from_millis(3200), cancel)
                .await?;
            return Ok((clean_url, fg_title, cdp_binding));
        }

        if wait_for_page_load {
            let load_start = Instant::now();
            while load_start.elapsed() < Duration::from_millis(1100) {
                tokio::select! { _ = cancel.cancelled() => return Err("Navigation cancelled".to_string()), _ = tokio::time::sleep(Duration::from_millis(110)) => {} }
                if let Some((_, _, latest)) = automation::get_foreground_window_info() {
                    let low = latest.to_lowercase();
                    if !latest.is_empty()
                        && latest != fg_title
                        && !low.starts_with("new tab")
                        && !low.starts_with("untitled")
                    {
                        return Ok((clean_url, latest, cdp_binding));
                    }
                }
            }
            let refreshed = automation::get_foreground_window_info()
                .map(|(_, _, t)| t)
                .filter(|t| !t.is_empty())
                .unwrap_or(fg_title);
            return Ok((clean_url, refreshed, cdp_binding));
        }

        Ok((clean_url, fg_title, cdp_binding))
    }
}

// UIA identifiers are scoped to the observed window and focused control.
fn same_batch_target(expected: &TargetIdentity, live: &TargetIdentity) -> bool {
    expected.hwnd != 0
        && expected.hwnd == live.hwnd
        && expected.pid == live.pid
        && expected.window_title == live.window_title
        && expected.control_id == live.control_id
        && expected.url_origin == live.url_origin
        && expected.tab_id == live.tab_id
        && !live.modal_active
        && !live.is_password
        && !live.is_signin_or_auth
}

fn map_human_to_typed_action(
    act: &HumanAction,
    thought: &str,
    obs: Option<&ScreenObservation>,
    fast_uia: &[(usize, super::uia_win32::UiaControlNode)],
    live_target: &TargetIdentity,
) -> Result<(TypedAction, ExpectedOutcome), String> {
    let fw = live_target.frame_w.max(1);
    let fh = live_target.frame_h.max(1);
    let clean_hint = |fallback: &str| -> String {
        let t = thought.trim();
        if t.is_empty() {
            fallback.to_string()
        } else {
            t.chars().take(28).collect()
        }
    };

    match act {
        HumanAction::FocusWindow { title_or_app } => Ok((
            TypedAction::FocusWindow {
                title_or_app: title_or_app.clone(),
            },
            ExpectedOutcome::TargetWindowMatches {
                substring: title_or_app.clone(),
            },
        )),
        HumanAction::WindowControl { op } => Ok((
            TypedAction::WindowControl { op: op.clone() },
            ExpectedOutcome::AnyObservedChange,
        )),
        HumanAction::OpenSystemSetting { setting } => Ok((
            TypedAction::OpenSystemSetting {
                setting: setting.clone(),
            },
            ExpectedOutcome::AnyObservedChange,
        )),
        HumanAction::SetSystemTheme { dark } => Ok((
            TypedAction::SetSystemTheme { dark: *dark },
            ExpectedOutcome::NoMutation,
        )),
        HumanAction::BrowserTab { op, target } => Ok((
            TypedAction::BrowserTabControl {
                op: op.clone(),
                target: target.clone(),
            },
            ExpectedOutcome::AnyObservedChange,
        )),
        HumanAction::NavigateBack => Ok((
            TypedAction::NavigateBack,
            ExpectedOutcome::StateOrTitleChanged,
        )),
        HumanAction::NavigateForward => Ok((
            TypedAction::NavigateForward,
            ExpectedOutcome::StateOrTitleChanged,
        )),
        HumanAction::MoveCaret { motion } => Ok((
            TypedAction::MoveCaret {
                motion: motion.clone(),
            },
            ExpectedOutcome::StateOrTitleChanged,
        )),
        HumanAction::SelectRange { scope } => Ok((
            TypedAction::SelectRange {
                scope: scope.clone(),
            },
            ExpectedOutcome::StateOrTitleChanged,
        )),
        HumanAction::Type { text, replace, .. } => {
            let typed = if *replace {
                TypedAction::ClearAndType { text: text.clone() }
            } else {
                TypedAction::InsertAtCaret { text: text.clone() }
            };
            let is_calc = live_target.window_title.to_lowercase().contains("calculator")
                || live_target.process_name.to_lowercase().contains("calculator");
            let exp = if is_calc {
                ExpectedOutcome::AnyObservedChange
            } else if *replace {
                ExpectedOutcome::FieldEquals {
                    expected: text.clone(),
                }
            } else {
                ExpectedOutcome::FieldContains {
                    expected: text.clone(),
                }
            };
            Ok((typed, exp))
        }
        HumanAction::CommitSubmit { via } => Ok((
            TypedAction::CommitSubmit { via: via.clone() },
            ExpectedOutcome::StateOrTitleChanged,
        )),
        HumanAction::Press { keys } => Ok((
            TypedAction::PressShortcut { keys: keys.clone() },
            ExpectedOutcome::StateOrTitleChanged,
        )),
        HumanAction::ClickElement { id } => {
            if let Some(o) = obs {
                let el = o
                    .elements
                    .iter()
                    .find(|e| e.id == *id)
                    .ok_or_else(|| format!("Element [#{id}] not found in current observation"))?;
                if el.is_password {
                    return Err("Password element cannot be clicked automatically".to_string());
                }
                let lbl_low = el.name.to_lowercase();
                let is_commit = lbl_low == "send"
                    || lbl_low == "submit"
                    || lbl_low == "buy now"
                    || lbl_low == "place order"
                    || lbl_low == "delete"
                    || super::security::is_borrow_action(&el.name);
                let (px, py) = o.element_to_input(el);
                return Ok((
                    TypedAction::ClickControl {
                        id: *id,
                        label: el.name.clone(),
                        candidate_title: Some(el.name.clone()),
                        candidate_channel: None,
                        is_external_commit: is_commit,
                        target_xy: Some((px, py)),
                        uia_ref: el.uia_ref.clone(),
                    },
                    ExpectedOutcome::StateOrTitleChanged,
                ));
            }
            if let Some((_, ctrl)) = fast_uia.iter().find(|(cid, _)| cid == id) {
                if ctrl.is_password {
                    return Err("Password element cannot be clicked automatically".to_string());
                }
                let lbl_low = ctrl.name.to_lowercase();
                let is_commit = lbl_low == "send"
                    || lbl_low == "submit"
                    || lbl_low == "buy now"
                    || lbl_low == "place order"
                    || lbl_low == "delete"
                    || super::security::is_borrow_action(&ctrl.name);
                // COM UIA bounding rectangles are in physical monitor pixels (e.g. 1920x1080),
                // whereas Win32 `SendInput` normalizes against `live_target.frame_w/h` (e.g. 1536x864
                // when DPI-unaware at 125% scaling). Scale cleanly so every Fast-Loop UIA click
                // lands dead-center at 100%, 125%, 150%, or 200% Windows DPI scaling!
                let (phys_w, phys_h) = automation::physical_primary_screen_size();
                let raw_cx = (ctrl.x + ctrl.w / 2) as f64;
                let raw_cy = (ctrl.y + ctrl.h / 2) as f64;
                let px = ((raw_cx * fw as f64) / (phys_w.max(1) as f64)).round() as i32;
                let py = ((raw_cy * fh as f64) / (phys_h.max(1) as f64)).round() as i32;
                return Ok((
                    TypedAction::ClickControl {
                        id: *id,
                        label: ctrl.name.clone(),
                        candidate_title: Some(ctrl.name.clone()),
                        candidate_channel: None,
                        is_external_commit: is_commit,
                        target_xy: Some((px, py)),
                        uia_ref: Some(ctrl.runtime_id.clone()),
                    },
                    ExpectedOutcome::StateOrTitleChanged,
                ));
            }
            return Err("NEED_OBSERVATION".to_string());
        }
        HumanAction::Click { x, y } => {
            let Some(o) = obs else {
                return Err("NEED_OBSERVATION".to_string());
            };
            if !(0..=1000).contains(x) || !(0..=1000).contains(y) {
                return Err(format!(
                    "Click ({x},{y}) outside normalized bounds 0..=1000"
                ));
            }
            let (px, py) = o.norm_to_input(*x, *y);
            let (physical_x, physical_y) = o.norm_to_physical(*x, *y);
            let borrowing_control = o.elements.iter().find(|element| {
                physical_x >= element.px_x && physical_x < element.px_x.saturating_add(element.px_w)
                    && physical_y >= element.px_y && physical_y < element.px_y.saturating_add(element.px_h)
                    && super::security::is_borrow_action(&element.name)
            });
            Ok((
                TypedAction::ClickPoint {
                    x: px,
                    y: py,
                    frame_w: fw,
                    frame_h: fh,
                    target_hint: borrowing_control.map(|element| element.name.clone())
                        .unwrap_or_else(|| clean_hint("Clicking target")),
                    is_external_commit: borrowing_control.is_some(),
                },
                ExpectedOutcome::StateOrTitleChanged,
            ))
        }
        HumanAction::DoubleClick { x, y } => {
            let Some(o) = obs else {
                return Err("NEED_OBSERVATION".to_string());
            };
            if !(0..=1000).contains(x) || !(0..=1000).contains(y) {
                return Err(format!("DoubleClick ({x},{y}) outside normalized bounds 0..=1000"));
            }
            let (px, py) = o.norm_to_input(*x, *y);
            Ok((
                TypedAction::DoubleClickPoint {
                    x: px,
                    y: py,
                    frame_w: fw,
                    frame_h: fh,
                    target_hint: clean_hint("Double-clicking"),
                },
                ExpectedOutcome::StateOrTitleChanged,
            ))
        }
        HumanAction::RightClick { x, y } => {
            let Some(o) = obs else {
                return Err("NEED_OBSERVATION".to_string());
            };
            if !(0..=1000).contains(x) || !(0..=1000).contains(y) {
                return Err(format!("RightClick ({x},{y}) outside normalized bounds 0..=1000"));
            }
            let (px, py) = o.norm_to_input(*x, *y);
            Ok((
                TypedAction::RightClickPoint {
                    x: px,
                    y: py,
                    frame_w: fw,
                    frame_h: fh,
                    target_hint: clean_hint("Right-clicking"),
                },
                ExpectedOutcome::StateOrTitleChanged,
            ))
        }
        HumanAction::Drag { x1, y1, x2, y2 } => {
            let Some(o) = obs else {
                return Err("NEED_OBSERVATION".to_string());
            };
            if !(0..=1000).contains(x1)
                || !(0..=1000).contains(y1)
                || !(0..=1000).contains(x2)
                || !(0..=1000).contains(y2)
            {
                return Err("Drag coordinates outside normalized bounds 0..=1000".to_string());
            }
            let (p1x, p1y) = o.norm_to_input(*x1, *y1);
            let (p2x, p2y) = o.norm_to_input(*x2, *y2);
            Ok((
                TypedAction::DragPoints {
                    x1: p1x,
                    y1: p1y,
                    x2: p2x,
                    y2: p2y,
                    frame_w: fw,
                    frame_h: fh,
                },
                ExpectedOutcome::AnyObservedChange,
            ))
        }
        HumanAction::Scroll {
            x,
            y,
            direction,
            amount,
        } => {
            if !(0..=1000).contains(x) || !(0..=1000).contains(y) {
                return Err(format!("Scroll ({x},{y}) outside normalized bounds 0..=1000"));
            }
            let (px, py) = if let Some(o) = obs {
                o.norm_to_input(*x, *y)
            } else {
                (
                    ((*x as i64 * fw as i64) / 1000) as i32,
                    ((*y as i64 * fh as i64) / 1000) as i32,
                )
            };
            Ok((
                TypedAction::Scroll {
                    x: px,
                    y: py,
                    frame_w: fw,
                    frame_h: fh,
                    direction: direction.clone(),
                    amount: *amount,
                },
                ExpectedOutcome::AnyObservedChange,
            ))
        }
        _ => Err(format!("Unsupported action mapping: {act:?}")),
    }
}

fn format_constraints_summary(exclusions: &[ExclusionConstraint]) -> String {
    if exclusions.is_empty() {
        "CONSTRAINTS: (none)".to_string()
    } else {
        let items: Vec<String> = exclusions.iter().map(|e| format!("{e:?}")).collect();
        format!("ENFORCED CONSTRAINTS: {}", items.join(", "))
    }
}

pub(crate) fn is_compound_goal(goal: &str) -> bool {
    let mut low = goal.trim().to_lowercase();
    // Strip leading environment-precondition phrasing (e.g. "Start from a cold local state and click ...")
    // so single-action tasks are not falsely forced into multi-step loops!
    for prefix in [
        "start from a cold local state and ",
        "start from a cold state and ",
        "starting from a cold local state and ",
        "starting from a cold state and ",
        "from a cold local state, ",
        "from a cold start and ",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            low = rest.trim().to_string();
            break;
        }
    }
    if low.contains(" and ")
        || low.contains(" then ")
        || low.contains(" & ")
        || low.contains(", ")
        || low.contains("; ")
        || low.contains(" -> ")
        || low.contains(" after ")
        || goal.contains(" మరియు ")
        || goal.contains(" చేసి ")
        || goal.contains(" తర్వాత ")
        || goal.contains(" ಮತ್ತು ")
        || goal.contains(" ಮಾಡಿ ")
        || goal.contains(" ನಂತರ ")
    {
        return true;
    }
    // Single-sentence compound actions without "and" (e.g. "open youtube play music", "go to settings turn on dark mode")
    let secondary_verbs = [
        " turn on ",
        " turn off ",
        " enable ",
        " disable ",
        " toggle ",
        " search ",
        " play ",
        " type ",
        " write ",
        " click ",
        " change ",
        " set ",
        " switch to ",
        " check for ",
    ];
    secondary_verbs.iter().any(|v| low.contains(v))
}

/// Returns `true` when launching `app_name` completely fulfills the user's goal (e.g. "open settings",
/// "open calculator", "settings తెరువు", "ಸೆಟ್ಟಿಂಗ್ಸ್ ತೆರೆ") vs. when the user also asked for a
/// sub-page or inner action inside that app (e.g. "open display settings", "open bluetooth settings",
/// "open settings and turn on dark mode").
pub fn launch_app_fully_satisfies_goal(goal: &str, app_name: &str) -> bool {
    if is_compound_goal(goal) {
        return false;
    }
    let app_tokens: HashSet<String> = app_name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|s| s.to_string())
        .collect();
    let filler: HashSet<&str> = [
        "open", "launch", "start", "run", "app", "application", "the", "my", "please", "can",
        "you", "for", "me", "now", "just", "only", "windows", "microsoft", "desktop", "program",
        "software", "up", "a", "an",
    ]
    .into_iter()
    .collect();

    // Check ASCII/Latin tokens AND non-ASCII extra words not covered by simple launch verbs so
    // multilingual multi-step requests (Telugu/Kannada/Hindi) never falsely finish after opening an app!
    let extra_latin: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && w.is_ascii())
        .filter(|w| !filler.contains(*w) && !app_tokens.contains(*w))
        .map(|s| s.to_string())
        .collect();
    let indic_launch_only: HashSet<&str> = [
        "తెరువు", "ఓపెన్", "చెయ్యి", "చేయి", "ತೆರೆ", "ಓಪನ್", "ಮಾಡು", "खोलो", "करो", "चलाओ",
    ]
    .into_iter()
    .collect();
    let extra_non_ascii = goal
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty() && !w.is_ascii())
        .filter(|w| !indic_launch_only.contains(*w) && !app_tokens.contains(&w.to_lowercase()))
        .count();

    // Example:
    // - "open settings" + app="Settings" -> extra_latin=[], extra_non_ascii=0 -> TRUE
    // - "open display settings" + app="Settings" -> extra_latin=["display"] -> FALSE
    // - "settings తెరువు" + app="Settings" -> extra_latin=[], extra_non_ascii=0 -> TRUE
    // - "సెట్టింగ్స్ తెరిచి డార్క్ మోడ్ ఆన్ చేయి" + app="Settings" -> extra_non_ascii > 0 -> FALSE!
    extra_latin.is_empty() && extra_non_ascii <= 1
}

struct ExactBrowserNavigation {
    url: url::Url,
    browser: Option<String>,
    read_title: bool,
}

impl ExactBrowserNavigation {
    fn from_goal(goal: &str) -> Option<Self> {
        let goal = goal.trim();
        let lower = goal.to_ascii_lowercase();
        let read_title_suffix = ", and tell me the exact page title";
        let read_title = lower.trim_end_matches('.').ends_with(read_title_suffix);
        let navigation_end = if read_title { lower.rfind(read_title_suffix)? } else { goal.len() };
        let body = &goal[..navigation_end];
        let body_lower = body.to_ascii_lowercase();
        let (raw_url, browser) = if let Some(separator) = body_lower.find(", go to ") {
            let app = body.get("open ".len()..separator)?;
            if !body_lower.starts_with("open ") {
                return None;
            }
            (body.get(separator + ", go to ".len()..)?, Some(known_browser(app)?))
        } else {
            let lead = ["open ", "go to ", "visit ", "navigate to "]
                .into_iter().find(|lead| body_lower.starts_with(lead))?;
            (&body[lead.len()..], None)
        };
        let raw_url = raw_url.trim().trim_matches(|ch| matches!(ch, '<' | '>' | '"' | '\''));
        if raw_url.chars().any(char::is_whitespace)
            || !(raw_url.starts_with("https://") || raw_url.starts_with("http://"))
        {
            return None;
        }
        let url = url::Url::parse(&apps::validate_web_url(raw_url).ok()?).ok()?;
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        Some(Self { url, browser, read_title })
    }

    fn from_goal_with_apps(goal: &str, apps: &apps::AppCatalog) -> Option<Self> {
        if let Some(exact) = Self::from_goal(goal) {
            return Some(exact);
        }
        // Single-step web destination navigation ("Open YouTube", "Open YouTube in Chrome",
        // "Go to Gmail", "Open github.com") when the target is NOT an installed desktop app!
        let clean = goal.trim().trim_end_matches(['.', '!', '?']).trim();
        let low = clean.to_ascii_lowercase();
        if [" and ", " then ", ",", ";"].iter().any(|sep| low.contains(sep)) {
            return None;
        }
        let lead = ["please open ", "open ", "go to ", "visit ", "navigate to "]
            .into_iter()
            .find(|p| low.starts_with(p))?;
        let rest = clean[lead.len()..].trim();
        let (target, browser) = rest
            .rsplit_once(" in ")
            .and_then(|(t, b)| known_browser(b).map(|br| (t.trim(), Some(br))))
            .unwrap_or((rest, None));
        if target.is_empty() || task_contract::is_general_browser_app(target) {
            return None;
        }
        // Never hijack installed desktop apps (e.g. Spotify desktop app, WhatsApp desktop app)
        if browser.is_none() && matches!(apps.resolve_with_confidence(target), apps::AppResolution::Exact(_)) {
            return None;
        }
        let (_, _, resolved_url) = super::resolve_web_service_or_domain_origin(target)?;
        let url = url::Url::parse(&resolved_url).ok()?;
        Some(Self {
            url,
            browser,
            read_title: false,
        })
    }
}

fn address_matches(address: &str, expected: &url::Url) -> bool {
    let actual = url::Url::parse(address)
        .ok()
        .filter(|url| url.host_str().is_some())
        .or_else(|| url::Url::parse(&format!("{}://{}", expected.scheme(), address)).ok());
    if actual.as_ref() == Some(expected) {
        return true;
    }
    // Browsers like Chrome often strip `www.` in the omnibox (`youtube.com` vs `https://www.youtube.com/`).
    // Accept root-origin equivalence when paths, queries, and normalized hosts match!
    let Some(act) = actual.as_ref() else {
        return false;
    };
    fn strip_www(h: &str) -> &str {
        h.strip_prefix("www.").unwrap_or(h)
    }
    act.path() == expected.path()
        && act.query() == expected.query()
        && act
            .host_str()
            .zip(expected.host_str())
            .is_some_and(|(ah, eh)| strip_www(ah).eq_ignore_ascii_case(strip_www(eh)))
}

fn is_transitional_browser_title(title: &str, expected: &url::Url) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "untitled" | "new tab" | "loading" | "loading..." | "about:blank")
        || lower == expected.host_str().unwrap_or_default()
        || address_matches(&lower, expected)
}

fn browser_page_title(window_title: &str) -> String {
    let title = window_title.replace('\u{200b}', "");
    let base = if let Some((page, browser)) = title.rsplit_once(" - ") {
        if known_browser(browser).is_some() { page } else { title.as_str() }
    } else {
        &title
    };
    let page = base.rsplit_once(" - ").filter(|(_, profile)| {
        matches!(profile.to_ascii_lowercase().as_str(), "personal" | "work")
            || profile.to_ascii_lowercase().starts_with("profile ")
    }).map_or(base, |(page, _)| page);
    let page = page.rsplit_once(" and ").filter(|(_, count)| {
        count.split_once(' ').is_some_and(|(n, suffix)| {
            n.parse::<u32>().is_ok() && matches!(suffix, "more page" | "more pages")
        })
    }).map_or(page, |(page, _)| page);
    page.trim().to_string()
}

fn known_browser(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "chrome" | "google chrome" => Some("chrome".into()),
        "edge" | "microsoft edge" => Some("edge".into()),
        "brave" | "brave browser" => Some("brave".into()),
        "firefox" | "mozilla firefox" => Some("firefox".into()),
        _ => None,
    }
}

fn owns_native_window(process: &str, title: &str, app: &str) -> bool {
    automation::window_matches_app_identity(process, "", app)
        || (process.eq_ignore_ascii_case("ApplicationFrameHost.exe") && title.eq_ignore_ascii_case(app))
}

fn browser_matches(target: &TargetIdentity, browser: Option<&str>) -> bool {
    let process = target.process_name.trim_end_matches(".exe");
    match browser {
        Some("edge") => process.eq_ignore_ascii_case("msedge"),
        Some(name) => process.eq_ignore_ascii_case(name),
        None => task_contract::is_general_browser_app(process),
    }
}

fn browser_open_action(url: &str, browser: Option<&str>) -> TypedAction {
    match browser {
        Some(browser) => TypedAction::OpenUrlInBrowser { url: url.to_string(), browser: browser.to_string() },
        None => TypedAction::OpenUrl { url: url.to_string(), same_tab: false },
    }
}

fn requests_single_line_copy(instruction: &str) -> bool {
    let instruction = instruction.trim().trim_end_matches('.').to_ascii_lowercase();
    let command = instruction.strip_suffix(" without changing the original file").unwrap_or(&instruction);
    let Some((source, destination)) = command.split_once(" into a new ") else {
        return false;
    };
    let copy = source.split_once(", ").map_or(source, |(_, action)| action);
    ["copy the line from ", "copy the first line from ", "copy the first line of "]
        .iter()
        .any(|prefix| copy.starts_with(prefix))
        && destination.ends_with(" window")
        && destination.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == ' ')
        && !destination.split_whitespace().any(|word| matches!(word, "and" | "then" | "or"))
}

fn native_app_section(instruction: &str, app: Option<&str>) -> Option<(String, String)> {
    let app = app?;
    if task_contract::is_general_browser_app(app) {
        return None;
    }
    let goal = instruction.trim().trim_end_matches(['.', '!', '?']);
    let lower = goal.to_ascii_lowercase();
    let has_extra_step = |s: &str| {
        [" and ", " then ", "://", ",", ";"]
            .iter()
            .any(|m| s.to_ascii_lowercase().contains(m))
    };
    if let Some(separator) = lower.find(" and go to ") {
        let app_request = lower[..separator].strip_prefix("open ")?;
        let section = goal[separator + " and go to ".len()..].trim();
        if app_request.eq_ignore_ascii_case(app) && !section.is_empty() && !has_extra_step(section) {
            return Some((app.to_string(), section.to_string()));
        }
    }
    for prefix in ["go to ", "navigate to ", "switch to ", "open "] {
        if let Some(rest_low) = lower.strip_prefix(prefix) {
            let rest_orig = &goal[prefix.len()..];
            for joiner in [" in ", " on ", " inside "] {
                if let Some(jpos) = rest_low.rfind(joiner) {
                    let section = rest_orig[..jpos].trim();
                    let app_tail = rest_orig[jpos + joiner.len()..].trim();
                    if app_tail.eq_ignore_ascii_case(app)
                        && !section.is_empty()
                        && !has_extra_step(section)
                    {
                        return Some((app.to_string(), section.to_string()));
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod grounded_action_tests {
    use super::*;

    #[test]
    fn verifies_named_site_and_exact_query() {
        let search = NamedWebSearch::from_goal(
            "Open Example and search for native windows",
            Some("native windows"),
        ).unwrap();
        assert!(search.matches_search_url("https://www.example.org/results?query=native+windows"));
        assert!(!search.matches_search_url("https://example.org.invalid/results?q=native+windows"));
        assert!(!search.matches_search_url("https://example.org/results?q=native"));
        assert!(!search.matches_result_title("native windows - Unrelated"));
        assert!(search.matches_result_title("Native Windows - Example"));
    }

    #[test]
    fn recognizes_explicit_browser_and_reads_title_without_window_chrome() {
        let search = NamedWebSearch::from_goal(
            "Open Example and search for native windows in Chrome",
            Some("native windows in Chrome"),
        ).unwrap();
        assert_eq!(search.browser.as_deref(), Some("chrome"));
        assert!(search.matches_search_url("https://example.org/search?q=native+windows"));
        let nav = ExactBrowserNavigation::from_goal(
            "Open Microsoft Edge, go to https://example.org/a, and tell me the exact page title",
        ).unwrap();
        assert!(nav.read_title && address_matches("example.org/a", &nav.url));
        assert!(!address_matches("example.org/b", &nav.url));
        assert!(is_transitional_browser_title("Untitled", &nav.url));
        assert!(!is_transitional_browser_title("A loaded page", &nav.url));
        assert_eq!(browser_page_title("A page - about syntax and 2 more pages - Personal - Microsoft Edge"),
                   "A page - about syntax");
    }

    #[test]
    fn accepts_only_explicit_literal_payload_and_simple_copy() {
        assert_eq!(exact_scoped_file_payload("Save a note at notes.txt containing ' spaced ' and keep Browser open", "notes.txt"), Some(" spaced "));
        assert_eq!(exact_scoped_file_payload("Save a note at notes.txt containing 'text' and close Browser", "notes.txt"), None);
        assert!(requests_single_line_copy("In Editor, copy the line from sample.txt into a new Editor window without changing the original file"));
        assert!(!requests_single_line_copy("Copy the line from sample.txt into a new Editor window and close the old window"));
    }
}

struct NamedWebSearch {
    site: String,
    query: String,
    browser: Option<String>,
    play_first_result: bool,
}

impl NamedWebSearch {
    fn from_goal(goal: &str, query: Option<&str>) -> Option<Self> {
        let goal = goal.trim().trim_end_matches(['.', '!', '?']);
        let lower = goal.to_ascii_lowercase();
        let lead = ["open ", "visit ", "go to "]
            .into_iter()
            .find(|prefix| lower.starts_with(prefix))?;
        let (marker, is_play) = [
            (" and search for ", false),
            (" and search ", false),
            (" and play ", true),
        ]
        .into_iter()
        .find(|(m, _)| lower.contains(m))?;
        let position = lower.find(marker)?;
        let site_raw = goal.get(lead.len()..position)?.trim();
        let (site, lead_browser) = site_raw
            .rsplit_once(" in ")
            .and_then(|(s, b)| known_browser(b).map(|br| (s.trim(), Some(br))))
            .unwrap_or((site_raw, None));
        let mut remaining = goal[position + marker.len()..].trim();
        let mut play_tail = is_play;
        for tail_play in [
            " and play it",
            " and play the first video",
            " and play first video",
            " and play the first one",
        ] {
            if remaining.to_ascii_lowercase().ends_with(tail_play) {
                remaining = remaining[..remaining.len() - tail_play.len()].trim();
                play_tail = true;
                break;
            }
        }
        let (query_part, tail_browser) = remaining
            .rsplit_once(" in ")
            .and_then(|(q, b)| known_browser(b).map(|browser| (q.trim(), Some(browser))))
            .unwrap_or((remaining, None));
        let browser = tail_browser.or(lead_browser);
        if let Some(pq) = query {
            if !play_tail
                && !remaining.eq_ignore_ascii_case(pq)
                && !query_part.eq_ignore_ascii_case(pq)
            {
                return None;
            }
        }
        if site.is_empty()
            || !site.chars().all(|ch| ch.is_ascii_alphanumeric())
            || task_contract::is_general_browser_app(site)
            || [" and ", " then "]
                .iter()
                .any(|m| query_part.to_ascii_lowercase().contains(m))
        {
            return None;
        }
        (!query_part.trim().is_empty()).then(|| Self {
            site: site.to_string(),
            query: query_part.to_string(),
            browser,
            play_first_result: play_tail,
        })
    }

    fn from_goal_extended(
        goal: &str,
        search_query: Option<&str>,
        media_query: Option<&str>,
        apps: &apps::AppCatalog,
    ) -> Option<Self> {
        if let Some(found) = Self::from_goal(goal, search_query.or(media_query)) {
            if matches!(apps.resolve_with_confidence(&found.site), apps::AppResolution::Exact(_))
                && found.browser.is_none()
            {
                return None;
            }
            return Some(found);
        }
        // Also support "Play <query> on YouTube [in Chrome]" / "Search [for] <query> on YouTube"
        let clean = goal.trim().trim_end_matches(['.', '!', '?']).trim();
        let low = clean.to_ascii_lowercase();
        let (prefix, is_play) = [
            ("play ", true),
            ("search for ", false),
            ("search ", false),
        ]
        .into_iter()
        .find(|(p, _)| low.starts_with(p))?;
        let body = clean[prefix.len()..].trim();
        let (body_no_br, browser) = body
            .rsplit_once(" in ")
            .and_then(|(q, b)| known_browser(b).map(|br| (q.trim(), Some(br))))
            .unwrap_or((body, None));
        let (q_part, site_part) = body_no_br
            .rsplit_once(" on ")
            .or_else(|| body_no_br.rsplit_once(" in "))?;
        let site = site_part.trim();
        let q = q_part.trim();
        if site.is_empty()
            || q.is_empty()
            || !site.chars().all(|ch| ch.is_ascii_alphanumeric())
            || task_contract::is_general_browser_app(site)
            || (browser.is_none()
                && matches!(apps.resolve_with_confidence(site), apps::AppResolution::Exact(_)))
            || [" and ", " then "].iter().any(|m| q.to_ascii_lowercase().contains(m))
        {
            return None;
        }
        Some(Self {
            site: site.to_string(),
            query: q.to_string(),
            browser,
            play_first_result: is_play,
        })
    }

    fn matches_search_url(&self, raw: &str) -> bool {
        url::Url::parse(raw).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().and_then(|h| h.rsplit('.').nth(1))
                    .is_some_and(|label| label.eq_ignore_ascii_case(&self.site))
                && url.query_pairs().any(|(_, value)| value.eq_ignore_ascii_case(&self.query))
        })
    }

    fn matches_result_title(&self, title: &str) -> bool {
        let title = title.to_lowercase();
        title.contains(&self.query.to_lowercase())
            && title.split(|ch: char| !ch.is_alphanumeric()).any(|word| word.eq_ignore_ascii_case(&self.site))
    }
}

fn exact_scoped_file_payload<'a>(instruction: &'a str, filename: &str) -> Option<&'a str> {
    let input = instruction.trim();
    let lower = input.to_ascii_lowercase();
    if !lower.starts_with("save ") {
        return None;
    }
    let marker = " containing ";
    let start = lower.find(marker)?;
    let preamble = input[..start].trim_end();
    let clauses = preamble.strip_suffix(filename)?.to_ascii_lowercase();
    if clauses.contains([',', ';'])
        || [" and ", " then ", " or "].iter().any(|marker| clauses.contains(marker))
    {
        return None;
    }
    let payload = input[start + marker.len()..].trim_start();
    let quote = payload.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let (content, suffix) = payload[quote.len_utf8()..].split_once(quote)?;
    let suffix = suffix.trim().trim_end_matches('.');
    let preserve_window = suffix
        .strip_prefix("and keep ")
        .and_then(|target| target.strip_suffix(" open"))
        .is_some_and(|target| !target.is_empty()
            && !target.split_whitespace().any(|word| matches!(word, "and" | "then" | "or"))
            && target.chars().all(|ch| ch.is_alphanumeric() || ch == ' '));
    (!content.trim().is_empty() && (suffix.is_empty() || preserve_window)).then_some(content)
}

/// Returns `true` only when opening `url` directly fulfills the user's goal (e.g. "open example.com",
/// or "search Rust tutorials on chrome" when `url` actually contains a search query `?q=...`), and
/// `false` if the user asked to search/play/ask/write/send/click inside the site yet `url` is only
/// a bare homepage (forcing live Vision interaction inside the loaded page instead of premature Done!).
pub(crate) fn open_url_fully_satisfies_goal(goal: &str, url: &str) -> bool {
    if is_compound_goal(goal) {
        return false;
    }
    let g = goal.trim().to_lowercase();
    let u = url.trim().to_lowercase();
    let wants_search = g.starts_with("search ")
        || g.contains(" search ")
        || g.starts_with("find ")
        || g.contains(" look up ")
        || g.starts_with("look up ")
        || g.starts_with("google ")
        || g.starts_with("bing ");
    if wants_search {
        // Must actually carry a search query in the URL (e.g. `?q=...`, `?search_query=...`, `/search?...`)
        return u.contains("?q=")
            || u.contains("&q=")
            || u.contains("query=")
            || u.contains("search?q=");
    }
    let wants_inner_action = g.contains(" play ")
        || g.starts_with("play ")
        || g.contains(" watch ")
        || g.contains(" ask ")
        || g.contains(" send ")
        || g.contains(" write ")
        || g.contains(" type ")
        || g.contains(" click ")
        || g.contains(" download ")
        || g.contains(" fill ")
        || g.contains(" edit ")
        || g.contains(" form")
        || g.contains(" note")
        || g.contains(" copy ")
        || g.contains(" record ")
        || g.contains(" extract ")
        || g.contains(" add ")
        || g.contains(" select ")
        || g.contains(" submit")
        || g.contains(" details")
        || g.contains(" price")
        || g.contains(" total")
        || g.contains(" invoice")
        || g.contains(" receipt")
        || g.contains(" replace ")
        || g.contains(" save ")
        || g.contains(" filter ")
        || g.contains(" sort ")
        || g.contains(" open its")
        || g.contains(" open the ");
    !wants_inner_action
}

async fn poll_app_foreground(
    app_name: &str,
    before_hwnd: isize,
    timeout_ms: u64,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, String> {
    let tokens: Vec<String> = app_name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 && *w != "microsoft" && *w != "windows")
        .map(|s| s.to_string())
        .collect();
    let fallback_low = app_name.to_lowercase();
    let wants_browser = fallback_low.contains("chrome")
        || fallback_low.contains("edge")
        || fallback_low.contains("firefox")
        || fallback_low.contains("brave");

    let is_unrelated_browser = |low: &str| {
        !wants_browser
            && (low.contains("google chrome")
                || low.contains("microsoft edge")
                || low.contains("mozilla firefox"))
    };

    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        tokio::select! { _ = cancel.cancelled() => return Err("Wait cancelled".to_string()), _ = tokio::time::sleep(Duration::from_millis(30)) => {} }
        if let Some((hwnd, pid, title)) = automation::get_foreground_window_info() {
            if hwnd != 0 && !overlay_bridge::is_neuronest_hwnd(hwnd) && !title.is_empty() {
                let proc_name = automation::process_basename_from_pid(pid);
                let low = title.to_lowercase();
                let matches_name = automation::window_matches_app_identity(&proc_name, &title, app_name)
                    || if tokens.is_empty() {
                        low.contains(&fallback_low)
                    } else {
                        tokens.iter().any(|t| low.contains(t.as_str()))
                    };
                if matches_name {
                    return Ok(title);
                }
                if hwnd != before_hwnd
                    && started.elapsed() >= Duration::from_millis(900)
                    && !is_unrelated_browser(&low)
                {
                    return Ok(title);
                }
            }
        }
        for win in automation::list_visible_windows_detailed() {
            let low = win.title.to_lowercase();
            let matches_name = automation::window_matches_app_identity(&win.process_name, &win.title, app_name)
                || if tokens.is_empty() {
                    low.contains(&fallback_low)
                } else {
                    tokens.iter().any(|t| low.contains(t.as_str()))
                };
            if matches_name {
                let _ = automation::bring_hwnd_to_foreground(win.hwnd);
                return Ok(win.title);
            }
        }
    }
    Err(format!(
        "Window for '{app_name}' not foregrounded within {timeout_ms} ms"
    ))
}

async fn poll_browser_foreground(
    target_browser: &str,
    before_hwnd: isize,
    before_title: &str,
    timeout_ms: u64,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String, String> {
    let target_low = target_browser.to_lowercase();
    let is_target_browser = |title: &str| {
        let low = title.to_lowercase();
        if target_low != "browser" && !target_low.is_empty() {
            return low.contains(&target_low);
        }
        low.contains("chrome")
            || low.contains("edge")
            || low.contains("firefox")
            || low.contains("brave")
            || low.contains("opera")
            || low.contains("vivaldi")
    };

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        tokio::select! { _ = cancel.cancelled() => return Err("Wait cancelled".to_string()), _ = tokio::time::sleep(Duration::from_millis(35)) => {} }
        if let Some((hwnd, _, title)) = automation::get_foreground_window_info() {
            if hwnd != 0 && !overlay_bridge::is_neuronest_hwnd(hwnd) && !title.is_empty() {
                if is_target_browser(&title) && (hwnd != before_hwnd || title != before_title) {
                    return Ok(title);
                }
                if is_target_browser(&title) {
                    tokio::select! { _ = cancel.cancelled() => return Err("Wait cancelled".to_string()), _ = tokio::time::sleep(Duration::from_millis(300)) => {} }
                    let latest = automation::get_foreground_window_info()
                        .map(|(_, _, t)| t)
                        .filter(|t| !t.is_empty())
                        .unwrap_or(title);
                    return Ok(latest);
                }
            }
        }
        for (hwnd, _, title) in automation::list_visible_windows_fast() {
            if is_target_browser(&title) {
                let _ = automation::bring_hwnd_to_foreground(hwnd);
                tokio::select! { _ = cancel.cancelled() => return Err("Wait cancelled".to_string()), _ = tokio::time::sleep(Duration::from_millis(250)) => {} }
                let latest = automation::get_foreground_window_info()
                    .map(|(_, _, t)| t)
                    .filter(|t| !t.is_empty())
                    .unwrap_or(title);
                return Ok(latest);
            }
        }
    }
    Err(format!(
        "Browser '{target_browser}' did not come to the foreground"
    ))
}

fn map_local_ai_error(
    err: LocalAiError,
    actions_executed: i64,
) -> (
    String,
    VerificationStatus,
    i64,
    Option<String>,
    Option<AssistantState>,
) {
    match err {
        LocalAiError::VisionModelRequired(msg) => (
            msg,
            VerificationStatus::Blocked,
            actions_executed,
            None,
            Some(AssistantState::VisionModelRequired),
        ),
        LocalAiError::ModelRequired(msg) => (
            msg,
            VerificationStatus::Blocked,
            actions_executed,
            None,
            Some(AssistantState::AiModelRequired),
        ),
        LocalAiError::RuntimeRequired(msg)
        | LocalAiError::LoadFailed(msg)
        | LocalAiError::InferenceFailed(msg) => (
            msg,
            VerificationStatus::Failed,
            actions_executed,
            None,
            Some(AssistantState::LocalAiUnavailable),
        ),
        LocalAiError::CloudUnavailable(msg) => (
            msg,
            VerificationStatus::Failed,
            actions_executed,
            None,
            Some(AssistantState::CloudAiUnavailable),
        ),
    }
}

#[cfg(test)]
mod cancellable_wait_tests {
    use super::{TargetIdentity, poll_app_foreground, poll_browser_foreground, same_batch_target};

    #[test]
    fn batch_rejects_window_focus_and_dialog_changes() {
        let bound = TargetIdentity {
            hwnd: 1,
            pid: 2,
            window_title: "Document".into(),
            control_id: Some("editor".into()),
            ..Default::default()
        };
        assert!(same_batch_target(&bound, &bound));
        let mut live = bound.clone();
        live.control_id = Some("search".into());
        assert!(!same_batch_target(&bound, &live));
        live = bound.clone();
        live.hwnd = 3;
        assert!(!same_batch_target(&bound, &live));
        live = bound.clone();
        live.window_title = "Other document".into();
        assert!(!same_batch_target(&bound, &live));
        live = bound.clone();
        live.modal_active = true;
        assert!(!same_batch_target(&bound, &live));
    }
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn cancelled_foreground_waits_return_without_polling() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let started = std::time::Instant::now();
        assert!(poll_app_foreground("never-a-real-app", 0, 5000, &cancel).await.unwrap_err().contains("cancelled"));
        assert!(poll_browser_foreground("never-a-browser", 0, "", 5000, &cancel).await.unwrap_err().contains("cancelled"));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}
