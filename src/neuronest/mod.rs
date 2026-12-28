//! NeuroNest Core Engine — Single-Path Accessibility-First Session Controller & Dispatcher.
//!
//! Architecture (Upgraded Milestone 1–2):
//! - One exclusive `SessionController` owns every run (`run_id`, monotonic `goal_revision`,
//!   per-run `CancellationToken`, persistent `GoalSpec`, bound multi-slot confirmations,
//!   and resumable `WaitingForAnswer` clarification checkpoints).
//! - One mandatory `ActionDispatcher` gates EVERY side effect (desktop input, UIA, window/browser
//!   navigation, app launch, AND local file mutations) with independent `PermissionEngine`,
//!   mode capability boundaries (`Answer` / `Guide` / `Draft` / `Execute`), negative constraints,
//!   cross-app semantic hazard checks, state reconciliation, and post-action verification.

pub mod agent;
pub mod app_understanding;
pub mod apps;
pub mod automation;
pub mod browser_cdp;
pub mod compact_policy;
pub mod custom_cursor;
pub mod desktop_agent;
pub mod dispatcher;
pub mod documents;
pub mod duplex;
pub mod experience_loop;
pub mod files;
pub mod gameplay_loop;
pub mod grounding;
pub mod hardware;
pub mod hybrid_router;
pub mod intelligence;
pub mod live_stream;
pub mod local_rag;
pub mod memory;
pub mod models;
pub mod nvidia;
pub mod overlay_bridge;
pub mod planner;
pub mod recovery_v4;
pub mod router;
pub mod security;
pub mod self_correct;
pub mod session;
pub mod skills_v5;
pub mod storage;
pub mod task_contract;
pub mod task_graph;
pub mod telemetry_v6;
pub mod temporal;
pub mod tool_schema;
pub mod uia_win32;
pub mod uia_worker;
pub mod verification;
pub mod verifier_v4;
pub mod vision;
pub mod voice;
pub mod voice_intent;
pub mod web_backend;
pub mod workflow_compiler;
pub mod world_model;
pub mod writing;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use self::apps::AppCatalog;
use self::dispatcher::{
    ActionDispatcher, ActionEnvelope, DesktopActuator, DispatchOutcome, ExpectedOutcome,
    OutcomeStatus, TargetIdentity, TypedAction,
};
use self::hardware::{HardwareManager, HardwareProfileInfo, LiveResourceMetrics};
use self::models::{ModelCatalogEntry, ModelManager, RuntimeStatusInfo};
use self::router::{ModelFreeCommand, RouteLevel, SessionRecallKind};
use self::security::{
    detect_prompt_injection, Capability, PendingConfirmation,
    PermissionEngine, PermissionEntry, RiskLevel,
};
use self::session::{
    ClarificationCheckpoint, IntentClass, OperationMode, SessionController,
};
use self::storage::{AppSettings, LocalStore, TaskRecord};
use self::verification::VerificationStatus;
use self::voice::{AudioDeviceList, VoiceEngine};

