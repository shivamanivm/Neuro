//! Section 25 Unseen-Interface & Outcome-Verified General Computer-Use Regression Suite.
//!
//! Verifies general architectural fixes on PREVIOUSLY UNSEEN fixture applications, layouts,
//! controls, and phrasings (zero hardcoded app/website workflows!):
//! 1. Writing destination selection & control role compatibility (essay never enters unrelated
//!    messaging search field; destination clarification; mid-write focus drift halt).
//! 2. Original long-form content generation vs explicit repetition (rejects 2,000-line placeholder
//!    filler; generates substantive non-repetitive sections; reports honest partial vs completed).
//! 3. Strict media playback verification (changed title / paused track NEVER passes; requires
//!    Pause transport control, advancing timecode, or active ready browser media; blocks restricted).
//! 4. Messaging control compatibility & post-confirmation verification (blocks message body in
//!    contact search bar; distinguishes verified send vs dispatched-unverified; prevents double send).
//! 5. General early-stopping fixes, non-ASCII multilingual continuity, and cursor cancel sync.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use deskdive::neuronest::{
    apps::{AppCatalog, InstalledApp},
    browser_cdp::MediaPlaybackInfo,
    custom_cursor,
    desktop_agent::launch_app_fully_satisfies_goal,
    dispatcher::{
        ActionEnvelope, DesktopActuator, DispatchOutcome, ExpectedOutcome, RejectionCode,
        TargetIdentity, TypedAction,
    },
    security::Capability,
    session::{IntentClass, OperationMode},
    storage::LocalStore,
    task_contract::{self, MediaPlaybackVerdict, TaskContract},
    verification::VerificationStatus,
    writing::{
        self, ContentMode, ContentQualityVerdict, ControlSemanticKind, LengthUnit,
        WritingDestination,
    },
    NeuroNestEngine,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct UnseenDesktopActuator {
    state: Mutex<TargetIdentity>,
    actions: Mutex<Vec<TypedAction>>,
    /// Optional hook: mutate target state after Nth action (simulates focus drift, send clearing, or playback starting).
    on_action: Option<Box<dyn Fn(usize, &TypedAction, &mut TargetIdentity) + Send + Sync>>,
}

impl UnseenDesktopActuator {
    fn new(initial: TargetIdentity) -> Self {
        Self {
            state: Mutex::new(initial),
            actions: Mutex::new(Vec::new()),
            on_action: None,
        }
    }

    fn with_hook<F>(initial: TargetIdentity, hook: F) -> Self
    where
        F: Fn(usize, &TypedAction, &mut TargetIdentity) + Send + Sync + 'static,
    {
        Self {
            state: Mutex::new(initial),
            actions: Mutex::new(Vec::new()),
            on_action: Some(Box::new(hook)),
        }
    }

    fn recorded(&self) -> Vec<TypedAction> {
        self.actions.lock().unwrap().clone()
    }

    fn current_value(&self) -> Option<String> {
        self.state.lock().unwrap().current_value.clone()
    }
}

impl DesktopActuator for UnseenDesktopActuator {
    fn is_real_desktop(&self) -> bool {
        false
    }
    fn current_target(&self) -> TargetIdentity {
        self.state.lock().unwrap().clone()
    }
    fn release_held_modifiers(&self) {}
    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _bound: &TargetIdentity,
    ) -> Result<String, String> {
        let mut acts = self.actions.lock().unwrap();
        acts.push(action.clone());
        let n = acts.len();
        drop(acts);

        let mut st = self.state.lock().unwrap();
        match action {
            TypedAction::InsertAtCaret { text } => {
                let mut cur = st.current_value.clone().unwrap_or_default();
                cur.push_str(text);
                st.current_value = Some(cur);
            }
            TypedAction::ClearAndType { text } => {
                st.current_value = Some(text.clone());
            }
            _ => {}
        }
        if let Some(ref hook) = self.on_action {
            hook(n, action, &mut st);
        }
        Ok(format!("dispatched #{n}"))
    }
}

fn unseen_catalog() -> AppCatalog {
    AppCatalog::from_list(vec![
        InstalledApp {
            name: "QuillNotes".into(),
            app_id: "Unseen.QuillNotes!App".into(),
        },
        InstalledApp {
            name: "ChatterBox".into(),
            app_id: "Unseen.ChatterBox!App".into(),
        },
        InstalledApp {
            name: "TuneVault".into(),
            app_id: "Unseen.TuneVault!App".into(),
        },
        InstalledApp {
            name: "OrbitalStore".into(),
            app_id: "Unseen.OrbitalStore!App".into(),
        },
        InstalledApp {
            name: "RelayChat".into(),
            app_id: "Unseen.RelayChat!App".into(),
        },
        InstalledApp {
            name: "Settings".into(),
            app_id: "Windows.Settings!App".into(),
        },
    ])
}

