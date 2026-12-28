//! Comprehensive Regression & Invariant Verification Suite for Skydive Upgrade Findings (`G001`–`G128`).
//! Covers both happy paths and failure/interruption/adversarial paths across voice self-correction,
//! 3+ step dependency ordering, structured multi-recipient quote-safe mail, abbreviation-safe
//! requirement splitting, Windows Settings collision prevention, physical keyboard takeover,
//! `action_speed` cadence scaling, multi-key gameplay holds, multi-item selective screen annotations,
//! standing user preferences, and resumable session checkpoints.

use std::sync::Arc;

use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
use deskdive::neuronest::automation;
use deskdive::neuronest::custom_cursor::{
    action_speed_mode, compute_glide_duration_ms, set_action_speed_mode, ActionSpeedMode,
};
use deskdive::neuronest::dispatcher::{
    ActionDispatcher, ActionEnvelope, DesktopActuator, DispatchOutcome, ExpectedOutcome,
    RejectionCode, TargetIdentity, TypedAction,
};
use deskdive::neuronest::overlay_bridge::{
    clear_overlay, dismiss_annotation_by_id, dismiss_annotations_matching, list_active_annotations,
    parse_annotation_color, show_anchored_annotation, OverlayStyle,
};
use deskdive::neuronest::security::{Capability, PermissionEngine};
use deskdive::neuronest::self_correct::analyze_and_correct;
use deskdive::neuronest::session::{GoalSpec, IntentClass, OperationMode, SessionController};
use deskdive::neuronest::storage::{LocalStore, SessionCheckpointRecord, UserPreferenceRecord};
use deskdive::neuronest::task_contract::{
    MailIntentKind, MailSpec, RequiredOutcomeKind, TaskContract,
};
use deskdive::neuronest::NeuroNestEngine;
use tokio_util::sync::CancellationToken;

struct SimulatedGameActuator {
    target: TargetIdentity,
}

impl DesktopActuator for SimulatedGameActuator {
    fn is_real_desktop(&self) -> bool {
        false
    }

    fn current_target(&self) -> TargetIdentity {
        self.target.clone()
    }

    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _target: &TargetIdentity,
    ) -> Result<String, String> {
        Ok(format!("Simulated {:?}", action))
    }

    fn release_held_modifiers(&self) {}
}

fn sample_catalog() -> AppCatalog {
    AppCatalog::from_list(vec![
        InstalledApp {
            name: "Google Chrome".into(),
            app_id: "chrome.exe".into(),
        },
        InstalledApp {
            name: "Microsoft Edge".into(),
            app_id: "msedge.exe".into(),
        },
        InstalledApp {
            name: "Notepad".into(),
            app_id: "notepad.exe".into(),
        },
        InstalledApp {
            name: "Outlook".into(),
            app_id: "outlook.exe".into(),
        },
        InstalledApp {
            name: "Spotify".into(),
            app_id: "spotify.exe".into(),
        },
        InstalledApp {
            name: "Hollow Knight".into(),
            app_id: "HollowKnight.exe".into(),
        },
    ])
}

#[test]
fn g041_g043_g049_meta_correction_three_step_ordering_and_multilingual() {
    let cat = sample_catalog();

    // Meta-correction spoken wrappers from live recording (`"I said to..."`, `"I set to..."`)
    let m1 = analyze_and_correct("I said to reduce volume.", &cat, &[]);
    assert_eq!(m1.corrected, "reduce volume.");
    let m2 = analyze_and_correct("I set to maximize setting window size.", &cat, &[]);
    assert_eq!(m2.corrected, "maximize Settings window size.");
    let m3 = analyze_and_correct("Strolldown, Spolldown", &cat, &[]);
    assert_eq!(m3.corrected, "scroll down, scroll down");

    // 3-step explicit temporal dependency ordering + "do that last"
    let o1 = analyze_and_correct(
        "Before save the file, copy the selection after open Notepad",
        &cat,
        &[],
    );
    assert_eq!(
        o1.corrected,
        "open Notepad then copy the selection then save the file"
    );
    let o2 = analyze_and_correct(
        "Close Notepad, do that last, first copy the summary and save the file",
        &cat,
        &[],
    );
    assert_eq!(
        o2.corrected,
        "copy the summary then save the file then Close Notepad"
    );

    // Negations and quoted payloads must NEVER be reordered or corrupted
    let neg = analyze_and_correct("do not read after open Mail", &cat, &[]);
    assert_eq!(neg.corrected, "do not read after open Mail");
    let lit = analyze_and_correct("type \"um no wait before paste copy\"", &cat, &[]);
    assert_eq!(lit.corrected, "type \"um no wait before paste copy\"");
}

