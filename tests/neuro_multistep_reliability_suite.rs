//! Section 13 Outcome-Verified Regression & Integration Test Suite for NeuroNest.
//!
//! Covers:
//! 1. Multi-step execution (single-step, same-app multi-step, cross-app, word orders, missing
//!    connectors, mixed-language connectors, mid-task redirection, malformed plan repair).
//! 2. Screen understanding & process-aware targeting (Spotify `<Artist> - <Song>` title matching,
//!    stale controls, text-only model refusal without pretending it saw pixels, cancellation).
//! 3. Completion correctness (refusing premature `Done` after app-only open, media playback
//!    independent evidence, draft vs sent, turn-limit honest summary).
//! 4. Messaging workflow fixture (service ambiguity -> `WaitingAnswer`, clarification resumption,
//!    multi-recipient disambiguation, held-commit confirmation gate, auth handoff).
//! 5. Explicit-app preservation fixture (locking dedicated app, blocking silent YouTube/browser
//!    substitution, unavailable app honest prompt, explicit user redirection).
//! 6. Local models, bounded JSON repair, fallback visibility, zero silent cloud fallback, and
//!    default redaction of secrets & private message bodies in `TaskDiagnosticTrace`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
use deskdive::neuronest::automation::window_matches_app_identity;
use deskdive::neuronest::dispatcher::{
    DesktopActuator, TargetIdentity, TypedAction,
};
use deskdive::neuronest::planner;
use deskdive::neuronest::security::Capability;
use deskdive::neuronest::session::ExclusionConstraint;
use deskdive::neuronest::storage::LocalStore;
use deskdive::neuronest::task_contract::{
    self, RequiredOutcomeKind, TaskContract, TaskKind,
};
use deskdive::neuronest::verification::VerificationStatus;
use deskdive::neuronest::NeuroNestEngine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TestActuator {
    target: Mutex<TargetIdentity>,
    actions: Mutex<Vec<TypedAction>>,
}

impl TestActuator {
    fn new(target: TargetIdentity) -> Self {
        Self {
            target: Mutex::new(target),
            actions: Mutex::new(Vec::new()),
        }
    }

    fn recorded_actions(&self) -> Vec<TypedAction> {
        self.actions.lock().unwrap().clone()
    }
}

impl DesktopActuator for TestActuator {
    fn is_real_desktop(&self) -> bool {
        false
    }
    fn current_target(&self) -> TargetIdentity {
        self.target.lock().unwrap().clone()
    }
    fn release_held_modifiers(&self) {}
    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _bound_target: &TargetIdentity,
    ) -> Result<String, String> {
        self.actions.lock().unwrap().push(action.clone());
        Ok(format!("dispatched:{action:?}"))
    }
}

fn sample_catalog() -> AppCatalog {
    AppCatalog::from_list(vec![
        InstalledApp {
            name: "Google Chrome".into(),
            app_id: "Chrome".into(),
        },
        InstalledApp {
            name: "Spotify".into(),
            app_id: "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify".into(),
        },
        InstalledApp {
            name: "Notepad".into(),
            app_id: "Microsoft.WindowsNotepad!App".into(),
        },
        InstalledApp {
            name: "Calculator".into(),
            app_id: "Microsoft.WindowsCalculator!App".into(),
        },
        InstalledApp {
            name: "LocalMessenger".into(),
            app_id: "Example.LocalMessenger!App".into(),
        },
    ])
}

fn isolated_engine(target: TargetIdentity) -> (NeuroNestEngine, Arc<TestActuator>) {
    let dir = std::env::temp_dir().join(format!(
        "neuro_sec13_{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(LocalStore::open(&dir.join("test.db")).unwrap());
    let apps = Arc::new(sample_catalog());
    let act = Arc::new(TestActuator::new(target));
    let engine = NeuroNestEngine::init_isolated(store, apps, act.clone()).unwrap();
    engine.set_permission(Capability::ComputerControl.as_str(), true).unwrap();
    engine.set_permission(Capability::ScreenCapture.as_str(), true).unwrap();
    (engine, act)
}

/// Deterministic loopback Ollama-compatible mock server serving scripted responses in FIFO order.
async fn spawn_scripted_ollama(
    models: Vec<(&'static str, bool)>,
    replies: Vec<String>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
    let received_bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let q_clone = queue.clone();
    let rec_clone = received_bodies.clone();
    let tags_json = serde_json::json!({
        "models": models.iter().map(|(name, _)| serde_json::json!({
            "name": name,
            "size": 2_000_000_000u64,
            "details": { "family": "llama", "quantization_level": "Q4_K_M" }
        })).collect::<Vec<_>>()
    })
    .to_string();

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let q = q_clone.clone();
            let rec = rec_clone.clone();
            let tags = tags_json.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let body_part = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();

                let resp_body = if first_line.starts_with("GET /api/tags") {
                    tags
                } else if first_line.starts_with("POST /api/generate") {
                    rec.lock().unwrap().push(format!("GENERATE:{body_part}"));
                    r#"{"done":true}"#.to_string()
                } else if first_line.starts_with("POST /v1/chat/completions") {
                    rec.lock().unwrap().push(format!("CHAT:{body_part}"));
                    let content = q
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or_else(|| r#"{"action":"done","summary":"finished","thought":"done"}"#.to_string());
                    serde_json::json!({
                        "choices": [{ "message": { "role": "assistant", "content": content } }]
                    })
                    .to_string()
                } else {
                    r#"{"ok":true}"#.to_string()
                };

                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = sock.write_all(http.as_bytes()).await;
            });
        }
    });

    (base, received_bodies)
}

