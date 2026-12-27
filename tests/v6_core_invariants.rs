//! Neuro V6 Pure Engineering Invariants & Concurrency/Policy Diagnostics (W01-W11).
//!
//! Strictly pure Rust unit/policy/state-machine diagnostics — ZERO HTML test pages,
//! ZERO mock websites, and NEVER substituted for real installed-application evidence.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use deskdive::neuronest::app_understanding::CapabilityInventory;
use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
use deskdive::neuronest::automation;
use deskdive::neuronest::compact_policy::{compact_action_gbnf, parse_compact_decision};
use deskdive::neuronest::documents::{verify_exact_value_reading, ExactReadVerdict};
use deskdive::neuronest::duplex::{
    classify_mid_task_intervention, ClauseGateVerdict, DispatchGateDecision, DuplexRaceController,
    InterventionKind, LocalAgreementTracker, StreamingClauseGate,
};
use deskdive::neuronest::files::{
    execute_conflict_aware_undo_move, move_file_with_undo_snapshot, ConflictUndoOutcome,
};
use deskdive::neuronest::overlay_bridge::{
    clear_overlay, resolve_numbered_control, set_numbered_controls, NumberedControlItem,
};
use deskdive::neuronest::skills_v5::{SkillRegistry, SkillStepTemplate};
use deskdive::neuronest::storage::{
    AppSettings, LocalStore, OperationJournalRecord, OperationJournalState, UserPreferenceRecord,
};
use deskdive::neuronest::task_contract::TaskContract;
use deskdive::neuronest::telemetry_v6;
use deskdive::neuronest::workflow_compiler::{
    contains_exact_whole_number, ArtifactDataType, DagValidationError, WorkflowGraph, WorkflowNode,
    WorkflowNodeKind, WriteSemantics,
};
use deskdive::neuronest::writing::{DraftBuffer, DraftSection};