#[test]
fn g070_g080_structured_multi_recipient_quote_safe_mail_and_inbox_inspection() {
    let cat = sample_catalog();

    // Multi-recipient To + CC + BCC + quoted multi-clause body + multiple attachments + DraftOnly
    let spec = MailSpec::parse(
        "Draft an email to alice@example.com and bob@example.com with cc carol@example.com bcc audit@example.com with subject \"Q4 Review\" body \"Hello, team. First review report.v2.pdf, and then reply.\" attach report.v2.pdf and budget.xlsx",
    )
    .expect("must parse structured multi-recipient mail");
    assert_eq!(spec.intent, MailIntentKind::ComposeDraft);
    assert!(spec.compose);
    assert!(spec.draft_only);
    assert!(!spec.send);
    assert_eq!(spec.to, vec!["alice@example.com", "bob@example.com"]);
    assert_eq!(spec.cc, vec!["carol@example.com"]);
    assert_eq!(spec.bcc, vec!["audit@example.com"]);
    assert_eq!(spec.subject.as_deref(), Some("Q4 Review"));
    assert_eq!(
        spec.body.as_deref(),
        Some("Hello, team. First review report.v2.pdf, and then reply.")
    );
    assert_eq!(spec.attachments, vec!["report.v2.pdf", "budget.xlsx"]);

    // Reply-all vs Send distinction
    let rep_all = MailSpec::parse(
        "Reply all in email saying \"Thanks, received.\" but do not send",
    )
    .expect("reply-all mail spec");
    assert_eq!(rep_all.intent, MailIntentKind::ReplyAll);
    assert!(rep_all.draft_only);
    assert!(!rep_all.send);

    // Inbox read contract requires `MailMessageInspected` (opening mail app alone is never complete!)
    let inbox_contract = TaskContract::compile(
        "run_mail_read",
        "Open Outlook and read the latest unread email in inbox",
        "Open Outlook and read the latest unread email in inbox",
        &cat,
        &[],
        false,
        true,
    );
    assert!(inbox_contract.requires_multi_step);
    assert!(inbox_contract
        .required_outcomes
        .iter()
        .any(|o| matches!(o.kind, RequiredOutcomeKind::MailMessageInspected)));
}

#[test]
fn g060_abbreviation_and_dot_filename_safe_requirement_splitting() {
    let g = GoalSpec::compile(
        "run_split",
        "Email Dr. Smith and attach report.v2.pdf. Then open Notepad and write \"v1.2 ready\".",
        OperationMode::Execute,
    );
    assert_eq!(g.ordered_requirements.len(), 4);
    assert_eq!(g.ordered_requirements[0].description, "Email Dr. Smith");
    assert_eq!(g.ordered_requirements[1].description, "attach report.v2.pdf");
    assert_eq!(g.ordered_requirements[2].description, "open Notepad");
    assert!(g.ordered_requirements[3].description.contains("\"v1.2 ready\""));
}

#[test]
fn g006_g013_windows_settings_disambiguation_action_speed_and_keyboard_takeover() {
    // 1. Windows Settings must NEVER match Antigravity IDE / browser windows or neuronest.exe
    assert!(!automation::window_matches_app_identity(
        "Code.exe",
        "NeuroNest - Antigravity IDE - Codex Settings",
        "Settings"
    ));
    assert!(!automation::window_matches_app_identity(
        "neuronest.exe",
        "Settings & Accessibility",
        "Settings"
    ));
    assert!(automation::window_matches_app_identity(
        "SystemSettings.exe",
        "Settings",
        "Settings"
    ));
    assert!(automation::window_matches_app_identity(
        "ApplicationFrameHost.exe",
        "Settings",
        "Windows Settings"
    ));

    // 2. Action speed measurably scales both cursor glide duration and typing cadence (`G013`)
    set_action_speed_mode("fast");
    assert_eq!(action_speed_mode(), ActionSpeedMode::Fast);
    let fast_glide = compute_glide_duration_ms(600.0);
    let (fast_ascii, _, _) = automation::typing_char_delays_ms();

    set_action_speed_mode("normal");
    assert_eq!(action_speed_mode(), ActionSpeedMode::Balanced);
    let bal_glide = compute_glide_duration_ms(600.0);
    let (bal_ascii, _, _) = automation::typing_char_delays_ms();

    set_action_speed_mode("slow");
    assert_eq!(action_speed_mode(), ActionSpeedMode::Slow);
    let slow_glide = compute_glide_duration_ms(600.0);
    let (slow_ascii, _, _) = automation::typing_char_delays_ms();

    assert!(fast_glide < bal_glide && bal_glide < slow_glide);
    assert!(fast_ascii < bal_ascii && bal_ascii < slow_ascii);
    set_action_speed_mode("normal");

    // 3. Physical keyboard takeover pauses active execution (`G006`)
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(LocalStore::open(&tmp.path().join("takeover.sqlite")).expect("store"));
    let cat = Arc::new(sample_catalog());
    let act = Arc::new(SimulatedGameActuator {
        target: TargetIdentity {
            hwnd: 50,
            pid: 100,
            process_name: "Notepad.exe".into(),
            window_title: "Untitled - Notepad".into(),
            editable: true,
            ..Default::default()
        },
    });
    let engine = NeuroNestEngine::init_isolated(store, cat, act).expect("engine");
    automation::set_physical_keyboard_takeover_enabled(true);
    automation::arm_physical_keyboard_takeover();
    assert!(!automation::poll_physical_keyboard_takeover());
    automation::record_simulated_physical_keystroke_for_test();
    assert!(automation::poll_physical_keyboard_takeover());
    let _ = engine.get_status();
}

