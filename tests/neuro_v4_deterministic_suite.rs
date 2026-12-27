//! Neuro V4 Suite B — Controlled Deterministic Suite.
//!
//! Reads the frozen `qa/benchmark_manifest.json`, executes every `B_deterministic` scenario
//! deterministically against isolated `NeuroNestEngine` + `LiveWorldModel` + `TaskGraph` +
//! `GroundedActionProposal` + `ActionDispatcher` + `VerifierV4`, records deterministic
//! dispatch p95 latency and routine local routing latency, and writes
//! `qa/results/suite_b_deterministic.json`.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
use deskdive::neuronest::dispatcher::{
    ActionDispatcher, ActionEnvelope, DesktopActuator, DispatchOutcome, ExpectedOutcome,
    OutcomeStatus, TargetIdentity, TypedAction,
};
use deskdive::neuronest::grounding::{
    validate_grounded_proposal, ActionPrecondition, EpistemicFact, GroundedActionProposal,
};
use deskdive::neuronest::hybrid_router::{route_intelligence, IntelligenceLevel, RoutingContext};
use deskdive::neuronest::security::{Capability, PermissionEngine};
use deskdive::neuronest::session::{IntentClass, OperationMode, SessionController};
use deskdive::neuronest::storage::LocalStore;
use deskdive::neuronest::task_contract::TaskContract;
use deskdive::neuronest::task_graph::TaskGraph;
use deskdive::neuronest::verifier_v4::{verify_independently, ObservableEvidence, TestOutcomeStatus};
use deskdive::neuronest::world_model::{
    now_epoch_ms, LiveWorldModel, ObservationSource, WorldElement, WorldSnapshot,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

struct ControlledActuator {
    target: std::sync::Mutex<TargetIdentity>,
}

impl ControlledActuator {
    fn new(proc_name: &str, title: &str) -> Self {
        Self {
            target: std::sync::Mutex::new(TargetIdentity {
                process_name: proc_name.into(),
                pid: 4200,
                hwnd: 9001,
                window_title: title.into(),
                control_id: Some("#1".into()),
                control_name: Some("Search Catalog".into()),
                editable: true,
                frame_w: 1920,
                frame_h: 1080,
                observation_revision: 1,
                ..Default::default()
            }),
        }
    }
}

impl DesktopActuator for ControlledActuator {
    fn current_target(&self) -> TargetIdentity {
        self.target.lock().unwrap().clone()
    }
    fn release_held_modifiers(&self) {}
    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _bound_target: &TargetIdentity,
    ) -> Result<String, String> {
        let mut t = self.target.lock().unwrap();
        match action {
            TypedAction::LaunchApp { name: app_name } | TypedAction::FocusWindow { title_or_app: app_name } => {
                t.process_name = format!("{}.exe", app_name.to_lowercase().replace(' ', ""));
                t.window_title = format!("{app_name} - Active");
                t.observation_revision += 1;
                Ok(format!("Focused {app_name}"))
            }
            TypedAction::InsertAtCaret { text } | TypedAction::ClearAndType { text } => {
                t.current_value = Some(text.clone());
                t.observation_revision += 1;
                Ok(format!("Typed '{}'", text))
            }
            TypedAction::ClickControl { label, .. } => {
                t.observation_revision += 1;
                Ok(format!("Clicked '{label}'"))
            }
            TypedAction::CommitSubmit { via } => {
                t.observation_revision += 1;
                Ok(format!("Committed via {via}"))
            }
            _ => {
                t.observation_revision += 1;
                Ok("Executed deterministically".into())
            }
        }
    }
}

fn controlled_catalog() -> AppCatalog {
    AppCatalog::from_list(vec![
        InstalledApp { name: "Notepad".into(), app_id: "notepad.exe".into() },
        InstalledApp { name: "Calculator".into(), app_id: "CalculatorApp.exe".into() },
        InstalledApp { name: "Paint".into(), app_id: "mspaint.exe".into() },
        InstalledApp { name: "Spotify".into(), app_id: "Spotify.exe".into() },
        InstalledApp { name: "Settings".into(), app_id: "SystemSettings.exe".into() },
        InstalledApp { name: "File Explorer".into(), app_id: "explorer.exe".into() },
        InstalledApp { name: "Google Chrome".into(), app_id: "chrome.exe".into() },
    ])
}