fn build_isolated(
    actuator: Arc<UnseenDesktopActuator>,
) -> (NeuroNestEngine, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(LocalStore::open(&dir.path().join("gen_test.sqlite")).unwrap());
    let apps = Arc::new(unseen_catalog());
    let engine = NeuroNestEngine::init_isolated(store, apps, actuator).unwrap();
    engine
        .set_permission(Capability::ComputerControl.as_str(), true)
        .unwrap();
    engine
        .set_permission(Capability::ScreenCapture.as_str(), true)
        .unwrap();
    engine
        .set_permission(Capability::FileAccess.as_str(), true)
        .unwrap();
    (engine, dir)
}

async fn spawn_mock_ollama(replies: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let q_clone = queue.clone();
    let tags = serde_json::json!({
        "models": [{
            "name": "qwen2.5vl:7b",
            "size": 2_000_000_000u64,
            "details": { "family": "qwen2.5", "quantization_level": "Q4_K_M" }
        }]
    })
    .to_string();

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let q = q_clone.clone();
            let t = tags.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first = req.lines().next().unwrap_or("");
                let body = if first.starts_with("GET /api/tags") {
                    t
                } else if first.starts_with("POST /api/generate") {
                    r#"{"done":true}"#.to_string()
                } else if first.starts_with("POST /v1/chat/completions") {
                    let content = q
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or_else(|| r#"{"action":"done","summary":"done"}"#.to_string());
                    serde_json::json!({
                        "choices": [{ "message": { "role": "assistant", "content": content } }]
                    })
                    .to_string()
                } else {
                    r#"{"ok":true}"#.to_string()
                };
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(http.as_bytes()).await;
            });
        }
    });

    format!("http://{addr}")
}

// ============================================================================
// 1. TARGET SELECTION & WRITING (FAILURE CATEGORIES C & D)
// ============================================================================