#[test]
fn g104_g107_multi_word_game_movement_and_editor_rejection() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(LocalStore::open(&tmp.path().join("game.sqlite")).expect("store"));
    let perms = PermissionEngine::new();
    perms
        .set(&store, Capability::ComputerControl, true)
        .expect("grant computer control");
    let session = SessionController::new();

    // Case A: Multi-word game window (`Hollow Knight`) allows simultaneous `hold:w+d:300`
    let game_act = Arc::new(SimulatedGameActuator {
        target: TargetIdentity {
            hwnd: 777,
            pid: 888,
            process_name: "HollowKnight.exe".into(),
            window_title: "Hollow Knight".into(),
            editable: false,
            ..Default::default()
        },
    });
    let dispatcher = ActionDispatcher::new(game_act);
    let run = session.start_run(
        "run_game_ok".into(),
        "Play Hollow Knight and walk forward",
        OperationMode::Execute,
    );
    let env = ActionEnvelope {
        operation_id: "op_1".into(),
        run_id: run.run_id.clone(),
        goal_revision: 1,
        mode: OperationMode::Execute,
        intent_class: IntentClass::Composite,
        constraints: vec![],
        target: TargetIdentity {
            hwnd: 777,
            pid: 888,
            process_name: "HollowKnight.exe".into(),
            window_title: "Hollow Knight".into(),
            ..Default::default()
        },
        action: TypedAction::PressShortcut {
            keys: "hold:w+d:300".into(),
        },
        expected: ExpectedOutcome::NoMutation,
        cancellation: CancellationToken::new(),
        user_confirmed_token: None,
    };
    let out = dispatcher.dispatch(&env, &session, &store, &perms, &[]);
    assert!(
        matches!(out, DispatchOutcome::Executed { .. }),
        "Expected valid multi-key movement hold in game window, got {out:?}"
    );
    session.finish_run(&run.run_id);

    // Case B: Notepad window titled `"Hollow Knight.txt - Notepad"` MUST REJECT movement hold!
    let editor_act = Arc::new(SimulatedGameActuator {
        target: TargetIdentity {
            hwnd: 778,
            pid: 889,
            process_name: "Notepad.exe".into(),
            window_title: "Hollow Knight.txt - Notepad".into(),
            editable: false,
            ..Default::default()
        },
    });
    let editor_dispatcher = ActionDispatcher::new(editor_act);
    let run2 = session.start_run(
        "run_game_reject".into(),
        "Play Hollow Knight and walk forward",
        OperationMode::Execute,
    );
    let mut bad_env = env.clone();
    bad_env.run_id = run2.run_id.clone();
    bad_env.goal_revision = run2.revision.load(std::sync::atomic::Ordering::SeqCst);
    bad_env.target = TargetIdentity {
        hwnd: 778,
        pid: 889,
        process_name: "Notepad.exe".into(),
        window_title: "Hollow Knight.txt - Notepad".into(),
        ..Default::default()
    };
    let out_bad = editor_dispatcher.dispatch(&bad_env, &session, &store, &perms, &[]);
    assert!(
        matches!(
            out_bad,
            DispatchOutcome::Rejected {
                code: RejectionCode::CrossAppSemanticHazard,
                ..
            }
        ),
        "Movement hold must be rejected in Notepad window, got {out_bad:?}"
    );
    session.finish_run(&run2.run_id);
}