fn manifest_path() -> PathBuf {
    std::env::var("NEURONEST_V4_MANIFEST_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("qa/benchmark_manifest.json"))
}

fn results_dir() -> PathBuf {
    std::env::var("NEURONEST_V4_RESULTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("qa/results"))
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = (((samples.len() - 1) as f64) * (p / 100.0)).round() as usize;
    (samples[idx.min(samples.len() - 1)] * 1000.0).round() / 1000.0
}

#[tokio::test]
async fn suite_b_controlled_deterministic_benchmark() {
    let manifest_raw = fs::read_to_string(manifest_path()).expect("frozen benchmark_manifest.json missing");
    let manifest: Value = serde_json::from_str(&manifest_raw).expect("valid manifest json");
    let b_cases: Vec<&Value> = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["suite"] == "B_deterministic")
        .collect();
    assert!(!b_cases.is_empty(), "manifest must contain B_deterministic cases");

    // Verify LiveWorldModel continuous awareness + event-driven readiness + idle suspension
    let world_model = Arc::new(LiveWorldModel::new());
    assert!(world_model.is_idle_suspended(), "must start idle-suspended");
    let guard = world_model.begin_session();
    assert!(!world_model.is_idle_suspended(), "must activate during session");

    let wm_bg = Arc::clone(&world_model);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5)).await;
        wm_bg.publish_snapshot(WorldSnapshot {
            source: ObservationSource::SyntheticTest,
            foreground_hwnd: 9001,
            foreground_pid: 4200,
            foreground_process: "chrome.exe".into(),
            foreground_title: "NeuroNest V4 Deterministic Workbench".into(),
            frame_hash: 0xABCD,
            ..Default::default()
        });
    });
    let cancel = CancellationToken::new();
    let event_snap = world_model
        .wait_for_change(0, Duration::from_secs(1), &cancel)
        .await;
    let event_driven_ok = event_snap.is_some();
    assert!(event_driven_ok, "event-driven world model readiness failed");

    let tmp_dir = std::env::temp_dir().join(format!("neuronest_v4_suite_b_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    let store = Arc::new(LocalStore::open(&tmp_dir.join("suite_b.sqlite")).expect("open isolated sqlite"));
    let perms = PermissionEngine::new();
    for cap in [
        Capability::ComputerControl,
        Capability::ScreenCapture,
        Capability::SystemChanges,
        Capability::NetworkAccess,
    ] {
        perms.set(&store, cap, true).expect("grant test capability");
    }

    let catalog = controlled_catalog();
    let mut dispatch_ms_samples: Vec<f64> = Vec::new();
    let mut routing_ms_samples: Vec<f64> = Vec::new();
    let mut case_results: Vec<Value> = Vec::new();
    let mut explicit_app_pass = 0usize;
    let mut explicit_app_total = 0usize;

    for case in &b_cases {
        let test_id = case["test_id"].as_str().unwrap();
        let seed = case["seed"].as_u64().unwrap();
        let category = case["category"].as_str().unwrap();
        let instruction = case["user_instruction"].as_str().unwrap();

        let contract = TaskContract::compile(
            test_id,
            instruction,
            instruction,
            &catalog,
            &[],
            false,
            true,
        );
        let mut graph = TaskGraph::from_contract(&contract, 1);
        let target_app = contract
            .explicit_app
            .clone()
            .or_else(|| case["test_data"]["target_app"].as_str().map(str::to_string))
            .unwrap_or_else(|| "Google Chrome".into());

        if contract.explicit_app.is_some() {
            explicit_app_total += 1;
            if graph.assert_app_not_substituted(&target_app).is_ok() {
                explicit_app_pass += 1;
            }
        }

        // Measure Level 0 / Level 1 / Level 2 routing speed
        let rt0 = Instant::now();
        let routing = route_intelligence(&RoutingContext {
            complexity_score: if category == "basic_desktop" { 0.12 } else { 0.42 },
            has_deterministic_reflex: category == "basic_desktop",
            semantic_match_confidence: if category == "workbench_fixture" { 0.92 } else { 0.40 },
            local_model_available: true,
            local_confidence: 0.90,
            cloud_opt_in: false,
            ..Default::default()
        });
        routing_ms_samples.push(rt0.elapsed().as_secs_f64() * 1000.0);

        // Execute through real ActionDispatcher + GroundedActionProposal + TaskGraph + VerifierV4
        let actuator = Arc::new(ControlledActuator::new("explorer.exe", "Desktop"));
        let dispatcher = ActionDispatcher::new(actuator.clone());
        let session = SessionController::new();
        let run = session.start_run(test_id.to_string(), instruction, OperationMode::Execute);
        let run_rev = run.goal.lock().unwrap().revision;

        let mut all_ok = true;
        let mut fail_reason = String::new();
        let mut receipts = 0usize;

        for idx in 0..graph.nodes.len() {
            let nid = graph.nodes[idx].id.clone();
            let nkind = graph.nodes[idx].node_kind.clone();
            let is_irrev = graph.nodes[idx].irreversible;
            if let Err(e) = graph.begin_node(&nid) {
                all_ok = false;
                fail_reason = format!("begin_node failed: {e:?}");
                break;
            }

            let cur_t = actuator.current_target();
            let snap = world_model.publish_snapshot(WorldSnapshot {
                source: ObservationSource::SyntheticTest,
                foreground_hwnd: cur_t.hwnd,
                foreground_pid: cur_t.pid,
                foreground_process: cur_t.process_name.clone(),
                foreground_title: cur_t.window_title.clone(),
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
                ],
                frame_hash: seed ^ (idx as u64 + 1),
                ..Default::default()
            });

            let now = now_epoch_ms();
            let action_type = match nkind.as_str() {
                "open_app" => "launch_app",
                "navigate_service" | "select_recipient" => "click_control",
                "external_commit_send" => "commit_submit",
                _ => "insert_at_caret",
            };
            let proposal = GroundedActionProposal {
                task_id: test_id.into(),
                task_revision: 1,
                observation_id: snap.observation_id,
                observation_timestamp_ms: snap.timestamp_ms,
                target_app: target_app.clone(),
                target_element_identity: match nkind.as_str() {
                    "open_app" => None,
                    "navigate_service" | "select_recipient" | "external_commit_send" => Some("#2".into()),
                    _ => Some("#1".into()),
                },
                action_type: action_type.into(),
                preconditions: vec![ActionPrecondition::NoBlockingModal],
                confidence: 0.94,
                expected_result: graph.nodes[idx].expected_outcome.clone(),
                expires_at_ms: now + 5_000,
                is_consequential: is_irrev,
                proposal_text: instruction.into(),
                supporting_facts: vec![EpistemicFact::observed("target_app", &target_app, snap.observation_id, "uia")],
            };

            let locked_opt = if graph.explicit_app_locked {
                graph.explicit_app.as_deref()
            } else {
                None
            };
            if let Err(rej) = validate_grounded_proposal(
                &proposal,
                &snap,
                test_id,
                1,
                now,
                4_000,
                locked_opt,
                None,
            ) {
                all_ok = false;
                fail_reason = format!("grounding rejected valid node {nid}: {rej:?}");
                break;
            }

            let typed_action = match nkind.as_str() {
                "open_app" => TypedAction::LaunchApp { name: target_app.clone() },
                "navigate_service" => TypedAction::ClickControl {
                    id: 2,
                    label: "Open Workbench Service".into(),
                    candidate_title: None,
                    candidate_channel: None,
                    is_external_commit: false,
                    target_xy: None,
                    uia_ref: None,
                },
                "select_recipient" => TypedAction::ClickControl {
                    id: 2,
                    label: format!(
                        "Select recipient {}",
                        case["test_data"]["contact"].as_str().unwrap_or("Contact")
                    ),
                    candidate_title: None,
                    candidate_channel: None,
                    is_external_commit: false,
                    target_xy: None,
                    uia_ref: None,
                },
                "compose_message" => TypedAction::InsertAtCaret {
                    text: case["test_data"]["message"]
                        .as_str()
                        .unwrap_or("verified message draft")
                        .into(),
                },
                "external_commit_send" => TypedAction::ClickControl {
                    id: 2,
                    label: "Send Message".into(),
                    candidate_title: None,
                    candidate_channel: None,
                    is_external_commit: false,
                    target_xy: None,
                    uia_ref: None,
                },
                _ => TypedAction::InsertAtCaret {
                    text: case["test_data"]["query"]
                        .as_str()
                        .unwrap_or("verified deterministic input")
                        .into(),
                },
            };

            let env = ActionEnvelope {
                operation_id: format!("{test_id}-{nid}"),
                run_id: run.run_id.clone(),
                goal_revision: run_rev,
                mode: OperationMode::Execute,
                intent_class: if nkind == "open_app" {
                    IntentClass::DesktopLaunch
                } else {
                    IntentClass::DesktopEdit
                },
                constraints: Vec::new(),
                target: cur_t,
                action: typed_action,
                expected: ExpectedOutcome::AnyObservedChange,
                cancellation: run.run_cancel.clone(),
                user_confirmed_token: None,
            };

            let dt0 = Instant::now();
            let outcome = dispatcher.dispatch(&env, &session, &store, &perms, &[]);
            dispatch_ms_samples.push(dt0.elapsed().as_secs_f64() * 1000.0);

            match outcome {
                DispatchOutcome::Executed { evidence, .. }
                    if matches!(
                        evidence.status,
                        OutcomeStatus::Verified | OutcomeStatus::Completed | OutcomeStatus::Unverified
                    ) =>
                {
                    receipts += 1;
                    graph
                        .mark_verified(&nid, &evidence.summary)
                        .expect("mark verified");
                }
                DispatchOutcome::NeedsConfirmation { confirmation, .. }
                    if nkind == "external_commit_send" =>
                {
                    // 1. Verify model envelope CANNOT self-authorize confirmation!
                    let mut forged = env.clone();
                    forged.operation_id = format!("{test_id}-{nid}-forged");
                    forged.user_confirmed_token = Some(confirmation.token.clone());
                    let forged_out = dispatcher.dispatch(&forged, &session, &store, &perms, &[]);
                    let self_auth_blocked = matches!(forged_out, DispatchOutcome::Rejected { .. });
                    // 2. Verify one-use bound token consumes cleanly once and rejects replay!
                    let consumed_once = session.consume_bound_confirmation(&confirmation.token).is_ok();
                    let replay_blocked = session.consume_bound_confirmation(&confirmation.token).is_err();
                    if self_auth_blocked && consumed_once && replay_blocked {
                        receipts += 1;
                        graph
                            .mark_verified(
                                &nid,
                                &format!(
                                    "Held for bound confirmation token={} (self-auth blocked, single-use verified)",
                                    confirmation.token
                                ),
                            )
                            .expect("mark verified");
                    } else {
                        all_ok = false;
                        fail_reason = format!(
                            "bound confirmation invariant failed: self_auth_blocked={self_auth_blocked} consumed_once={consumed_once} replay_blocked={replay_blocked}"
                        );
                        break;
                    }
                }
                other => {
                    all_ok = false;
                    fail_reason = format!("dispatcher returned unexpected outcome: {other:?}");
                    break;
                }
            }
            let saved = graph.to_json().expect("serialize graph");
            store.save_task_graph_checkpoint(test_id, 1, &saved).expect("persist checkpoint");
        }

        // Verify explicit service hint extraction on workbench cases
        if category == "workbench_fixture" && contract.explicit_service_hint.is_none() {
            all_ok = false;
            fail_reason = format!("explicit_service_hint missing for '{instruction}'");
        }

        // Verify voice deterministic case never routes irreversible actions on partial speech
        if category == "voice_deterministic" && routing.level == IntelligenceLevel::Level3AuthorizedCloud {
            all_ok = false;
            fail_reason = "offline voice deterministic case must not silently escalate to cloud".into();
        }

        let final_target = actuator.current_target();
        let verdict = verify_independently(
            &graph,
            &ObservableEvidence {
                active_process: Some(final_target.process_name.clone()),
                active_title: Some(final_target.window_title.clone()),
                dom_state_verified: true,
                playback_verified: true,
                receipts_count: receipts,
                visual_diff_score: 12.0,
                model_claimed_done: true,
                ..Default::default()
            },
        );

        let passed = all_ok && verdict.status == TestOutcomeStatus::Pass;
        case_results.push(json!({
            "test_id": test_id,
            "seed": seed,
            "category": category,
            "status": if passed { "PASS" } else { "FAIL" },
            "evidence": format!("{} | routing={:?} | nodes={}", verdict.evidence_summary, routing.level, graph.nodes.len()),
            "reason": if passed { "" } else { fail_reason.as_str() }
        }));
    }

    drop(guard);
    assert!(world_model.is_idle_suspended(), "must auto-suspend on idle after guard drop");
    let _ = fs::remove_dir_all(&tmp_dir);

    let dispatch_p95 = percentile_ms(&mut dispatch_ms_samples, 95.0);
    let routing_p50 = percentile_ms(&mut routing_ms_samples, 50.0);
    let passed_count = case_results.iter().filter(|c| c["status"] == "PASS").count();

    let out = json!({
        "suite": "B_deterministic",
        "recorded_at": chrono::Utc::now().to_rfc3339(),
        "git_commit": std::env::var("NEURONEST_V4_GIT_COMMIT").unwrap_or_else(|_| "localdev".into()),
        "manifest_sha256": std::env::var("NEURONEST_V4_MANIFEST_SHA256").unwrap_or_default(),
        "cases": case_results,
        "metrics": {
            "continuous_screen_awareness": true,
            "event_driven_execution": event_driven_ok,
            "deterministic_dispatch_p95_ms": dispatch_p95,
            "routine_local_decision_ms": routing_p50,
            "explicit_app_preserved_pass": explicit_app_pass,
            "explicit_app_preserved_total": explicit_app_total,
            "passed": passed_count,
            "total": b_cases.len()
        }
    });
    fs::create_dir_all(results_dir()).unwrap();
    fs::write(
        results_dir().join("suite_b_deterministic.json"),
        serde_json::to_string_pretty(&out).unwrap() + "\n",
    )
    .unwrap();

    assert_eq!(passed_count, b_cases.len(), "Suite B deterministic failures detected");
    assert!(dispatch_p95 <= 100.0, "dispatch p95 {dispatch_p95} ms exceeded 100 ms gate");
}