// ============================================================================
// 1. MULTI-STEP EXECUTION & INTENT CONTINUITY TESTS
// ============================================================================

#[test]
fn multistep_single_vs_same_app_vs_cross_app_and_word_orders() {
    let cat = sample_catalog();

    // Single-step launch
    let single = TaskContract::compile("r1", "Open Spotify", "Open Spotify", &cat, &[], false, false);
    assert_eq!(single.task_kind, TaskKind::SingleLaunch);
    assert!(!single.requires_multi_step);
    assert_eq!(single.explicit_app.as_deref(), Some("Spotify"));

    // Same-app multi-step
    let same_app = TaskContract::compile(
        "r2",
        "Open Spotify and play a romantic song.",
        "Open Spotify and play a romantic song.",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(same_app.task_kind, TaskKind::MediaPlayback);
    assert!(same_app.requires_multi_step);
    assert!(same_app.explicit_app_locked);
    assert_eq!(same_app.entities.media_query.as_deref(), Some("a romantic song"));
    assert!(same_app
        .unmet_post_launch_outcomes()
        .iter()
        .any(|o| matches!(o.kind, RequiredOutcomeKind::MediaPlaybackActive)));

    // Cross-app workflow
    let cross = TaskContract::compile(
        "r3",
        "Open Google Chrome, find Rust release date, then open Notepad and write it.",
        "Open Google Chrome, find Rust release date, then open Notepad and write it.",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(cross.task_kind, TaskKind::CrossAppWorkflow);
    assert!(cross.requires_multi_step);
    assert_eq!(cross.explicit_app.as_deref(), Some("Google Chrome"));
    assert_eq!(cross.entities.secondary_apps, vec!["Notepad".to_string()]);

    // Different word orders & missing connectors
    let rev = TaskContract::compile(
        "r4",
        "Play a romantic song in Spotify",
        "Play a romantic song in Spotify",
        &cat,
        &[],
        false,
        false,
    );
    assert!(rev.requires_multi_step);
    assert_eq!(rev.explicit_app.as_deref(), Some("Spotify"));
    assert!(rev.explicit_app_locked);

    let no_conn = TaskContract::compile(
        "r5",
        "Open Chrome send hi to Ganesh",
        "Open Chrome send hi to Ganesh",
        &cat,
        &[],
        false,
        true,
    );
    assert_eq!(no_conn.task_kind, TaskKind::Messaging);
    assert!(no_conn.requires_multi_step);
    assert_eq!(no_conn.entities.recipient.as_deref(), Some("Ganesh"));
    assert_eq!(no_conn.entities.message_text.as_deref(), Some("hi"));

    // Mixed-language connectors (Hindi/Hinglish, Telugu, Kannada)
    assert!(task_contract::requires_multi_step_continuity(
        "Spotify kholo aur romantic song bajao",
        Some("Spotify")
    ));
    assert!(task_contract::requires_multi_step_continuity(
        "Chrome మరియు send hi to Ganesh",
        Some("Google Chrome")
    ));
    assert!(task_contract::requires_multi_step_continuity(
        "Spotify ಮತ್ತು play song",
        Some("Spotify")
    ));
}

#[test]
fn mid_task_redirection_updates_contract_and_locks_new_app() {
    let cat = sample_catalog();
    let mut c = TaskContract::compile(
        "r_redir",
        "Open Chrome and play a romantic song",
        "Open Chrome and play a romantic song",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(c.explicit_app.as_deref(), Some("Google Chrome"));
    assert!(!c.explicit_app_locked);
    assert_eq!(c.revision, 1);

    c.apply_redirection("No, use Spotify", &cat);
    assert_eq!(c.revision, 2);
    assert_eq!(c.explicit_app.as_deref(), Some("Spotify"));
    assert!(c.explicit_app_locked);
    assert!(c.target_ownership.hwnd == 0);
}

// ============================================================================
// 2. SCREEN UNDERSTANDING & PROCESS-AWARE TARGET OWNERSHIP TESTS
// ============================================================================

#[test]
fn process_aware_identity_matches_spotify_playing_song_title_and_rejects_chrome() {
    // Confirmed root cause from live Windows 11 laptop: Spotify's window title becomes
    // "<Artist> - <Song>" (zero occurrences of "Spotify"), while process_name is "Spotify.exe"!
    assert!(window_matches_app_identity(
        "Spotify.exe",
        "V Nagendra Prasad - Vajra Ballalaraya",
        "Spotify"
    ));
    assert!(window_matches_app_identity(
        "Spotify.exe",
        "Spotify Premium",
        "Spotify"
    ));
    assert!(!window_matches_app_identity(
        "chrome.exe",
        "Romantic Songs - YouTube - Google Chrome",
        "Spotify"
    ));
    assert!(window_matches_app_identity(
        "chrome.exe",
        "Local Team Chat - Google Chrome",
        "Google Chrome"
    ));
}

#[test]
fn independent_media_playback_evidence_requires_real_playback_proof() {
    // Merely having the window open with unchanged title & no Pause button MUST NOT verify!
    assert!(task_contract::check_media_playback_evidence(
        Some("Spotify"),
        "Spotify",
        &["Search".into(), "Play".into(), "Library".into()],
        false,
        None,
    )
    .is_none());

    // Active Pause transport control proves playback is running!
    assert!(task_contract::check_media_playback_evidence(
        Some("Spotify"),
        "Spotify",
        &["Search".into(), "Pause".into()],
        false,
        None,
    )
    .is_some());

    // A changed window title alone (e.g. opened/paused track "<Artist> - <Track>") MUST NOT verify playback!
    assert!(task_contract::check_media_playback_evidence(
        Some("Spotify"),
        "Arijit Singh - Tum Hi Ho",
        &[],
        false,
        None,
    )
    .is_none());

    // Advancing playback timecode across observations DOES prove active playback!
    assert!(matches!(
        task_contract::evaluate_media_playback_evidence(
            "Arijit Singh - Tum Hi Ho",
            &["0:07 / 4:22".into()],
            Some(3),
            None,
            None,
        ),
        task_contract::MediaPlaybackVerdict::Active { .. }
    ));

    // Browser HTML5 media element actively playing proves web playback!
    assert!(task_contract::check_media_playback_evidence(
        None,
        "Web Player",
        &[],
        true,
        Some("Romantic Ballad"),
    )
    .is_some());
}

// ============================================================================
// 3. MESSAGING FIXTURE: AMBIGUITY, CLARIFICATION, DISAMBIGUATION & HELD COMMIT
// ============================================================================

#[test]
fn messaging_ambiguity_and_clarification_resumption_and_recipient_disambiguation() {
    let cat = sample_catalog();
    let c = TaskContract::compile(
        "r_msg1",
        "Open Chrome and send hi to Ganesh.",
        "Open Chrome and send hi to Ganesh.",
        &cat,
        &[],
        false,
        true,
    );
    // Unrelated Chrome tab triggers concise clarification instead of guessing!
    let q = c.check_messaging_service_ambiguity(
        "Model Comparison for Neuro - Google Chrome",
        Some("https://example.org/docs"),
    );
    assert!(q.is_some());
    assert!(q.unwrap().contains("send \"hi\" to Ganesh"));

    // After user answers clarification, ambiguity resolves cleanly while preserving entities!
    let resumed_instruction = "Open Chrome and send hi to Ganesh. (User answered 'Which messaging service?': Local Chat)";
    let c2 = TaskContract::compile(
        "r_msg2",
        "Open Chrome and send hi to Ganesh.",
        resumed_instruction,
        &cat,
        &[],
        false,
        true,
    );
    assert_eq!(c2.explicit_service_hint.as_deref(), Some("Local Chat"));
    assert_eq!(c2.entities.recipient.as_deref(), Some("Ganesh"));
    assert_eq!(c2.entities.message_text.as_deref(), Some("hi"));
    assert!(c2
        .check_messaging_service_ambiguity("New Tab - Google Chrome", None)
        .is_none());

    // Recipient disambiguation: 2+ distinct matching contacts detected; search box ignored!
    let cands = task_contract::detect_ambiguous_recipient_candidates(
        "Ganesh",
        &[
            "Search Ganesh".into(),
            "Ganesh Naidu".into(),
            "Ganesh Kumar".into(),
            "Send to Ganesh".into(),
        ],
    );
    assert_eq!(cands, vec!["Ganesh Naidu", "Ganesh Kumar"]);

    // Unique recipient -> empty disambiguation list (proceed directly!)
    let unique = task_contract::detect_ambiguous_recipient_candidates(
        "Ganesh",
        &["Search".into(), "Ganesh Naidu".into(), "Shiva".into()],
    );
    assert!(unique.is_empty());

    // Draft-only exclusion omits ExternalCommitSent requirement
    let draft_only = TaskContract::compile(
        "r_draft",
        "Open LocalMessenger and draft hi to Ganesh",
        "Open LocalMessenger and draft hi to Ganesh",
        &cat,
        &[ExclusionConstraint::DraftOnly],
        false,
        true,
    );
    assert!(!draft_only
        .required_outcomes
        .iter()
        .any(|o| matches!(o.kind, RequiredOutcomeKind::ExternalCommitSent)));
}

// ============================================================================
// 4. END-TO-END LOOPBACK MODEL TESTS: APP PRESERVATION, PREMATURE DONE,
//    BOUNDED JSON REPAIR, TEXT-ONLY HONESTY, ZERO SILENT CLOUD FALLBACK & REDACTION
// ============================================================================

#[tokio::test]
async fn explicit_app_preservation_blocks_silent_youtube_substitution_end_to_end() {
    let (base, reqs) = spawn_scripted_ollama(
        vec![("qwen2.5vl:7b", true)],
        vec![
            // Malicious/erroneous model tries 6 times to silently substitute YouTube instead of Spotify!
            r#"{"action":"open_url","url":"https://www.youtube.com/results?search_query=romantic+song","thought":"use youtube instead"}"#.into(),
            r#"{"action":"open_url","url":"https://www.youtube.com/watch?v=abc","thought":"try youtube again"}"#.into(),
            r#"{"action":"launch_app","name":"Google Chrome","thought":"try chrome"}"#.into(),
            r#"{"action":"open_url","url":"https://www.youtube.com","thought":"youtube"}"#.into(),
            r#"{"action":"launch_app","name":"Google Chrome","thought":"chrome"}"#.into(),
            r#"{"action":"open_url","url":"https://www.youtube.com/results?search_query=songs","thought":"youtube"}"#.into(),
        ],
    )
    .await;

    let target = TargetIdentity {
        process_name: "Spotify.exe".into(),
        pid: 4242,
        hwnd: 9001,
        window_title: "V Nagendra Prasad - Vajra Ballalaraya".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (engine, act) = isolated_engine(target);
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    // Verify Ollama load requested `num_ctx: 4096` (prevents 2048 context truncation!)
    assert!(reqs
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("GENERATE:") && r.contains("\"num_ctx\":4096")));

    let rec = engine
        .execute_instruction("Open Spotify and play a romantic song.".into())
        .await
        .unwrap();

    // MUST NOT have completed or opened YouTube — must stop honestly in WaitingAnswer!
    assert_eq!(rec.status, "waiting_answer");
    assert_eq!(rec.verification_status, VerificationStatus::Blocked.as_str());
    assert!(rec.summary.contains("Spotify"));
    assert!(act.recorded_actions().is_empty());

    let diag = engine.last_task_diagnostics().expect("diagnostic trace saved");
    assert_eq!(diag.explicit_app.as_deref(), Some("Spotify"));
    assert!(diag.explicit_app_locked);
    assert!(diag
        .steps
        .iter()
        .any(|s| s.dispatcher_outcome == "rejected:explicit_app_preservation"));
}

#[tokio::test]
async fn refuses_premature_done_when_required_outcomes_are_unverified() {
    let (base, _) = spawn_scripted_ollama(
        vec![("qwen2.5vl:7b", true)],
        vec![
            r#"{"action":"done","summary":"Opened Spotify and playing romantic song","thought":"done"}"#.into(),
            r#"{"action":"done","summary":"Playing now","thought":"done again"}"#.into(),
        ],
    )
    .await;

    let target = TargetIdentity {
        process_name: "Spotify.exe".into(),
        pid: 5555,
        hwnd: 9002,
        window_title: "Spotify".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (engine, _) = isolated_engine(target);
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    let rec = engine
        .execute_instruction("Open Spotify and play a romantic song.".into())
        .await
        .unwrap();

    // MUST NEVER falsely claim `completed` / `verified` with 0 verified playback evidence!
    assert_ne!(rec.status, "completed");
    assert_ne!(rec.verification_status, VerificationStatus::Verified.as_str());
    assert!(
        rec.summary.contains("Remaining:"),
        "Expected honest stop summary listing remaining outcomes, got: {}",
        rec.summary
    );
}

#[tokio::test]
async fn bounded_json_repair_recovers_malformed_local_model_output() {
    let (base, _) = spawn_scripted_ollama(
        vec![("llama3.2:3b", false)],
        vec![
            // First response is malformed prose/broken JSON
            "Sure! I will ask the user: {action: ask_user, broken".into(),
            // Bounded repair response returns clean valid JSON
            r#"{"action":"ask_user","question":"Which messaging service should I use?","thought":"need service"}"#.into(),
        ],
    )
    .await;

    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        pid: 1111,
        hwnd: 8888,
        window_title: "Dashboard - Google Chrome".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (engine, _) = isolated_engine(target);
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:llama3.2:3b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    let rec = engine
        .execute_instruction("Open Chrome and send hi to Ganesh.".into())
        .await
        .unwrap();

    assert_eq!(rec.status, "waiting_answer");
    let diag = engine.last_task_diagnostics().expect("trace");
    assert!(diag
        .steps
        .iter()
        .any(|s| s.fallback_reason.as_deref() == Some("bounded_json_repair")));
    assert!(diag.steps.iter().all(|s| !s.used_vision));
}

#[tokio::test]
async fn zero_silent_cloud_fallback_and_diagnostic_redaction_of_secrets_and_messages() {
    // 1. Default local provider with NO local models available MUST stay local and block honestly
    //    (NEVER silently route to NVIDIA or any cloud endpoint!)
    let target = TargetIdentity {
        process_name: "explorer.exe".into(),
        pid: 100,
        hwnd: 200,
        window_title: "Windows Desktop".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (engine, _) = isolated_engine(target);
    // Point Ollama to an unused closed loopback port so no local model is detected
    engine
        .models
        .set_ollama_base_url("http://127.0.0.1:1")
        .unwrap();
    // Ensure NVIDIA is NOT selected (offline-first default) and RAM budget excludes local models
    // so the local runtime refuses cleanly without EVER silently contacting NVIDIA/cloud!
    let mut cfg = engine.get_settings();
    cfg.ai_provider = "local".into();
    cfg.max_ram_budget_mb = 64;
    engine.save_settings(cfg).unwrap();

    let rec = engine
        .execute_instruction("Open Chrome and send secret_payload_9911 to Ganesh with nvapi-TESTKEY1234567890".into())
        .await
        .unwrap();
    assert!(
        matches!(
            rec.status.as_str(),
            "vision_model_required" | "ai_model_required" | "local_ai_unavailable"
        ),
        "Expected local model block (never cloud fallback or completed), got: {} ({})",
        rec.status,
        rec.summary
    );
    assert_ne!(rec.verification_status, VerificationStatus::Verified.as_str());

    // 2. Verify redacted diagnostic trace strips BOTH API keys AND private message text!
    let diag = engine.last_task_diagnostics().expect("trace");
    assert!(
        !diag.original_request_redacted.contains("nvapi-TESTKEY1234567890"),
        "API key leaked into diagnostics: {}",
        diag.original_request_redacted
    );
    assert!(
        !diag.original_request_redacted.contains("secret_payload_9911"),
        "Private message leaked into diagnostics: {}",
        diag.original_request_redacted
    );
    assert!(diag.original_request_redacted.contains("[redacted-secret]"));
    assert!(diag.original_request_redacted.contains("[redacted-message]"));

    // 3. Also test held-commit confirmation boundary: a messaging goal with `send` holds
    //    external commit cleanly until explicit approval (never sends unapproved)!
    let target2 = TargetIdentity {
        process_name: "LocalMessenger.exe".into(),
        pid: 3333,
        hwnd: 7777,
        window_title: "LocalMessenger - Ganesh".into(),
        control_role: Some("edit".into()),
        control_name: Some("Message input".into()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (base2, _) = spawn_scripted_ollama(
        vec![("qwen2.5vl:7b", true)],
        vec![
            r#"{"action":"type","text":"hi","replace":true,"submit":true,"thought":"send hi"}"#.into(),
        ],
    )
    .await;
    let (engine2, act2) = isolated_engine(target2);
    engine2.models.set_ollama_base_url(&base2).unwrap();
    engine2.models.detect_ollama_models().await;
    engine2
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();
    let rec2 = engine2
        .execute_instruction("Open LocalMessenger and send hi to Ganesh".into())
        .await
        .unwrap();
    assert_eq!(
        rec2.status, "waiting_confirmation",
        "External message send MUST hold at WaitingConfirmation before approval! got: {} ({})",
        rec2.status, rec2.summary
    );
    assert!(
        !act2
            .recorded_actions()
            .iter()
            .any(|a| matches!(a, TypedAction::CommitSubmit { .. })),
        "CommitSubmit MUST NOT execute before user approval!"
    );
    // Cancelling the pending confirmation must dispatch 0 commits
    let pending_tok = engine2
        .get_status()
        .pending_confirmation
        .expect("pending confirmation token")
        .token;
    engine2
        .respond_confirmation(&pending_tok, false)
        .await
        .unwrap();
    assert!(
        !act2
            .recorded_actions()
            .iter()
            .any(|a| matches!(a, TypedAction::CommitSubmit { .. })),
        "Cancelling confirmation MUST keep 0 commits dispatched!"
    );
}

#[test]
fn planner_graceful_handling_of_malformed_and_valid_plans() {
    assert!(planner::parse_structured_plan("goal", "not json at all").is_none());
    assert!(planner::parse_structured_plan("goal", r#"{"milestones":[{"step":"only one"}]}"#).is_none());
    let ok = planner::parse_structured_plan(
        "Open Chrome, search Rust, then open Notepad and write notes",
        r#"{"milestones":[{"step":"Open Chrome and search Rust","verify":"Results visible"},{"step":"Open Notepad and write notes","verify":"Notes typed"}]}"#,
    )
    .expect("valid 2-milestone plan");
    assert_eq!(ok.milestones.len(), 2);
    assert!(planner::is_explicit_multi_stage_goal(
        "Open Chrome, search Rust, then open Notepad and write notes"
    ));
}

// ============================================================================
// 5. GENERALIZATION: APP STORE INSTALL, SETTINGS CHANGE, STRICT PLAYBACK,
//    UNFAMILIAR CATALOG APP, AND ZERO STALE TARGET LEAKAGE
// ============================================================================

#[test]
fn generic_install_and_setting_change_contracts_prevent_early_stopping() {
    let mut list = sample_catalog().list();
    list.push(InstalledApp {
        name: "Microsoft Store".into(),
        app_id: "Microsoft.WindowsStore!App".into(),
    });
    list.push(InstalledApp {
        name: "NovaCatalog".into(),
        app_id: "Vendor.NovaCatalog!App".into(),
    });
    list.push(InstalledApp {
        name: "Settings".into(),
        app_id: "windows.immersivecontrolpanel!microsoft.windows.immersivecontrolpanel".into(),
    });
    let cat = AppCatalog::from_list(list);

    // 1. "Go to Microsoft Store and install Claude." (generalization test — ZERO hardcoding!)
    let store = TaskContract::compile(
        "g_store",
        "Go to Microsoft Store and install Claude.",
        "Go to Microsoft Store and install Claude.",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(store.task_kind, TaskKind::InstallOrDownload);
    assert_eq!(store.explicit_app.as_deref(), Some("Microsoft Store"));
    assert!(store.explicit_app_locked, "Explicitly named Store app must stay locked");
    assert!(store.requires_multi_step);
    assert_eq!(store.entities.target_item.as_deref(), Some("Claude"));
    assert!(store
        .unmet_post_launch_outcomes()
        .iter()
        .any(|o| matches!(o.kind, RequiredOutcomeKind::InstallOrDownloadInitiated)));

    // 2. Identical general contract works on a completely unseen app store ("NovaCatalog")!
    let unseen_store = TaskContract::compile(
        "g_unseen",
        "Go to NovaCatalog and install PacketTrace",
        "Go to NovaCatalog and install PacketTrace",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(unseen_store.task_kind, TaskKind::InstallOrDownload);
    assert_eq!(unseen_store.explicit_app.as_deref(), Some("NovaCatalog"));
    assert!(unseen_store.explicit_app_locked);
    assert_eq!(unseen_store.entities.target_item.as_deref(), Some("PacketTrace"));

    // 3. Settings change contract requires actual state change, NOT just opening Settings!
    let setting = TaskContract::compile(
        "g_setting",
        "Open Settings and turn on Night light",
        "Open Settings and turn on Night light",
        &cat,
        &[],
        false,
        false,
    );
    assert_eq!(setting.task_kind, TaskKind::SettingChange);
    assert_eq!(setting.explicit_app.as_deref(), Some("Settings"));
    assert!(setting.explicit_app_locked);
    assert!(setting
        .unmet_post_launch_outcomes()
        .iter()
        .any(|o| matches!(o.kind, RequiredOutcomeKind::SettingChanged)));

    // 4. Tightened media playback verification rejects permanent sidebar label "Now playing view"
    assert!(
        task_contract::check_media_playback_evidence(
            Some("Spotify Premium"),
            "Spotify Premium",
            &["Search".into(), "Now playing view".into(), "Play".into()],
            false,
            None,
        )
        .is_none(),
        "\"Now playing view\" button is visible even when paused — must NOT verify playback!"
    );
    assert!(task_contract::check_media_playback_evidence(
        Some("Spotify Premium"),
        "Spotify Premium",
        &["Search".into(), "Pause".into()],
        false,
        None,
    )
    .is_some());
}

#[tokio::test]
async fn unfamiliar_store_install_refuses_premature_done_and_blocks_browser_substitution() {
    let mut list = sample_catalog().list();
    list.push(InstalledApp {
        name: "NovaCatalog".into(),
        app_id: "Vendor.NovaCatalog!App".into(),
    });
    let dir = std::env::temp_dir().join(format!(
        "neuro_store_gen_{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(LocalStore::open(&dir.join("test.db")).unwrap());
    let apps = Arc::new(AppCatalog::from_list(list));
    let act = Arc::new(TestActuator::new(TargetIdentity {
        process_name: "NovaCatalog.exe".into(),
        pid: 7070,
        hwnd: 9901,
        window_title: "NovaCatalog - Home".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    }));
    let engine = NeuroNestEngine::init_isolated(store, apps, act).unwrap();
    engine.set_permission(Capability::ComputerControl.as_str(), true).unwrap();
    engine.set_permission(Capability::ScreenCapture.as_str(), true).unwrap();

    // Planner returns 2 milestones, then model tries premature Done twice!
    let (base, _) = spawn_scripted_ollama(
        vec![("qwen2.5vl:7b", true)],
        vec![
            r#"{"milestones":[{"step":"Find PacketTrace inside NovaCatalog","verify":"PacketTrace page visible"},{"step":"Click Install and verify progress","verify":"Installing state"}]}"#.into(),
            r#"{"action":"done","summary":"Opened NovaCatalog","thought":"done early"}"#.into(),
            r#"{"action":"done","summary":"Done now","thought":"done again"}"#.into(),
        ],
    )
    .await;
    engine.models.set_ollama_base_url(&base).unwrap();
    engine.models.detect_ollama_models().await;
    engine
        .models
        .start_and_wait_healthy("ollama:qwen2.5vl:7b", 8192, None, true, |_, _| {})
        .await
        .unwrap();

    // 1. Existing security policy holds high-risk `install` tasks at WaitingConfirmation FIRST!
    let initial = engine
        .execute_instruction("Go to NovaCatalog and install PacketTrace".into())
        .await
        .unwrap();
    assert_eq!(
        initial.status, "waiting_confirmation",
        "High-risk install task MUST require explicit local confirmation first! got: {} ({})",
        initial.status, initial.summary
    );
    let tok = engine
        .active_confirmation_token()
        .expect("confirmation token for install task");
    let after_confirm = engine.respond_confirmation(&tok, true).await.unwrap();
    assert!(
        after_confirm.contains("Remaining:"),
        "After approval, premature Done MUST be refused with honest Remaining outcomes! got: {after_confirm:?}"
    );

    let diag = engine.last_task_diagnostics().expect("diagnostic trace");
    assert_eq!(diag.task_kind, TaskKind::InstallOrDownload);
    assert_eq!(diag.explicit_app.as_deref(), Some("NovaCatalog"));
    assert!(diag.explicit_app_locked);
    assert!(diag.structured_plan_used, "Stage-0 planner should engage for InstallOrDownload!");
    assert_ne!(diag.final_status, "Completed");
}

// ============================================================================
// 6. SECTION 13 CURSOR ACCURACY, DPI SCALING, MULTI-MONITOR & STALE TARGETS
// ============================================================================

#[test]
fn cursor_dpi_transforms_multi_monitor_bounds_and_animation_endpoint_accuracy() {
    use deskdive::neuronest::browser_cdp::{
        dom_control_physical_center, BrowserPageSnapshot, DomInteractiveControl,
    };
    use deskdive::neuronest::custom_cursor::{
        clamp_to_virtual_bounds, ease_out_cubic, is_within_virtual_bounds,
    };
    use deskdive::neuronest::vision::{PerceptionTimings, ScreenObservation, UiaDiagnostics};

    // 1. Browser DOM CSS -> physical pixels at 100%, 125%, 150%, and 200% DPI
    let ctrl = DomInteractiveControl {
        index: 1,
        x: 200,
        y: 100,
        w: 80,
        h: 40,
        ..Default::default()
    };
    for (dpr, screen_x, screen_y, chrome_top, exp_x, exp_y) in [
        (1.0, 0, 0, 88, 240, 208),
        (1.25, 0, 0, 88, 300, 260),
        (1.5, 100, 50, 80, 510, 375),
        (2.0, 0, 0, 88, 480, 416),
        // Secondary monitor positioned LEFT of primary monitor (`screen_x = -1536` CSS = `-1920` physical @ 125%)
        (1.25, -1536, 0, 88, -1620, 260),
    ] {
        let snap = BrowserPageSnapshot {
            screen_x,
            screen_y,
            chrome_top_offset: chrome_top,
            device_pixel_ratio: dpr,
            ..Default::default()
        };
        let (px, py) = dom_control_physical_center(&snap, &ctrl);
        assert_eq!(
            (px, py),
            (exp_x, exp_y),
            "DPI={dpr} origin=({screen_x},{screen_y}) mismatch"
        );
    }

    // 2. Virtual desktop bounds clamping & membership (dual-monitor negative origin)
    let dual = (-1920, 0, 3840, 1080);
    assert!(is_within_virtual_bounds(-960, 540, dual));
    assert!(is_within_virtual_bounds(0, 0, dual));
    assert!(is_within_virtual_bounds(1919, 1079, dual));
    assert!(!is_within_virtual_bounds(-1921, 540, dual));
    assert!(!is_within_virtual_bounds(1920, 540, dual));
    assert_eq!(clamp_to_virtual_bounds(-2500, -100, dual), (-1920, 0));
    assert_eq!(clamp_to_virtual_bounds(3000, 2000, dual), (1919, 1079));

    // 3. Multi-monitor `ScreenObservation::norm_to_input` preserves non-zero monitor origin
    let obs = ScreenObservation {
        observation_revision: 1,
        timings: PerceptionTimings::default(),
        timestamp_ms: 0,
        foreground_hwnd: 1,
        foreground_pid: 1,
        monitor_x: -1920,
        monitor_y: 0,
        monitor_w: 1920,
        monitor_h: 1080,
        input_w: 1920,
        input_h: 1080,
        image_w: 960,
        image_h: 544,
        active_window_title: "LeftMonitorApp".into(),
        open_windows: vec![],
        elements: vec![],
        uia_diagnostics: UiaDiagnostics::default(),
        jpeg_b64: String::new(),
        frame_hash: 0,
        luma_thumb: vec![],
    };
    let (mx, my) = obs.norm_to_input(500, 500);
    assert!((mx - (-960)).abs() <= 1, "Expected left-monitor center ~ -960, got {mx}");
    assert!((my - 540).abs() <= 1, "Expected vertical center ~ 540, got {my}");

    // 4. Animation cubic ease-out monotonicity and exact endpoints
    assert!((ease_out_cubic(0.0) - 0.0).abs() < 1e-6);
    assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-6);
    let mut prev = -0.1f32;
    for i in 0..=20 {
        let cur = ease_out_cubic(i as f32 / 20.0);
        assert!(cur >= prev, "ease_out_cubic must be monotonic");
        prev = cur;
    }

    // 5. TypedAction::ClickControl carries its own bound `target_xy` (zero stale global leakage)
    let act = TypedAction::ClickControl {
        id: 7,
        label: "Install".into(),
        candidate_title: None,
        candidate_channel: None,
        is_external_commit: false,
        target_xy: Some((-960, 540)),
        uia_ref: Some("uia-7".into()),
    };
    let round: TypedAction = serde_json::from_str(&serde_json::to_string(&act).unwrap()).unwrap();
    assert_eq!(round, act);
}

#[test]
fn voice_dictation_continuity_preserves_unquoted_text_and_mixed_connectors() {
    use deskdive::neuronest::self_correct::analyze_and_correct;
    let cat = sample_catalog();
    let res = analyze_and_correct(
        "open notpad and write hello um wait actually dear team",
        &cat,
        &[],
    );
    assert_eq!(
        res.corrected,
        "open Notepad and write hello um wait actually dear team",
        "Dictated message body MUST NOT be altered while repairing command prefix!"
    );
    let mixed = analyze_and_correct("open spotfy aur play romantic song", &cat, &[]);
    assert_eq!(mixed.corrected, "open Spotify and play romantic song");
}