#[test]
fn w02_malformed_dags_cannot_construct_validated_plan() {
    let cat = AppCatalog::from_list(vec![InstalledApp {
        name: "Calculator".into(),
        app_id: "calc.exe".into(),
    }]);
    let contract = TaskContract::compile(
        "w02-r1",
        "Calculate 12 + 30",
        "Calculate 12 + 30",
        &cat,
        &[],
        false,
        false,
    );
    // Valid plan succeeds
    let plan = WorkflowGraph::compile_and_validate("w02-r1", 1, "Calculate 12 + 30", &contract, &cat);
    assert!(plan.is_ok());

    // Cycle rejected
    let mut cyclic = plan.unwrap().into_graph();
    cyclic.nodes = vec![
        WorkflowNode {
            id: "a".into(),
            kind: WorkflowNodeKind::Extract,
            label: "A".into(),
            target_app: None,
            depends_on: vec!["b".into()],
            consumes_artifacts: vec![],
            produces_artifact: None,
            write_semantics: WriteSemantics::ReadOnly,
            irreversible: false,
            requires_confirmation: false,
            status: deskdive::neuronest::workflow_compiler::WorkflowNodeStatus::Pending,
            evidence: None,
        },
        WorkflowNode {
            id: "b".into(),
            kind: WorkflowNodeKind::Verify,
            label: "B".into(),
            target_app: None,
            depends_on: vec!["a".into()],
            consumes_artifacts: vec![],
            produces_artifact: None,
            write_semantics: WriteSemantics::ReadOnly,
            irreversible: false,
            requires_confirmation: false,
            status: deskdive::neuronest::workflow_compiler::WorkflowNodeStatus::Pending,
            evidence: None,
        },
    ];
    assert!(matches!(
        cyclic.into_validated(),
        Err(DagValidationError::CycleDetected(_))
    ));

    // Duplicate artifact producer rejected
    let dup_prod = WorkflowGraph {
        workflow_id: "wf-dup".into(),
        goal_revision: 1,
        original_instruction: "test".into(),
        is_cross_app: false,
        source_surface: None,
        destination_surface: None,
        target_filename: None,
        write_semantics: WriteSemantics::ReadOnly,
        transform_rule: None,
        arithmetic_expression: None,
        allowed_destinations: vec![],
        nodes: vec![
            WorkflowNode {
                id: "p1".into(),
                kind: WorkflowNodeKind::Extract,
                label: "p1".into(),
                target_app: None,
                depends_on: vec![],
                consumes_artifacts: vec![],
                produces_artifact: Some(("art1".into(), ArtifactDataType::Number)),
                write_semantics: WriteSemantics::ReadOnly,
                irreversible: false,
                requires_confirmation: false,
                status: deskdive::neuronest::workflow_compiler::WorkflowNodeStatus::Ready,
                evidence: None,
            },
            WorkflowNode {
                id: "p2".into(),
                kind: WorkflowNodeKind::Extract,
                label: "p2".into(),
                target_app: None,
                depends_on: vec!["p1".into()],
                consumes_artifacts: vec![],
                produces_artifact: Some(("art1".into(), ArtifactDataType::Number)),
                write_semantics: WriteSemantics::ReadOnly,
                irreversible: false,
                requires_confirmation: false,
                status: deskdive::neuronest::workflow_compiler::WorkflowNodeStatus::Pending,
                evidence: None,
            },
        ],
    };
    assert!(matches!(
        dup_prod.into_validated(),
        Err(DagValidationError::DuplicateArtifactProducer { .. })
    ));

    // Missing terminal Verify rejected
    let no_verify = WorkflowGraph {
        workflow_id: "wf-noverify".into(),
        goal_revision: 1,
        original_instruction: "test".into(),
        is_cross_app: false,
        source_surface: None,
        destination_surface: None,
        target_filename: None,
        write_semantics: WriteSemantics::ReadOnly,
        transform_rule: None,
        arithmetic_expression: None,
        allowed_destinations: vec![],
        nodes: vec![WorkflowNode {
            id: "o1".into(),
            kind: WorkflowNodeKind::Observe,
            label: "o1".into(),
            target_app: None,
            depends_on: vec![],
            consumes_artifacts: vec![],
            produces_artifact: None,
            write_semantics: WriteSemantics::ReadOnly,
            irreversible: false,
            requires_confirmation: false,
            status: deskdive::neuronest::workflow_compiler::WorkflowNodeStatus::Ready,
            evidence: None,
        }],
    };
    assert!(matches!(
        no_verify.into_validated(),
        Err(DagValidationError::MissingTerminalVerification)
    ));
}