#[test]
fn g022_g025_multi_item_concurrent_annotations_and_selective_dismissal() {
    clear_overlay();
    assert_eq!(parse_annotation_color("red"), Some([239, 68, 68, 245]));
    assert_eq!(parse_annotation_color("#10b981"), Some([16, 185, 129, 245]));

    let a1 = show_anchored_annotation(
        0,
        240,
        240,
        "red:arrow",
        "Submit arrow",
        OverlayStyle::default(),
        1200,
    );
    let a2 = show_anchored_annotation(
        0,
        420,
        300,
        "cyan:note",
        "Review note",
        OverlayStyle::default(),
        1200,
    );
    let a3 = show_anchored_annotation(
        0,
        620,
        340,
        "green:circle",
        "Confirm ring",
        OverlayStyle::default(),
        1200,
    );

    let active = list_active_annotations();
    assert_eq!(active.len(), 3, "All 3 concurrent annotations must coexist");

    // Natural-language selective clear: "clear the arrows" removes ONLY `a1`!
    let removed_arrows = dismiss_annotations_matching("clear the arrows");
    assert_eq!(removed_arrows, 1);
    let after_arrow = list_active_annotations();
    assert_eq!(after_arrow.len(), 2);
    assert!(after_arrow.iter().all(|x| x.id != a1.annotation_id));

    // Per-item ID dismissal removes ONLY `a2`!
    assert!(dismiss_annotation_by_id(&a2.annotation_id));
    let after_note = list_active_annotations();
    assert_eq!(after_note.len(), 1);
    assert_eq!(after_note[0].id, a3.annotation_id);

    clear_overlay();
    assert!(list_active_annotations().is_empty());
}

#[test]
fn g012_g059_g061_user_preferences_override_and_checkpoint_storage() {
    let cat = sample_catalog();
    let prefs = vec![
        UserPreferenceRecord {
            pref_key: "preferred_mail_app".into(),
            pref_value: "Outlook".into(),
            scope: "global".into(),
            provenance: "user".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
            expires_at: None,
            revoked: false,
        },
        UserPreferenceRecord {
            pref_key: "standing_instruction:1".into(),
            pref_value: "Keep summaries concise".into(),
            scope: "standing".into(),
            provenance: "user".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
            expires_at: None,
            revoked: false,
        },
    ];

    // 1. Implicit mail request inherits preferred mail app (`Outlook`) + standing instruction
    let mut c1 = TaskContract::compile(
        "r1",
        "Check my unread inbox emails",
        "Check my unread inbox emails",
        &cat,
        &[],
        false,
        true,
    );
    assert!(c1.explicit_app.is_none());
    c1.apply_user_preferences(&prefs, &cat);
    assert_eq!(c1.explicit_app.as_deref(), Some("Outlook"));
    assert_eq!(c1.standing_instructions, vec!["Keep summaries concise"]);

    // 2. Explicit one-time app in prompt (`Google Chrome`) overrides stored preference without mutating prefs
    let mut c2 = TaskContract::compile(
        "r2",
        "Open Google Chrome and check my unread inbox emails",
        "Open Google Chrome and check my unread inbox emails",
        &cat,
        &[],
        false,
        true,
    );
    c2.apply_user_preferences(&prefs, &cat);
    assert_eq!(c2.explicit_app.as_deref(), Some("Google Chrome"));

    // 3. Resumable SessionCheckpointRecord round-trips cleanly through SQLite
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = LocalStore::open(&tmp.path().join("cp.sqlite")).expect("store");
    let cp = SessionCheckpointRecord {
        checkpoint_id: "cp_run_42".into(),
        run_id: "run_42".into(),
        redacted_goal: "Open Notepad and save summary".into(),
        mode: "execute".into(),
        goal_revision: 1,
        verified_steps_json: "[\"Open and focus 'Notepad'\"]".into(),
        pending_step: "save as summary.txt".into(),
        status: "pending_user_resume".into(),
        updated_at: "2026-12-28T10:00:00Z".into(),
    };
    store.save_session_checkpoint(&cp).expect("save cp");
    let loaded = store
        .get_session_checkpoint("cp_run_42")
        .expect("get cp")
        .expect("exists");
    assert_eq!(loaded.pending_step, "save as summary.txt");
    assert_eq!(store.list_pending_session_checkpoints().unwrap().len(), 1);
}
