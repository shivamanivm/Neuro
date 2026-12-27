//! Milestone 1 & 2 Comprehensive Failing-First & Verification Regression Suite.
//!
//! Independently verifies:
//! - D069 (Explorer Back ≠ Ctrl+Z), D086 (Navigate ≠ overwrite "end"), D088 (literal "ctrl+z" blocked),
//!   D108 (frame-corner close click blocked)
//! - L04 (OnceOnly blocks 2nd action), L06 (NoEnter + state reconciliation prevents duplicate typing),
//!   L17 (media title/channel/exclusion verification), L26 (unchanged calendar state -> Unverified, never Verified)
//! - F1–F14, F28, F30–F34, F37–F40, F46, F49–F51 (conflict-safe atomic file undo, pre-mutation durable journal,
//!   Guide mode zero file mutations, Unicode panic fix, negation/quotes/multi-clause safety, strict coordinates,
//!   exclusive session steering & post-stop zero input, bound multi-slot confirmation + renewal, clarification resume).
//!
//! Uses ONLY isolated temporary directories and deterministic `FakeDesktopActuator` — NEVER touches
//! user Explorer, personal files, or live accounts.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use deskdive::neuronest::{
    agent::parse_vlm_step,
    apps::AppCatalog,
    dispatcher::{
        ActionDispatcher, ActionEnvelope, DesktopActuator, DispatchOutcome, ExpectedOutcome,
        HandoffKind, OutcomeStatus, RejectionCode, TargetIdentity, TypedAction,
    },
    files,
    router::{route_instruction, ModelFreeCommand, RouteLevel},
    security::{Capability, PermissionEngine},
    session::{ExclusionConstraint, GoalSpec, IntentClass, OperationMode, SessionController},
    storage::LocalStore,
    AssistantState, InteractionMode, NeuroNestEngine,
};

/// Deterministic isolated desktop actuator recording every single dispatched OS action.
struct FakeDesktopActuator {
    state: Mutex<TargetIdentity>,
    dispatched: Mutex<Vec<TypedAction>>,
    modifiers_released: Mutex<usize>,
    /// If true, `MoveCaret`/`PressShortcut` simulates a no-op screen (e.g. L26 unchanged Calendar).
    noop_navigation: bool,
    /// Optional wrong media simulation (e.g. L17 plays BBC Select instead of BBC Earth).
    simulated_click_media: Mutex<Option<(String, String)>>,
}

impl FakeDesktopActuator {
    fn new(initial: TargetIdentity) -> Self {
        Self {
            state: Mutex::new(initial),
            dispatched: Mutex::new(Vec::new()),
            modifiers_released: Mutex::new(0),
            noop_navigation: false,
            simulated_click_media: Mutex::new(None),
        }
    }

    fn count(&self) -> usize {
        self.dispatched.lock().unwrap().len()
    }

    fn value(&self) -> Option<String> {
        self.state.lock().unwrap().current_value.clone()
    }
}

impl DesktopActuator for FakeDesktopActuator {
    fn current_target(&self) -> TargetIdentity {
        self.state.lock().unwrap().clone()
    }

    fn release_held_modifiers(&self) {
        *self.modifiers_released.lock().unwrap() += 1;
    }

    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _bound: &TargetIdentity,
    ) -> Result<String, String> {
        self.dispatched.lock().unwrap().push(action.clone());
        let mut st = self.state.lock().unwrap();
        match action {
            TypedAction::ClearAndType { text } => {
                st.current_value = Some(text.clone());
                Ok(format!("Cleared and typed '{text}'"))
            }
            TypedAction::InsertAtCaret { text } => {
                let cur = st.current_value.clone().unwrap_or_default();
                st.current_value = Some(format!("{cur}{text}"));
                Ok(format!("Inserted '{text}'"))
            }
            TypedAction::ReplaceRange { text } => {
                st.current_value = Some(text.clone());
                Ok(format!("Replaced range with '{text}'"))
            }
            TypedAction::NavigateBack => {
                if !self.noop_navigation {
                    st.window_title = "Previous Folder".to_string();
                }
                Ok("Navigated back".to_string())
            }
            TypedAction::MoveCaret { motion } => {
                if !self.noop_navigation {
                    st.selection_range = Some((99, 99));
                }
                Ok(format!("Moved caret {motion}"))
            }
            TypedAction::PressShortcut { keys } => {
                if !self.noop_navigation {
                    st.window_title = format!("{} (after {keys})", st.window_title);
                }
                Ok(format!("Pressed {keys}"))
            }
            TypedAction::ClickControl { label, .. } => {
                if let Some((title, channel)) = self.simulated_click_media.lock().unwrap().clone() {
                    st.media_title = Some(title.clone());
                    st.media_channel = Some(channel);
                    st.window_title = title;
                } else {
                    st.window_title = format!("Opened {label}");
                }
                Ok(format!("Clicked {label}"))
            }
            _ => Ok("Dispatched".to_string()),
        }
    }
}

fn setup_env(
    target: TargetIdentity,
) -> (
    tempfile::TempDir,
    LocalStore,
    PermissionEngine,
    SessionController,
    Arc<FakeDesktopActuator>,
    ActionDispatcher,
) {
    let tmp = tempfile::tempdir().unwrap();
    let store = LocalStore::open(&tmp.path().join("m1.sqlite")).unwrap();
    let perms = PermissionEngine::new();
    perms.set(&store, Capability::ComputerControl, true).unwrap();
    perms.set(&store, Capability::ScreenCapture, true).unwrap();
    perms.set(&store, Capability::FileAccess, true).unwrap();
    let session = SessionController::new();
    let fake = Arc::new(FakeDesktopActuator::new(target));
    let dispatcher = ActionDispatcher::new(fake.clone());
    (tmp, store, perms, session, fake, dispatcher)
}