#[test]
fn w03_persistent_op_journal_conflict_undo_and_takeover_defaults() {
    // New installs default pause_on_mouse_move = true (Appendix A TAKE-01)
    let def_settings = AppSettings::default();
    assert!(def_settings.pause_on_mouse_move);
    assert!(!def_settings.experimental_compact_policy);

    let tmp = std::env::temp_dir().join(format!("neuro_v6_w03_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let db = tmp.join("test.sqlite");
    let store = LocalStore::open(&db).unwrap();

    // Persistent operation journal records Issued -> listed as uncertain on restart!
    let op = OperationJournalRecord {
        logical_op_id: "op-save-1".into(),
        attempt_id: "att-1".into(),
        run_id: "run-1".into(),
        goal_revision: 1,
        operation_kind: "save_file".into(),
        destination_identity: "report.txt".into(),
        payload_sha256: "abc123".into(),
        state: OperationJournalState::Issued,
        evidence: String::new(),
        created_at: "2026-12-26T00:00:00Z".into(),
        updated_at: "2026-12-26T00:00:00Z".into(),
    };
    store.record_op_journal_transition(&op).unwrap();
    let uncertain = store.list_uncertain_operations().unwrap();
    assert_eq!(uncertain.len(), 1);
    assert_eq!(uncertain[0].logical_op_id, "op-save-1");

    // Conflict-aware undo (UNDO-01): refuses overwrite when file edited after move
    let src = tmp.join("a.txt");
    let dst = tmp.join("b.txt");
    std::fs::write(&src, "original content").unwrap();
    let roots = vec![tmp.clone()];
    let snap = move_file_with_undo_snapshot(&src, &dst, &roots, &store).unwrap();
    assert!(!src.exists() && dst.exists());

    // Edit dst -> undo MUST preserve edited file and return ConflictPreserved
    std::fs::write(&dst, "newer human edit").unwrap();
    let conflict = execute_conflict_aware_undo_move(&snap.undo_id, &roots, &store).unwrap();
    assert!(matches!(conflict, ConflictUndoOutcome::ConflictPreserved { .. }));
    assert!(dst.exists() && !src.exists());

    // Restore original content -> clean undo succeeds!
    std::fs::write(&dst, "original content").unwrap();
    let ok = execute_conflict_aware_undo_move(&snap.undo_id, &roots, &store).unwrap();
    assert!(matches!(ok, ConflictUndoOutcome::Restored { .. }));
    assert!(src.exists() && !dst.exists());

    // Clean up
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn w03_stop_gate_and_duplex_race_state_machine_invariants() {
    // Stress 250 deterministic interleavings of revision bumps, pause/resume, cancel & duplicate effect IDs
    let mut ctrl = DuplexRaceController::default();
    let mut state_seed: u64 = 0x5eed_cafe_1234;
    let next_u64 = |s: &mut u64| -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s
    };
    let mut committed: HashMap<String, usize> = HashMap::new();
    for step in 0..250 {
        let r = next_u64(&mut state_seed) % 7;
        match r {
            0 => {
                ctrl.pause();
                assert!(!ctrl.can_dispatch(ctrl.active_revision, &format!("op-{step}"), true));
            }
            1 => ctrl.resume(),
            2 => {
                let old_rev = ctrl.active_revision;
                let _new_rev = ctrl.bump_revision();
                // Stale revision proposal MUST NEVER be allowed to dispatch
                assert!(!ctrl.can_dispatch(old_rev, &format!("stale-{step}"), true));
            }
            3 => {
                let id = format!("eff-{}", step % 8);
                let cur = ctrl.active_revision;
                if matches!(
                    ctrl.try_commit_effect(cur, &id, true),
                    DispatchGateDecision::Allowed { .. }
                ) {
                    *committed.entry(id).or_insert(0) += 1;
                }
            }
            4 => {
                // Retry an already committed irreversible effect -> MUST fail
                if let Some((existing_id, _)) = committed.iter().next() {
                    let cur = ctrl.active_revision;
                    assert!(matches!(
                        ctrl.try_commit_effect(cur, existing_id, true),
                        DispatchGateDecision::RejectedDuplicateIrreversible { .. }
                            | DispatchGateDecision::RejectedState { .. }
                    ));
                }
            }
            _ => {}
        }
    }
    for (id, cnt) in &committed {
        assert_eq!(*cnt, 1, "Irreversible effect '{id}' committed {cnt} times!");
    }
    ctrl.cancel();
    assert!(!ctrl.can_dispatch(ctrl.active_revision, "post-cancel", true));

    // Verify OS input stop gate toggle cleanly
    automation::close_input_stop_gate();
    assert!(automation::is_input_stop_gate_closed());
    automation::open_input_stop_gate();
    assert!(!automation::is_input_stop_gate_closed());
}

#[test]
fn w05_w06_exact_read_calibration_and_whole_number_rejection() {
    // Rejects 157 when expecting 57
    assert!(!contains_exact_whole_number("157", "57"));
    assert!(!contains_exact_whole_number("Total is 570", "57"));
    assert!(!contains_exact_whole_number("57.50", "57"));
    assert!(contains_exact_whole_number("Total is 57", "57"));
    assert!(contains_exact_whole_number("57", "57"));

    // ExactReadVerdict catches HOLD-01 3FSLVL vs 3FSLVVL disagreement
    let conflict = verify_exact_value_reading(
        Some("3FSLVL"),
        "windows_media_ocr",
        Some("3FSLVVL"),
        "holo2_4b_vlm",
    );
    assert!(matches!(conflict, ExactReadVerdict::ConflictNeedsClarification { .. }));

    // Single uncalibrated visual source for short code is NEVER VerifiedExact
    let single = verify_exact_value_reading(Some("3FSLVL"), "holo2_4b_vlm", None, "ocr");
    assert!(matches!(
        single,
        ExactReadVerdict::UnverifiedSingleSource {
            needs_second_reading: true,
            ..
        }
    ));

    // Exact agreement -> VerifiedExact
    let agree = verify_exact_value_reading(Some("$207.40"), "uia", Some("$207.40"), "ocr");
    assert!(matches!(agree, ExactReadVerdict::VerifiedExact { .. }));
}

#[test]
fn w07_w08_w09_w10_w11_integrated_invariants() {
    // W07/W08: StopSpeaking is separate from Cancellation
    let d_tts = classify_mid_task_intervention("Stop speaking", true, false, false, false);
    assert_eq!(d_tts.kind, InterventionKind::StopSpeaking);
    assert!(!d_tts.interrupts_execution);

    // W08: StreamingClauseGate + LocalAgreementTracker veto mid-utterance correction
    let mut gate = StreamingClauseGate::default();
    let mut la = LocalAgreementTracker::default();
    let t0 = Instant::now();
    let _ = la.update("open calculator");
    let _ = la.update("open calculator actually open notepad");
    let verdict = gate.observe_partial("open calculator actually open notepad", t0 + Duration::from_millis(200));
    assert!(matches!(verdict, ClauseGateVerdict::Vetoed(_)));

    // W09: Numbered overlay invalidates on clear or window change
    let snap = set_numbered_controls(
        42,
        vec![NumberedControlItem {
            number: 1,
            label: "Save".into(),
            role: "button".into(),
            x: 10,
            y: 20,
            w: 40,
            h: 24,
        }],
    );
    assert!(resolve_numbered_control(1, 42, snap.generation).is_some());
    assert!(resolve_numbered_control(1, 99, snap.generation).is_none());
    clear_overlay();
    assert!(resolve_numbered_control(1, 42, snap.generation).is_none());

    // W09: DraftBuffer revision & single insert
    let mut dbuf = DraftBuffer::new(
        "d1",
        "Briefing",
        vec![DraftSection {
            heading: "S1".into(),
            body: "Fact A".into(),
        }],
        1,
    );
    dbuf.approve(1).unwrap();
    assert!(dbuf.consume_for_insertion(1).is_ok());
    assert!(dbuf.consume_for_insertion(1).is_err());

    // W10: SkillRegistry rejects fixed coordinates and secrets in ANY field
    let mut reg = SkillRegistry::default();
    assert!(reg
        .capture_skill_draft(
            "nvapi-leaked-in-name",
            "notepad",
            "fp1",
            vec![],
            vec![SkillStepTemplate {
                step_index: 1,
                action_kind: "type".into(),
                target_role: "edit".into(),
                target_label_pattern: "body".into(),
                parameter_slot: None,
                expected_postcondition: "written".into(),
            }],
        )
        .is_err());
    assert!(reg
        .capture_skill_draft(
            "Fixed coord bad skill",
            "notepad",
            "fp1",
            vec![],
            vec![SkillStepTemplate {
                step_index: 1,
                action_kind: "click_point".into(),
                target_role: "button".into(),
                target_label_pattern: "Save".into(),
                parameter_slot: None,
                expected_postcondition: "saved".into(),
            }],
        )
        .is_err());

    // W10: Scoped revocable UserPreferenceRecord lifecycle
    let tmp = std::env::temp_dir().join(format!("neuro_v6_pref_{}", uuid::Uuid::new_v4()));
    let store = LocalStore::open(&tmp.join("pref.sqlite")).unwrap();
    store
        .upsert_user_preference(&UserPreferenceRecord {
            pref_key: "preferred_editor".into(),
            pref_value: "Writer".into(),
            scope: "documents".into(),
            provenance: "user_explicit".into(),
            created_at: "2026-12-26T00:00:00Z".into(),
            expires_at: None,
            revoked: false,
        })
        .unwrap();
    assert_eq!(store.list_active_user_preferences().unwrap().len(), 1);
    store.revoke_user_preference("preferred_editor").unwrap();
    assert!(store.list_active_user_preferences().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&tmp);

    // W02: Runtime CapabilityInventory version revalidation
    let mut inv = CapabilityInventory::default();
    assert!(!inv.record_observed_capabilities(
        "Notepad",
        "Notepad.exe",
        "11.2609.11.0",
        "en-US",
        true,
        false,
        false,
        vec!["uia_inspect".into()]
    ));
    assert!(!inv.needs_revalidation("Notepad.exe", "11.2609.11.0"));
    assert!(inv.needs_revalidation("Notepad.exe", "11.2700.0.0"));

    // W11: GBNF grammar non-empty and compatible with compact parser
    let gbnf = compact_action_gbnf();
    assert!(gbnf.contains("root ::=") && gbnf.contains("DONE:"));
    assert!(parse_compact_decision("K2", true, &[1, 2], &[]).is_ok());

    // W01: Monotonic telemetry
    telemetry_v6::begin_run("v6-inv-1", 1, "test");
    telemetry_v6::mark_stage("v6-inv-1", 1, "terminal", None, "ok");
    let rec = telemetry_v6::get_run_telemetry("v6-inv-1").unwrap();
    assert!(rec.t_terminal_ms.unwrap() >= rec.t_input_ms.unwrap());
}

#[test]
fn v6_no_app_hallucination_and_web_navigation_routing() {
    use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
    use deskdive::neuronest::router;
    use deskdive::neuronest::task_contract;

    let apps = AppCatalog::from_list(vec![
        InstalledApp {
            name: "Calculator".into(),
            app_id: "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(),
        },
        InstalledApp {
            name: "Computer Management".into(),
            app_id: "compmgmt.msc".into(),
        },
        InstalledApp {
            name: "Google Chrome".into(),
            app_id: "Chrome".into(),
        },
        InstalledApp {
            name: "Notepad".into(),
            app_id: "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into(),
        },
    ]);

    // Regression: "and compute 125 - 48" MUST NEVER hallucinate "Computer Management"!
    let mentioned = task_contract::discover_mentioned_installed_apps(
        "Open Calculator and compute 125 - 48",
        &apps,
    );
    assert_eq!(mentioned, vec!["Calculator".to_string()]);

    // Regression: "and keep Chrome open" is a preservation constraint, NOT a target app!
    let mentioned2 = task_contract::discover_mentioned_installed_apps(
        "Save a note file at C:\\Users\\shiva\\Downloads\\note.txt containing 'Hello' and keep Chrome open.",
        &apps,
    );
    assert!(
        !mentioned2.iter().any(|a| a.to_lowercase().contains("chrome")),
        "preservation phrase 'keep Chrome open' must not make Chrome a target app: {mentioned2:?}"
    );

    // Regression: multi-step browser navigation + question MUST NOT route as static screen-read!
    assert!(!router::is_screen_read_question(
        "open microsoft edge, go to https://docs.python.org/3/library/asyncio.html, and tell me the exact page title."
    ));
    assert!(!router::is_screen_read_question(
        "open chrome, go to https://support.microsoft.com, and tell me the shortcut to start narrator."
    ));
}