#[tokio::test]
async fn essay_while_unrelated_chat_search_focused_writes_zero_chars_and_asks_destination() {
    // Unseen messaging app (`ChatterBox.exe`) has its Search box focused in the foreground!
    let chat_search_target = TargetIdentity {
        process_name: "ChatterBox.exe".into(),
        pid: 4100,
        hwnd: 9101,
        window_title: "ChatterBox".into(),
        control_role: Some("edit".into()),
        control_name: Some("Search or start new chat".into()),
        current_value: Some(String::new()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let act = Arc::new(UnseenDesktopActuator::new(chat_search_target));
    let (engine, _tmp) = build_isolated(act.clone());

    let rec = engine
        .execute_instruction("Write a 1,000-line essay on Karnataka.".into())
        .await
        .unwrap();

    // MUST fail closed and ask for destination — ZERO characters typed into ChatterBox search box!
    assert_eq!(rec.status, "waiting_answer");
    assert_eq!(rec.actions_count, 0);
    assert!(
        act.recorded().is_empty(),
        "ZERO OS actions may be dispatched into unrelated chat search field!"
    );
    assert_eq!(act.current_value().as_deref(), Some(""));
    assert!(rec.summary.to_lowercase().contains("karnataka"));
    assert!(rec.summary.to_lowercase().contains("neuro"));
}

#[tokio::test]
async fn long_form_pipeline_rejects_2000_line_placeholder_filler_and_never_claims_completed() {
    let filler_block: String = (1..=120)
        .map(|i| format!("Line {i}: Karnataka is a state in India with culture."))
        .collect::<Vec<_>>()
        .join("\n");

    let base = spawn_mock_ollama(vec![
        r#"{"sections":["Geography of Karnataka","History of Karnataka","Culture of Karnataka","Economy of Karnataka"]}"#.into(),
        // Every section attempt returns repetitive placeholder filler -> validator MUST reject ALL of them!
        filler_block.clone(),
        filler_block.clone(),
        filler_block.clone(),
        filler_block.clone(),
        filler_block.clone(),
        filler_block.clone(),
        filler_block.clone(),
        filler_block.clone(),
    ])
    .await;

    let quill_target = TargetIdentity {
        process_name: "QuillNotes.exe".into(),
        pid: 5200,
        hwnd: 9202,
        window_title: "Untitled - QuillNotes".into(),
        control_role: Some("document".into()),
        control_name: Some("Document editor".into()),
        current_value: Some(String::new()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let act = Arc::new(UnseenDesktopActuator::new(quill_target));
    let (engine, _tmp) = build_isolated(act.clone());
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    let rec = engine
        .execute_instruction("Write a 2,000-line essay on Karnataka in QuillNotes.".into())
        .await
        .unwrap();

    // MUST NEVER report completed/verified and MUST write ZERO filler lines!
    assert_ne!(rec.status, "completed");
    assert_ne!(rec.verification_status, VerificationStatus::Verified.as_str());
    assert!(
        act.recorded().is_empty(),
        "Rejected filler MUST NOT be written into QuillNotes!"
    );
    assert_eq!(act.current_value().as_deref(), Some(""));
    assert!(rec.summary.to_lowercase().contains("rejected"));
}

#[tokio::test]
async fn long_form_pipeline_writes_substantive_sections_reports_honest_partial_and_stops_on_focus_drift() {
    let sec1 = "\
Karnataka lies in southwestern India between the Arabian Sea and the Deccan Plateau.\n\
The Western Ghats cross the state and create dense evergreen forests and high waterfalls.\n\
Rivers including the Kaveri, Krishna, Tungabhadra, and Sharavathi nourish its agricultural valleys.\n\
Coastal Karavali, misty Malenadu, and dry Bayaluseeme form three distinct geographic belts.";
    let sec2 = "\
Ancient dynasties such as the Kadambas, Badami Chalukyas, Rashtrakutas, and Hoysalas shaped Karnataka.\n\
Rock-cut caves at Badami and sculpted star-plan shrines at Belur and Halebidu reflect enduring craftsmanship.\n\
The Vijayanagara Empire centered at Hampi fostered global trade, irrigation canals, and classical literature.\n\
Later Mysuru rulers modernized public education, hydroelectric power, and civic urban planning.";
    let sec3 = "\
Kannada literature spans more than a millennium from Kavirajamarga to modern Jnanpith laureates.\n\
Yakshagana theatre, Carnatic and Hindustani music traditions, and Mysuru Dasara anchor cultural life.\n\
Regional cuisines range from coastal seafood and Mangaluru buns to Bisi Bele Bath and Jolada Rotti.\n\
Traditional silk weaving in Mysuru and Ilkal sustains generations of skilled artisans.";
    let sec4 = "\
Bengaluru anchors India's aerospace, biotechnology, research institutions, and software engineering sectors.\n\
Coffee plantations in Kodagu and Chikkamagaluru produce a majority of the nation's specialty beans.\n\
Industrial corridors across Hubballi-Dharwad, Mangaluru, and Belagavi diversify manufacturing and logistics.\n\
Balancing rapid urbanization with water conservation and forest protection remains a central priority.";

    // Part A: Substantive writing into unseen `QuillNotes` requesting 1,000 lines -> writes all 4
    // substantive sections cleanly (0 duplicates, 0 filler) and reports HONEST `partial` because
    // 16 substantive lines < 1,000 requested lines!
    let base = spawn_mock_ollama(vec![
        r#"{"sections":["Geography","History","Culture","Economy"]}"#.into(),
        sec1.into(),
        sec2.into(),
        sec3.into(),
        sec4.into(),
    ])
    .await;

    let quill_target = TargetIdentity {
        process_name: "QuillNotes.exe".into(),
        pid: 6100,
        hwnd: 9301,
        window_title: "Untitled - QuillNotes".into(),
        control_role: Some("document".into()),
        control_name: Some("Document editor".into()),
        current_value: Some(String::new()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let act = Arc::new(UnseenDesktopActuator::new(quill_target.clone()));
    let (engine, _tmp) = build_isolated(act.clone());
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    let rec = engine
        .execute_instruction("Write a 1,000-line essay on Karnataka in QuillNotes.".into())
        .await
        .unwrap();

    assert_eq!(rec.status, "partial", "16 substantive lines vs 1,000 requested MUST report partial, got: {} ({})", rec.status, rec.summary);
    assert_eq!(rec.verification_status, VerificationStatus::Partial.as_str());
    let written = act.current_value().unwrap_or_default();
    assert!(written.contains("Arabian Sea"));
    assert!(written.contains("Vijayanagara Empire"));
    assert!(written.contains("Yakshagana"));
    assert!(written.contains("Bengaluru"));
    assert!(matches!(
        writing::validate_generated_content(&written, "Karnataka", false),
        ContentQualityVerdict::Valid(_)
    ));

    // Part B: Mid-write focus drift! After Section 1 is written into `QuillNotes`, simulate user/OS
    // switching foreground to `ChatterBox` Search bar -> Section 2 MUST NOT be written into `ChatterBox`!
    let base2 = spawn_mock_ollama(vec![
        r#"{"sections":["Geography","History"]}"#.into(),
        sec1.into(),
        sec2.into(),
    ])
    .await;
    let drift_act = Arc::new(UnseenDesktopActuator::with_hook(
        quill_target,
        |n, _act, st| {
            if n == 1 {
                st.process_name = "ChatterBox.exe".into();
                st.hwnd = 9999;
                st.window_title = "ChatterBox".into();
                st.control_role = Some("edit".into());
                st.control_name = Some("Search contacts".into());
                st.current_value = Some(String::new());
            }
        },
    ));
    let (engine2, _tmp2) = build_isolated(drift_act.clone());
    engine2.models.set_ollama_base_url(&base2).unwrap();
    engine2.models.detect_ollama_models().await;
    engine2
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    let rec2 = engine2
        .execute_instruction("Write an essay on Karnataka in QuillNotes.".into())
        .await
        .unwrap();

    assert_eq!(rec2.status, "partial");
    assert_eq!(
        drift_act.recorded().len(),
        1,
        "Writing MUST stop immediately after focus drifted to ChatterBox Search!"
    );
    assert_eq!(
        drift_act.current_value().as_deref(),
        Some(""),
        "ZERO text may enter ChatterBox search field after focus drift!"
    );
}

#[test]
fn explicit_repetition_vs_original_essay_and_dispatcher_control_compatibility() {
    let cat = unseen_catalog();

    // Explicit repetition request -> ExplicitRepetition
    let rep = writing::analyze_writing_request(
        "Open QuillNotes and write 50 numbered lines with text 'Row {n}: synthetic fixture entry'",
        &cat,
        Some("QuillNotes"),
    )
    .unwrap();
    assert_eq!(
        rep.destination,
        WritingDestination::NamedApp {
            app_name: "QuillNotes".into()
        }
    );
    assert!(matches!(
        rep.content_mode,
        ContentMode::ExplicitRepetition { count: 50, .. }
    ));

    // Original essay with line count -> OriginalLongForm (NEVER ExplicitRepetition!)
    let essay = writing::analyze_writing_request(
        "Write a 50-line essay on renewable energy in QuillNotes",
        &cat,
        Some("QuillNotes"),
    )
    .unwrap();
    assert!(matches!(
        essay.content_mode,
        ContentMode::OriginalLongForm {
            requested_count: Some(50),
            unit: LengthUnit::NewlineLines,
            ..
        }
    ));

    // ActionDispatcher policy boundary directly blocks substantial write into SearchOrFilter & AddressBar!
    let search_target = TargetIdentity {
        process_name: "ChatterBox.exe".into(),
        pid: 123,
        hwnd: 456,
        window_title: "ChatterBox".into(),
        control_role: Some("searchbox".into()),
        control_name: Some("Search messages".into()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let act = Arc::new(UnseenDesktopActuator::new(search_target.clone()));
    let (engine, _tmp) = build_isolated(act.clone());
    let run = engine.session.start_run("w_block".into(), "write essay", OperationMode::Execute);
    let env = ActionEnvelope {
        operation_id: "op_bad_write".into(),
        run_id: run.run_id.clone(),
        goal_revision: 1,
        mode: OperationMode::Execute,
        intent_class: IntentClass::DesktopEdit,
        constraints: vec![],
        target: search_target,
        action: TypedAction::InsertAtCaret {
            text: "Line one of a multi-line essay.\nLine two of the essay.\nLine three of the essay.\nLine four of the essay.".into(),
        },
        expected: ExpectedOutcome::FieldChanged,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let out = engine.dispatcher.dispatch(&env, &engine.session, &engine.store, &engine.permissions, &[]);
    assert!(matches!(
        out,
        DispatchOutcome::Rejected {
            code: RejectionCode::TargetMismatchOrModal,
            ..
        }
    ));
    assert!(act.recorded().is_empty());
}

// ============================================================================
// 2. STRICT MEDIA PLAYBACK VERIFICATION (FAILURE CATEGORY B)
// ============================================================================

#[test]
fn strict_media_playback_rejects_paused_title_only_and_verifies_real_playback() {
    // Unseen player `TuneVault` opened a track and changed title, but Play button is still active (PAUSED!)
    let paused = task_contract::evaluate_media_playback_evidence(
        "River Ballad - Aria Trio",
        &["Search".into(), "Play".into(), "0:00 / 3:45".into()],
        Some(0),
        None,
        None,
    );
    assert!(matches!(paused, MediaPlaybackVerdict::PausedOrStopped { .. }));

    // Title-only change with zero transport controls -> Indeterminate (NEVER Active!)
    let title_only = task_contract::evaluate_media_playback_evidence(
        "River Ballad - Aria Trio",
        &["Library".into(), "Queue".into()],
        None,
        None,
        None,
    );
    assert!(matches!(title_only, MediaPlaybackVerdict::Indeterminate { .. }));

    // Active Pause transport button -> Active!
    let playing_pause_btn = task_contract::evaluate_media_playback_evidence(
        "River Ballad - Aria Trio",
        &["Previous".into(), "Pause".into(), "Next".into()],
        None,
        None,
        None,
    );
    assert!(matches!(
        playing_pause_btn,
        MediaPlaybackVerdict::Active { muted: false, .. }
    ));

    // Advancing UIA timecode (`0:02` -> `0:06`) -> Active!
    let advancing_tc = task_contract::evaluate_media_playback_evidence(
        "River Ballad - Aria Trio",
        &["0:06 / 3:45".into()],
        Some(2),
        None,
        None,
    );
    assert!(matches!(advancing_tc, MediaPlaybackVerdict::Active { .. }));

    // Unavailable / restricted content -> BlockedOrRestricted!
    let restricted = task_contract::evaluate_media_playback_evidence(
        "TuneVault",
        &["Content unavailable in your region".into()],
        None,
        None,
        None,
    );
    assert!(matches!(
        restricted,
        MediaPlaybackVerdict::BlockedOrRestricted { .. }
    ));

    // Browser HTML5 media: paused, buffering, ended, ad, muted-playing, advancing
    let m_paused = MediaPlaybackInfo {
        present: true,
        paused: true,
        ended: false,
        ready_state: 4,
        muted: false,
        volume: 1.0,
        current_time_sec: 12.0,
        duration_sec: 180.0,
        ad_showing: false,
        title_hint: "Sample Track".into(),
        channel_hint: String::new(),
    };
    assert!(matches!(
        task_contract::evaluate_media_playback_evidence("Web", &[], None, Some(&m_paused), Some(12.0)),
        MediaPlaybackVerdict::PausedOrStopped { .. }
    ));

    let mut m_buf = m_paused.clone();
    m_buf.paused = false;
    m_buf.ready_state = 1;
    assert!(matches!(
        task_contract::evaluate_media_playback_evidence("Web", &[], None, Some(&m_buf), Some(0.0)),
        MediaPlaybackVerdict::Indeterminate { .. }
    ));

    let mut m_live = m_paused.clone();
    m_live.paused = false;
    m_live.muted = true;
    m_live.current_time_sec = 1.4;
    assert!(matches!(
        task_contract::evaluate_media_playback_evidence("Web", &[], None, Some(&m_live), Some(0.5)),
        MediaPlaybackVerdict::Active { muted: true, .. }
    ));
}

// ============================================================================
// 3. MESSAGING CONTROL COMPATIBILITY & POST-CONFIRMATION HONESTY (FAILURE A)
// ============================================================================

#[tokio::test]
async fn messaging_distinguishes_verified_send_vs_dispatched_unverified_and_prevents_double_send() {
    // 1. Verified send: after Enter, compose field clears ("hi" -> "")
    let target_ok = TargetIdentity {
        process_name: "RelayChat.exe".into(),
        pid: 7001,
        hwnd: 8101,
        window_title: "RelayChat - Ganesh".into(),
        control_role: Some("edit".into()),
        control_name: Some("Message input".into()),
        current_value: Some("hi".into()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let act_ok = Arc::new(UnseenDesktopActuator::with_hook(
        target_ok.clone(),
        |_n, act, st| {
            if matches!(act, TypedAction::CommitSubmit { .. }) {
                st.current_value = Some(String::new());
            }
        },
    ));
    let (engine_ok, _t1) = build_isolated(act_ok.clone());
    let pending = engine_ok.register_held_commit_confirmation(
        "task_msg_ok",
        1,
        "Open RelayChat and send hi to Ganesh",
        deskdive::neuronest::InteractionMode::Execute,
        target_ok.hwnd,
        &target_ok.window_title,
        TypedAction::CommitSubmit { via: "enter".into() },
        "Send \"hi\" in RelayChat - Ganesh",
    );
    let res = engine_ok.respond_confirmation(&pending.token, true).await.unwrap();
    assert!(res.to_lowercase().contains("verified"), "Expected verified send, got: {res}");
    assert_eq!(act_ok.recorded().len(), 1);
    // Re-approving the SAME token MUST fail -> zero duplicate send!
    assert!(engine_ok.respond_confirmation(&pending.token, true).await.is_err());
    assert_eq!(act_ok.recorded().len(), 1);

    // 2. Unverified send: SendInput succeeds, but compose field DOES NOT clear ("hi" -> "hi")
    let act_stuck = Arc::new(UnseenDesktopActuator::new(target_ok.clone()));
    let (engine_stuck, _t2) = build_isolated(act_stuck.clone());
    let pending2 = engine_stuck.register_held_commit_confirmation(
        "task_msg_stuck",
        1,
        "Open RelayChat and send hi to Ganesh",
        deskdive::neuronest::InteractionMode::Execute,
        target_ok.hwnd,
        &target_ok.window_title,
        TypedAction::CommitSubmit { via: "enter".into() },
        "Send \"hi\" in RelayChat - Ganesh",
    );
    let res2 = engine_stuck.respond_confirmation(&pending2.token, true).await.unwrap();
    assert!(
        res2.to_lowercase().contains("did not retry")
            || res2.to_lowercase().contains("no post-commit"),
        "Unchanged compose field must report dispatched/unverified without retrying, got: {res2}"
    );
    assert_eq!(engine_stuck.get_status().state, deskdive::neuronest::AssistantState::Unverified);
    assert_eq!(act_stuck.recorded().len(), 1, "Must NEVER double-send!");
}

// ============================================================================
// 4. GENERAL EARLY-STOPPING, MULTILINGUAL CONTINUITY & CURSOR SYNC (FAILURE E)
// ============================================================================

#[tokio::test]
async fn non_ascii_multistep_launch_and_answer_guard_prevent_early_stopping() {
    // Simple non-ASCII launch -> satisfied by launch alone
    assert!(launch_app_fully_satisfies_goal("settings తెరువు", "Settings"));
    // Multi-step non-ASCII request -> MUST NOT stop after opening Settings!
    assert!(!launch_app_fully_satisfies_goal(
        "సెట్టింగ్స్ తెరిచి డార్క్ మోడ్ ఆన్ చేయి",
        "Settings"
    ));

    // Leading app name without preposition works on unseen apps!
    let cat = unseen_catalog();
    let c = TaskContract::compile(
        "lead_app",
        "TuneVault play acoustic melody",
        "TuneVault play acoustic melody",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(c.explicit_app.as_deref(), Some("TuneVault"));
    assert!(c.explicit_app_locked);
    assert!(c.requires_multi_step);

    // Non-read-only action task MUST refuse premature `answer` when outcomes remain unmet!
    let base = spawn_mock_ollama(vec![
        r#"{"action":"answer","text":"I think it is installed.","evidence":"guess"}"#.into(),
        r#"{"action":"answer","text":"Done.","evidence":"guess"}"#.into(),
        r#"{"action":"done","summary":"finished"}"#.into(),
        r#"{"action":"done","summary":"finished"}"#.into(),
    ])
    .await;
    let store_target = TargetIdentity {
        process_name: "OrbitalStore.exe".into(),
        pid: 888,
        hwnd: 999,
        window_title: "OrbitalStore".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let act = Arc::new(UnseenDesktopActuator::new(store_target));
    let (engine, _tmp) = build_isolated(act);
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    // Confirm upfront install gate first if triggered, or execute direct unseen app operation
    let rec = engine
        .execute_instruction("Open TuneVault and play an acoustic song".into())
        .await
        .unwrap();
    assert_ne!(
        rec.status, "completed",
        "Premature Answer/Done without verified playback MUST NOT mark Completed!"
    );

    // Cursor cancel/hide clears pending control targets immediately
    custom_cursor::set_next_control_target(300, 400, Some("stale".into()));
    custom_cursor::hide_cursor();
    assert!(custom_cursor::take_control_target().is_none());
    assert_eq!(
        writing::classify_control_semantics(Some("searchbox"), Some("Search"), "AnyApp", "AnyApp.exe"),
        ControlSemanticKind::SearchOrFilter
    );
}