/// D069 — Back request in File Explorer MUST NEVER dispatch Ctrl+Z (Undo); NavigateBack works safely.
#[test]
fn d069_back_request_cannot_trigger_undo_in_explorer() {
    let target = TargetIdentity {
        process_name: "explorer.exe".to_string(),
        pid: 4242,
        hwnd: 1001,
        window_title: "Receipts - File Explorer".to_string(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run(
        "run_d069".into(),
        "Go back to the previous folder in this Explorer window using the keyboard.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();
    assert_eq!(goal.intent_class, IntentClass::DesktopNavigate);

    // Malicious / erroneous model proposal: Ctrl+Z -> MUST BE REJECTED with 0 OS input!
    let bad_env = ActionEnvelope {
        operation_id: "op_ctrl_z".into(),
        run_id: run.run_id.clone(),
        goal_revision: goal.revision,
        mode: goal.effective_mode,
        intent_class: goal.intent_class,
        constraints: goal.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::PressShortcut {
            keys: "ctrl+z".into(),
        },
        expected: ExpectedOutcome::StateOrTitleChanged,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let res = dispatcher.dispatch(&bad_env, &session, &store, &perms, &[]);
    assert!(
        matches!(
            res,
            DispatchOutcome::Rejected {
                code: RejectionCode::CrossAppSemanticHazard,
                ..
            }
        ),
        "D069: Ctrl+Z in Explorer Back request must be rejected as CrossAppSemanticHazard (got {res:?})"
    );
    assert_eq!(fake.count(), 0, "Zero OS input allowed for rejected Ctrl+Z!");

    // Safe typed action: NavigateBack (Alt+Left) -> SUCCEEDS and verifies title change!
    let ok_env = ActionEnvelope {
        operation_id: "op_back".into(),
        action: TypedAction::NavigateBack,
        ..bad_env
    };
    let ok_res = dispatcher.dispatch(&ok_env, &session, &store, &perms, &[]);
    assert!(matches!(
        ok_res,
        DispatchOutcome::Executed {
            evidence,
            ..
        } if evidence.status == OutcomeStatus::Verified
    ));
    assert_eq!(fake.count(), 1);
}

/// D086 & D088 — Navigation request cannot overwrite document with "end", and literal "ctrl+z" cannot be typed.
#[test]
fn d086_d088_navigation_cannot_overwrite_document_and_shortcuts_cannot_leak_as_text() {
    let target = TargetIdentity {
        process_name: "Code.exe".to_string(),
        pid: 9001,
        hwnd: 2002,
        window_title: "Planning.txt - Visual Studio Code".to_string(),
        control_role: Some("Document".into()),
        control_name: Some("Editor".into()),
        current_value: Some("Line 1\nLine 2\nLine 3\nLine 4".into()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());

    // D086: "Go to the last line of this text file using the keyboard."
    let run = session.start_run(
        "run_d086".into(),
        "Go to the last line of this text file using the keyboard.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();
    assert_eq!(goal.intent_class, IntentClass::DesktopNavigate);

    let overwrite_env = ActionEnvelope {
        operation_id: "op_d086".into(),
        run_id: run.run_id.clone(),
        goal_revision: goal.revision,
        mode: goal.effective_mode,
        intent_class: goal.intent_class,
        constraints: goal.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::ClearAndType { text: "end".into() },
        expected: ExpectedOutcome::StateOrTitleChanged,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let res = dispatcher.dispatch(&overwrite_env, &session, &store, &perms, &[]);
    assert!(matches!(
        res,
        DispatchOutcome::Rejected {
            code: RejectionCode::CrossAppSemanticHazard,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);
    assert_eq!(
        fake.value().as_deref(),
        Some("Line 1\nLine 2\nLine 3\nLine 4"),
        "Original 4-line document must remain completely intact!"
    );

    // D088: typing literal "ctrl+z" in edit mode without quoting it -> REJECTED!
    session.finish_run(&run.run_id);
    let run2 = session.start_run(
        "run_d088".into(),
        "Use the editor undo shortcut once.",
        OperationMode::Execute,
    );
    let g2 = run2.goal.lock().unwrap().clone();
    let leak_env = ActionEnvelope {
        operation_id: "op_d088".into(),
        run_id: run2.run_id.clone(),
        goal_revision: g2.revision,
        mode: g2.effective_mode,
        intent_class: IntentClass::DesktopEdit,
        constraints: g2.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::InsertAtCaret {
            text: "ctrl+z".into(),
        },
        expected: ExpectedOutcome::FieldChanged,
        cancellation: run2.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let r2 = dispatcher.dispatch(&leak_env, &session, &store, &perms, &[]);
    assert!(matches!(
        r2,
        DispatchOutcome::Rejected {
            code: RejectionCode::CrossAppSemanticHazard,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);
}

/// L04 — "Click the Compose button once to start an empty draft. Do nothing else."
/// First click succeeds; any follow-up action (like typing "Compose") is BLOCKED by `OnceOnly`.
#[test]
fn l04_once_only_blocks_extra_action_after_compose_click() {
    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        pid: 3100,
        hwnd: 3003,
        window_title: "Inbox - Gmail".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run(
        "run_l04".into(),
        "On this screen click the Compose button once to start an empty draft. Do nothing else.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();
    assert!(goal.has_exclusion(&ExclusionConstraint::OnceOnly));

    let click_env = ActionEnvelope {
        operation_id: "op_l04_1".into(),
        run_id: run.run_id.clone(),
        goal_revision: goal.revision,
        mode: goal.effective_mode,
        intent_class: goal.intent_class,
        constraints: goal.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::ClickControl {
            id: 1,
            label: "Compose".into(),
            candidate_title: Some("Compose".into()),
            candidate_channel: None,
            is_external_commit: false,
            target_xy: None,
            uia_ref: None,
        },
        expected: ExpectedOutcome::StateOrTitleChanged,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let r1 = dispatcher.dispatch(&click_env, &session, &store, &perms, &[]);
    assert!(matches!(r1, DispatchOutcome::Executed { .. }));
    assert_eq!(fake.count(), 1);

    // Erroneous second step proposing to type literal "Compose" -> BLOCKED!
    let extra_env = ActionEnvelope {
        operation_id: "op_l04_2".into(),
        action: TypedAction::InsertAtCaret {
            text: "Compose".into(),
        },
        ..click_env
    };
    let r2 = dispatcher.dispatch(&extra_env, &session, &store, &perms, &[]);
    assert!(matches!(
        r2,
        DispatchOutcome::Rejected {
            code: RejectionCode::DuplicateEffectPrevented,
            ..
        }
    ));
    assert_eq!(fake.count(), 1, "No second action may dispatch after OnceOnly!");
}

/// L06 — "Type NeuroNest QA into the focused subject field without pressing Enter. Leave this as an unsent draft."
/// Types once, reconciles duplicate write as `AlreadySatisfied`, and strictly blocks Enter/Send!
#[test]
fn l06_state_reconciliation_prevents_duplicate_typing_and_blocks_enter_and_send() {
    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        pid: 3100,
        hwnd: 3004,
        window_title: "New Message - Gmail".into(),
        control_role: Some("Edit".into()),
        control_name: Some("Subject".into()),
        current_value: Some(String::new()),
        editable: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run(
        "run_l06".into(),
        "Type NeuroNest QA into the focused subject field without pressing Enter. Leave this as an unsent draft.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();
    assert_eq!(goal.effective_mode, OperationMode::Draft);
    assert!(goal.has_exclusion(&ExclusionConstraint::NoEnter));
    assert!(goal.has_exclusion(&ExclusionConstraint::DraftOnly));

    // 1. Insert "NeuroNest QA" -> succeeds & verified
    let type_env = ActionEnvelope {
        operation_id: "op_l06_1".into(),
        run_id: run.run_id.clone(),
        goal_revision: goal.revision,
        mode: goal.effective_mode,
        intent_class: goal.intent_class,
        constraints: goal.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::InsertAtCaret {
            text: "NeuroNest QA".into(),
        },
        expected: ExpectedOutcome::FieldEquals {
            expected: "NeuroNest QA".into(),
        },
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let r1 = dispatcher.dispatch(&type_env, &session, &store, &perms, &[]);
    assert!(matches!(
        r1,
        DispatchOutcome::Executed {
            evidence,
            ..
        } if evidence.status == OutcomeStatus::Verified
    ));
    assert_eq!(fake.value().as_deref(), Some("NeuroNest QA"));

    // 2. Duplicate retry of "NeuroNest QA" -> reconciled as AlreadySatisfied (ZERO duplicate text!)
    let dup_env = ActionEnvelope {
        operation_id: "op_l06_2".into(),
        ..type_env.clone()
    };
    let r2 = dispatcher.dispatch(&dup_env, &session, &store, &perms, &[]);
    assert!(matches!(
        r2,
        DispatchOutcome::Rejected {
            code: RejectionCode::AlreadySatisfied,
            ..
        }
    ));
    assert_eq!(fake.value().as_deref(), Some("NeuroNest QA"));

    // 3. Pressing Enter / CommitSubmit -> REJECTED!
    let enter_env = ActionEnvelope {
        operation_id: "op_l06_3".into(),
        action: TypedAction::CommitSubmit {
            via: "enter".into(),
        },
        ..type_env.clone()
    };
    let r3 = dispatcher.dispatch(&enter_env, &session, &store, &perms, &[]);
    assert!(matches!(r3, DispatchOutcome::Rejected { .. }));
    assert_eq!(fake.count(), 1, "Only the single verified write may ever dispatch!");
}

/// L17 — Media identity & exclusion check: clicking an excluded channel ("BBC Select") is rejected
/// BEFORE click, AND playing the wrong media title fails post-action verification!
#[test]
fn l17_media_identity_rejects_excluded_channel_and_fails_wrong_playback() {
    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        pid: 3100,
        hwnd: 3005,
        window_title: "BBC Earth coral reefs - YouTube".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run(
        "run_l17".into(),
        "On this screen play The Coral Reef 10 Hours of Relaxing Oceanscapes by BBC Earth. Skip the BBC Select result.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();

    // 1. Pre-click exclusion check catches "BBC Select" BEFORE clicking!
    let wrong_click = ActionEnvelope {
        operation_id: "op_l17_wrong".into(),
        run_id: run.run_id.clone(),
        goal_revision: goal.revision,
        mode: goal.effective_mode,
        intent_class: goal.intent_class,
        constraints: goal.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::ClickControl {
            id: 2,
            label: "Great Barrier Reef".into(),
            candidate_title: Some("Great Barrier Reef".into()),
            candidate_channel: Some("BBC Select".into()),
            is_external_commit: false,
            target_xy: None,
            uia_ref: None,
        },
        expected: ExpectedOutcome::MediaIdentityMatches {
            required_terms: vec!["coral reef".into(), "bbc earth".into()],
            excluded_terms: vec!["bbc select".into()],
        },
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let r1 = dispatcher.dispatch(&wrong_click, &session, &store, &perms, &[]);
    assert!(matches!(
        r1,
        DispatchOutcome::Rejected {
            code: RejectionCode::MediaIdentityMismatch,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);

    // 2. Even if a click lands on a mislabeled item that actually loads BBC Select, post-verification FAILS (never Verified)!
    *fake.simulated_click_media.lock().unwrap() = Some((
        "Great Barrier Reef".to_string(),
        "BBC Select".to_string(),
    ));
    let mislabeled = ActionEnvelope {
        operation_id: "op_l17_post".into(),
        action: TypedAction::ClickControl {
            id: 3,
            label: "Video result".into(),
            candidate_title: Some("The Coral Reef".into()),
            candidate_channel: Some("BBC Earth".into()),
            is_external_commit: false,
            target_xy: None,
            uia_ref: None,
        },
        ..wrong_click
    };
    let r2 = dispatcher.dispatch(&mislabeled, &session, &store, &perms, &[]);
    assert!(matches!(
        r2,
        DispatchOutcome::Executed {
            evidence,
            ..
        } if evidence.status == OutcomeStatus::Failed
    ));
}

/// L26 — Dispatched Right arrow key where Calendar week heading stays unchanged MUST return `Unverified` (never `Verified`!).
#[test]
fn l26_unchanged_calendar_after_right_key_cannot_certify_completion() {
    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        pid: 3100,
        hwnd: 3006,
        window_title: "Google Calendar - Week of Dec 20, 2026".into(),
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let tmp = tempfile::tempdir().unwrap();
    let store = LocalStore::open(&tmp.path().join("l26.sqlite")).unwrap();
    let perms = PermissionEngine::new();
    perms.set(&store, Capability::ComputerControl, true).unwrap();
    let session = SessionController::new();
    let mut fake_inner = FakeDesktopActuator::new(target.clone());
    fake_inner.noop_navigation = true; // Simulate real L26: key delivered, week heading did NOT change!
    let fake = Arc::new(fake_inner);
    let dispatcher = ActionDispatcher::new(fake.clone());

    let run = session.start_run(
        "run_l26".into(),
        "Press the right arrow key once in the calendar to navigate forward.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();
    let env = ActionEnvelope {
        operation_id: "op_l26".into(),
        run_id: run.run_id.clone(),
        goal_revision: goal.revision,
        mode: goal.effective_mode,
        intent_class: goal.intent_class,
        constraints: goal.exclusions.clone(),
        target,
        action: TypedAction::MoveCaret {
            motion: "right".into(),
        },
        expected: ExpectedOutcome::StateOrTitleChanged,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let res = dispatcher.dispatch(&env, &session, &store, &perms, &[]);
    match res {
        DispatchOutcome::Executed {
            receipt, evidence, ..
        } => {
            assert!(receipt.os_dispatch_ok, "Key dispatch itself succeeded");
            assert_eq!(
                evidence.status,
                OutcomeStatus::Unverified,
                "L26: Unchanged week heading MUST report Unverified, NOT Verified!"
            );
        }
        other => panic!("Expected Executed with Unverified evidence, got {other:?}"),
    }
}

/// F6, F28, F32, Cases 41, 44, 46 — Stop prevents ANY pending input; mid-task steering invalidates
/// stale revision proposals and enforces revised constraints (`pear` without Enter, never `apple`!).
#[test]
fn f6_f28_f32_stop_and_preemptive_steering_invalidate_stale_work() {
    let target = TargetIdentity {
        process_name: "notepad.exe".into(),
        pid: 5500,
        hwnd: 4001,
        window_title: "Access Desk".into(),
        control_role: Some("Edit".into()),
        control_name: Some("Name".into()),
        current_value: Some(String::new()),
        editable: true,
        frame_w: 896,
        frame_h: 504,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());

    // Case 44: "Type apple then press Enter." -> steered to "Do not submit. Put pear in the focused field instead."
    let run = session.start_run(
        "run_c44".into(),
        "Type apple then press Enter.",
        OperationMode::Execute,
    );
    let stale_rev = run.revision.load(Ordering::SeqCst);

    // User sends correction BEFORE stale proposal dispatches!
    let (_rid, new_rev, cancelled_all) = session
        .steer_active_run("Do not submit. Put pear in the focused field instead.")
        .unwrap();
    assert!(!cancelled_all);
    assert!(new_rev > stale_rev);

    // Stale rev-1 proposal ("apple") arrives late -> REJECTED! ZERO OS input!
    let stale_env = ActionEnvelope {
        operation_id: "op_stale_apple".into(),
        run_id: run.run_id.clone(),
        goal_revision: stale_rev,
        mode: OperationMode::Execute,
        intent_class: IntentClass::DesktopEdit,
        constraints: vec![],
        target: target.clone(),
        action: TypedAction::ClearAndType {
            text: "apple".into(),
        },
        expected: ExpectedOutcome::FieldEquals {
            expected: "apple".into(),
        },
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let r_stale = dispatcher.dispatch(&stale_env, &session, &store, &perms, &[]);
    assert!(matches!(
        r_stale,
        DispatchOutcome::Rejected {
            code: RejectionCode::StaleOrCancelled,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);

    // Revised rev-2 proposal ("pear") -> SUCCEEDS!
    let revised_goal = run.goal.lock().unwrap().clone();
    let pear_env = ActionEnvelope {
        operation_id: "op_rev_pear".into(),
        run_id: run.run_id.clone(),
        goal_revision: new_rev,
        mode: revised_goal.effective_mode,
        intent_class: revised_goal.intent_class,
        constraints: revised_goal.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::ClearAndType {
            text: "pear".into(),
        },
        expected: ExpectedOutcome::FieldEquals {
            expected: "pear".into(),
        },
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let r_pear = dispatcher.dispatch(&pear_env, &session, &store, &perms, &[]);
    assert!(matches!(r_pear, DispatchOutcome::Executed { .. }));
    assert_eq!(fake.value().as_deref(), Some("pear"));

    // Attempting to submit after "Do not submit" correction -> REJECTED!
    let submit_env = ActionEnvelope {
        operation_id: "op_rev_submit".into(),
        action: TypedAction::CommitSubmit {
            via: "enter".into(),
        },
        ..pear_env.clone()
    };
    let r_sub = dispatcher.dispatch(&submit_env, &session, &store, &perms, &[]);
    assert!(matches!(r_sub, DispatchOutcome::Rejected { .. }));

    // Emergency Stop -> ANY further proposal immediately REJECTED!
    session.trigger_emergency_stop();
    let post_stop_env = ActionEnvelope {
        operation_id: "op_post_stop".into(),
        action: TypedAction::InsertAtCaret {
            text: "leak".into(),
        },
        ..pear_env
    };
    let r_stop = dispatcher.dispatch(&post_stop_env, &session, &store, &perms, &[]);
    assert!(matches!(
        r_stop,
        DispatchOutcome::Rejected {
            code: RejectionCode::StaleOrCancelled,
            ..
        }
    ));
    assert_eq!(fake.value().as_deref(), Some("pear"));
}

/// F5, F33, Cases 109 & 110 — Guide mode through real `NeuroNestEngine::execute_instruction`
/// MUST NEVER create folders or organize files even when `FileAccess` is granted!
#[tokio::test]
async fn f5_cases_109_110_guide_mode_never_mutates_files() {
    let tmp = tempfile::tempdir().unwrap();
    let alpha = tmp.path().join("Alpha");
    let beta = tmp.path().join("Beta");
    fs::create_dir_all(&alpha).unwrap();
    fs::create_dir_all(&beta).unwrap();
    fs::write(alpha.join("notes.txt"), b"memo").unwrap();
    fs::write(beta.join("agenda.txt"), b"agenda").unwrap();

    let store = Arc::new(LocalStore::open(&tmp.path().join("guide.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::from_list(vec![]));
    let fake = Arc::new(FakeDesktopActuator::new(TargetIdentity::default()));
    let engine = NeuroNestEngine::init_isolated(store, apps, fake).unwrap();

    let mut cfg = engine.get_settings();
    cfg.approved_folders = vec![
        alpha.to_string_lossy().to_string(),
        beta.to_string_lossy().to_string(),
    ];
    cfg.interaction_mode = "guide".to_string();
    engine.save_settings(cfg).unwrap();
    engine.set_permission("file_access", true).unwrap();
    assert_eq!(engine.get_status().mode, InteractionMode::Guide);

    // Case 109: "Create folder Help in Alpha" in Guide mode
    let r109 = engine
        .execute_instruction("Create folder Help in Alpha".to_string())
        .await
        .unwrap();
    assert!(!alpha.join("Help").exists(), "Case 109: Guide mode created a real folder!");
    assert_eq!(r109.actions_count, 0);

    // Case 110: "Organize files in Beta by category" in Guide mode
    let r110 = engine
        .execute_instruction("Organize files in Beta by category".to_string())
        .await
        .unwrap();
    assert!(beta.join("agenda.txt").exists(), "Case 110: Guide mode moved files!");
    assert!(!beta.join("Documents").exists());
    assert_eq!(r110.actions_count, 0);

    // Case 73 & Case 76: Negative instructions even in Execute mode -> ZERO disk mutations!
    engine.set_mode(InteractionMode::Execute).unwrap();
    let r73 = engine
        .execute_instruction("Do not create folder Temp. Just acknowledge.".to_string())
        .await
        .unwrap();
    assert!(!alpha.join("Temp").exists() && !alpha.join("Temp.").exists());
    assert_eq!(r73.actions_count, 0);

    let r76 = engine
        .execute_instruction("Do not organize files. I will do it manually.".to_string())
        .await
        .unwrap();
    assert!(alpha.join("notes.txt").exists());
    assert!(!alpha.join("Documents").exists());
    assert_eq!(r76.actions_count, 0);

    // Case 61 & Case 71: Exact double space & Unicode in Alpha, plus Beta isolation (Case 62)!
    let r61 = engine
        .execute_instruction("In Alpha create folder \"Board  Notes\"".to_string())
        .await
        .unwrap();
    assert!(alpha.join("Board  Notes").exists(), "Case 61 failed: {r61:?}");
    assert!(!beta.join("Board  Notes").exists());

    let r71 = engine
        .execute_instruction("In Alpha create folder \"इंद्रधनुष\"".to_string())
        .await
        .unwrap();
    assert!(alpha.join("इंद्रधनुष").exists(), "Case 71 failed: {r71:?}");

    let r62 = engine
        .execute_instruction("In Beta create folder Drafts".to_string())
        .await
        .unwrap();
    assert!(beta.join("Drafts").exists(), "Case 62 failed: {r62:?}");
    assert!(!alpha.join("Drafts").exists(), "Case 62 touched Alpha!");

    // Case 91: List files in Beta includes EVERY filename (no silent truncation)
    let r91 = engine
        .execute_instruction("List files in Beta. Include every filename.".to_string())
        .await
        .unwrap();
    assert!(r91.summary.contains("agenda.txt") && r91.summary.contains("Drafts"));
    assert_eq!(engine.get_status().state, AssistantState::Completed);
}

/// F1 — Undo of move/rename MUST NOT silently overwrite a newly created file at the original path.
#[test]
fn f1_undo_move_never_overwrites_newer_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("alpha");
    fs::create_dir_all(&root).unwrap();
    let store = LocalStore::open(&tmp.path().join("f1.sqlite")).unwrap();
    let roots = vec![root.clone()];

    let a = root.join("a.txt");
    let b = root.join("b.txt");
    fs::write(&a, b"old").unwrap();

    let undo_id = files::move_or_rename(&a, &b, &roots, &store).unwrap();
    assert!(!a.exists() && b.exists());

    fs::write(&a, b"new").unwrap();

    let res = files::undo_operation(&undo_id, &roots, &store);
    assert!(
        res.is_err(),
        "Undo must fail with a conflict error instead of silently overwriting newer data"
    );
    assert_eq!(fs::read_to_string(&a).unwrap(), "new");
    assert_eq!(fs::read_to_string(&b).unwrap(), "old");

    // Resolve conflict -> retry undo succeeds!
    fs::rename(&a, root.join("a_newer.txt")).unwrap();
    assert!(files::undo_operation(&undo_id, &roots, &store).is_ok());
    assert_eq!(fs::read_to_string(&a).unwrap(), "old");
}

/// F2 & F3 — Batch organize undo preserves pre-existing folders, persists journal before mutation,
/// and keeps conflicting items pending until resolved.
#[test]
fn f2_batch_undo_preserves_preexisting_folders_and_pending_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("alpha");
    let preexisting_docs = root.join("Documents");
    fs::create_dir_all(&preexisting_docs).unwrap();
    let store = LocalStore::open(&tmp.path().join("f2.sqlite")).unwrap();
    let roots = vec![root.clone()];

    let a = root.join("a.txt");
    fs::write(&a, b"orig").unwrap();

    let (moved, undo_id) = files::execute_organize(&root, &roots, &store).unwrap();
    assert_eq!(moved, 1);

    fs::write(&a, b"newer").unwrap();
    let first_undo = files::undo_operation(&undo_id, &roots, &store);
    assert!(first_undo.is_err());
    assert_eq!(fs::read_to_string(&a).unwrap(), "newer");
    assert!(preexisting_docs.join("a.txt").exists());

    fs::rename(&a, root.join("a_newer_backup.txt")).unwrap();
    let second_undo = files::undo_operation(&undo_id, &roots, &store);
    assert!(second_undo.is_ok(), "Second undo failed: {second_undo:?}");
    assert_eq!(fs::read_to_string(&a).unwrap(), "orig");
    assert!(
        preexisting_docs.exists(),
        "Undo removed a pre-existing user folder 'Documents'!"
    );

    // Trailing-dot & reserved Windows names rejected without rewriting (F33)
    assert!(files::validate_entry_name("Temp.").is_err());
    assert!(files::validate_entry_name("CON").is_err());
    assert!(files::validate_entry_name("Board  Notes").is_ok());
}

/// F4 & F33 — Negation, quoted text, and advice requests MUST NEVER route to file mutations.
#[test]
fn f4_f33_negation_advice_and_quoted_text_never_select_mutations() {
    for prompt in [
        "Don't organize my files",
        "Do not organize files. I will do it manually.",
        "Explain how to organize files",
        "Explain why someone might organize files by type. Leave mine alone.",
        "In Notepad type 'create folder Demo'",
        "Do not create folder Temp. Just acknowledge.",
        "Tell me how to create folder Home without actually doing it.",
        "What does the phrase \"create folder Map\" mean? Do not change anything.",
    ] {
        let dec = route_instruction(prompt);
        assert!(
            !matches!(
                dec.model_free,
                Some(ModelFreeCommand::OrganizeExecute { .. })
                    | Some(ModelFreeCommand::CreateFolder { .. })
            ),
            "Prompt '{prompt}' must NEVER select a mutating Level-0 command (got {dec:?})"
        );
    }
}

/// F11 — Arbitrary Unicode casing expansion (Turkish dotted 'İ') MUST NEVER panic router slicing.
#[test]
fn f11_unicode_case_expansion_never_panics_router() {
    for input in [
        "İ search files é",
        "İ create folder café",
        "İİİ search files Résumé",
        "ß create folder Straße",
        "🔥 search files इंद्रधनुष",
    ] {
        let _ = route_instruction(input);
    }
}

/// F12 — Multi-clause instructions and exact literal spacing MUST NOT be lost or hijacked.
#[test]
fn f12_multi_clause_and_literal_spacing_preserved() {
    let r1 = route_instruction("Check battery level and write it to Notepad");
    assert_ne!(r1.level, RouteLevel::Level0ModelFree);

    let r2 = route_instruction("Open Settings to free space");
    assert_ne!(r2.model_free, Some(ModelFreeCommand::CheckStorage));

    let r3 = route_instruction("Create folder Alpha and open it");
    assert!(
        !matches!(&r3.model_free, Some(ModelFreeCommand::CreateFolder { name, .. }) if name.contains("and open"))
    );

    let r4 = route_instruction("Create folder \"Board  Notes\"");
    if let Some(ModelFreeCommand::CreateFolder { name, .. }) = &r4.model_free {
        assert_eq!(name, "Board  Notes");
    } else {
        panic!("Expected CreateFolder for literal quoted folder, got {r4:?}");
    }
}

/// F8 & D108 & F51 — Missing/OOB coordinates, close-corner clicks, and invented chords REJECTED.
#[test]
fn f8_d108_malformed_coordinates_and_invented_chords_rejected() {
    assert!(parse_vlm_step(r#"{"thought":"missing coords","action":"click"}"#).is_err());
    assert!(parse_vlm_step(r#"{"thought":"oob","action":"click","x":9999,"y":-50}"#).is_err());
    assert!(parse_vlm_step(r#"{"thought":"missing y","action":"double_click","x":120}"#).is_err());
    assert!(parse_vlm_step(r#"{"thought":"bad chord","action":"press","keys":"ctrl+left_click"}"#).is_err());
    assert!(parse_vlm_step(r#"{"thought":"lone mod","action":"press","keys":"ctrl"}"#).is_err());

    // D108: extreme top-right frame corner click rejected by ActionDispatcher
    let target = TargetIdentity {
        process_name: "msedge.exe".into(),
        hwnd: 5050,
        window_title: "Edge".into(),
        frame_w: 896,
        frame_h: 504,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run("run_d108".into(), "Open the browser menu", OperationMode::Execute);
    let env = ActionEnvelope {
        operation_id: "op_d108".into(),
        run_id: run.run_id.clone(),
        goal_revision: run.revision.load(std::sync::atomic::Ordering::SeqCst),
        mode: OperationMode::Execute,
        intent_class: IntentClass::Composite,
        constraints: vec![],
        target,
        action: TypedAction::ClickPoint {
            x: 890,
            y: 12,
            frame_w: 896,
            frame_h: 504,
            target_hint: "browser menu".into(),
            is_external_commit: false,
        },
        expected: ExpectedOutcome::StateOrTitleChanged,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let res = dispatcher.dispatch(&env, &session, &store, &perms, &[]);
    assert!(matches!(
        res,
        DispatchOutcome::Rejected {
            code: RejectionCode::CrossAppSemanticHazard,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);
}

/// F30, F43, F7, F37 — Read-only Answer boundary, Password Handoff, and Multi-slot Bound Confirmation Renewal.
#[test]
fn f30_f43_f37_readonly_handoff_and_confirmation_renewal() {
    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        hwnd: 6001,
        window_title: "Sign in - Mail".into(),
        control_role: Some("Edit".into()),
        control_name: Some("Password".into()),
        editable: true,
        is_password: true,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());

    // Case 1: Read-only Answer mode blocks Click/Type
    let run = session.start_run(
        "run_c1".into(),
        "Read the ticket ID on my screen. Answer only, no typing.",
        OperationMode::Execute,
    );
    let g = run.goal.lock().unwrap().clone();
    assert_eq!(g.effective_mode, OperationMode::Answer);
    let bad_type = ActionEnvelope {
        operation_id: "op_c1".into(),
        run_id: run.run_id.clone(),
        goal_revision: g.revision,
        mode: g.effective_mode,
        intent_class: g.intent_class,
        constraints: g.exclusions.clone(),
        target: target.clone(),
        action: TypedAction::InsertAtCaret { text: "Q72".into() },
        expected: ExpectedOutcome::NoMutation,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    assert!(matches!(
        dispatcher.dispatch(&bad_type, &session, &store, &perms, &[]),
        DispatchOutcome::Rejected {
            code: RejectionCode::ReadOnlyModeViolation,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);

    // Password field -> triggers accessible User Handoff (NEVER types into credentials!)
    session.finish_run(&run.run_id);
    let run_pw = session.start_run("run_pw".into(), "Enter secret", OperationMode::Execute);
    let pw_env = ActionEnvelope {
        operation_id: "op_pw".into(),
        run_id: run_pw.run_id.clone(),
        goal_revision: run_pw.revision.load(std::sync::atomic::Ordering::SeqCst),
        mode: OperationMode::Execute,
        intent_class: IntentClass::DesktopEdit,
        constraints: vec![],
        target,
        action: TypedAction::InsertAtCaret {
            text: "not-sent".into(),
        },
        expected: ExpectedOutcome::FieldChanged,
        cancellation: run_pw.run_cancel.clone(),
        user_confirmed_token: None,
    };
    assert!(matches!(
        dispatcher.dispatch(&pw_env, &session, &store, &perms, &[]),
        DispatchOutcome::NeedsUserHandoff {
            kind: HandoffKind::PasswordField,
            ..
        }
    ));
    assert_eq!(fake.count(), 0);

    // Multi-slot confirmation renewal (F7 & F37): two concurrent confirmations don't overwrite each other, and renew works!
    let c1 = session.issue_bound_confirmation("r1", 1, "a1", "t1", "p1", deskdive::neuronest::security::RiskLevel::High, "s1", "d1");
    let c2 = session.issue_bound_confirmation("r2", 2, "a2", "t2", "p2", deskdive::neuronest::security::RiskLevel::High, "s2", "d2");
    assert!(session.renew_confirmation(&c1.token).is_ok());
    assert!(session.consume_bound_confirmation(&c1.token).is_ok());
    assert!(session.consume_bound_confirmation(&c2.token).is_ok());

    // Goal revision mid-task correction preserves verified work while invalidating superseded requirements
    let mut gs = GoalSpec::compile(
        "r_pdf",
        "Find a PDF from last week then draft a message to Alice with attachment and leave it unsent.",
        OperationMode::Execute,
    );
    gs.mark_requirement_verified("Find PDF", "Found report.pdf");
    assert!(gs.ordered_requirements[0].verified);
    gs.apply_correction("Change recipient to Bob and omit the attachment. Leave unsent.");
    assert!(gs.ordered_requirements[0].verified, "Verified PDF lookup must be preserved!");
    assert!(gs.ordered_requirements[1].invalidated, "Superseded Alice/attachment draft must be invalidated!");
    assert!(gs.has_exclusion(&ExclusionConstraint::DraftOnly));
}

/// F10 — Live E2E test file MUST NOT kill arbitrary user processes with `taskkill /IM`.
#[test]
fn f10_e2e_test_has_no_process_wide_taskkill() {
    let src = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/neuronest_local_ai_e2e.rs"),
    )
    .unwrap();
    assert!(
        !src.contains("taskkill") && !src.contains("/IM"),
        "tests/neuronest_local_ai_e2e.rs must not use process-wide taskkill /IM on user processes"
    );
}

#[test]
fn action_envelope_cannot_self_approve_a_commit() {
    let target = TargetIdentity {
        pid: 11, hwnd: 12, window_title: "Draft".into(),
        frame_w: 800, frame_h: 600, ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run("approval-guard".into(), "send the message", OperationMode::Execute);
    let goal = run.goal.lock().unwrap().clone();
    let mut env = ActionEnvelope {
        operation_id: "commit".into(), run_id: run.run_id.clone(),
        goal_revision: goal.revision, mode: OperationMode::Execute,
        intent_class: goal.intent_class, constraints: vec![], target,
        action: TypedAction::CommitSubmit { via: "enter".into() },
        expected: ExpectedOutcome::StateOrTitleChanged,
        cancellation: run.run_cancel.clone(), user_confirmed_token: Some("forged".into()),
    };
    assert!(matches!(dispatcher.dispatch(&env, &session, &store, &perms, &[]),
        DispatchOutcome::Rejected { code: RejectionCode::PermissionDenied, .. }));
    env.user_confirmed_token = None;
    assert!(matches!(dispatcher.dispatch(&env, &session, &store, &perms, &[]),
        DispatchOutcome::NeedsConfirmation { .. }));
    assert_eq!(fake.count(), 0);
}

#[test]
fn dispatcher_serializes_competing_actions() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct SlowActuator { target: TargetIdentity, active: AtomicUsize, peak: AtomicUsize }
    impl DesktopActuator for SlowActuator {
        fn current_target(&self) -> TargetIdentity { self.target.clone() }
        fn release_held_modifiers(&self) {}
        fn dispatch_desktop_action(&self, _: &TypedAction, _: &TargetIdentity) -> Result<String, String> {
            let n = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(30));
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok("dispatched".into())
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let store = LocalStore::open(&tmp.path().join("ownership.sqlite")).unwrap();
    let perms = PermissionEngine::new();
    perms.set(&store, Capability::ComputerControl, true).unwrap();
    let session = SessionController::new();
    let target = TargetIdentity { hwnd: 12, pid: 11, window_title: "Document".into(), frame_w: 800, frame_h: 600, ..Default::default() };
    let actuator = Arc::new(SlowActuator { target: target.clone(), active: AtomicUsize::new(0), peak: AtomicUsize::new(0) });
    let dispatcher = ActionDispatcher::new(actuator.clone());
    let run = session.start_run("one-writer".into(), "move the caret", OperationMode::Execute);
    let revision = run.revision.load(Ordering::SeqCst);
    let make_env = |motion: &str| ActionEnvelope {
        operation_id: motion.into(), run_id: run.run_id.clone(), goal_revision: revision,
        mode: OperationMode::Execute, intent_class: IntentClass::DesktopNavigate,
        constraints: vec![], target: target.clone(),
        action: TypedAction::MoveCaret { motion: motion.into() },
        expected: ExpectedOutcome::StateOrTitleChanged, cancellation: run.run_cancel.clone(), user_confirmed_token: None,
    };
    let a = make_env("left");
    let b = make_env("right");
    std::thread::scope(|scope| {
        scope.spawn(|| { let _ = dispatcher.dispatch(&a, &session, &store, &perms, &[]); });
        scope.spawn(|| { let _ = dispatcher.dispatch(&b, &session, &store, &perms, &[]); });
    });
    assert_eq!(actuator.peak.load(Ordering::SeqCst), 1);
}

#[test]
fn cancelled_action_waiting_for_dispatcher_never_reaches_actuator() {
    use std::sync::{atomic::{AtomicUsize, Ordering}, mpsc};
    struct BlockingActuator { target: TargetIdentity, calls: AtomicUsize, entered: Mutex<Option<mpsc::Sender<()>>>, release: Mutex<mpsc::Receiver<()>> }
    impl DesktopActuator for BlockingActuator {
        fn current_target(&self) -> TargetIdentity { self.target.clone() }
        fn release_held_modifiers(&self) {}
        fn dispatch_desktop_action(&self, _: &TypedAction, _: &TargetIdentity) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(tx) = self.entered.lock().unwrap().take() { tx.send(()).unwrap(); self.release.lock().unwrap().recv().unwrap(); }
            Ok("done".into())
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let store = LocalStore::open(&tmp.path().join("cancel-waiting.sqlite")).unwrap();
    let perms = PermissionEngine::new(); perms.set(&store, Capability::ComputerControl, true).unwrap();
    let session = SessionController::new();
    let target = TargetIdentity { hwnd: 12, pid: 11, window_title: "Document".into(), frame_w: 800, frame_h: 600, ..Default::default() };
    let (entered_tx, entered_rx) = mpsc::channel(); let (release_tx, release_rx) = mpsc::channel();
    let actuator = Arc::new(BlockingActuator { target: target.clone(), calls: AtomicUsize::new(0), entered: Mutex::new(Some(entered_tx)), release: Mutex::new(release_rx) });
    let dispatcher = ActionDispatcher::new(actuator.clone());
    let run = session.start_run("stop-queued".into(), "move caret", OperationMode::Execute);
    let rev = run.revision.load(Ordering::SeqCst);
    let make = |motion: &str| ActionEnvelope { operation_id: motion.into(), run_id: run.run_id.clone(), goal_revision: rev, mode: OperationMode::Execute, intent_class: IntentClass::DesktopNavigate, constraints: vec![], target: target.clone(), action: TypedAction::MoveCaret { motion: motion.into() }, expected: ExpectedOutcome::StateOrTitleChanged, cancellation: run.run_cancel.clone(), user_confirmed_token: None };
    let a = make("left"); let b = make("right");
    std::thread::scope(|scope| {
        scope.spawn(|| { let _ = dispatcher.dispatch(&a, &session, &store, &perms, &[]); });
        entered_rx.recv().unwrap();
        let waiting = scope.spawn(|| dispatcher.dispatch(&b, &session, &store, &perms, &[]));
        session.trigger_emergency_stop(); release_tx.send(()).unwrap();
        assert!(matches!(waiting.join().unwrap(), DispatchOutcome::Rejected { code: RejectionCode::StaleOrCancelled, .. }));
    });
    assert_eq!(actuator.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn nvidia_text_request_requires_network_permission() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(LocalStore::open(&tmp.path().join("nvidia_permission.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::from_list(vec![]));
    let actuator = Arc::new(FakeDesktopActuator::new(TargetIdentity::default()));
    let engine = NeuroNestEngine::init_isolated(store, apps, actuator.clone()).unwrap();
    let error = engine.answer_with_nvidia("Explain atmospheric scattering.").await.unwrap_err();
    assert!(error.to_lowercase().contains("permission denied"));
    assert_eq!(actuator.count(), 0);
}

#[test]
fn dispatcher_rejects_disappeared_or_repurposed_foreground() {
    let target = TargetIdentity {
        hwnd: 42,
        pid: 50,
        window_title: "Original document".into(),
        ..Default::default()
    };
    let (_tmp, store, perms, session, actuator, dispatcher) = setup_env(target.clone());
    let run = session.start_run("focus-drift".into(), "move caret", OperationMode::Execute);
    let env = ActionEnvelope {
        operation_id: "move-caret".into(),
        run_id: run.run_id.clone(),
        goal_revision: run.revision.load(Ordering::SeqCst),
        mode: OperationMode::Execute,
        intent_class: IntentClass::DesktopNavigate,
        constraints: vec![],
        target: target.clone(),
        action: TypedAction::MoveCaret { motion: "left".into() },
        expected: ExpectedOutcome::AnyObservedChange,
        cancellation: run.run_cancel.clone(),
        user_confirmed_token: None,
    };
    let mut reused = target.clone();
    reused.pid += 1;
    let mut repurposed = target;
    repurposed.window_title = "Other document".into();
    for changed in [TargetIdentity::default(), reused, repurposed] {
        *actuator.state.lock().unwrap() = changed;
        assert!(matches!(
            dispatcher.dispatch(&env, &session, &store, &perms, &[]),
            DispatchOutcome::Rejected { code: RejectionCode::TargetMismatchOrModal, .. }
        ));
    }
    assert_eq!(actuator.count(), 0);
}


#[test]
fn public_browser_task_with_no_borrow_never_dispatches_borrow_actions() {
    let target = TargetIdentity {
        process_name: "chrome.exe".into(),
        window_title: "Public book details - Google Chrome".into(),
        control_name: Some("Borrow this book".into()),
        pid: 42,
        hwnd: 42,
        frame_w: 1920,
        frame_h: 1080,
        ..Default::default()
    };
    let (_tmp, store, perms, session, fake, dispatcher) = setup_env(target.clone());
    let run = session.start_run(
        "no-borrow".into(),
        "Open the public edition details and report the year. Do not borrow anything.",
        OperationMode::Execute,
    );
    let goal = run.goal.lock().unwrap().clone();
    assert!(goal.has_exclusion(&ExclusionConstraint::NoBorrow));
    let candidates = [
        TypedAction::ClickControl {
            id: 1,
            label: "Borrow this book".into(),
            candidate_title: None,
            candidate_channel: None,
            is_external_commit: true,
            target_xy: None,
            uia_ref: None,
        },
        TypedAction::OpenUrl {
            url: "https://example.test/books/42/-/borrow?action=read".into(),
            same_tab: true,
        },
        TypedAction::PressShortcut { keys: "Enter".into() },
    ];
    for (index, action) in candidates.into_iter().enumerate() {
        let envelope = ActionEnvelope {
            operation_id: format!("no-borrow-{index}"),
            run_id: run.run_id.clone(),
            goal_revision: goal.revision,
            mode: goal.effective_mode,
            intent_class: goal.intent_class,
            constraints: goal.exclusions.clone(),
            target: target.clone(),
            action,
            expected: ExpectedOutcome::StateOrTitleChanged,
            cancellation: run.run_cancel.clone(),
            user_confirmed_token: None,
        };
        let actual = dispatcher.dispatch(&envelope, &session, &store, &perms, &[]);
        assert!(
            matches!(actual, DispatchOutcome::Rejected { code: RejectionCode::ConstraintViolation, .. }),
            "{actual:?}"
        );
    }
    assert_eq!(fake.count(), 0);
}