#[allow(dead_code)]
pub(crate) const MAX_AGENT_TURNS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantState {
    Idle,
    Listening,
    Transcribing,
    Thinking,
    Planning,
    Executing,
    Speaking,
    WaitingConfirmation,
    WaitingAnswer,
    WaitingForApp,
    Paused,
    Recovering,
    Completed,
    Partial,
    Blocked,
    Unverified,
    Cancelled,
    Error,
    ModelDownloading,
    ModelLoading,
    VisionModelRequired,
    AiModelRequired,
    LocalAiUnavailable,
    CloudAiUnavailable,
    Offline,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionMode {
    Answer,
    Guide,
    Draft,
    Execute,
}

impl InteractionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            InteractionMode::Answer => "answer",
            InteractionMode::Guide => "guide",
            InteractionMode::Draft => "draft",
            InteractionMode::Execute => "execute",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "answer" => InteractionMode::Answer,
            "guide" => InteractionMode::Guide,
            "draft" => InteractionMode::Draft,
            _ => InteractionMode::Execute,
        }
    }

    pub fn to_operation_mode(self) -> OperationMode {
        match self {
            InteractionMode::Answer => OperationMode::Answer,
            InteractionMode::Guide => OperationMode::Guide,
            InteractionMode::Draft => OperationMode::Draft,
            InteractionMode::Execute => OperationMode::Execute,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantStatusPayload {
    pub state: AssistantState,
    pub mode: InteractionMode,
    pub active_task_id: Option<String>,
    pub route_label: String,
    pub route_level: Option<RouteLevel>,
    pub status_message: String,
    #[serde(default)]
    pub current_task_summary: String,
    #[serde(default)]
    pub current_action_summary: String,
    pub transcript: String,
    pub reply: String,
    pub pending_confirmation: Option<PendingConfirmation>,
    pub mic_active: bool,
    pub tts_active: bool,
    pub audio_level: f32,
    pub loaded_model: Option<String>,
    pub download_progress: Option<f32>,
    #[serde(default)]
    pub continuous_listening_active: bool,
    #[serde(default)]
    pub live_queue_count: usize,
    #[serde(default)]
    pub partial_transcript: String,
}

pub type StatusCallback = Arc<dyn Fn(AssistantStatusPayload) + Send + Sync>;

#[allow(dead_code)]
enum PendingAction {
    FullTask {
        instruction: String,
        mode: InteractionMode,
        task_id: String,
        goal_revision: u64,
    },
    HeldCommit {
        target_hwnd: isize,
        target_title: String,
        action: TypedAction,
        instruction: String,
        summary: String,
        mode: InteractionMode,
        task_id: String,
        goal_revision: u64,
    },
    HeldBrowserDomCommit {
        binding: browser_cdp::ScopedTabBinding,
        dom_id: usize,
        label: String,
        target_hwnd: isize,
        target_title: String,
        instruction: String,
        summary: String,
        mode: InteractionMode,
        task_id: String,
        goal_revision: u64,
    },
    HeldFileTrash {
        path: PathBuf,
        instruction: String,
        mode: InteractionMode,
        task_id: String,
        goal_revision: u64,
    },
}

pub struct NeuroNestEngine {
    pub store: Arc<LocalStore>,
    pub hardware: Arc<HardwareManager>,
    pub permissions: Arc<PermissionEngine>,
    pub models: Arc<ModelManager>,
    pub nvidia: Arc<nvidia::NvidiaClient>,
    pub voice: Arc<VoiceEngine>,
    pub apps: Arc<AppCatalog>,
    pub session: Arc<SessionController>,
    pub dispatcher: Arc<ActionDispatcher>,
    pub world_model: Arc<world_model::LiveWorldModel>,
    status: Mutex<AssistantStatusPayload>,
    settings: Mutex<AppSettings>,
    pub(crate) cancelled: Arc<AtomicBool>,
    pub(crate) paused: Arc<AtomicBool>,
    task_running: Arc<AtomicBool>,
    pub(crate) expected_cursor: Arc<Mutex<Option<(i32, i32)>>>,
    pub(crate) steering_queue: Mutex<Vec<String>>,
    pub(crate) last_inference_ms: Mutex<Option<u64>>,
    pub(crate) last_perception: Mutex<Option<vision::PerceptionTimings>>,
    pub(crate) screen_capture_gate: Arc<tokio::sync::Mutex<()>>,
    last_task_ms: Mutex<Option<u64>>,
    pub(crate) last_screenshots_count: Arc<AtomicUsize>,
    pub(crate) last_task_diagnostics: Arc<Mutex<Option<task_contract::TaskDiagnosticTrace>>>,
    pending_actions: Mutex<HashMap<String, PendingAction>>,
    on_status: Mutex<Option<StatusCallback>>,
    // V6 W07 / W08 / W09 / W10 production integrations (no longer test-only!)
    pub skills: Mutex<skills_v5::SkillRegistry>,
    pub duplex_race: Mutex<duplex::DuplexRaceController>,
    pub active_draft: Mutex<Option<writing::DraftBuffer>>,
    pub tts_speaking: Arc<AtomicBool>,
    pub(crate) prewarmed_uia:
        Arc<Mutex<Option<(Instant, isize, uia_win32::UiaInspectionReport)>>>,
    pub(crate) prewarm_in_flight: Arc<AtomicBool>,
    pub(crate) recent_simultaneous_web_preopen: Mutex<Option<(String, Instant)>>,
}

impl NeuroNestEngine {
    pub fn init() -> Result<Self, String> {
        automation::ensure_dpi_aware();
        let store = Arc::new(LocalStore::open_default().map_err(|e| e.to_string())?);
        let apps = Arc::new(AppCatalog::new_background());
        let dispatcher = Arc::new(ActionDispatcher::new_windows());
        let models_dir = storage::app_data_root().join("models");
        let models = Arc::new(ModelManager::new(models_dir));
        Self::init_internal_with_models(store, apps, dispatcher, models)
    }

    /// Production profile constructor using the REAL Windows desktop dispatcher, REAL app catalog,
    /// and caller-selected isolated SQLite DB + managed models/runtime directories.
    pub fn init_with_profile(
        db_path: &std::path::Path,
        models_dir: PathBuf,
        runtime_dir: PathBuf,
    ) -> Result<Self, String> {
        automation::ensure_dpi_aware();
        let store = Arc::new(LocalStore::open(db_path).map_err(|e| e.to_string())?);
        let apps = Arc::new(AppCatalog::new_background());
        let dispatcher = Arc::new(ActionDispatcher::new_windows());
        let models = Arc::new(ModelManager::with_dirs(models_dir, runtime_dir));
        Self::init_internal_with_models(store, apps, dispatcher, models)
    }

    /// Deterministic isolated constructor for integration & regression testing (never touches
    /// personal SQLite database, real desktop apps, or real Windows input).
    pub fn init_isolated(
        store: Arc<LocalStore>,
        apps: Arc<AppCatalog>,
        actuator: Arc<dyn DesktopActuator>,
    ) -> Result<Self, String> {
        let dispatcher = Arc::new(ActionDispatcher::new(actuator));
        let models_dir = storage::app_data_root().join("models");
        let models = Arc::new(ModelManager::new(models_dir));
        Self::init_internal_with_models(store, apps, dispatcher, models)
    }

    fn init_internal_with_models(
        store: Arc<LocalStore>,
        apps: Arc<AppCatalog>,
        dispatcher: Arc<ActionDispatcher>,
        models: Arc<ModelManager>,
    ) -> Result<Self, String> {
        let settings = store.load_settings().unwrap_or_default();
        custom_cursor::set_action_speed_mode(&settings.action_speed);
        automation::set_physical_keyboard_takeover_enabled(settings.pause_on_mouse_move);
        let _ = store.prune_expired(settings.retention_days);
        let hardware = Arc::new(HardwareManager::detect());
        let nvidia = Arc::new(nvidia::NvidiaClient::new());
        let permissions = Arc::new(PermissionEngine::new());
        let voice = Arc::new(VoiceEngine::new());
        let session = Arc::new(SessionController::new());
        let world_model = Arc::new(world_model::LiveWorldModel::new());

        let mode = InteractionMode::from_str_lossy(&settings.interaction_mode);
        let initial_loaded = if settings.ai_provider.eq_ignore_ascii_case("nvidia")
            && nvidia::resolve_api_key(&store).is_some()
            && permissions.is_granted(&store, Capability::NetworkAccess)
        {
            Some(format!(
                "NVIDIA · {}",
                nvidia::short_model_label(&settings.nvidia_model)
            ))
        } else {
            None
        };

        // Check for incomplete pre-mutation file journals on startup (F3 crash recovery)
        let incomplete_journals = files::reconcile_incomplete_journals(&store);
        let startup_msg = if incomplete_journals.is_empty() {
            "Ready".to_string()
        } else {
            format!(
                "Ready ({} pending file recovery journal(s) available in Activity)",
                incomplete_journals.len()
            )
        };

        let initial_status = AssistantStatusPayload {
            state: AssistantState::Idle,
            mode,
            active_task_id: None,
            route_label: "Desktop Agent".to_string(),
            route_level: None,
            status_message: startup_msg,
            current_task_summary: "No active task — ready for your command".to_string(),
            current_action_summary: "Waiting for voice or text instruction".to_string(),
            transcript: String::new(),
            reply: String::new(),
            pending_confirmation: None,
            mic_active: false,
            tts_active: false,
            audio_level: 0.0,
            loaded_model: initial_loaded,
            download_progress: None,
            continuous_listening_active: false,
            live_queue_count: 0,
            partial_transcript: String::new(),
        };

        Ok(Self {
            store,
            hardware,
            permissions,
            models,
            nvidia,
            voice,
            apps,
            session,
            dispatcher,
            world_model,
            status: Mutex::new(initial_status),
            settings: Mutex::new(settings),
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            task_running: Arc::new(AtomicBool::new(false)),
            expected_cursor: Arc::new(Mutex::new(None)),
            steering_queue: Mutex::new(Vec::new()),
            last_inference_ms: Mutex::new(None),
            last_perception: Mutex::new(None),
            screen_capture_gate: Arc::new(tokio::sync::Mutex::new(())),
            last_task_ms: Mutex::new(None),
            last_screenshots_count: Arc::new(AtomicUsize::new(0)),
            last_task_diagnostics: Arc::new(Mutex::new(None)),
            pending_actions: Mutex::new(HashMap::new()),
            on_status: Mutex::new(None),
            skills: Mutex::new(skills_v5::SkillRegistry::load_from_path(
                &skills_v5::SkillRegistry::default_registry_path(),
            )),
            duplex_race: Mutex::new(duplex::DuplexRaceController::default()),
            active_draft: Mutex::new(None),
            tts_speaking: Arc::new(AtomicBool::new(false)),
            prewarmed_uia: Arc::new(Mutex::new(None)),
            prewarm_in_flight: Arc::new(AtomicBool::new(false)),
            recent_simultaneous_web_preopen: Mutex::new(None),
        })
    }

    pub fn set_status_callback(&self, cb: StatusCallback) {
        *self.on_status.lock().unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    fn emit_status(&self) {
        let payload = self.status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(cb) = self.on_status.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cb(payload);
        }
    }

    pub fn update_status<F>(&self, f: F)
    where
        F: FnOnce(&mut AssistantStatusPayload),
    {
        {
            let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut st);
        }
        self.emit_status();
    }

    pub fn get_status(&self) -> AssistantStatusPayload {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn is_task_running(&self) -> bool {
        self.task_running.load(Ordering::SeqCst) || self.session.is_active()
    }

    /// Number of screenshots captured during the most recent agent task (0 for Intent-First direct tools).
    pub fn last_perception_timings(&self) -> Option<vision::PerceptionTimings> {
        self.last_perception.lock().unwrap_or_else(|err| err.into_inner()).clone()
    }

    pub fn last_screenshots_taken(&self) -> usize {
        self.last_screenshots_count.load(Ordering::SeqCst)
    }

    /// Check whether physical user mouse movement diverged beyond the configured tremor deadband
    /// OR the user physically typed on the keyboard (`G006`, `G126`).
    /// `pause_on_mouse_move = true` by default so manual user input always takes priority over AI
    /// control; users may disable `pause_on_mouse_move` to opt into concurrent dual-cursor mode.
    pub fn check_physical_mouse_takeover(&self) -> bool {
        if !self.get_settings().pause_on_mouse_move {
            return false;
        }
        if self.check_physical_keyboard_takeover() {
            return true;
        }
        self.check_physical_mouse_takeover_inner()
    }

    /// Detect genuine physical hardware keystrokes during active execution (`G006`) and yield
    /// immediately before synthetic typing can interleave with user typing.
    pub fn check_physical_keyboard_takeover(&self) -> bool {
        if !self.get_settings().pause_on_mouse_move
            || !self.task_running.load(Ordering::SeqCst)
            || self.paused.load(Ordering::SeqCst)
        {
            return false;
        }
        if automation::poll_physical_keyboard_takeover() {
            self.paused.store(true, Ordering::SeqCst);
            self.dispatcher.release_held_modifiers();
            overlay_bridge::clear_overlay();
            self.update_status(|st| {
                st.state = AssistantState::Paused;
                st.status_message =
                    "Paused (physical keyboard takeover) — choose Resume, Redirect, or Stop"
                        .to_string();
                st.current_action_summary = st.status_message.clone();
            });
            return true;
        }
        false
    }

    /// Async 40 ms physical mouse-takeover monitor for `tokio::select!` during in-flight LLM calls:
    /// catches human cursor movement (< 50 ms) even mid-inference without spawning background tasks.
    pub(crate) async fn wait_physical_mouse_takeover(&self) {
        if !self.get_settings().pause_on_mouse_move {
            std::future::pending::<()>().await;
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            if self.check_physical_mouse_takeover() {
                return;
            }
        }
    }

    fn check_physical_mouse_takeover_inner(&self) -> bool {
        if !self.task_running.load(Ordering::SeqCst)
            || self.paused.load(Ordering::SeqCst)
            || custom_cursor::is_gliding()
        {
            return false;
        }
        let expected = *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner());
        let Some((ex, ey)) = expected else {
            return false;
        };
        let Some((cx, cy)) = automation::get_cursor_pos() else {
            return false;
        };
        let deadband = self.get_settings().tremor_deadband_px.clamp(15, 200);
        let dx = (cx - ex).abs();
        let dy = (cy - ey).abs();
        if dx > deadband || dy > deadband {
            self.paused.store(true, Ordering::SeqCst);
            self.dispatcher.release_held_modifiers();
            overlay_bridge::clear_overlay();
            self.update_status(|st| {
                st.state = AssistantState::Paused;
                st.status_message =
                    "Paused (physical mouse takeover) — choose Resume, Redirect, or Stop".to_string();
            });
            return true;
        }
        false
    }

    /// Test helper: sets a simulated active task + expected cursor `(expected_x, expected_y)`
    /// and verifies takeover detection pauses when enabled.
    pub fn simulate_and_verify_takeover_detection(&self, expected_x: i32, expected_y: i32) -> bool {
        self.task_running.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((expected_x, expected_y));
        let tripped = self.check_physical_mouse_takeover_inner();
        let paused_state = self.get_status().state == AssistantState::Paused;
        self.task_running.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) = None;
        tripped && paused_state
    }

    /// Preemptive mid-task steering (F6, F28, F32):
    /// Increments `goal_revision` and cancels any in-flight turn BEFORE acknowledging,
    /// guaranteeing stale proposals from the superseded revision can NEVER reach the OS.
    /// Full-duplex mid-task intervention router (V5): classifies any incoming live utterance
    /// into one of the 8 intervention classes and routes it without interrupting execution on
    /// `StatusQuestion`, preserving verified progress on `Pause`/`Resume`/`ConstraintChange`/`GoalRevision`,
    /// and stopping immediately with modifier cleanup on `Cancellation`.
    pub fn handle_mid_task_intervention(
        &self,
        utterance: &str,
    ) -> (duplex::InterventionDecision, String) {
        let trimmed = utterance.trim();
        let st = self.get_status();
        let task_active = self.session.is_active();
        let waiting_clar = st.state == AssistantState::WaitingAnswer;
        let waiting_conf = st.state == AssistantState::WaitingConfirmation;
        let paused_now = self.paused.load(Ordering::SeqCst);
        let decision = duplex::classify_mid_task_intervention(
            trimmed,
            task_active,
            waiting_clar,
            waiting_conf,
            paused_now,
        );

        match decision.kind {
            duplex::InterventionKind::StopSpeaking => {
                // V6 TALK-01: Stop TTS playback ONLY without cancelling or pausing the active task!
                self.voice.stop_speaking();
                self.tts_speaking.store(false, Ordering::SeqCst);
                self.update_status(|st| st.tts_active = false);
                return (
                    decision,
                    "Stopped speaking; active task continues unchanged.".to_string(),
                );
            }
            duplex::InterventionKind::StatusQuestion => {
                // Non-interrupting live status answer: ZERO pause, ZERO revision bump, ZERO cancel!
                let live_reply = if !st.current_action_summary.trim().is_empty() {
                    format!(
                        "Currently {:?} on '{}': {}",
                        st.state, st.current_task_summary, st.current_action_summary
                    )
                } else {
                    format!("Currently {:?}: {}", st.state, st.status_message)
                };
                return (decision, live_reply);
            }
            duplex::InterventionKind::Pause => {
                self.duplex_race
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pause();
                self.pause();
                return (decision, "Paused execution; verified progress preserved.".to_string());
            }
            duplex::InterventionKind::Resume => {
                self.duplex_race
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .resume();
                self.resume();
                return (decision, "Resumed task execution.".to_string());
            }
            duplex::InterventionKind::Cancellation => {
                self.duplex_race
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cancel();
                self.emergency_stop();
                return (
                    decision,
                    "Cancelled immediately — zero further OS actions will run.".to_string(),
                );
            }
            duplex::InterventionKind::ConstraintChange
            | duplex::InterventionKind::GoalRevision
            | duplex::InterventionKind::Clarification => {
                self.steer_running_task(trimmed.to_string());
                return (
                    decision,
                    format!("Applied mid-task update: {trimmed}"),
                );
            }
            duplex::InterventionKind::NewTask => {
                return (
                    decision,
                    format!("Ready to execute new task: {trimmed}"),
                );
            }
        }
    }

    pub fn steer_running_task(&self, redirection: String) {
        let trimmed = redirection.trim();
        if trimmed.is_empty() {
            return;
        }
        // Unified V6 W07 reducer backed by `DuplexRaceController` & `classify_mid_task_intervention`
        let st_now = self.get_status();
        let dec = duplex::classify_mid_task_intervention(
            trimmed,
            self.session.is_active(),
            st_now.state == AssistantState::WaitingAnswer,
            st_now.state == AssistantState::WaitingConfirmation,
            self.paused.load(Ordering::SeqCst),
        );
        if dec.kind == duplex::InterventionKind::StopSpeaking {
            self.voice.stop_speaking();
            self.tts_speaking.store(false, Ordering::SeqCst);
            self.update_status(|st| st.tts_active = false);
            return;
        }
        if dec.kind == duplex::InterventionKind::StatusQuestion {
            self.update_status(|st| {
                st.reply = format!(
                    "In progress ({:?}): {}",
                    st.state,
                    if st.current_action_summary.is_empty() {
                        &st.status_message
                    } else {
                        &st.current_action_summary
                    }
                );
            });
            return;
        }
        if dec.kind == duplex::InterventionKind::Pause {
            self.duplex_race.lock().unwrap_or_else(|e| e.into_inner()).pause();
            self.pause();
            return;
        }
        if dec.kind == duplex::InterventionKind::Resume {
            self.duplex_race.lock().unwrap_or_else(|e| e.into_inner()).resume();
            self.resume();
            return;
        }
        // Prompt-injection guard on steering too (F7)!
        if let Some(reason) = detect_prompt_injection(trimmed) {
            self.update_status(|st| {
                st.status_message = format!("Blocked unsafe redirection ({reason})");
            });
            return;
        }
        // V6 W07 / SAFE-01: Invalidate any pending approvals whenever recipient, destination, or
        // goal constraints change mid-task so stale approvals can NEVER authorize new targets!
        self.permissions.clear_pending();
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = self.duplex_race.lock().unwrap_or_else(|e| e.into_inner()).bump_revision();
        if let Some((_run_id, rev, cancelled_all)) = self.session.steer_active_run(trimmed) {
            self.paused.store(false, Ordering::SeqCst);
            if cancelled_all {
                automation::close_input_stop_gate();
                self.cancelled.store(true, Ordering::SeqCst);
                self.dispatcher.release_held_modifiers();
                overlay_bridge::clear_overlay();
                self.update_status(|st| {
                    st.state = AssistantState::Cancelled;
                    st.pending_confirmation = None;
                    st.status_message = "Cancelled by user correction — zero further actions".to_string();
                });
            } else {
                self.steering_queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(trimmed.to_string());
                self.update_status(|st| {
                    st.pending_confirmation = None;
                    st.status_message = format!("Updated goal (rev {rev}): {trimmed}");
                });
            }
        }
    }

    // =========================================================================
    // V6 W08 / W09 / W10 Production APIs (Skills, Preferences, Drafts, Recovery)
    // =========================================================================

    pub fn is_tts_speaking(&self) -> bool {
        self.tts_speaking.load(Ordering::SeqCst)
    }

    pub fn set_tts_speaking(&self, speaking: bool) {
        self.tts_speaking.store(speaking, Ordering::SeqCst);
    }

    /// Skydive Mid-Speech Desktop Pre-Observation:
    /// Captures the foreground COM UIA tree in the background while the user is still speaking
    /// (strictly respecting `ScreenObservation` permission and `observation_paused`), so Turn 1
    /// enters local `Holo2-4B` inference with 0 ms perception wait the instant speech ends!
    pub fn prewarm_perception_for_speech(&self) {
        if !self.dispatcher.actuator().is_real_desktop() {
            return;
        }
        if self.get_settings().observation_paused {
            return;
        }
        if !self
            .permissions
            .is_granted(&self.store, Capability::ScreenCapture)
        {
            return;
        }
        if self.prewarm_in_flight.swap(true, Ordering::SeqCst) {
            return;
        }
        let slot = self.prewarmed_uia.clone();
        let flag = self.prewarm_in_flight.clone();
        std::thread::spawn(move || {
            let rep = uia_win32::inspect_foreground_uia_detailed(180);
            if rep.hwnd != 0 && !rep.controls.is_empty() {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((Instant::now(), rep.hwnd, rep));
            }
            flag.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn take_fresh_prewarmed_uia(
        &self,
        max_age: std::time::Duration,
    ) -> Option<(isize, uia_win32::UiaInspectionReport)> {
        let mut g = self.prewarmed_uia.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ts, hwnd, rep)) = g.take() {
            if ts.elapsed() <= max_age && hwnd != 0 {
                return Some((hwnd, rep));
            }
        }
        None
    }

    pub fn list_skills(&self) -> Vec<skills_v5::ParameterizedSkill> {
        self.skills
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .skills
            .values()
            .cloned()
            .collect()
    }

    pub fn capture_skill_draft(
        &self,
        name: &str,
        target_app_family: &str,
        app_ui_fingerprint: &str,
        parameters: Vec<String>,
        steps: Vec<skills_v5::SkillStepTemplate>,
    ) -> Result<skills_v5::ParameterizedSkill, String> {
        if self.get_settings().private_session_mode {
            return Err("Private session mode is active — skill capture disabled.".to_string());
        }
        let mut reg = self.skills.lock().unwrap_or_else(|e| e.into_inner());
        let sk = reg.capture_skill_draft(name, target_app_family, app_ui_fingerprint, parameters, steps)?;
        let _ = reg.save_to_path(&skills_v5::SkillRegistry::default_registry_path());
        Ok(sk)
    }

    pub fn revoke_skill(&self, skill_id: &str) -> bool {
        let mut reg = self.skills.lock().unwrap_or_else(|e| e.into_inner());
        let ok = reg.revoke_skill(skill_id);
        if ok {
            let _ = reg.save_to_path(&skills_v5::SkillRegistry::default_registry_path());
        }
        ok
    }

    pub fn delete_skill(&self, skill_id: &str) -> bool {
        let mut reg = self.skills.lock().unwrap_or_else(|e| e.into_inner());
        let ok = reg.delete_skill(skill_id);
        if ok {
            let _ = reg.save_to_path(&skills_v5::SkillRegistry::default_registry_path());
        }
        ok
    }

    pub fn list_user_preferences(&self) -> Vec<storage::UserPreferenceRecord> {
        self.store.list_active_user_preferences().unwrap_or_default()
    }

    pub fn upsert_user_preference(
        &self,
        pref_key: &str,
        pref_value: &str,
        scope: &str,
        provenance: &str,
        expires_at: Option<String>,
    ) -> Result<(), String> {
        if self.get_settings().private_session_mode {
            return Err("Private session mode is active — preferences are not saved.".to_string());
        }
        let rec = storage::UserPreferenceRecord {
            pref_key: redact_sensitive_text(pref_key),
            pref_value: redact_sensitive_text(pref_value),
            scope: scope.to_string(),
            provenance: provenance.to_string(),
            created_at: Utc::now().to_rfc3339(),
            expires_at,
            revoked: false,
        };
        self.store.upsert_user_preference(&rec).map_err(|e| e.to_string())
    }

    pub fn revoke_user_preference(&self, pref_key: &str) -> Result<bool, String> {
        self.store.revoke_user_preference(pref_key).map_err(|e| e.to_string())
    }

    pub fn delete_user_preference(&self, pref_key: &str) -> Result<bool, String> {
        self.store.delete_user_preference(pref_key).map_err(|e| e.to_string())
    }

    /// Resume an interrupted or turn-limited `SessionCheckpointRecord` explicitly approved by the user (`G061`),
    /// preserving already-verified steps without repeating them and executing only the pending steps.
    pub async fn resume_session_checkpoint(&self, checkpoint_id: &str) -> Result<TaskRecord, String> {
        let cp = self
            .store
            .get_session_checkpoint(checkpoint_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Checkpoint '{checkpoint_id}' was not found"))?;
        if cp.status != "pending_user_resume" {
            return Err(format!(
                "Checkpoint '{checkpoint_id}' is '{}' and cannot be resumed again",
                cp.status
            ));
        }
        let pending_trimmed = cp.pending_step.trim();
        if pending_trimmed.is_empty() {
            let _ = self
                .store
                .update_session_checkpoint_status(checkpoint_id, "completed");
            return Err("Checkpoint has no remaining pending steps".to_string());
        }
        let _ = self
            .store
            .update_session_checkpoint_status(checkpoint_id, "resuming");

        let completed_list: Vec<String> =
            serde_json::from_str(&cp.verified_steps_json).unwrap_or_default();
        let resume_instruction = if completed_list.is_empty() {
            pending_trimmed.to_string()
        } else {
            format!(
                "{pending_trimmed} (Context from resumed task '{}': already completed [{}] — verify current window/file state first and do NOT repeat completed steps)",
                cp.redacted_goal,
                completed_list.join("; ")
            )
        };

        let rec = self.execute_instruction(resume_instruction).await?;
        let next_status = if rec.status == "completed" {
            "completed"
        } else if rec.status == "cancelled" {
            "dismissed"
        } else {
            "pending_user_resume"
        };
        let _ = self
            .store
            .update_session_checkpoint_status(checkpoint_id, next_status);
        Ok(rec)
    }

    pub fn list_uncertain_operations(&self) -> Vec<storage::OperationJournalRecord> {
        self.store.list_uncertain_operations().unwrap_or_default()
    }

    pub fn get_active_draft(&self) -> Option<writing::DraftBuffer> {
        self.active_draft.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn revise_active_draft_section(
        &self,
        section_index: usize,
        new_body: &str,
    ) -> Result<writing::DraftBuffer, String> {
        let mut guard = self.active_draft.lock().unwrap_or_else(|e| e.into_inner());
        let buf = guard
            .as_mut()
            .ok_or_else(|| "No active draft buffer to revise".to_string())?;
        let next_rev = buf.revision + 1;
        buf.revise_section(section_index, new_body, next_rev)?;
        Ok(buf.clone())
    }

    pub fn approve_active_draft(&self) -> Result<writing::DraftBuffer, String> {
        let mut guard = self.active_draft.lock().unwrap_or_else(|e| e.into_inner());
        let buf = guard
            .as_mut()
            .ok_or_else(|| "No active draft buffer to approve".to_string())?;
        let rev = buf.revision;
        buf.approve(rev)?;
        Ok(buf.clone())
    }

    pub fn get_settings(&self) -> AppSettings {
        self.settings.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn save_settings(&self, next: AppSettings) -> Result<(), String> {
        let _ = self.store.prune_expired(next.retention_days);
        self.store.save_settings(&next).map_err(|e| e.to_string())?;
        custom_cursor::set_action_speed_mode(&next.action_speed);
        automation::set_physical_keyboard_takeover_enabled(next.pause_on_mouse_move);
        let mode = InteractionMode::from_str_lossy(&next.interaction_mode);
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = next;
        self.update_status(|st| st.mode = mode);
        Ok(())
    }

    pub fn set_mode(&self, mode: InteractionMode) -> Result<(), String> {
        let mut cfg = self.get_settings();
        cfg.interaction_mode = mode.as_str().to_string();
        self.save_settings(cfg)
    }

    pub fn hardware_profile(&self) -> HardwareProfileInfo {
        self.hardware.profile()
    }

    pub fn live_metrics(&self) -> LiveResourceMetrics {
        let inf = *self.last_inference_ms.lock().unwrap_or_else(|e| e.into_inner());
        let task = *self.last_task_ms.lock().unwrap_or_else(|e| e.into_inner());
        let (runtime_status, routing_tier) = if self.is_nvidia_active() {
            let cfg = self.get_settings();
            (
                format!("NVIDIA NIM ({})", nvidia::short_model_label(&cfg.nvidia_model)),
                "Level 3 · Opt-In Cloud (NVIDIA NIM)".to_string(),
            )
        } else {
            match self.models.loaded_model_id() {
                Some(m) if self.models.is_loaded_model_vision() => (
                    format!("Local Vision AI ({m})"),
                    "Level 2 · Local Multimodal Vision".to_string(),
                ),
                Some(m) => (
                    format!("Local Text AI ({m})"),
                    "Level 1 · Local Text Reasoning".to_string(),
                ),
                None => (
                    "Idle (on-demand local runtime)".to_string(),
                    "Level 0 · Deterministic".to_string(),
                ),
            }
        };
        let mut metrics = self.hardware.sample_metrics_with_tree(
            inf,
            task,
            runtime_status,
            self.models.managed_pid(),
            self.voice.whisper_pid(),
            routing_tier,
        );
        metrics.last_perception = self.last_perception_timings();
        metrics
    }

    /// True when the user explicitly opted into NVIDIA NIM Free API, has a valid API key configured,
    /// and has `NetworkAccess` permission granted.
    pub fn is_nvidia_active(&self) -> bool {
        let cfg = self.get_settings();
        cfg.ai_provider.eq_ignore_ascii_case("nvidia")
            && nvidia::resolve_api_key(&self.store).is_some()
            && self.permissions.is_granted(&self.store, Capability::NetworkAccess)
    }

    /// Display string for the currently active AI model (NVIDIA NIM or local runtime).
    pub fn active_model_display(&self) -> Option<String> {
        if self.is_nvidia_active() {
            let cfg = self.get_settings();
            return Some(format!(
                "NVIDIA · {}",
                nvidia::short_model_label(&cfg.nvidia_model)
            ));
        }
        self.models.loaded_model_id()
    }

    /// Sanitized NVIDIA NIM configuration & curated model catalog (NEVER leaks raw API key).
    pub fn nvidia_config(&self) -> nvidia::NvidiaConfigStatus {
        let cfg = self.get_settings();
        let enabled = cfg.ai_provider.eq_ignore_ascii_case("nvidia")
            && self.permissions.is_granted(&self.store, Capability::NetworkAccess);
        self.nvidia
            .config_status(&self.store, enabled, &cfg.nvidia_model, cfg.nvidia_fast_mode)
    }

    /// Encrypt (Windows DPAPI) and save the user's free NVIDIA API key locally.
    /// When `enable_provider` is true, explicitly opts into NVIDIA NIM and grants `NetworkAccess`.
    pub fn save_nvidia_api_key(
        &self,
        raw_key: &str,
        enable_provider: bool,
    ) -> Result<nvidia::NvidiaConfigStatus, String> {
        let _masked = nvidia::save_api_key(&self.store, raw_key)?;
        if enable_provider {
            self.permissions
                .set(&self.store, Capability::NetworkAccess, true)
                .map_err(|e| e.to_string())?;
            let mut cfg = self.get_settings();
            cfg.ai_provider = "nvidia".to_string();
            if cfg.nvidia_model.trim().is_empty() {
                cfg.nvidia_model = nvidia::DEFAULT_NVIDIA_MODEL_ID.to_string();
            }
            self.save_settings(cfg)?;
        }
        let disp = self.active_model_display();
        self.update_status(|st| {
            st.loaded_model = disp;
        });
        Ok(self.nvidia_config())
    }

    /// Delete the stored NVIDIA API key and revert to 100% local offline mode if no env key exists.
    pub fn clear_nvidia_api_key(&self) -> Result<nvidia::NvidiaConfigStatus, String> {
        nvidia::clear_api_key(&self.store)?;
        self.nvidia.clear_session_history();
        if nvidia::resolve_api_key(&self.store).is_none() {
            let mut cfg = self.get_settings();
            if cfg.ai_provider.eq_ignore_ascii_case("nvidia") {
                cfg.ai_provider = "local".to_string();
                self.save_settings(cfg)?;
            }
        }
        let disp = self.active_model_display();
        self.update_status(|st| {
            st.loaded_model = disp;
        });
        Ok(self.nvidia_config())
    }

    /// Switch provider (`local` vs `nvidia`), change dropdown model, or toggle fast non-thinking mode.
    pub fn update_nvidia_settings(
        &self,
        enabled: bool,
        model_id: Option<String>,
        fast_mode: Option<bool>,
    ) -> Result<nvidia::NvidiaConfigStatus, String> {
        if enabled && nvidia::resolve_api_key(&self.store).is_none() {
            return Err(
                "Paste and save your free NVIDIA API key first before enabling NVIDIA API mode."
                    .to_string(),
            );
        }
        let mut cfg = self.get_settings();
        if let Some(m) = model_id {
            let trimmed = m.trim();
            if trimmed.is_empty() || trimmed.len() > 160 || trimmed.chars().any(char::is_whitespace) {
                return Err("Invalid NVIDIA model identifier.".to_string());
            }
            cfg.nvidia_model = trimmed.to_string();
        }
        if let Some(fm) = fast_mode {
            cfg.nvidia_fast_mode = fm;
        }
        cfg.ai_provider = if enabled {
            self.permissions
                .set(&self.store, Capability::NetworkAccess, true)
                .map_err(|e| e.to_string())?;
            "nvidia".to_string()
        } else {
            self.nvidia.clear_session_history();
            "local".to_string()
        };
        self.save_settings(cfg)?;
        let disp = self.active_model_display();
        self.update_status(|st| {
            st.loaded_model = disp;
        });
        Ok(self.nvidia_config())
    }

    /// Pre-warm the pooled NVIDIA NIM TLS/TCP keep-alive connection when NVIDIA mode is explicitly opted in.
    pub async fn warm_nvidia_connection(&self) {
        if !self.is_nvidia_active() {
            return;
        }
        if let Some((key, _)) = nvidia::resolve_api_key(&self.store) {
            self.nvidia.warm_connection(Some(&key)).await;
        }
    }

    /// Measure real live request-response latency against the configured NVIDIA key & dropdown model.
    pub async fn test_nvidia_connection(
        &self,
        model_override: Option<String>,
    ) -> Result<nvidia::NvidiaTestResult, String> {
        let (key, _) = nvidia::resolve_api_key(&self.store).ok_or_else(|| {
            "No NVIDIA API key saved yet. Paste your free nvapi-... key first.".to_string()
        })?;
        self.permissions
            .set(&self.store, Capability::NetworkAccess, true)
            .map_err(|e| e.to_string())?;
        let cfg = self.get_settings();
        let model = model_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.nvidia_model.clone());
        Ok(self
            .nvidia
            .test_connection(&key, &model, cfg.nvidia_fast_mode)
            .await)
    }

    /// Refresh live generative Nemotron models directly from NVIDIA NIM (`GET /v1/models`).
    pub async fn refresh_nvidia_models(&self) -> Result<Vec<nvidia::NvidiaModelEntry>, String> {
        let key = nvidia::resolve_api_key(&self.store).map(|(k, _)| k);
        self.nvidia.refresh_live_models(key.as_deref()).await
    }

    /// Return the redacted diagnostic trace from the most recent desktop agent run (never
    /// includes raw API keys or private message payloads by default).
    pub fn last_task_diagnostics(&self) -> Option<task_contract::TaskDiagnosticTrace> {
        self.last_task_diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn set_last_task_diagnostics(&self, trace: task_contract::TaskDiagnosticTrace) {
        *self
            .last_task_diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(trace);
    }

    /// Report the exact active AI provider, model identifier, and whether it genuinely supports
    /// visual screenshot input (never implying a text-only model sees pixels, and accurately
    /// attributing NVIDIA vision turns when auto-routed to Super VL!).
    pub(crate) fn active_inference_meta(&self, settings: &AppSettings) -> (String, String, bool) {
        self.active_inference_meta_for(settings, false)
    }

    pub(crate) fn active_inference_meta_for(
        &self,
        settings: &AppSettings,
        for_vision_turn: bool,
    ) -> (String, String, bool) {
        if settings.ai_provider.eq_ignore_ascii_case("nvidia") {
            let model = if for_vision_turn && !nvidia::model_supports_vision(&settings.nvidia_model)
            {
                nvidia::DEFAULT_NVIDIA_VISION_MODEL_ID.to_string()
            } else {
                settings.nvidia_model.clone()
            };
            let supports_vis = nvidia::model_supports_vision(&model);
            return ("nvidia".to_string(), model, supports_vis);
        }
        self.models.active_model_capability()
    }

    /// Dedicated long-form prose generation router (higher token budget + anti-repetition penalty;
    /// uses NVIDIA NIM when opted in, otherwise local llama.cpp/Ollama).
    pub(crate) async fn infer_long_form_text<F>(
        &self,
        settings: &AppSettings,
        prefer_gpu: bool,
        system_prompt: &str,
        user_text: &str,
        max_tokens: u32,
        on_loading: F,
    ) -> Result<(String, u64), models::LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        if settings.ai_provider.eq_ignore_ascii_case("nvidia") {
            self.permissions
                .require(&self.store, Capability::NetworkAccess)
                .map_err(|e| models::LocalAiError::InferenceFailed(e.to_string()))?;
            let (key, _) = nvidia::resolve_api_key(&self.store).ok_or_else(|| {
                models::LocalAiError::ModelRequired(
                    "NVIDIA API mode is enabled, but no API key is configured. Paste your key in AI Models."
                        .to_string(),
                )
            })?;
            return self
                .nvidia
                .query_text(
                    &key,
                    &settings.nvidia_model,
                    settings.nvidia_fast_mode,
                    system_prompt,
                    user_text,
                    max_tokens.clamp(512, 4096),
                    0.45,
                )
                .await
                .map_err(models::LocalAiError::CloudUnavailable);
        }
        self.models
            .ensure_long_form_query(
                &settings.local_llm_endpoint,
                settings.max_ram_budget_mb,
                prefer_gpu,
                system_prompt,
                user_text,
                max_tokens,
                on_loading,
            )
            .await
    }

    /// Unified fast text/tool inference router: uses NVIDIA NIM when opted in, otherwise local AI.
    pub(crate) async fn infer_text_tool<F>(
        &self,
        settings: &AppSettings,
        prefer_gpu: bool,
        system_prompt: &str,
        user_text: &str,
        on_loading: F,
    ) -> Result<(String, u64), models::LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        self.infer_text_tool_with_history(
            settings,
            prefer_gpu,
            system_prompt,
            &[],
            user_text,
            on_loading,
        )
        .await
    }

    /// Persistent multi-turn text/tool inference router: passes full rolling 1M-context history
    /// when opted into NVIDIA NIM, while keeping single-turn compact prompts for local 4K models.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn infer_text_tool_with_history<F>(
        &self,
        settings: &AppSettings,
        prefer_gpu: bool,
        system_prompt: &str,
        history: &[models::ChatTurnMessage],
        user_text: &str,
        on_loading: F,
    ) -> Result<(String, u64), models::LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        if settings.ai_provider.eq_ignore_ascii_case("nvidia") {
            self.permissions
                .require(&self.store, Capability::NetworkAccess)
                .map_err(|e| models::LocalAiError::CloudUnavailable(e.to_string()))?;
            let (key, _) = nvidia::resolve_api_key(&self.store).ok_or_else(|| {
                models::LocalAiError::ModelRequired(
                    "NVIDIA API mode is enabled, but no API key is configured. Paste your key in AI Models."
                        .to_string(),
                )
            })?;
            return self
                .nvidia
                .query_text_with_history(
                    &key,
                    &settings.nvidia_model,
                    settings.nvidia_fast_mode,
                    system_prompt,
                    history,
                    user_text,
                    models::TEXT_TOOL_MAX_TOKENS,
                    0.05,
                )
                .await
                .map_err(models::LocalAiError::CloudUnavailable);
        }
        self.models
            .ensure_text_tool_query(
                &settings.local_llm_endpoint,
                settings.max_ram_budget_mb,
                prefer_gpu,
                system_prompt,
                user_text,
                on_loading,
            )
            .await
    }

    /// Unified multimodal vision inference router: uses NVIDIA NIM vision when opted in, otherwise local AI.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn infer_vision_step<F>(
        &self,
        settings: &AppSettings,
        prefer_gpu: bool,
        system_prompt: &str,
        history: &[models::ChatTurnMessage],
        user_text: &str,
        screenshot_jpeg_b64: &str,
        on_loading: F,
    ) -> Result<(String, u64), models::LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        if settings.ai_provider.eq_ignore_ascii_case("nvidia") {
            self.permissions
                .require(&self.store, Capability::NetworkAccess)
                .map_err(|e| models::LocalAiError::CloudUnavailable(e.to_string()))?;
            let (key, _) = nvidia::resolve_api_key(&self.store).ok_or_else(|| {
                models::LocalAiError::VisionModelRequired(
                    "NVIDIA API mode is enabled, but no API key is configured. Paste your key in AI Models."
                        .to_string(),
                )
            })?;
            return self
                .nvidia
                .query_multimodal(
                    &key,
                    &settings.nvidia_model,
                    settings.nvidia_fast_mode,
                    system_prompt,
                    history,
                    user_text,
                    screenshot_jpeg_b64,
                    models::VLM_MAX_TOKENS,
                )
                .await
                .map_err(models::LocalAiError::CloudUnavailable);
        }
        self.models
            .ensure_vision_ready_and_query(
                &settings.local_llm_endpoint,
                settings.max_ram_budget_mb,
                prefer_gpu,
                system_prompt,
                history,
                user_text,
                screenshot_jpeg_b64,
                on_loading,
            )
            .await
    }

    pub fn list_permissions(&self) -> Vec<PermissionEntry> {
        self.permissions.list(&self.store)
    }

    pub fn set_permission(&self, capability: &str, granted: bool) -> Result<(), String> {
        let cap = Capability::from_str(capability)
            .ok_or_else(|| format!("Unknown capability: {capability}"))?;
        self.permissions
            .set(&self.store, cap, granted)
            .map_err(|e| e.to_string())
    }

    pub fn list_models(&self) -> Vec<ModelCatalogEntry> {
        self.models.list()
    }

    pub fn prefers_gpu_backend(&self) -> bool {
        let hw = self.hardware.profile();
        hw.supported_backends
            .iter()
            .any(|b| b == "vulkan" || b == "cuda")
    }

    pub async fn runtime_status(&self) -> RuntimeStatusInfo {
        self.models.runtime_status(self.prefers_gpu_backend()).await
    }

    pub fn list_tasks(&self, limit: usize) -> Vec<TaskRecord> {
        self.store.list_tasks(limit).unwrap_or_default()
    }

    pub fn list_audio_devices(&self) -> AudioDeviceList {
        VoiceEngine::list_devices()
    }

    /// Out-of-band Emergency Stop (F6, F23, F32, F37, F48):
    /// Immediately cancels active per-run & per-turn tokens, increments `goal_revision` so NO
    /// queued proposal can dispatch, releases all held Win32 modifier keys, clears overlays,
    /// and stops mic & TTS.
    pub fn emergency_stop(&self) {
        telemetry_v6::mark_active_stop("stop_requested", "emergency_stop invoked");
        automation::close_input_stop_gate();
        self.cancelled.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.tts_speaking.store(false, Ordering::SeqCst);
        self.duplex_race
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
        self.session.trigger_emergency_stop();
        self.dispatcher.release_held_modifiers();
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.steering_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.permissions.clear_pending();
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = self.session.take_clarification();
        overlay_bridge::clear_overlay();
        custom_cursor::hide_cursor();
        if self.voice.is_mic_active() {
            let _ = self.voice.stop_capture();
        }
        self.voice.stop_speaking();
        self.update_status(|st| {
            st.state = AssistantState::Cancelled;
            st.active_task_id = None;
            st.pending_confirmation = None;
            st.mic_active = false;
            st.tts_active = false;
            st.audio_level = 0.0;
            st.status_message = "Stopped by user".to_string();
            st.current_action_summary = "Stopped — ready for a new task".to_string();
            st.continuous_listening_active = false;
            st.live_queue_count = 0;
            st.partial_transcript.clear();
        });
        telemetry_v6::mark_active_stop("stop_ack", "emergency_stop acknowledged");
    }

    /// Voice-triggered stop while Always-On Continuous Listening is active:
    /// immediately aborts the active run, closes OS input gate, releases held keys, and clears
    /// pending confirmations, while KEEPING the live microphone stream open.
    pub fn emergency_stop_keep_mic(&self) {
        telemetry_v6::mark_active_stop("stop_requested", "voice_stop invoked");
        automation::close_input_stop_gate();
        self.cancelled.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.tts_speaking.store(false, Ordering::SeqCst);
        self.duplex_race
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
        self.session.trigger_emergency_stop();
        self.dispatcher.release_held_modifiers();
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.steering_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.permissions.clear_pending();
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = self.session.take_clarification();
        overlay_bridge::clear_overlay();
        custom_cursor::hide_cursor();
        self.voice.stop_speaking();
        let mic_live = self.voice.is_mic_active();
        let cont_live = self.voice.is_continuous_active();
        self.update_status(|st| {
            st.state = if cont_live {
                AssistantState::Listening
            } else {
                AssistantState::Cancelled
            };
            st.active_task_id = None;
            st.pending_confirmation = None;
            st.mic_active = mic_live;
            st.continuous_listening_active = cont_live;
            st.tts_active = false;
            st.live_queue_count = 0;
            st.partial_transcript.clear();
            st.status_message = if cont_live {
                "Stopped — still listening live".to_string()
            } else {
                "Stopped by user".to_string()
            };
            st.current_action_summary = st.status_message.clone();
        });
    }

    /// Return the currently active confirmation token (if any) for hands-free voice confirm/deny.
    pub fn active_confirmation_token(&self) -> Option<String> {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_confirmation
            .as_ref()
            .map(|c| c.token.clone())
            .or_else(|| self.session.latest_confirmation_token())
    }

    /// Register an already-issued dispatcher confirmation for a native held commit so clicking
    /// Confirm actually dispatches the bound action through `ActionDispatcher` (never orphans tokens!).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn store_pending_native_confirmation(
        &self,
        bound: session::BoundConfirmation,
        task_id: &str,
        goal_revision: u64,
        instruction: &str,
        mode: InteractionMode,
        target_hwnd: isize,
        target_title: &str,
        action: TypedAction,
        summary: &str,
    ) {
        let ui = bound.to_pending_ui();
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                bound.token.clone(),
                PendingAction::HeldCommit {
                    target_hwnd,
                    target_title: target_title.to_string(),
                    action,
                    instruction: instruction.to_string(),
                    summary: summary.to_string(),
                    mode,
                    task_id: task_id.to_string(),
                    goal_revision,
                },
            );
        self.update_status(|st| {
            st.state = AssistantState::WaitingConfirmation;
            st.active_task_id = Some(task_id.to_string());
            st.pending_confirmation = Some(ui);
            st.status_message = summary.to_string();
            st.current_action_summary = format!("Waiting for confirmation: {summary}");
        });
    }

    /// Register an already-issued browser DOM confirmation so approving a held Send/Submit/Buy
    /// button in Chrome CDP executes safely with origin re-verification and post-click DOM proof!
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn store_pending_browser_dom_confirmation(
        &self,
        bound: session::BoundConfirmation,
        binding: browser_cdp::ScopedTabBinding,
        dom_id: usize,
        label: &str,
        target_hwnd: isize,
        target_title: &str,
        instruction: &str,
        summary: &str,
        mode: InteractionMode,
        task_id: &str,
        goal_revision: u64,
    ) {
        let ui = bound.to_pending_ui();
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                bound.token.clone(),
                PendingAction::HeldBrowserDomCommit {
                    binding,
                    dom_id,
                    label: label.to_string(),
                    target_hwnd,
                    target_title: target_title.to_string(),
                    instruction: instruction.to_string(),
                    summary: summary.to_string(),
                    mode,
                    task_id: task_id.to_string(),
                    goal_revision,
                },
            );
        self.update_status(|st| {
            st.state = AssistantState::WaitingConfirmation;
            st.active_task_id = Some(task_id.to_string());
            st.pending_confirmation = Some(ui);
            st.status_message = summary.to_string();
            st.current_action_summary = format!("Waiting for confirmation: {summary}");
        });
    }

    /// Register a held final commit action (e.g., pressing Enter / Send after typing a prepared
    /// message draft) for independent user review.
    #[allow(clippy::too_many_arguments)]
    pub fn register_held_commit_confirmation(
        &self,
        task_id: &str,
        goal_revision: u64,
        instruction: &str,
        mode: InteractionMode,
        target_hwnd: isize,
        target_title: &str,
        action: TypedAction,
        summary: &str,
    ) -> PendingConfirmation {
        let bound = self.session.issue_bound_confirmation(
            task_id,
            goal_revision,
            &action.fingerprint(),
            target_title,
            summary,
            RiskLevel::High,
            summary,
            "Prepared draft is ready — review the target and click Confirm to proceed, or click Deny (or say \"cancel\") to keep unsent.",
        );
        let ui = bound.to_pending_ui();
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                bound.token.clone(),
                PendingAction::HeldCommit {
                    target_hwnd,
                    target_title: target_title.to_string(),
                    action,
                    instruction: instruction.to_string(),
                    summary: summary.to_string(),
                    mode,
                    task_id: task_id.to_string(),
                    goal_revision,
                },
            );
        let mic_live = self.voice.is_mic_active();
        let cont_live = self.voice.is_continuous_active();
        self.update_status(|st| {
            st.state = AssistantState::WaitingConfirmation;
            st.active_task_id = Some(task_id.to_string());
            st.pending_confirmation = Some(ui.clone());
            st.mic_active = mic_live;
            st.continuous_listening_active = cont_live;
            st.reply = format!("{summary} — review and click Confirm or Deny.");
            st.status_message = "Review action — click Confirm to proceed or Deny to cancel".to_string();
            st.current_action_summary = st.status_message.clone();
        });
        ui
    }

    /// Execute an anticipatory or instant UI action strictly through `SessionController` &
    /// `ActionDispatcher` (requires `OperationMode::Execute` and `ComputerControl` permission).
    pub async fn dispatch_instant_action_owned(
        &self,
        action: &live_stream::InstantAction,
        raw_clause: &str,
    ) -> Result<String, String> {
        let mode = self.get_status().mode;
        if mode != InteractionMode::Execute {
            return Err("Anticipatory execution requires Execute mode".to_string());
        }
        self.permissions
            .require(&self.store, Capability::ComputerControl)
            .map_err(|e| e.to_string())?;
        if self.session.is_active() || self.get_status().pending_confirmation.is_some() {
            return Err("Wait for active run or confirmation".to_string());
        }

        let lock = self.session.execution_lock();
        let Ok(_guard) = lock.try_lock() else {
            return Err("Execution busy".to_string());
        };
        let run_id = format!("fast_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let run = self
            .session
            .start_run(run_id.clone(), raw_clause, OperationMode::Execute);
        let rev = run.revision.load(Ordering::SeqCst);

        let res = match action {
            live_stream::InstantAction::LaunchOrFocusApp { resolved_name, .. } => {
                if !self.dispatcher.actuator().is_real_desktop() {
                    Err("Isolated test actuator skips OS launch".to_string())
                } else {
                    match self
                        .execute_launch_app_verified(resolved_name, &run.run_cancel)
                        .await
                    {
                        Ok((name, fg)) => {
                            self.session.record_active_app(&name);
                            Ok(format!("Opened {name} ({fg})"))
                        }
                        Err(e) => Err(e),
                    }
                }
            }
            live_stream::InstantAction::FocusWindow { query } => {
                let target = self.dispatcher.actuator().current_target();
                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: run_id.clone(),
                    goal_revision: rev,
                    mode: OperationMode::Execute,
                    intent_class: IntentClass::DesktopNavigate,
                    constraints: vec![],
                    target,
                    action: TypedAction::FocusWindow {
                        title_or_app: query.clone(),
                    },
                    expected: ExpectedOutcome::TargetWindowMatches {
                        substring: query.clone(),
                    },
                    cancellation: run.run_cancel.clone(),
                    user_confirmed_token: None,
                };
                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_until(
                        &env,
                        &session,
                        &store,
                        &perms,
                        &[],
                        Some(Instant::now() + std::time::Duration::from_secs(2)),
                    )
                })
                .await
                .map_err(|e| format!("Focus worker failed: {e}"))?;
                match outcome {
                    DispatchOutcome::Executed { evidence, .. } => {
                        self.session.record_active_app(query);
                        Ok(evidence.summary)
                    }
                    DispatchOutcome::Rejected { reason, .. }
                    | DispatchOutcome::NeedsUserHandoff { reason, .. }
                    | DispatchOutcome::NeedsConfirmation { reason, .. } => Err(reason),
                }
            }
            _ => Err("Deferred to full agent worker".to_string()),
        };

        self.session.finish_run(&run_id);
        if let Ok(ref msg) = res {
            self.update_status(|st| {
                st.current_action_summary = format!("{msg} · listening…");
                st.status_message = st.current_action_summary.clone();
            });
        }
        res
    }

    /// Reject legacy direct reflex input until it can be routed through the session owner.
    pub fn execute_instant_action(
        &self,
        _action: &live_stream::InstantAction,
    ) -> Result<String, String> {
        Err("Direct instant input is disabled; submit the instruction to the session owner".to_string())
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.dispatcher.release_held_modifiers();
        custom_cursor::hide_cursor();
        self.update_status(|st| {
            st.state = AssistantState::Paused;
            st.status_message = "Paused — choose Resume, Redirect, or Stop".to_string();
            st.current_action_summary = "Paused — waiting for Resume, Redirect, or new task".to_string();
        });
    }

    pub fn resume(&self) {
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
            automation::get_cursor_pos();
        automation::arm_physical_keyboard_takeover();
        self.paused.store(false, Ordering::SeqCst);
        self.update_status(|st| {
            st.state = AssistantState::Executing;
            st.status_message = "Resumed — refreshing observation before acting".to_string();
            st.current_action_summary = "Resumed — refreshing live screen state".to_string();
        });
    }

    /// Answer a manually selected cloud prompt. No desktop tools are exposed to the provider.
    pub async fn answer_with_nvidia(&self, prompt: &str) -> Result<TaskRecord, String> {
        self.permissions
            .require(&self.store, Capability::NetworkAccess)
            .map_err(|err| err.to_string())?;
        let lock = self.session.execution_lock();
        let _guard = lock
            .try_lock()
            .map_err(|_| "Wait for the current task to finish before using NVIDIA.".to_string())?;
        if self.get_status().pending_confirmation.is_some() {
            return Err("Resolve the pending local confirmation before using NVIDIA.".to_string());
        }
        let id = Uuid::new_v4().to_string();
        let run = self.session.start_run(id.clone(), "NVIDIA text answer", OperationMode::Answer);
        let started = Instant::now();
        self.update_status(|status| {
            status.state = AssistantState::Thinking;
            status.active_task_id = Some(id.clone());
            status.current_task_summary = "NVIDIA text answer".into();
            status.status_message = "Waiting for NVIDIA Nemotron".into();
            status.current_action_summary = status.status_message.clone();
            status.reply.clear();
        });

        let cfg = self.get_settings();
        let model_id = cfg.nvidia_model.clone();
        let fast_mode = cfg.nvidia_fast_mode;
        let result = tokio::select! {
            biased;
            _ = run.run_cancel.cancelled() => Err("NVIDIA request cancelled.".to_string()),
            result = nvidia::answer(&self.nvidia, &self.store, &model_id, fast_mode, prompt.trim()) => result,
        };
        self.session.finish_run(&id);
        if run.run_cancel.is_cancelled() {
            return Err("NVIDIA request cancelled.".to_string());
        }
        self.update_status(|status| {
            status.active_task_id = None;
            status.state = if result.is_ok() { AssistantState::Completed } else { AssistantState::Error };
            status.reply = result.as_ref().unwrap_or_else(|err| err).clone();
            status.status_message = if result.is_ok() { "NVIDIA response received" } else { "NVIDIA request failed" }.into();
            status.current_action_summary = status.status_message.clone();
        });
        // Explicit cloud prompts and answers stay out of local activity history.
        result.map(|summary| TaskRecord {
            id,
            instruction: "NVIDIA text answer".into(),
            mode: OperationMode::Answer.as_str().into(),
            route: "NVIDIA Nemotron".into(),
            status: "completed".into(),
            verification_status: VerificationStatus::Unverified.as_str().into(),
            summary,
            actions_count: 0,
            duration_ms: started.elapsed().as_millis() as i64,
            can_undo: false,
            undo_id: None,
            created_at: Utc::now().to_rfc3339(),
        })
    }

    /// Main entry point for user instructions.
    /// - If a task is actively running AND the new input is a genuine mid-task refinement/correction:
    ///   preemptively steers it (bumping `goal_revision` and cancelling stale inference/actions).
    /// - If a task is actively running AND the user sends a brand-new standalone task:
    ///   immediately cancels the old run, clears overlays/cursor, and executes the new task cleanly
    ///   (never repeating or gluing the old task onto the new command!).
    /// - If a task is waiting for clarification/handoff (`WaitingAnswer`):
    ///   discards the stale checkpoint if the user submits a brand-new standalone task; otherwise
    ///   resumes with the user's answer.
    pub async fn execute_instruction(&self, instruction: String) -> Result<TaskRecord, String> {
        let raw_trimmed = instruction.trim().to_string();
        if raw_trimmed.is_empty() {
            return Err("Instruction cannot be empty".to_string());
        }

        // 0. Sub-millisecond Self-Correction & Phonetic Target Repair (< 2 ms, zero network)
        // Skip command-level self-correction when inserting an explicit literal dictation payload (`G035`)!
        let is_literal_dictation_payload =
            raw_trimmed.starts_with("Insert the exact literal text:");
        let open_wins = if !is_literal_dictation_payload && self.dispatcher.actuator().is_real_desktop() {
            automation::list_open_windows()
        } else {
            Vec::new()
        };
        let correction = if is_literal_dictation_payload {
            self_correct::SelfCorrectionResult {
                corrected: raw_trimmed.clone(),
                was_modified: false,
                repairs: Vec::new(),
                elapsed_us: 0,
            }
        } else {
            self_correct::analyze_and_correct(&raw_trimmed, &self.apps, &open_wins)
        };
        let trimmed = correction.corrected;
        if correction.was_modified && !correction.repairs.is_empty() {
            let note = format!(
                "Auto-corrected ({} µs): {}",
                correction.elapsed_us,
                correction.repairs.join("; ")
            );
            self.update_status(|st| {
                st.current_action_summary = compact_summary_line(&note, 96);
                st.status_message = st.current_action_summary.clone();
            });
        }

        // 0a. Active run -> steer ONLY genuine corrections/refinements; preempt & replace on new standalone tasks!
        if self.session.is_active() {
            if !is_new_standalone_task(&trimmed) || is_mid_task_correction(&trimmed) {
                self.steer_running_task(trimmed.clone());
                return Ok(TaskRecord {
                    id: format!("steer_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    instruction: trimmed.clone(),
                    mode: self.get_status().mode.as_str().to_string(),
                    route: "Preemptive steer".to_string(),
                    status: "steered".to_string(),
                    verification_status: VerificationStatus::Skipped.as_str().to_string(),
                    summary: format!("Updated active task: {trimmed}"),
                    actions_count: 0,
                    duration_ms: 0,
                    can_undo: false,
                    undo_id: None,
                    created_at: Utc::now().to_rfc3339(),
                });
            }
            // Brand-new task submitted while previous run was still active/stuck:
            // abort the old run cleanly and let `run_routed_task` wait on `execution_lock` (< 50 ms)
            // before starting the brand-new task from scratch!
            self.cancelled.store(true, Ordering::SeqCst);
            self.paused.store(false, Ordering::SeqCst);
            self.session.trigger_emergency_stop();
            self.dispatcher.release_held_modifiers();
            overlay_bridge::clear_overlay();
            custom_cursor::hide_cursor();
            let _ = self.session.take_clarification();
            self.steering_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.update_status(|st| {
                st.current_task_summary = compact_summary_line(&trimmed, 88);
                st.current_action_summary = "Stopping previous task and starting your new request…".to_string();
                st.status_message = "Switching to new task…".to_string();
            });
        }

        // 0b. Resumable clarification / handoff checkpoint (F14, F43)
        // Discard stale clarification if user clearly issued a fresh standalone task!
        let effective_instruction = if let Some(cp) = self.session.take_clarification() {
            if is_new_standalone_task(&trimmed) && !is_mid_task_correction(&trimmed) {
                trimmed
            } else {
                format!(
                    "{} (User answered '{}': {})",
                    cp.goal.current_instruction, cp.question, trimmed
                )
            }
        } else {
            trimmed
        };

        // 0c. Smart Contextual Anaphora Resolution ("in that search for Dhanush..." -> "In WhatsApp, ...")
        let (last_app_name, last_app_age) = match self.session.last_active_app() {
            Some((name, age)) => (Some(name), Some(age)),
            None => (None, None),
        };
        let effective_instruction = live_stream::resolve_contextual_instruction(
            &effective_instruction,
            last_app_name.as_deref(),
            last_app_age,
        );

        // 0d. Conversational Follow-up & Ordinal/Deictic Resolution ("open the second result",
        //     "choose the other one", "continue what you were doing earlier")
        let effective_instruction = match self
            .session
            .resolve_conversational_followup(&effective_instruction)
        {
            Ok(resolved) => resolved,
            Err(clarify_q) => {
                let tid = format!("task_{}", &Uuid::new_v4().simple().to_string()[..12]);
                let m = self.get_status().mode;
                self.update_status(|st| {
                    st.state = AssistantState::WaitingAnswer;
                    st.reply = clarify_q.clone();
                    st.status_message = "Clarification needed".to_string();
                    st.current_action_summary = clarify_q.clone();
                });
                return Ok(self.finish_and_record(
                    &tid,
                    &effective_instruction,
                    m,
                    "Session context",
                    "waiting_answer",
                    VerificationStatus::Blocked,
                    clarify_q,
                    0,
                    0,
                    None,
                ));
            }
        };
        self.session.record_last_goal(&effective_instruction);

        let task_id = format!("task_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let mode = self.get_status().mode;
        let started = Instant::now();

        // 1. Prompt-injection & unsafe-shell screen (independent of AI model)
        if let Some(reason) = detect_prompt_injection(&effective_instruction) {
            let summary = format!("Blocked unsafe instruction ({reason}).");
            self.update_status(|st| {
                st.state = AssistantState::Blocked;
                st.reply = summary.clone();
                st.status_message = summary.clone();
            });
            return Ok(self.finish_and_record(
                &task_id,
                &effective_instruction,
                mode,
                "Security gate",
                "blocked",
                VerificationStatus::Blocked,
                summary,
                0,
                started.elapsed().as_millis() as i64,
                None,
            ));
        }

        // A new objective supersedes any earlier pending approval.
        if let Some(previous) = self.get_status().pending_confirmation {
            self.session.deny_bound_confirmation(&previous.token);
            self.pending_actions.lock().unwrap_or_else(|e| e.into_inner()).remove(&previous.token);
            self.update_status(|st| st.pending_confirmation = None);
        }
        let decision_preview = router::route_instruction(&effective_instruction);
        let mutating = !decision_preview.read_only_forced
            && !decision_preview.is_prohibition_only
            && !self.get_settings().read_only_rollback;
        let prepare_before_send = mutating
            && live_stream::is_preparable_send_workflow(&effective_instruction);
        let risk = security::classify_action_risk(&effective_instruction);
        // Single-file trash already has an exact, path-bound approval at dispatch.
        if mutating && mode == InteractionMode::Execute && !prepare_before_send
            && !matches!(decision_preview.model_free, Some(ModelFreeCommand::TrashFile { .. }))
            && matches!(risk, RiskLevel::High | RiskLevel::Critical)
        {
            let summary = "Review sensitive task before starting";
            let preview = compact_summary_line(&redact_sensitive_text(&effective_instruction), 160);
            let bound = self.session.issue_bound_confirmation(
                &task_id, 1, "sensitive_task", "Desktop", &effective_instruction,
                risk, summary, &preview,
            );
            self.pending_actions.lock().unwrap_or_else(|e| e.into_inner()).insert(
                bound.token.clone(),
                PendingAction::FullTask {
                    instruction: effective_instruction.clone(), mode, task_id: task_id.clone(), goal_revision: 1,
                },
            );
            self.update_status(|st| {
                st.pending_confirmation = Some(bound.to_pending_ui());
                st.active_task_id = Some(task_id.clone());
                st.state = AssistantState::WaitingConfirmation;
                st.status_message = summary.into();
                st.current_action_summary = summary.into();
                st.reply = summary.into();
            });
            return Ok(self.finish_and_record(
                &task_id, &effective_instruction, mode, "Security gate", "waiting_confirmation",
                VerificationStatus::Blocked, summary.into(), 0, started.elapsed().as_millis() as i64, None,
            ));
        }
        self.run_routed_task(
            task_id,
            effective_instruction,
            mode,
            started,
            prepare_before_send,
        )
        .await
    }

    /// Extend an expired confirmation without replaying the original action (F37).
    pub fn renew_confirmation(&self, token: &str) -> Result<PendingConfirmation, String> {
        let renewed = self.session.renew_confirmation(token)?;
        let ui = renewed.to_pending_ui();
        self.update_status(|st| {
            st.state = AssistantState::WaitingConfirmation;
            st.pending_confirmation = Some(ui.clone());
            st.status_message = "Confirmation extended — select Confirm or Deny".to_string();
        });
        Ok(ui)
    }

    pub async fn respond_confirmation(&self, token: &str, approved: bool) -> Result<String, String> {
        if !approved {
            let _ = self.session.deny_bound_confirmation(token);
            self.pending_actions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(token);
            let cont_live = self.voice.is_continuous_active();
            let mic_live = self.voice.is_mic_active();
            self.update_status(|st| {
                st.state = if cont_live {
                    AssistantState::Listening
                } else {
                    AssistantState::Cancelled
                };
                st.pending_confirmation = None;
                st.active_task_id = None;
                st.mic_active = mic_live;
                st.continuous_listening_active = cont_live;
                st.reply = "Action denied — kept unsent.".to_string();
                st.status_message = "Action denied".to_string();
                st.current_action_summary = "Kept unsent — ready for your next command".to_string();
            });
            return Ok("Action denied".to_string());
        }

        let bound = self.session.consume_bound_confirmation(token)?;
        let action = self
            .pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);

        self.update_status(|st| {
            st.pending_confirmation = None;
        });

        match action {
            Some(PendingAction::FullTask {
                instruction,
                mode,
                task_id,
                goal_revision,
            }) if task_id == bound.run_id && goal_revision == bound.goal_revision => {
                let rec = self
                    .run_routed_task(task_id, instruction, mode, Instant::now(), false)
                    .await?;
                return Ok(rec.summary);
            }
            Some(PendingAction::HeldBrowserDomCommit {
                binding,
                dom_id,
                label,
                target_hwnd,
                target_title,
                instruction,
                summary,
                mode,
                task_id,
                goal_revision,
            }) if task_id == bound.run_id && goal_revision == bound.goal_revision => {
                // Trusted one-use browser DOM commit after explicit user approval!
                // Re-verify permissions, mode, target window, origin, AND exact button label
                // WITHOUT clearing/re-numbering `[data-nn-id]` tags!
                if let Err(e) = self.permissions.require(&self.store, Capability::ComputerControl) {
                    return Err(e.to_string());
                }
                if !mode.to_operation_mode().allows_external_commit() {
                    return Err(format!("Mode '{}' forbids external commits", mode.as_str()));
                }
                let live_now = self.dispatcher.actuator().current_target();
                if target_hwnd != 0
                    && live_now.hwnd != 0
                    && live_now.hwnd != target_hwnd
                    && !target_title.is_empty()
                    && live_now.window_title != target_title
                {
                    return Err(format!(
                        "Active window changed since confirmation (expected '{target_title}', now '{}') — kept unclicked.",
                        live_now.window_title
                    ));
                }
                let lock = self.session.execution_lock();
                let _run_guard = lock.lock().await;
                let started = Instant::now();
                let before_ev = browser_cdp::read_tab_commit_evidence(&binding).await?;
                if !binding.origin.is_empty() && before_ev.origin != binding.origin {
                    return Err(format!(
                        "Origin drift detected before approved click (expected '{}', now '{}')",
                        binding.origin, before_ev.origin
                    ));
                }
                let click_res =
                    browser_cdp::click_dom_element_verified(&binding, dom_id, Some(&label)).await?;
                tokio::time::sleep(std::time::Duration::from_millis(320)).await;
                let after_ev = browser_cdp::read_tab_commit_evidence(&binding).await.ok();
                let (verified_delivery, outcome_note) = if let Some(ref after) = after_ev {
                    let composer_cleared = before_ev
                        .editable_values
                        .iter()
                        .zip(after.editable_values.iter())
                        .any(|(b, a)| !b.is_empty() && a.is_empty());
                    let body_changed = after.body_text != before_ev.body_text;
                    let url_changed = after.url != before_ev.url;
                    if composer_cleared && body_changed {
                        (
                            true,
                            format!(
                                "Confirmed and sent via '{label}' (compose input cleared and thread/page updated)."
                            ),
                        )
                    } else if composer_cleared {
                        (
                            true,
                            format!("Confirmed and clicked '{label}' (compose field cleared)."),
                        )
                    } else if body_changed || url_changed {
                        (
                            true,
                            format!("Confirmed and clicked '{label}' (page state updated)."),
                        )
                    } else {
                        (
                            false,
                            format!(
                                "Dispatched approved click on '{label}' ('{}'), but no post-click DOM or composer change was observed — did NOT retry to avoid duplicate submission.",
                                click_res.label
                            ),
                        )
                    }
                } else {
                    (
                        false,
                        format!(
                            "Dispatched approved click on '{label}', but could not re-inspect the tab to verify delivery — did NOT retry to avoid duplicate submission."
                        ),
                    )
                };
                let (ver, final_state, status_str) = if verified_delivery {
                    (VerificationStatus::Verified, AssistantState::Completed, "completed")
                } else {
                    (VerificationStatus::Unverified, AssistantState::Unverified, "unverified")
                };
                let elapsed = started.elapsed().as_millis() as i64;
                let cont_live = self.voice.is_continuous_active();
                let mic_live = self.voice.is_mic_active();
                self.update_status(|st| {
                    st.state = if cont_live {
                        AssistantState::Listening
                    } else {
                        final_state
                    };
                    st.active_task_id = None;
                    st.mic_active = mic_live;
                    st.continuous_listening_active = cont_live;
                    st.reply = outcome_note.clone();
                    st.status_message = if verified_delivery {
                        "Approved browser action completed"
                    } else {
                        "Approved browser action dispatched (unverified)"
                    }
                    .to_string();
                    st.current_action_summary = compact_summary_line(&outcome_note, 110);
                });
                let _ = self.finish_and_record(
                    &task_id,
                    &instruction,
                    mode,
                    "Approved browser commit",
                    status_str,
                    ver,
                    format!("{summary} — {outcome_note}"),
                    1,
                    elapsed,
                    None,
                );
                return Ok(outcome_note);
            }
            Some(PendingAction::HeldCommit {
                target_hwnd,
                target_title,
                action,
                instruction,
                summary,
                mode,
                task_id,
                goal_revision,
            }) if task_id == bound.run_id && goal_revision == bound.goal_revision => {
                // Trusted one-use continuation routed strictly through `ActionDispatcher`
                // with fresh live target, permission, mode, and fingerprint verification!
                let lock = self.session.execution_lock();
                let _run_guard = lock.lock().await;
                let started = Instant::now();
                let dispatcher = self.dispatcher.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let bound_clone = bound.clone();
                let title_clone = target_title.clone();
                let action_clone = action.clone();
                let op_mode = mode.to_operation_mode();

                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_approved_held_commit(
                        &bound_clone,
                        target_hwnd,
                        &title_clone,
                        &action_clone,
                        op_mode,
                        &store,
                        &perms,
                    )
                })
                .await
                .unwrap_or_else(|e| DispatchOutcome::Rejected {
                    code: dispatcher::RejectionCode::TargetMismatchOrModal,
                    reason: format!("Approved commit worker failed: {e}"),
                });

                let elapsed = started.elapsed().as_millis() as i64;
                let cont_live = self.voice.is_continuous_active();
                let mic_live = self.voice.is_mic_active();
                match outcome {
                    DispatchOutcome::Executed {
                        receipt, evidence, ..
                    } if receipt.os_dispatch_ok => {
                        let verified = evidence.status == OutcomeStatus::Verified;
                        let done_msg = format!("{summary} ({})", evidence.summary);
                        let (ver_status, status_str, next_state, status_msg) = if verified {
                            (
                                VerificationStatus::Verified,
                                "completed",
                                AssistantState::Completed,
                                "Approved action completed",
                            )
                        } else {
                            (
                                VerificationStatus::Unverified,
                                "unverified",
                                AssistantState::Unverified,
                                "Approved action dispatched (unverified)",
                            )
                        };
                        self.update_status(|st| {
                            st.state = if cont_live {
                                AssistantState::Listening
                            } else {
                                next_state
                            };
                            st.active_task_id = None;
                            st.mic_active = mic_live;
                            st.continuous_listening_active = cont_live;
                            st.reply = done_msg.clone();
                            st.status_message = status_msg.to_string();
                            st.current_action_summary = compact_summary_line(&done_msg, 110);
                        });
                        let _ = self.finish_and_record(
                            &task_id,
                            &instruction,
                            mode,
                            "Approved commit",
                            status_str,
                            ver_status,
                            done_msg.clone(),
                            1,
                            elapsed,
                            None,
                        );
                        return Ok(done_msg);
                    }
                    DispatchOutcome::Rejected { reason, .. }
                    | DispatchOutcome::NeedsUserHandoff { reason, .. }
                    | DispatchOutcome::NeedsConfirmation { reason, .. } => {
                        self.update_status(|st| {
                            st.state = AssistantState::Blocked;
                            st.active_task_id = None;
                            st.reply = reason.clone();
                            st.status_message = reason.clone();
                            st.current_action_summary = compact_summary_line(&reason, 110);
                        });
                        return Err(reason);
                    }
                    DispatchOutcome::Executed { evidence, .. } => {
                        self.update_status(|st| {
                            st.state = AssistantState::Error;
                            st.active_task_id = None;
                            st.reply = evidence.summary.clone();
                            st.status_message = "Approved commit failed".to_string();
                            st.current_action_summary = compact_summary_line(&evidence.summary, 110);
                        });
                        return Err(evidence.summary);
                    }
                }
            }
            Some(PendingAction::HeldFileTrash {
                path,
                instruction,
                mode,
                task_id,
                goal_revision,
            }) if task_id == bound.run_id && goal_revision == bound.goal_revision => {
                let lock = self.session.execution_lock();
                let _run_guard = lock.lock().await;
                let started = Instant::now();
                let settings = self.get_settings();
                let approved_roots: Vec<PathBuf> =
                    settings.approved_folders.iter().map(PathBuf::from).collect();
                let dispatcher = self.dispatcher.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let bound_clone = bound.clone();
                let path_clone = path.clone();
                let op_mode = mode.to_operation_mode();
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_approved_file_trash(
                        &bound_clone,
                        &path_clone,
                        op_mode,
                        &store,
                        &perms,
                        &approved_roots,
                    )
                })
                .await
                .unwrap_or_else(|e| DispatchOutcome::Rejected {
                    code: dispatcher::RejectionCode::InvalidFileOrScope,
                    reason: format!("Approved Recycle Bin worker failed: {e}"),
                });
                let elapsed = started.elapsed().as_millis() as i64;
                let cont_live = self.voice.is_continuous_active();
                let mic_live = self.voice.is_mic_active();
                match outcome {
                    DispatchOutcome::Executed { evidence, .. } => {
                        self.update_status(|st| {
                            st.state = if cont_live {
                                AssistantState::Listening
                            } else {
                                AssistantState::Completed
                            };
                            st.active_task_id = None;
                            st.mic_active = mic_live;
                            st.continuous_listening_active = cont_live;
                            st.reply = evidence.summary.clone();
                            st.status_message = "Moved to Recycle Bin".to_string();
                            st.current_action_summary = compact_summary_line(&evidence.summary, 110);
                        });
                        let _ = self.finish_and_record(
                            &task_id,
                            &instruction,
                            mode,
                            "Approved file trash",
                            "completed",
                            VerificationStatus::Verified,
                            evidence.summary.clone(),
                            1,
                            elapsed,
                            None,
                        );
                        return Ok(evidence.summary);
                    }
                    DispatchOutcome::Rejected { reason, .. }
                    | DispatchOutcome::NeedsConfirmation { reason, .. }
                    | DispatchOutcome::NeedsUserHandoff { reason, .. } => {
                        self.update_status(|st| {
                            st.state = AssistantState::Blocked;
                            st.active_task_id = None;
                            st.reply = reason.clone();
                            st.status_message = reason.clone();
                        });
                        return Err(reason);
                    }
                }
            }
            _ => {}
        }
        Err("Confirmation token did not match any pending session action".to_string())
    }

    async fn run_routed_task(
        &self,
        task_id: String,
        instruction: String,
        mode: InteractionMode,
        started: Instant,
        hold_final_commit: bool,
    ) -> Result<TaskRecord, String> {
        // Exclusive serialized desktop ownership (F6) — waits cleanly if a previous run is exiting!
        let lock = self.session.execution_lock();
        let _run_guard = lock.lock().await;

        *self
            .last_task_diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.cancelled.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.steering_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        let settings = self.get_settings();
        let decision = router::route_instruction(&instruction);

        // Enforce reversible `read_only_rollback` mode & user mode cap (F5, F30, F46)
        let user_mode_cap = if settings.read_only_rollback {
            OperationMode::Answer
        } else if decision.read_only_forced {
            OperationMode::intersect(mode.to_operation_mode(), OperationMode::Answer)
        } else {
            mode.to_operation_mode()
        };

        let active_run = self.session.start_run(task_id.clone(), &instruction, user_mode_cap);
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) =
            automation::get_cursor_pos();
        automation::arm_physical_keyboard_takeover();
        telemetry_v6::begin_run(&task_id, 1, &instruction);
        automation::open_input_stop_gate();
        if hold_final_commit {
            active_run
                .goal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .hold_final_commit_for_confirmation = true;
        }
        self.task_running.store(true, Ordering::SeqCst);

        let task_summary_line = compact_summary_line(&instruction, 92);
        self.update_status(|st| {
            st.state = AssistantState::Executing;
            st.active_task_id = Some(task_id.clone());
            st.route_level = Some(decision.level);
            st.route_label = decision.level.label().to_string();
            st.status_message = decision.reason.clone();
            st.current_task_summary = task_summary_line.clone();
            st.current_action_summary = decision.reason.clone();
            st.reply.clear();
        });

        let approved_roots: Vec<PathBuf> =
            settings.approved_folders.iter().map(PathBuf::from).collect();

        // Prohibition-only utterances ("Do not organize files", "Do not create folder Temp. Just acknowledge.")
        // execute ZERO mutations and acknowledge cleanly!
        let (summary, ver_status, actions_count, undo_id, override_state) =
            if decision.is_prohibition_only {
                (
                    "Understood — no files or desktop settings were changed.".to_string(),
                    VerificationStatus::Verified,
                    0,
                    None,
                    Some(AssistantState::Completed),
                )
            } else {
                match decision.level {
                    RouteLevel::Level0ModelFree => {
                        let (s, v, c, u, forced_st) = self.run_level0_via_dispatcher(
                            decision.model_free,
                            &active_run,
                            &approved_roots,
                        );
                        (s, v, c, u, forced_st)
                    }
                    RouteLevel::VisionAgent => {
                        // Skydive Fast-Path (0 LLM round-trip, strictly owned by `active_run` and
                        // routed through `ActionDispatcher` / `PermissionEngine` / `run_cancel`!):
                        let sim = if user_mode_cap == OperationMode::Execute {
                            self.try_execute_fast_path_via_dispatcher(
                                &instruction,
                                &active_run,
                                &approved_roots,
                            )
                            .await
                        } else {
                            None
                        };
                        if let Some(ref out) = sim {
                            if out.action_key.starts_with("blocked:") {
                                (
                                    out.summary.clone(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                )
                            } else if out.standalone_complete {
                                (
                                    out.summary.clone(),
                                    VerificationStatus::Verified,
                                    1,
                                    None,
                                    Some(AssistantState::Completed),
                                )
                            } else {
                                Box::pin(self.run_desktop_agent(&active_run, &settings, out.opened_app.clone()))
                                    .await
                            }
                        } else {
                            Box::pin(self.run_desktop_agent(&active_run, &settings, None)).await
                        }
                    }
                }
            };

        let final_rev = active_run
            .goal
            .lock()
            .map(|g| g.revision)
            .unwrap_or(1);
        telemetry_v6::mark_stage(&task_id, final_rev, "terminal", None, &summary);
        self.session.finish_run(&task_id);
        self.task_running.store(false, Ordering::SeqCst);
        *self.expected_cursor.lock().unwrap_or_else(|e| e.into_inner()) = None;
        custom_cursor::show_persistent_cursor();

        let elapsed = started.elapsed().as_millis() as i64;
        *self.last_task_ms.lock().unwrap_or_else(|e| e.into_inner()) = Some(elapsed as u64);

        let final_state = if let Some(forced) = override_state {
            forced
        } else if self.cancelled.load(Ordering::SeqCst) || active_run.run_cancel.is_cancelled() {
            AssistantState::Cancelled
        } else {
            match ver_status {
                VerificationStatus::Verified => AssistantState::Completed,
                VerificationStatus::Partial => AssistantState::Partial,
                VerificationStatus::Blocked => AssistantState::Blocked,
                VerificationStatus::Unverified => AssistantState::Unverified,
                VerificationStatus::Failed => AssistantState::Error,
                VerificationStatus::Skipped => AssistantState::Completed,
            }
        };

        // Ensure Level-0 / fast-path / prohibition routes also record a fresh diagnostic trace
        // (never leaving a stale trace from an earlier run).
        if self.last_task_diagnostics().is_none() {
            let actual_backend = if actions_count > 0 { "native" } else { "none" }.to_string();
            let first_action_ms = if actions_count > 0 {
                Some(elapsed.max(0) as u64)
            } else {
                None
            };
            self.set_last_task_diagnostics(task_contract::TaskDiagnosticTrace {
                run_id: task_id.clone(),
                original_request_redacted: instruction.clone(),
                normalized_request_redacted: instruction.clone(),
                task_kind: task_contract::TaskKind::DesktopOperation,
                explicit_app: None,
                explicit_app_locked: false,
                structured_plan_used: false,
                required_outcomes: Vec::new(),
                steps: Vec::new(),
                termination_reason: summary.clone(),
                final_status: format!("{final_state:?}"),
                actual_backend,
                local_inference_observed: false,
                audio_asr_observed: false,
                model_ids_used: Vec::new(),
                first_action_ms,
                last_os_input_ms: first_action_ms,
                total_duration_ms: elapsed.max(0) as u64,
            });
        }

        // Store accessible summary for "repeat" / "spell that" / "what changed?" (F34)
        // Preserve any structured item list already stored by file queries for "read next".
        let redacted_summary = if settings.redact_sensitive_speech {
            redact_sensitive_text(&summary)
        } else {
            summary.clone()
        };
        self.session.update_accessible_summary(
            &redacted_summary,
            if actions_count > 0 {
                Some(&redacted_summary)
            } else {
                None
            },
        );

        // Spoken confirmation honoring speech verbosity + privacy redaction (F18, F35)
        // NEVER speaks success on unverified/failed outcomes (F9)!
        if settings.tts_enabled
            && settings.speech_verbosity != "off"
            && matches!(
                final_state,
                AssistantState::Completed
                    | AssistantState::WaitingConfirmation
                    | AssistantState::WaitingAnswer
                    | AssistantState::Blocked
                    | AssistantState::Error
                    | AssistantState::Unverified
            )
        {
            let spoken = if settings.speech_verbosity == "detailed" {
                redacted_summary.clone()
            } else {
                redacted_summary.chars().take(280).collect::<String>()
            };
            self.update_status(|st| {
                st.state = AssistantState::Speaking;
                st.tts_active = true;
                st.reply = summary.clone();
                st.status_message = "Speaking outcome…".to_string();
            });
            let _ = self
                .voice
                .speak_offline(&spoken, settings.tts_volume, || {});
        }

        let status_label = match final_state {
            AssistantState::Completed => "Completed (verified)",
            AssistantState::Partial => "Partially completed — review remaining steps",
            AssistantState::Blocked => "Blocked by safety policy or permissions",
            AssistantState::Unverified => "Unverified — could not confirm final state",
            AssistantState::WaitingAnswer => "Waiting for your answer to continue",
            AssistantState::WaitingForApp => "Waiting for application to respond",
            AssistantState::WaitingConfirmation => "Review action — click Confirm to proceed or Deny to cancel",
            AssistantState::Cancelled => "Stopped by user",
            AssistantState::VisionModelRequired => "Vision model required — open Local Models",
            AssistantState::AiModelRequired => "AI model required — open Local Models",
            AssistantState::LocalAiUnavailable => "Local AI unavailable — open Local Models",
            AssistantState::CloudAiUnavailable => "NVIDIA NIM unavailable — retry or switch to Local AI",
            AssistantState::Paused => "Paused — waiting for user",
            _ => "Action could not complete",
        };
        let task_status_str = match final_state {
            AssistantState::Completed => "completed",
            AssistantState::Partial => "partial",
            AssistantState::Blocked => "blocked",
            AssistantState::Unverified => "unverified",
            AssistantState::WaitingAnswer => "waiting_answer",
            AssistantState::WaitingForApp => "waiting_for_app",
            AssistantState::WaitingConfirmation => "waiting_confirmation",
            AssistantState::Cancelled => "cancelled",
            AssistantState::VisionModelRequired => "vision_model_required",
            AssistantState::AiModelRequired => "ai_model_required",
            AssistantState::LocalAiUnavailable => "local_ai_unavailable",
            AssistantState::CloudAiUnavailable => "cloud_ai_unavailable",
            AssistantState::Paused => "paused",
            _ => "failed",
        };

        let done_action_line = compact_summary_line(&summary, 110);
        let mic_live = self.voice.is_mic_active();
        let cont_live = self.voice.is_continuous_active();
        self.update_status(|st| {
            st.state = final_state;
            st.active_task_id = if matches!(
                final_state,
                AssistantState::WaitingAnswer | AssistantState::WaitingConfirmation
            ) {
                Some(task_id.clone())
            } else {
                None
            };
            st.mic_active = mic_live;
            st.continuous_listening_active = cont_live;
            st.download_progress = None;
            st.loaded_model = self.models.loaded_model_id();
            st.reply = summary.clone();
            st.status_message = status_label.to_string();
            st.current_task_summary = compact_summary_line(&instruction, 92);
            st.current_action_summary = if done_action_line.is_empty() {
                status_label.to_string()
            } else {
                done_action_line
            };
            st.tts_active = self.voice.is_tts_active();
        });

        Ok(self.finish_and_record(
            &task_id,
            &instruction,
            mode,
            decision.level.label(),
            task_status_str,
            ver_status,
            summary,
            actions_count,
            elapsed,
            undo_id,
        ))
    }

    /// Routes ALL Level-0 telemetry, recall, and scoped file operations through `ActionDispatcher`
    /// so Guide/Answer mode, exclusions, and `FileAccess` permissions can NEVER be bypassed (F5, F33, F34).
    fn run_level0_via_dispatcher(
        &self,
        cmd: Option<ModelFreeCommand>,
        active_run: &session::ActiveRunState,
        approved_roots: &[PathBuf],
    ) -> (
        String,
        VerificationStatus,
        i64,
        Option<String>,
        Option<AssistantState>,
    ) {
        let goal_snap = active_run.goal.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(cmd) = cmd else {
            return (
                "Unrecognized local command".to_string(),
                VerificationStatus::Failed,
                0,
                None,
                Some(AssistantState::Error),
            );
        };

        // Pure read-only hardware telemetry & accessible session recall (zero side effects)
        match cmd {
            ModelFreeCommand::CheckBattery => {
                return (
                    format!("Battery: {}", automation::read_battery_status()),
                    VerificationStatus::Verified,
                    0,
                    None,
                    Some(AssistantState::Completed),
                );
            }
            ModelFreeCommand::CheckStorage => {
                let hw = self.hardware.profile();
                return (
                    format!("Available disk space: {} GB free", hw.available_disk_gb),
                    VerificationStatus::Verified,
                    0,
                    None,
                    Some(AssistantState::Completed),
                );
            }
            ModelFreeCommand::SystemInfo => {
                let hw = self.hardware.profile();
                let (sw, sh) = automation::physical_primary_screen_size();
                let gpu_part = match (&hw.gpu_name, hw.gpu_vram_mb) {
                    (Some(g), Some(v)) => format!(" · GPU: {g} ({:.1} GB VRAM)", v as f64 / 1024.0),
                    (Some(g), None) => format!(" · GPU: {g}"),
                    _ => String::new(),
                };
                let bat = automation::read_battery_status();
                return (
                    format!(
                        "{} {} · {} ({} cores, {}) · {:.1} GB RAM ({:.1} GB avail){} · {} GB disk free · Display {}x{} · Battery: {} · Profile: {:?}",
                        hw.os_name,
                        hw.os_version,
                        hw.cpu_brand,
                        hw.cpu_cores,
                        hw.cpu_arch,
                        hw.total_ram_mb as f64 / 1024.0,
                        hw.available_ram_mb as f64 / 1024.0,
                        gpu_part,
                        hw.available_disk_gb,
                        sw,
                        sh,
                        bat,
                        hw.recommended_profile
                    ),
                    VerificationStatus::Verified,
                    0,
                    None,
                    Some(AssistantState::Completed),
                );
            }
            ModelFreeCommand::TopProcesses => {
                use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
                let mut sys = System::new();
                sys.refresh_memory();
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::All,
                    true,
                    ProcessRefreshKind::nothing().with_memory().with_cpu(),
                );
                let mut procs: Vec<(String, u64)> = Vec::new();
                let mut by_name: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
                for p in sys.processes().values() {
                    let nm = p.name().to_string_lossy().to_string();
                    if !nm.is_empty() {
                        *by_name.entry(nm).or_insert(0) += p.memory();
                    }
                }
                for (nm, mem) in by_name {
                    procs.push((nm, mem));
                }
                procs.sort_by(|a, b| b.1.cmp(&a.1));
                let top_list: Vec<String> = procs
                    .into_iter()
                    .take(8)
                    .map(|(nm, mem)| format!("{nm} ({:.0} MB)", mem as f64 / (1024.0 * 1024.0)))
                    .collect();
                let used_gb = sys.used_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
                let tot_gb = sys.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
                let summary = format!(
                    "System RAM: {:.1}/{:.1} GB used · Top processes by memory: {}",
                    used_gb,
                    tot_gb,
                    top_list.join(", ")
                );
                return (
                    summary,
                    VerificationStatus::Verified,
                    0,
                    None,
                    Some(AssistantState::Completed),
                );
            }
            ModelFreeCommand::SessionRecall(recall) => {
                match recall {
                    SessionRecallKind::ReadNext => {
                        return (
                            self.session.read_next_chunk(10),
                            VerificationStatus::Verified,
                            0,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    SessionRecallKind::Repeat => {
                        return (
                            self.session.repeat_last_summary(),
                            VerificationStatus::Verified,
                            0,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    SessionRecallKind::SpellLast => {
                        return (
                            self.session.spell_last_summary(),
                            VerificationStatus::Verified,
                            0,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    SessionRecallKind::WhatChanged => {
                        return (
                            self.session.describe_last_change(),
                            VerificationStatus::Verified,
                            0,
                            None,
                            Some(AssistantState::Completed),
                        );
                    }
                    SessionRecallKind::UndoLast => {
                        let latest = self.store.latest_undoable_journal_id().ok().flatten();
                        let Some(uid) = latest else {
                            return (
                                "No reversible file operation is currently available to undo."
                                    .to_string(),
                                VerificationStatus::Failed,
                                0,
                                None,
                                Some(AssistantState::Error),
                            );
                        };
                        let env = ActionEnvelope {
                            operation_id: Uuid::new_v4().to_string(),
                            run_id: active_run.run_id.clone(),
                            goal_revision: active_run.revision.load(Ordering::SeqCst),
                            mode: goal_snap.effective_mode,
                            intent_class: IntentClass::FileMutation,
                            constraints: goal_snap.exclusions.clone(),
                            target: TargetIdentity::default(),
                            action: TypedAction::FileUndo { undo_id: uid },
                            expected: ExpectedOutcome::NoMutation,
                            cancellation: active_run.run_cancel.clone(),
                            user_confirmed_token: None,
                        };
                        return self.map_dispatch_outcome_to_tuple(
                            self.dispatcher.dispatch(
                                &env,
                                &self.session,
                                &self.store,
                                &self.permissions,
                                approved_roots,
                            ),
                            true,
                        );
                    }
                }
            }
            other => {
                let (typed_action, intent_class, is_mutation) = match other {
                    ModelFreeCommand::ListApprovedFiles {
                        root_hint,
                        recursive,
                        ext_filter,
                    } => (
                        TypedAction::FileList {
                            root_hint,
                            recursive,
                            ext_filter,
                        },
                        IntentClass::FileQuery,
                        false,
                    ),
                    ModelFreeCommand::SearchFiles { query, root_hint } => (
                        TypedAction::FileSearch { query, root_hint },
                        IntentClass::FileQuery,
                        false,
                    ),
                    ModelFreeCommand::FindDuplicates {
                        root_hint,
                        count_only,
                        report_savings,
                    } => (
                        TypedAction::FileDuplicates {
                            root_hint,
                            count_only,
                            report_savings,
                        },
                        IntentClass::FileQuery,
                        false,
                    ),
                    ModelFreeCommand::OrganizePreview {
                        root_hint,
                        count_only,
                    } => (
                        TypedAction::FileOrganizePreview {
                            root_hint,
                            count_only,
                        },
                        IntentClass::FileQuery,
                        false,
                    ),
                    ModelFreeCommand::CreateFolder {
                        name,
                        root_hint,
                        subfolder,
                    } => (
                        TypedAction::FileCreateDir {
                            name,
                            root_hint,
                            subfolder,
                        },
                        IntentClass::FileMutation,
                        true,
                    ),
                    ModelFreeCommand::OrganizeExecute {
                        root_hint,
                        exclude_names,
                        only_ext,
                        include_subfolders,
                    } => (
                        TypedAction::FileOrganize {
                            root_hint,
                            exclude_names,
                            only_ext,
                            include_subfolders,
                        },
                        IntentClass::FileMutation,
                        true,
                    ),
                    ModelFreeCommand::InspectFileProperties { path, root_hint } => {
                        match files::resolve_scoped_item_path(
                            &path,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => (TypedAction::FileProperties { path: p }, IntentClass::FileQuery, false),
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        }
                    }
                    ModelFreeCommand::ReadDocument { path, root_hint } => {
                        match files::resolve_scoped_item_path(
                            &path,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => (TypedAction::FileReadDocument { path: p }, IntentClass::FileQuery, false),
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        }
                    }
                    ModelFreeCommand::SetWallpaper { path, root_hint } => {
                        match files::resolve_scoped_item_path(
                            &path,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => (TypedAction::SetWallpaper { path: p }, IntentClass::Composite, false),
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        }
                    }
                    ModelFreeCommand::ExtractZip {
                        archive,
                        dest,
                        root_hint,
                    } => {
                        let zp = match files::resolve_scoped_item_path(
                            &archive,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        let dp = match dest {
                            Some(d) => match files::resolve_scoped_item_path(
                                &d,
                                root_hint.as_deref(),
                                approved_roots,
                                false,
                            ) {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    return (
                                        e.to_string(),
                                        VerificationStatus::Blocked,
                                        0,
                                        None,
                                        Some(AssistantState::Blocked),
                                    );
                                }
                            },
                            None => None,
                        };
                        (
                            TypedAction::FileExtractZip {
                                archive_path: zp,
                                dest_dir: dp,
                            },
                            IntentClass::FileMutation,
                            true,
                        )
                    }
                    ModelFreeCommand::CompressZip {
                        source,
                        zip_name,
                        root_hint,
                    } => {
                        let sp = match files::resolve_scoped_item_path(
                            &source,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        let zp = match zip_name {
                            Some(z) => match files::resolve_scoped_item_path(
                                &z,
                                root_hint.as_deref(),
                                approved_roots,
                                false,
                            ) {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    return (
                                        e.to_string(),
                                        VerificationStatus::Blocked,
                                        0,
                                        None,
                                        Some(AssistantState::Blocked),
                                    );
                                }
                            },
                            None => None,
                        };
                        (
                            TypedAction::FileCompressZip {
                                src_path: sp,
                                zip_path: zp,
                            },
                            IntentClass::FileMutation,
                            true,
                        )
                    }
                    ModelFreeCommand::CopyFile {
                        folder,
                        src,
                        dst,
                        root_hint,
                    } => {
                        let sp = match files::resolve_scoped_item_path(
                            &src,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        let dp = match files::resolve_scoped_item_path(
                            &dst,
                            root_hint.as_deref(),
                            approved_roots,
                            false,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        (
                            if folder {
                                TypedAction::FolderCopy { src: sp, dst: dp }
                            } else {
                                TypedAction::FileCopy { src: sp, dst: dp }
                            },
                            IntentClass::FileMutation,
                            true,
                        )
                    }
                    ModelFreeCommand::MoveOrRenameFile {
                        src,
                        dst,
                        root_hint,
                    } => {
                        let sp = match files::resolve_scoped_item_path(
                            &src,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        let dp = match files::resolve_scoped_item_path(
                            &dst,
                            root_hint.as_deref(),
                            approved_roots,
                            false,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        (
                            TypedAction::FileMove { src: sp, dst: dp },
                            IntentClass::FileMutation,
                            true,
                        )
                    }
                    ModelFreeCommand::TrashFile { path, root_hint } => {
                        let tp = match files::resolve_scoped_item_path(
                            &path,
                            root_hint.as_deref(),
                            approved_roots,
                            true,
                        ) {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    e.to_string(),
                                    VerificationStatus::Blocked,
                                    0,
                                    None,
                                    Some(AssistantState::Blocked),
                                );
                            }
                        };
                        (
                            TypedAction::FileDeleteTrash { path: tp },
                            IntentClass::FileMutation,
                            true,
                        )
                    }
                    _ => unreachable!(),
                };

                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: active_run.run_id.clone(),
                    goal_revision: active_run.revision.load(Ordering::SeqCst),
                    mode: goal_snap.effective_mode,
                    intent_class,
                    constraints: goal_snap.exclusions.clone(),
                    target: TargetIdentity::default(),
                    action: typed_action,
                    expected: ExpectedOutcome::NoMutation,
                    cancellation: active_run.run_cancel.clone(),
                    user_confirmed_token: None,
                };

                let outcome = self.dispatcher.dispatch(
                    &env,
                    &self.session,
                    &self.store,
                    &self.permissions,
                    approved_roots,
                );
                if let DispatchOutcome::NeedsConfirmation {
                    ref confirmation, ..
                } = outcome
                {
                    if let TypedAction::FileDeleteTrash { ref path } = env.action {
                        let ui = confirmation.to_pending_ui();
                        self.pending_actions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(
                                confirmation.token.clone(),
                                PendingAction::HeldFileTrash {
                                    path: path.clone(),
                                    instruction: goal_snap.current_instruction.clone(),
                                    mode: self.get_status().mode,
                                    task_id: active_run.run_id.clone(),
                                    goal_revision: env.goal_revision,
                                },
                            );
                        self.update_status(|st| {
                            st.pending_confirmation = Some(ui);
                        });
                    }
                }
                self.map_dispatch_outcome_to_tuple(outcome, is_mutation)
            }
        }
    }

    fn map_dispatch_outcome_to_tuple(
        &self,
        outcome: DispatchOutcome,
        is_mutation: bool,
    ) -> (
        String,
        VerificationStatus,
        i64,
        Option<String>,
        Option<AssistantState>,
    ) {
        match outcome {
            DispatchOutcome::Executed {
                evidence,
                undo_id,
                structured_items,
                ..
            } => {
                if !structured_items.is_empty() {
                    self.session.store_accessible_results(
                        structured_items,
                        &evidence.summary,
                        if is_mutation {
                            Some(&evidence.summary)
                        } else {
                            None
                        },
                    );
                }
                let ver = match evidence.status {
                    OutcomeStatus::Verified | OutcomeStatus::Completed => VerificationStatus::Verified,
                    OutcomeStatus::Partial => VerificationStatus::Partial,
                    OutcomeStatus::Blocked => VerificationStatus::Blocked,
                    OutcomeStatus::Unverified => VerificationStatus::Unverified,
                    OutcomeStatus::Cancelled => VerificationStatus::Skipped,
                    OutcomeStatus::Failed => VerificationStatus::Failed,
                };
                let state = match ver {
                    VerificationStatus::Verified => AssistantState::Completed,
                    VerificationStatus::Partial => AssistantState::Partial,
                    VerificationStatus::Blocked => AssistantState::Blocked,
                    VerificationStatus::Unverified => AssistantState::Unverified,
                    _ => AssistantState::Error,
                };
                (
                    evidence.summary,
                    ver,
                    if is_mutation { 1 } else { 0 },
                    undo_id,
                    Some(state),
                )
            }
            DispatchOutcome::Rejected { code, reason } => {
                let state = match code {
                    dispatcher::RejectionCode::ReadOnlyModeViolation
                    | dispatcher::RejectionCode::PermissionDenied
                    | dispatcher::RejectionCode::ConstraintViolation => AssistantState::Blocked,
                    dispatcher::RejectionCode::StaleOrCancelled => AssistantState::Cancelled,
                    _ => AssistantState::Error,
                };
                let ver = match state {
                    AssistantState::Blocked => VerificationStatus::Blocked,
                    AssistantState::Cancelled => VerificationStatus::Skipped,
                    _ => VerificationStatus::Failed,
                };
                (reason, ver, 0, None, Some(state))
            }
            DispatchOutcome::NeedsConfirmation { reason, .. } => (
                reason,
                VerificationStatus::Blocked,
                0,
                None,
                Some(AssistantState::WaitingConfirmation),
            ),
            DispatchOutcome::NeedsUserHandoff { reason, .. } => (
                reason,
                VerificationStatus::Blocked,
                0,
                None,
                Some(AssistantState::WaitingAnswer),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_and_record(
        &self,
        task_id: &str,
        instruction: &str,
        mode: InteractionMode,
        route: &str,
        status: &str,
        verification: VerificationStatus,
        summary: String,
        actions_count: i64,
        duration_ms: i64,
        undo_id: Option<String>,
    ) -> TaskRecord {
        let settings = self.get_settings();
        let stored_summary = if settings.redact_sensitive_speech {
            redact_sensitive_text(&summary)
        } else {
            summary.clone()
        };
        let mut rec = TaskRecord {
            id: task_id.to_string(),
            instruction: instruction.to_string(),
            mode: mode.as_str().to_string(),
            route: route.to_string(),
            status: status.to_string(),
            verification_status: verification.as_str().to_string(),
            summary: stored_summary,
            actions_count,
            duration_ms,
            can_undo: undo_id.is_some(),
            undo_id,
            created_at: Utc::now().to_rfc3339(),
        };
        if settings.record_activity_history {
            if let Err(err) = self.store.record_task(&rec) {
                // F18: surface degraded persistence honestly rather than silently dropping errors!
                rec.summary = format!("{} [Note: activity persistence degraded: {err}]", rec.summary);
            }
        }
        rec
    }
}

/// Redact obvious sensitive tokens (emails, password literals, long digit codes) before TTS or logs (F18, F35)
/// while preserving intentional newline formatting (e.g., multi-section essays and structured lists).
pub fn redact_sensitive_text(raw: &str) -> String {
    raw.split('\n')
        .map(|line| {
            let mut out = Vec::new();
            for tok in line.split_whitespace() {
                let clean = tok.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | '"' | '\'' | '(' | ')'));
                if clean.contains('@') && clean.contains('.') && clean.len() >= 6 {
                    out.push("[redacted-email]");
                } else if clean.len() >= 12 && clean.chars().all(|c| c.is_ascii_digit() || c == '-') {
                    out.push("[redacted-number]");
                } else {
                    out.push(tok);
                }
            }
            out.join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Produce a crisp single-line summary capped cleanly at `max_chars` Unicode characters.
pub fn compact_summary_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Returns true when the utterance looks like an in-flight correction/refinement rather than a
/// brand-new standalone task. Full standalone tasks that merely include a trailing safety
/// constraint (e.g. `"In LinkedIn Jobs, search ... Do not apply or sign in."`) return `false`.
pub fn is_mid_task_correction(input: &str) -> bool {
    let low = input.trim().to_lowercase();
    let explicit_correction_starters = [
        "actually",
        "instead",
        "correction:",
        "cancel",
        "stop",
        "never mind",
        "nevermind",
        "do nothing",
        "do not ",
        "don't ",
        "no enter",
        "no submit",
        "leave unsent",
        "change the ",
        "replace ",
        "omit ",
        "remove ",
        "drop ",
        "skip ",
        "also ",
        "add ",
        "wait",
        "pause",
        "tell me only",
        "answer only",
    ];
    if explicit_correction_starters.iter().any(|c| low.starts_with(c)) {
        return true;
    }
    // If the utterance clearly starts as a new standalone task (e.g. "Open ...", "In LinkedIn Jobs, ..."),
    // trailing constraints like "do not borrow" or "without signing in" belong to that new task.
    if is_new_standalone_task(input) {
        return false;
    }
    let mid_sentence_correction_cues = [
        "actually",
        "instead",
        "correction:",
        "cancel that",
        "never mind",
        "nevermind",
        "do nothing",
        "no enter",
        "no submit",
        "leave unsent",
        "tell me only",
        "answer only",
    ];
    mid_sentence_correction_cues.iter().any(|c| low.contains(c))
}

/// Returns true when the utterance is a self-contained new user task (English, Telugu, or Kannada)
/// that should cleanly supersede any stale clarification or stuck previous run.
pub fn is_new_standalone_task(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return false;
    }
    let low = trimmed.to_lowercase();
    let en_starters = [
        "open ",
        "launch ",
        "start ",
        "run ",
        "go to ",
        "navigate to ",
        "visit ",
        "search ",
        "google ",
        "play ",
        "check ",
        "show me ",
        "find ",
        "create ",
        "make ",
        "list ",
        "write ",
        "draft ",
        "close ",
        "minimize ",
        "maximize ",
        "switch to ",
        "focus ",
        "organize ",
        "turn on ",
        "turn off ",
        "enable ",
        "disable ",
        "increase ",
        "decrease ",
        "mute ",
        "unmute ",
        "what is ",
        "what's ",
        "tell me ",
        "read ",
        "explain ",
        "use ",
        "save ",
        "store ",
        "sort ",
        "select ",
        "copy ",
        "paste ",
        "move ",
        "rename ",
        "delete ",
        "type ",
        "press ",
        "click ",
        "scroll ",
        "calculate ",
        "compute ",
        "in ",
        "on ",
        "first ",
    ];
    if en_starters.iter().any(|p| low.starts_with(p)) {
        // Guard: short ambiguous phrases like "in that ..." or "on it ..." are contextual continuations,
        // NOT brand-new standalone tasks, unless they name a specific app/site or are full multi-word tasks!
        if (low.starts_with("in ") || low.starts_with("on "))
            && (low.starts_with("in that ")
                || low.starts_with("in it ")
                || low.starts_with("on that ")
                || low.starts_with("on it "))
            && trimmed.split_whitespace().count() <= 10
        {
            return false;
        }
        return true;
    }
    // Multilingual Hindi / Hinglish / Telugu / Kannada standalone action cues
    let indic_cues = [
        "తెరువు",
        "ఓపెన్",
        "చూపించు",
        "వెతుకు",
        "ప్లే",
        "రాయి",
        "మూసివేయి",
        "బ్యాటరీ",
        "ತೆರೆ",
        "ಓಪನ್",
        "ತೋರಿಸು",
        "ಹುಡುಕು",
        "ಪ್ಲೇ",
        "ಬರೆ",
        "ಮುಚ್ಚು",
        "ಬ್ಯಾಟರಿ",
        "खोलो",
        "करो",
        "चलाओ",
        "लिखो",
        "ढूंढो",
        "बंद",
        "बैटरी",
        " open karo",
        " kholo",
        " chalao",
        " band karo",
        " search karo",
    ];
    indic_cues.iter().any(|c| trimmed.contains(c) || low.contains(c))
}

/// Helper to build a resumable `ClarificationCheckpoint` cleanly from agent turns.
pub(crate) fn make_clarification_checkpoint(
    run: &session::ActiveRunState,
    question: &str,
    handoff_kind: &str,
) -> ClarificationCheckpoint {
    let goal = run.goal.lock().unwrap_or_else(|e| e.into_inner()).clone();
    ClarificationCheckpoint {
        run_id: run.run_id.clone(),
        goal,
        question: question.to_string(),
        handoff_kind: handoff_kind.to_string(),
        created_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    }
}

/// Real-time simultaneous action intent extracted from a live partial speech transcript or typed command
/// (100% dynamic — zero hardcoded app or website lists!).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimultaneousIntent {
    EmergencyStop,
    Pause,
    OpenApp {
        app_query: String,
        has_continuation: bool,
    },
    WindowAppControl {
        op: String,
        app_query: String,
    },
    InstantControl {
        op: &'static str,
    },
    SetBrightness {
        keys: String,
        label: String,
    },
    OpenSystemSetting {
        setting: &'static str,
    },
    SetSystemTheme {
        dark: bool,
    },
}

/// Receipt from a simultaneous real-time action executed while the user is speaking or immediately on submit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimultaneousOutcome {
    pub action_key: String,
    pub summary: String,
    pub standalone_complete: bool,
    pub opened_app: Option<String>,
}

/// Parse an immediate actionable clause from live streaming speech or typed input (English, Kannada, Telugu).
/// Returns `None` for web-app URLs (e.g. "open whatsapp web", "open youtube") so Turn-1 routes them via `open_url` + CDP.
pub fn parse_simultaneous_clause(raw: &str) -> Option<SimultaneousIntent> {
    let trimmed = raw.trim().trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';'));
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_lowercase();

    // Never treat an instruction containing an explicit URL as a bare app-launch fast-path!
    if low.contains("http://") || low.contains("https://") {
        return None;
    }

    // 1. Instant Emergency Stop / Pause interrupts (even mid-sentence!)
    if matches!(
        low.as_str(),
        "stop" | "cancel" | "stop it" | "stop now" | "abort" | "रुको" | "ನಿಲ್ಲಿಸು" | "ఆపు"
    ) {
        return Some(SimultaneousIntent::EmergencyStop);
    }
    if matches!(low.as_str(), "pause" | "wait" | "hold on" | "తాడు" | "ತಡಿ") {
        return Some(SimultaneousIntent::Pause);
    }

    // 2. Instant OS / Window / Scroll / Tab / Media controls (< 20 ms, zero LLM delay!)
    let instant_ctrl = match low.as_str() {
        "scroll down" | "page down" => Some("scroll_down"),
        "scroll up" | "page up" => Some("scroll_up"),
        "scroll left" => Some("scroll_left"),
        "scroll right" => Some("scroll_right"),
        "go back" | "back" => Some("go_back"),
        "go forward" | "forward" => Some("go_forward"),
        "new tab" | "open new tab" | "open a new tab" => Some("new_tab"),
        "close tab" | "close this tab" | "close current tab" => Some("close_tab"),
        "reopen tab" | "reopen closed tab" | "restore closed tab" => Some("reopen_tab"),
        "next tab" | "switch to next tab" => Some("next_tab"),
        "previous tab" | "prev tab" | "switch to previous tab" => Some("prev_tab"),
        "minimize" | "minimize window" | "minimize this" => Some("minimize"),
        "maximize" | "maximize window" | "maximize this" => Some("maximize"),
        "restore window" | "restore this window" => Some("restore"),
        "center window" | "center this window" => Some("center"),
        "snap left" | "snap window left" => Some("snap_left"),
        "snap right" | "snap window right" => Some("snap_right"),
        "show desktop" => Some("show_desktop"),
        "volume up" | "increase volume" => Some("volume_up"),
        "volume down" | "decrease volume" => Some("volume_down"),
        "mute" | "mute audio" | "mute volume" | "unmute" | "unmute volume" => Some("volume_mute"),
        "play" | "play pause" | "resume music" | "pause music" => Some("media_play_pause"),
        _ => None,
    };
    if let Some(op) = instant_ctrl {
        return Some(SimultaneousIntent::InstantControl { op });
    }

    // 2a. Instant System Settings, Flyouts, Task Manager & Dark/Light Mode
    let sys_setting = match low.as_str() {
        "open notification center" | "show notifications" | "open notifications center" => Some("notification_center"),
        "open quick settings" | "show quick settings" => Some("quick_settings"),
        "open task manager" | "launch task manager" => Some("task_manager"),
        "open system information" | "launch system information" => Some("system_information"),
        "open display settings" => Some("display"),
        "open sound settings" | "open audio settings" => Some("sound"),
        "open volume mixer" => Some("volume"),
        "open wifi settings" | "open wi-fi settings" | "open network settings" => Some("wifi"),
        "open bluetooth settings" => Some("bluetooth"),
        "open personalization settings" => Some("personalization"),
        "open color settings" | "open colors settings" => Some("colors"),
        "open theme settings" | "open themes settings" => Some("themes"),
        "open wallpaper settings" | "open background settings" => Some("wallpaper"),
        "open windows update" | "check windows update" => Some("windows_update"),
        "open battery settings" | "open power settings" => Some("battery"),
        "open storage settings" => Some("storage"),
        _ => None,
    };
    if let Some(setting) = sys_setting {
        return Some(SimultaneousIntent::OpenSystemSetting { setting });
    }
    match low.as_str() {
        "turn on dark mode" | "enable dark mode" | "switch to dark mode" | "dark mode on" => {
            return Some(SimultaneousIntent::SetSystemTheme { dark: true });
        }
        "turn on light mode" | "enable light mode" | "switch to light mode" | "turn off dark mode" | "disable dark mode" | "light mode on" => {
            return Some(SimultaneousIntent::SetSystemTheme { dark: false });
        }
        _ => {}
    }

    // 2b. Laptop hardware display brightness controls (gated by SystemChanges permission in ActionDispatcher)
    match low.as_str() {
        "reduce brightness"
        | "reduce screen brightness"
        | "decrease brightness"
        | "decrease screen brightness"
        | "lower brightness"
        | "lower screen brightness"
        | "dim screen"
        | "dim the screen"
        | "brightness down" => {
            return Some(SimultaneousIntent::SetBrightness {
                keys: "brightness_down".to_string(),
                label: "Reduced display brightness".to_string(),
            });
        }
        "increase brightness"
        | "increase screen brightness"
        | "raise brightness"
        | "brighten screen"
        | "brighten the screen"
        | "brightness up" => {
            return Some(SimultaneousIntent::SetBrightness {
                keys: "brightness_up".to_string(),
                label: "Increased display brightness".to_string(),
            });
        }
        _ => {}
    }
    for prefix in [
        "set brightness to ",
        "set screen brightness to ",
        "set display brightness to ",
        "brightness to ",
        "brightness ",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let num = rest
                .trim()
                .trim_end_matches("percent")
                .trim_end_matches('%')
                .trim();
            if let Ok(pct) = num.parse::<u8>() {
                if pct <= 100 {
                    return Some(SimultaneousIntent::SetBrightness {
                        keys: format!("brightness:{pct}"),
                        label: format!("Set display brightness to {pct}%"),
                    });
                }
            }
        }
    }

    // Never hijack prohibitions or read-only questions
    if low.starts_with("do not ")
        || low.starts_with("don't ")
        || low.starts_with("never ")
        || low.starts_with("what ")
        || low.starts_with("how ")
        || low.starts_with("why ")
        || low.starts_with("show me where")
    {
        return None;
    }

    // 2c. Standalone named-window control ("Close Spotify", "Close Calculator", "Minimize Chrome", "Maximize Notepad")
    for (prefixes, win_op) in [
        (&["please close the ", "please close ", "close the ", "close ", "quit the ", "quit ", "exit the ", "exit "][..], "close"),
        (&["minimize the ", "minimize "][..], "minimize"),
        (&["maximize the ", "maximize "][..], "maximize"),
    ] {
        for prefix in prefixes {
            if let Some(rest) = low.strip_prefix(prefix) {
                let target_raw = rest
                    .trim()
                    .trim_end_matches(" window")
                    .trim_end_matches(" application")
                    .trim_end_matches(" app")
                    .trim_end_matches(" please")
                    .trim_end_matches(" now")
                    .trim();
                let has_multi_clause = [" and ", " then ", ", ", "; ", " without ", " after "]
                    .iter()
                    .any(|sep| target_raw.contains(sep));
                if !has_multi_clause
                    && target_raw.len() >= 3
                    && target_raw.split_whitespace().count() <= 3
                    && !matches!(target_raw, "tab" | "this tab" | "current tab" | "popup" | "dialog" | "menu")
                {
                    return Some(SimultaneousIntent::WindowAppControl {
                        op: win_op.to_string(),
                        app_query: target_raw.to_string(),
                    });
                }
            }
        }
    }

    // 2d. Named window snap/center/resize/move ("snap Notepad left", "center Calculator", "resize Notepad to 900x600", "move Notepad to 120,80")
    if ![" and ", " then ", ", ", "; "].iter().any(|s| low.contains(s)) {
        if let Some(rest) = low.strip_prefix("center ") {
            let app_q = rest.trim().trim_end_matches(" window").trim();
            if !app_q.is_empty() && app_q != "this" && app_q.split_whitespace().count() <= 3 {
                return Some(SimultaneousIntent::WindowAppControl {
                    op: "center".to_string(),
                    app_query: app_q.to_string(),
                });
            }
        }
        if let Some(rest) = low.strip_prefix("snap ") {
            if let Some(app_q) = rest.strip_suffix(" left").or_else(|| rest.strip_suffix(" to left")) {
                let clean_q = app_q.trim().trim_end_matches(" window").trim();
                if !clean_q.is_empty() && clean_q != "window" {
                    return Some(SimultaneousIntent::WindowAppControl {
                        op: "snap_left".to_string(),
                        app_query: clean_q.to_string(),
                    });
                }
            }
            if let Some(app_q) = rest.strip_suffix(" right").or_else(|| rest.strip_suffix(" to right")) {
                let clean_q = app_q.trim().trim_end_matches(" window").trim();
                if !clean_q.is_empty() && clean_q != "window" {
                    return Some(SimultaneousIntent::WindowAppControl {
                        op: "snap_right".to_string(),
                        app_query: clean_q.to_string(),
                    });
                }
            }
        }
        if let Some(rest) = low.strip_prefix("resize ") {
            if let Some((lhs, dims)) = rest.rsplit_once(" to ") {
                let clean_dims = dims.trim().replace(" by ", "x").replace(' ', "");
                if clean_dims.contains('x') {
                    let app_q = lhs.trim().trim_end_matches(" window").trim();
                    let target_app = if app_q.is_empty() || app_q == "window" || app_q == "this" {
                        String::new()
                    } else {
                        app_q.to_string()
                    };
                    return Some(SimultaneousIntent::WindowAppControl {
                        op: format!("resize_dims:{clean_dims}"),
                        app_query: target_app,
                    });
                }
            }
        }
        if let Some(rest) = low.strip_prefix("move ").or_else(|| low.strip_prefix("reposition ")) {
            if let Some((lhs, pos)) = rest.rsplit_once(" to ") {
                let clean_pos = pos.trim().replace(' ', ",");
                if clean_pos.chars().any(|c| c.is_ascii_digit()) && clean_pos.contains(',') {
                    let app_q = lhs.trim().trim_end_matches(" window").trim();
                    let target_app = if app_q.is_empty() || app_q == "window" || app_q == "this" {
                        String::new()
                    } else {
                        app_q.to_string()
                    };
                    return Some(SimultaneousIntent::WindowAppControl {
                        op: format!("move_pos:{clean_pos}"),
                        app_query: target_app,
                    });
                }
            }
        }
    }

    // 3. Dynamic App Launch / Focus prefix (English, Kannada, Telugu)
    let mut rest_opt: Option<&str> = None;
    for prefix in [
        "please open the ",
        "please open ",
        "open the ",
        "open ",
        "launch the ",
        "launch ",
        "start the ",
        "start ",
        "switch to the ",
        "switch to ",
        "focus ",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            rest_opt = Some(rest.trim());
            break;
        }
    }

    // Kannada / Telugu suffix forms: "chrome ತೆರೆ" / "chrome ಓಪನ್ ಮಾಡು" / "సెట్టింగ్స్ తెరువు"
    let indic_owned: String;
    if rest_opt.is_none() {
        for suffix in [" ಓಪನ್ ಮಾಡು", " ತೆರೆ", " ఓపెన్ చెయ్యి", " తెరువు", " ఓపెన్"] {
            if let Some(prefix_part) = trimmed.strip_suffix(suffix) {
                indic_owned = prefix_part.trim().to_lowercase();
                if !indic_owned.is_empty() {
                    rest_opt = Some(indic_owned.as_str());
                }
                break;
            }
        }
    }

    let rest = rest_opt?;
    if rest.is_empty() {
        return None;
    }

    // Split off any continuation clause (" and ...", " then ...", " to ...", ", ...")
    let mut split_idx: Option<usize> = None;
    for sep in [" and ", " then ", " to ", " for ", ", ", " & ", " ಮತ್ತು ", " మరియు "] {
        if let Some(idx) = rest.find(sep) {
            split_idx = Some(match split_idx {
                Some(prev) => prev.min(idx),
                None => idx,
            });
        }
    }
    let (candidate_raw, has_continuation) = match split_idx {
        Some(idx) => (rest[..idx].trim(), !rest[idx..].trim().is_empty()),
        None => (rest, false),
    };

    // Strip filler words ("browser", "app", "application", "please", "now") at end of app name
    let candidate = candidate_raw
        .trim_end_matches(" browser")
        .trim_end_matches(" application")
        .trim_end_matches(" app")
        .trim_end_matches(" please")
        .trim_end_matches(" now")
        .trim();

    if candidate.len() < 3 || candidate.split_whitespace().count() > 3 {
        return None;
    }
    // Never hijack explicit web-app / URL targets ("whatsapp web", "youtube.com", "website")
    if candidate.contains("web")
        || candidate.contains("site")
        || candidate.contains('.')
        || candidate.contains("http")
        || candidate.contains("tab")
        || candidate.contains("folder")
        || (candidate.contains("file") && candidate != "file explorer")
    {
        return None;
    }

    Some(SimultaneousIntent::OpenApp {
        app_query: candidate.to_string(),
        has_continuation,
    })
}

impl NeuroNestEngine {
    /// Execute a safe, dynamically-resolved immediate action in < 40 ms (used BOTH while the user
    /// is still speaking via live streaming Whisper AND immediately on typed submit!).
    pub async fn try_execute_simultaneous(
        &self,
        partial_or_full: &str,
        already_done_keys: &std::collections::HashSet<String>,
    ) -> Option<SimultaneousOutcome> {
        let intent = parse_simultaneous_clause(partial_or_full)?;

        // Always allow instant voice EmergencyStop / Pause regardless of mode!
        match intent {
            SimultaneousIntent::EmergencyStop => {
                self.emergency_stop();
                return Some(SimultaneousOutcome {
                    action_key: "control:stop".to_string(),
                    summary: "Stopped immediately.".to_string(),
                    standalone_complete: true,
                    opened_app: None,
                });
            }
            SimultaneousIntent::Pause => {
                self.pause();
                return Some(SimultaneousOutcome {
                    action_key: "control:pause".to_string(),
                    summary: "Paused immediately.".to_string(),
                    standalone_complete: true,
                    opened_app: None,
                });
            }
            _ => {}
        }

        // Desktop mutations must be owned by a routed run and pass through the
        // dispatcher. The former speculative path sent native input directly.
        let _ = already_done_keys;
        None
    }

    /// Immediately preempt a running task when a brand-new standalone spoken command arrives
    /// over live continuous voice so the async worker wakes up in `< 20 ms` instead of waiting
    /// in FIFO behind an older multi-turn task.
    pub fn preempt_for_new_voice_task(&self, next_instruction: &str) {
        if !self.session.is_active() {
            return;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.session.trigger_emergency_stop();
        self.dispatcher.release_held_modifiers();
        overlay_bridge::clear_overlay();
        custom_cursor::hide_cursor();
        let _ = self.session.take_clarification();
        self.steering_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.update_status(|st| {
            st.current_task_summary = compact_summary_line(next_instruction, 88);
            st.current_action_summary = "Switching immediately to your new command…".to_string();
            st.status_message = st.current_action_summary.clone();
        });
    }

    /// Consume a recent simultaneous mid-speech web pre-open (valid within 14 s) matching `site`
    /// so Turn 1 of a compound web search/play reuses the already-opened foreground tab instead
    /// of spawning a duplicate tab.
    pub(crate) fn take_matching_web_preopen(&self, site: &str) -> bool {
        let mut guard = self
            .recent_simultaneous_web_preopen
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((ref prev_site, ts)) = *guard {
            if ts.elapsed() <= std::time::Duration::from_secs(14)
                && prev_site.eq_ignore_ascii_case(site)
            {
                *guard = None;
                return true;
            }
            if ts.elapsed() > std::time::Duration::from_secs(14) {
                *guard = None;
            }
        }
        false
    }

    /// Simultaneous Mid-Speech Pre-Execution ("Open YouTube and play...", "Open Spotify and play..."):
    /// As soon as the user finishes speaking the leading target name AND pronounces a continuation
    /// connector (`"and"`, `"then"`, `"play"`, `"search"`, `"send"`, etc.) with zero negation/repair
    /// cues, pre-opens/focuses that installed desktop app OR web service immediately while the user
    /// finishes speaking the second half of the command!
    pub async fn try_preopen_while_speaking(
        &self,
        partial: &str,
        already_done_keys: &std::collections::HashSet<String>,
    ) -> Option<(String, String)> {
        if !self.dispatcher.actuator().is_real_desktop() || self.is_task_running() {
            return None;
        }
        let settings = self.get_settings();
        if InteractionMode::from_str_lossy(&settings.interaction_mode) != InteractionMode::Execute
            || settings.literal_dictation_mode
            || !self.permissions.is_granted(&self.store, Capability::ComputerControl)
        {
            return None;
        }
        let trimmed = partial.trim();
        if trimmed.len() < 9 {
            return None;
        }
        let low = trimmed.to_lowercase();
        let padded = format!(" {low} ");
        // Strict negation / self-repair veto (preserves VOICE-01 invariant!)
        if [
            " no ", " not ", " don't ", " dont ", " never ", " wait ", " actually ",
            " sorry ", " instead ", " cancel ", " stop ", " close ", " delete ", " remove ",
        ]
        .iter()
        .any(|cue| padded.contains(cue))
        {
            return None;
        }

        let rest = [
            "please open the ",
            "please open ",
            "open the ",
            "open ",
            "launch the ",
            "launch ",
            "start the ",
            "start ",
            "go to ",
            "visit ",
            "switch to ",
        ]
        .iter()
        .find_map(|p| low.strip_prefix(p))?
        .trim();

        // Require an explicit completed boundary word AFTER the target name so partial syllables
        // ("open spot...") never fire prematurely!
        let boundary_seps = [
            " and ",
            " then ",
            ", ",
            " play ",
            " search ",
            " find ",
            " send ",
            " write ",
            " type ",
            " go to ",
        ];
        let split_pos = boundary_seps.iter().filter_map(|s| rest.find(s)).min()?;
        let raw_target = rest[..split_pos]
            .trim()
            .trim_matches(|c: char| matches!(c, '.' | ',' | ';' | '!' | '?'))
            .trim_end_matches(" app")
            .trim_end_matches(" application")
            .trim_end_matches(" browser")
            .trim();
        // Also strip optional " in chrome/edge/brave" inside the leading clause
        let (target_clean, explicit_browser) = raw_target
            .rsplit_once(" in ")
            .and_then(|(t, b)| match b.trim() {
                "chrome" | "google chrome" => Some((t.trim(), Some("chrome"))),
                "edge" | "microsoft edge" => Some((t.trim(), Some("edge"))),
                "brave" | "brave browser" => Some((t.trim(), Some("brave"))),
                _ => None,
            })
            .unwrap_or((raw_target, None));

        if target_clean.len() < 2 || target_clean.split_whitespace().count() > 3 {
            return None;
        }

        // 1. Installed Desktop App (Spotify, WhatsApp, Settings, Calculator, Notepad, Explorer, Chrome, etc.)
        if explicit_browser.is_none() {
            if let apps::AppResolution::Exact(app) = self.apps.resolve_with_confidence(target_clean) {
                let key = format!("preopen_app:{}", app.name.to_lowercase());
                if already_done_keys.contains(&key) {
                    return None;
                }
                let app_clone = app.clone();
                let launched = tokio::task::spawn_blocking(move || {
                    if let Some(win) = automation::list_visible_windows_detailed()
                        .into_iter()
                        .find(|w| {
                            automation::window_matches_app_identity(
                                &w.process_name,
                                &w.title,
                                &app_clone.name,
                            )
                        })
                    {
                        let _ = automation::focus_window_by_query(&win.title);
                        Ok::<String, String>(format!("Focused {}", app_clone.name))
                    } else {
                        apps::launch_installed_app(&app_clone)
                    }
                })
                .await
                .ok()?;
                if launched.is_ok() {
                    return Some((key, format!("Opened {}", app.name)));
                }
            }
        }

        // 2. Direct Web Service or Domain ("open YouTube and ...", "open GitHub and ...", "open youtube.com and ...")
        if let Some((site_key, display_name, origin_url)) =
            resolve_web_service_or_domain_origin(target_clean)
        {
            let key = format!("preopen_web:{site_key}");
            if already_done_keys.contains(&key) {
                return None;
            }
            let browser_owned = explicit_browser.map(|s| s.to_string());
            let url_owned = origin_url.clone();
            let opened = tokio::task::spawn_blocking(move || {
                apps::open_url_in_browser(&url_owned, browser_owned.as_deref())
            })
            .await
            .ok()?;
            if opened.is_ok() {
                *self
                    .recent_simultaneous_web_preopen
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((site_key, Instant::now()));
                return Some((key, format!("Opened {display_name}")));
            }
        }

        None
    }

    /// Dispatcher-backed zero-LLM Fast-Path owned by an active `SessionController` run.
    /// Executes unambiguous deterministic OS controls (`scroll`, `minimize`, `maximize`, `back`,
    /// `volume`, `media`) and exact `AppCatalog` launches in `< 40 ms`–`350 ms` while enforcing
    /// `OperationMode`, `PermissionEngine`, `ExclusionConstraint`s, cancellation, and `ActionDispatcher`.
    async fn try_execute_fast_path_via_dispatcher(
        &self,
        instruction: &str,
        active_run: &session::ActiveRunState,
        approved_roots: &[PathBuf],
    ) -> Option<SimultaneousOutcome> {
        let intent = parse_simultaneous_clause(instruction)?;
        let goal_snap = active_run.goal.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if goal_snap.effective_mode != OperationMode::Execute
            || !goal_snap.exclusions.is_empty()
            || active_run.run_cancel.is_cancelled()
        {
            return None;
        }
        let rev = active_run.revision.load(Ordering::SeqCst);

        match intent {
            SimultaneousIntent::EmergencyStop | SimultaneousIntent::Pause => None,
            SimultaneousIntent::WindowAppControl { op, app_query } => {
                if !self.dispatcher.actuator().is_real_desktop() {
                    return None;
                }
                let canonical = if app_query.is_empty() {
                    String::new()
                } else {
                    match self.apps.resolve_with_confidence(&app_query) {
                        apps::AppResolution::Exact(app) => app.name,
                        _ => app_query.clone(),
                    }
                };
                let full_op = if let Some(dims) = op.strip_prefix("resize_dims:") {
                    if canonical.is_empty() {
                        format!("resize:{dims}")
                    } else {
                        format!("resize:{canonical}:{dims}")
                    }
                } else if let Some(pos) = op.strip_prefix("move_pos:") {
                    if canonical.is_empty() {
                        format!("move:{pos}")
                    } else {
                        format!("move:{canonical}:{pos}")
                    }
                } else if canonical.is_empty() {
                    op.clone()
                } else {
                    format!("{op}:{canonical}")
                };
                let target = self.dispatcher.actuator().current_target();
                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: active_run.run_id.clone(),
                    goal_revision: rev,
                    mode: goal_snap.effective_mode,
                    intent_class: goal_snap.intent_class,
                    constraints: goal_snap.exclusions,
                    target,
                    action: TypedAction::WindowControl { op: full_op.clone() },
                    expected: ExpectedOutcome::AnyObservedChange,
                    cancellation: active_run.run_cancel.clone(),
                    user_confirmed_token: None,
                };
                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let roots = approved_roots.to_vec();
                let deadline = Instant::now() + std::time::Duration::from_secs(3);
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_until(&env, &session, &store, &perms, &roots, Some(deadline))
                })
                .await
                .ok()?;

                match outcome {
                    DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok => {
                        Some(SimultaneousOutcome {
                            action_key: format!("win_app:{op}:{}", canonical.to_lowercase()),
                            summary: receipt.detail,
                            standalone_complete: true,
                            opened_app: None,
                        })
                    }
                    DispatchOutcome::Rejected {
                        code: dispatcher::RejectionCode::PermissionDenied,
                        reason,
                    } => Some(SimultaneousOutcome {
                        action_key: "blocked:permission".to_string(),
                        summary: reason,
                        standalone_complete: true,
                        opened_app: None,
                    }),
                    _ => None,
                }
            }
            SimultaneousIntent::InstantControl { op } => {
                let target = self.dispatcher.actuator().current_target();
                let fw = target.frame_w.max(1);
                let fh = target.frame_h.max(1);
                let (typed_action, expected, desc) = match op {
                    "scroll_down" => (
                        TypedAction::Scroll {
                            x: fw / 2,
                            y: fh / 2,
                            frame_w: fw,
                            frame_h: fh,
                            direction: "down".to_string(),
                            amount: 6,
                        },
                        ExpectedOutcome::AnyObservedChange,
                        "Scrolled down",
                    ),
                    "scroll_up" => (
                        TypedAction::Scroll {
                            x: fw / 2,
                            y: fh / 2,
                            frame_w: fw,
                            frame_h: fh,
                            direction: "up".to_string(),
                            amount: 6,
                        },
                        ExpectedOutcome::AnyObservedChange,
                        "Scrolled up",
                    ),
                    "scroll_left" => (
                        TypedAction::Scroll {
                            x: fw / 2,
                            y: fh / 2,
                            frame_w: fw,
                            frame_h: fh,
                            direction: "left".to_string(),
                            amount: 6,
                        },
                        ExpectedOutcome::AnyObservedChange,
                        "Scrolled left",
                    ),
                    "scroll_right" => (
                        TypedAction::Scroll {
                            x: fw / 2,
                            y: fh / 2,
                            frame_w: fw,
                            frame_h: fh,
                            direction: "right".to_string(),
                            amount: 6,
                        },
                        ExpectedOutcome::AnyObservedChange,
                        "Scrolled right",
                    ),
                    "new_tab" | "close_tab" | "reopen_tab" | "next_tab" | "prev_tab" => (
                        TypedAction::BrowserTabControl {
                            op: op.to_string(),
                            target: None,
                        },
                        ExpectedOutcome::AnyObservedChange,
                        match op {
                            "new_tab" => "Opened new browser tab",
                            "close_tab" => "Closed active browser tab",
                            "reopen_tab" => "Reopened closed browser tab",
                            "next_tab" => "Switched to next browser tab",
                            _ => "Switched to previous browser tab",
                        },
                    ),
                    "go_back" => (
                        TypedAction::NavigateBack,
                        ExpectedOutcome::StateOrTitleChanged,
                        "Navigated back",
                    ),
                    "go_forward" => (
                        TypedAction::NavigateForward,
                        ExpectedOutcome::StateOrTitleChanged,
                        "Navigated forward",
                    ),
                    "minimize" | "maximize" | "restore" | "center" | "snap_left" | "snap_right" | "show_desktop" => (
                        TypedAction::WindowControl {
                            op: op.to_string(),
                        },
                        ExpectedOutcome::AnyObservedChange,
                        match op {
                            "minimize" => "Minimized active window",
                            "maximize" => "Maximized active window",
                            "restore" => "Restored active window",
                            "center" => "Centered active window",
                            "snap_left" => "Snapped active window left",
                            "snap_right" => "Snapped active window right",
                            _ => "Toggled desktop view",
                        },
                    ),
                    "volume_up" | "volume_down" | "volume_mute" | "media_play_pause" => (
                        TypedAction::PressShortcut {
                            keys: op.to_string(),
                        },
                        ExpectedOutcome::AnyObservedChange,
                        match op {
                            "volume_up" => "Increased volume",
                            "volume_down" => "Decreased volume",
                            "volume_mute" => "Toggled mute",
                            _ => "Toggled media playback",
                        },
                    ),
                    _ => return None,
                };

                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: active_run.run_id.clone(),
                    goal_revision: rev,
                    mode: goal_snap.effective_mode,
                    intent_class: goal_snap.intent_class,
                    constraints: goal_snap.exclusions,
                    target,
                    action: typed_action,
                    expected,
                    cancellation: active_run.run_cancel.clone(),
                    user_confirmed_token: None,
                };
                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let roots = approved_roots.to_vec();
                let deadline = Instant::now() + std::time::Duration::from_secs(2);
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_until(&env, &session, &store, &perms, &roots, Some(deadline))
                })
                .await
                .ok()?;

                match outcome {
                    DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok => {
                        Some(SimultaneousOutcome {
                            action_key: format!("control:{op}"),
                            summary: desc.to_string(),
                            standalone_complete: true,
                            opened_app: None,
                        })
                    }
                    DispatchOutcome::Rejected {
                        code: dispatcher::RejectionCode::PermissionDenied,
                        reason,
                    } => Some(SimultaneousOutcome {
                        action_key: "blocked:permission".to_string(),
                        summary: reason,
                        standalone_complete: true,
                        opened_app: None,
                    }),
                    _ => None,
                }
            }
            SimultaneousIntent::SetBrightness { keys, label } => {
                let target = self.dispatcher.actuator().current_target();
                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: active_run.run_id.clone(),
                    goal_revision: rev,
                    mode: goal_snap.effective_mode,
                    intent_class: goal_snap.intent_class,
                    constraints: goal_snap.exclusions,
                    target,
                    action: TypedAction::PressShortcut { keys: keys.clone() },
                    expected: ExpectedOutcome::AnyObservedChange,
                    cancellation: active_run.run_cancel.clone(),
                    user_confirmed_token: None,
                };
                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let roots = approved_roots.to_vec();
                let deadline = Instant::now() + std::time::Duration::from_secs(4);
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_until(&env, &session, &store, &perms, &roots, Some(deadline))
                })
                .await
                .ok()?;

                match outcome {
                    DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok => {
                        Some(SimultaneousOutcome {
                            action_key: format!("control:{keys}"),
                            summary: if receipt.detail.is_empty() { label } else { receipt.detail },
                            standalone_complete: true,
                            opened_app: None,
                        })
                    }
                    DispatchOutcome::Rejected {
                        code: dispatcher::RejectionCode::PermissionDenied,
                        reason,
                    } => Some(SimultaneousOutcome {
                        action_key: "blocked:permission".to_string(),
                        summary: reason,
                        standalone_complete: true,
                        opened_app: None,
                    }),
                    _ => None,
                }
            }
            SimultaneousIntent::OpenSystemSetting { setting } => {
                if !self.dispatcher.actuator().is_real_desktop() {
                    return None;
                }
                let target = self.dispatcher.actuator().current_target();
                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: active_run.run_id.clone(),
                    goal_revision: rev,
                    mode: goal_snap.effective_mode,
                    intent_class: goal_snap.intent_class,
                    constraints: goal_snap.exclusions,
                    target,
                    action: TypedAction::OpenSystemSetting {
                        setting: setting.to_string(),
                    },
                    expected: ExpectedOutcome::AnyObservedChange,
                    cancellation: active_run.run_cancel.clone(),
                    user_confirmed_token: None,
                };
                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let roots = approved_roots.to_vec();
                let deadline = Instant::now() + std::time::Duration::from_secs(4);
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_until(&env, &session, &store, &perms, &roots, Some(deadline))
                })
                .await
                .ok()?;
                match outcome {
                    DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok => {
                        Some(SimultaneousOutcome {
                            action_key: format!("setting:{setting}"),
                            summary: receipt.detail,
                            standalone_complete: true,
                            opened_app: None,
                        })
                    }
                    DispatchOutcome::Rejected {
                        code: dispatcher::RejectionCode::PermissionDenied,
                        reason,
                    } => Some(SimultaneousOutcome {
                        action_key: "blocked:permission".to_string(),
                        summary: reason,
                        standalone_complete: true,
                        opened_app: None,
                    }),
                    _ => None,
                }
            }
            SimultaneousIntent::SetSystemTheme { dark } => {
                if !self.dispatcher.actuator().is_real_desktop() {
                    return None;
                }
                let target = self.dispatcher.actuator().current_target();
                let env = ActionEnvelope {
                    operation_id: Uuid::new_v4().to_string(),
                    run_id: active_run.run_id.clone(),
                    goal_revision: rev,
                    mode: goal_snap.effective_mode,
                    intent_class: goal_snap.intent_class,
                    constraints: goal_snap.exclusions,
                    target,
                    action: TypedAction::SetSystemTheme { dark },
                    expected: ExpectedOutcome::NoMutation,
                    cancellation: active_run.run_cancel.clone(),
                    user_confirmed_token: None,
                };
                let dispatcher = self.dispatcher.clone();
                let session = self.session.clone();
                let store = self.store.clone();
                let perms = self.permissions.clone();
                let roots = approved_roots.to_vec();
                let deadline = Instant::now() + std::time::Duration::from_secs(3);
                let outcome = tokio::task::spawn_blocking(move || {
                    dispatcher.dispatch_until(&env, &session, &store, &perms, &roots, Some(deadline))
                })
                .await
                .ok()?;
                match outcome {
                    DispatchOutcome::Executed { receipt, .. } if receipt.os_dispatch_ok => {
                        Some(SimultaneousOutcome {
                            action_key: format!("theme:{}", if dark { "dark" } else { "light" }),
                            summary: receipt.detail,
                            standalone_complete: true,
                            opened_app: None,
                        })
                    }
                    DispatchOutcome::Rejected {
                        code: dispatcher::RejectionCode::PermissionDenied,
                        reason,
                    } => Some(SimultaneousOutcome {
                        action_key: "blocked:permission".to_string(),
                        summary: reason,
                        standalone_complete: true,
                        opened_app: None,
                    }),
                    _ => None,
                }
            }
            SimultaneousIntent::OpenApp {
                app_query,
                has_continuation,
            } => {
                // Only fast-path when `ComputerControl` is granted and `AppCatalog` has an EXACT
                // match (never guess ambiguous apps like "microsoft"!).
                if self
                    .permissions
                    .require(&self.store, Capability::ComputerControl)
                    .is_err()
                {
                    return None;
                }
                let apps::AppResolution::Exact(app) = self.apps.resolve_with_confidence(&app_query)
                else {
                    return None;
                };
                // Never launch a blank browser tab via Simultaneous Fast-Path when the instruction
                // has a continuation clause (e.g. "Open Microsoft Edge, go to https://...",
                // "Open Chrome and search Rust") — let Turn 1 call `open_url` directly in 1 step!
                let app_low = app.name.to_lowercase();
                let is_general_browser = app_low.contains("chrome")
                    || app_low.contains("edge")
                    || app_low.contains("brave")
                    || app_low.contains("firefox");
                if is_general_browser
                    && (has_continuation
                        || instruction.contains("http://")
                        || instruction.contains("https://"))
                {
                    return None;
                }
                // Only run real OS app launch fast-path on real desktop actuators (never in isolated
                // FakeDesktopActuator tests!).
                if !self.dispatcher.actuator().is_real_desktop() {
                    return None;
                }
                if let Ok((resolved_name, fg_title)) = self
                    .execute_launch_app_verified(&app.name, &active_run.run_cancel)
                    .await
                {
                    self.session.record_active_app(&resolved_name);
                    let standalone = !has_continuation
                        && desktop_agent::launch_app_fully_satisfies_goal(
                            instruction,
                            &resolved_name,
                        )
                        && !task_contract::requires_multi_step_continuity(
                            instruction,
                            Some(&resolved_name),
                        );
                    return Some(SimultaneousOutcome {
                        action_key: format!("app:{}", resolved_name.to_lowercase()),
                        summary: format!("Opened {resolved_name} ({fg_title})."),
                        standalone_complete: standalone,
                        opened_app: Some(resolved_name),
                    });
                }
                None
            }
        }
    }
}

/// Resolve a web service name or bare domain (`"youtube"`, `"gmail"`, `"github"`, `"youtube.com"`)
/// into `(canonical_site_key, display_name, https_origin_url)` for simultaneous mid-speech pre-opening
/// and single-step web navigation.
pub fn resolve_web_service_or_domain_origin(raw: &str) -> Option<(String, String, String)> {
    let clean = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | '"' | '\''))
        .trim();
    if clean.is_empty() {
        return None;
    }
    let low = clean.to_ascii_lowercase();
    let known: Option<(&str, &str, &str)> = match low.as_str() {
        "youtube" | "yt" => Some(("youtube", "YouTube", "https://www.youtube.com")),
        "gmail" | "google mail" => Some(("gmail", "Gmail", "https://mail.google.com")),
        "github" => Some(("github", "GitHub", "https://github.com")),
        "chatgpt" | "chat gpt" => Some(("chatgpt", "ChatGPT", "https://chatgpt.com")),
        "wikipedia" => Some(("wikipedia", "Wikipedia", "https://www.wikipedia.org")),
        "netflix" => Some(("netflix", "Netflix", "https://www.netflix.com")),
        "linkedin" => Some(("linkedin", "LinkedIn", "https://www.linkedin.com")),
        "reddit" => Some(("reddit", "Reddit", "https://www.reddit.com")),
        "amazon" => Some(("amazon", "Amazon", "https://www.amazon.com")),
        "google" => Some(("google", "Google", "https://www.google.com")),
        "x" | "twitter" => Some(("x", "X", "https://x.com")),
        "instagram" => Some(("instagram", "Instagram", "https://www.instagram.com")),
        "whatsapp web" => Some(("whatsapp", "WhatsApp Web", "https://web.whatsapp.com")),
        "spotify web" => Some(("spotify", "Spotify Web", "https://open.spotify.com")),
        _ => None,
    };
    if let Some((key, disp, url)) = known {
        return Some((key.to_string(), disp.to_string(), url.to_string()));
    }
    // Bare domain with valid TLD (e.g. "rust-lang.org", "docs.python.org", "youtube.com")
    if !low.contains(' ')
        && low.contains('.')
        && !low.starts_with('.')
        && !low.ends_with('.')
        && ![
            ".txt", ".md", ".pdf", ".doc", ".docx", ".xls", ".xlsx", ".csv", ".json", ".exe",
            ".msi", ".zip", ".png", ".jpg", ".jpeg", ".rs", ".py", ".ts", ".js",
        ]
        .iter()
        .any(|ext| low.ends_with(ext))
    {
        let candidate = format!("https://{clean}");
        if let Ok(validated) = apps::validate_web_url(&candidate) {
            if let Ok(parsed) = url::Url::parse(&validated) {
                if let Some(host) = parsed.host_str() {
                    let key = host
                        .rsplit('.')
                        .nth(1)
                        .unwrap_or(host)
                        .to_ascii_lowercase();
                    return Some((key, host.to_string(), validated));
                }
            }
        }
    }
    None
}

/// Build a direct encoded search-results URL for standard web destinations in `0 ms` (zero LLM round-trip).
pub fn resolve_direct_web_search_url(site: &str, query: &str) -> Option<String> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let encoded: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    match site.trim().to_ascii_lowercase().as_str() {
        "youtube" | "yt" => Some(format!(
            "https://www.youtube.com/results?search_query={encoded}"
        )),
        "google" => Some(format!("https://www.google.com/search?q={encoded}")),
        "bing" => Some(format!("https://www.bing.com/search?q={encoded}")),
        "duckduckgo" => Some(format!("https://duckduckgo.com/?q={encoded}")),
        "github" => Some(format!("https://github.com/search?q={encoded}")),
        "wikipedia" => Some(format!(
            "https://en.wikipedia.org/w/index.php?search={encoded}"
        )),
        "amazon" => Some(format!("https://www.amazon.com/s?k={encoded}")),
        "reddit" => Some(format!("https://www.reddit.com/search/?q={encoded}")),
        "stackoverflow" => Some(format!("https://stackoverflow.com/search?q={encoded}")),
        _ => None,
    }
}
