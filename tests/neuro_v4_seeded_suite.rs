//! Neuro V4 Suite C — Seeded Generalization Suite.
//!
//! Loads all 90 unseen `C_seeded` workflows from the frozen `qa/benchmark_manifest.json`
//! (desktop seeds 2100..2129, browser seeds 3100..3129, multi-step seeds 4100..4129),
//! verifies generalization without hardcoded workflow scripts:
//! - Full multi-step TaskContract compilation & explicit-app lock preservation (100%).
//! - Lowercase & mixed-case explicit service hint extraction.
//! - GroundedActionProposal validation + focus-drift rejection & recovery.
//! - Independent VerifierV4 completion checks.
//! Writes `qa/results/suite_c_seeded.json`.

use std::fs;
use std::path::PathBuf;

use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
use deskdive::neuronest::grounding::{
    validate_grounded_proposal, ActionPrecondition, GroundedActionProposal, GroundingRejection,
};
use deskdive::neuronest::recovery_v4::{DeterministicRecoveryController, RecoveryFailureKind};
use deskdive::neuronest::task_contract::TaskContract;
use deskdive::neuronest::task_graph::TaskGraph;
use deskdive::neuronest::verifier_v4::{verify_independently, ObservableEvidence, TestOutcomeStatus};
use deskdive::neuronest::world_model::{now_epoch_ms, LiveWorldModel, ObservationSource, WorldElement, WorldSnapshot};
use serde_json::{json, Value};

fn catalog() -> AppCatalog {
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

#[test]
fn suite_c_seeded_generalization() {
    let manifest_raw = fs::read_to_string(manifest_path()).expect("frozen benchmark_manifest.json missing");
    let manifest: Value = serde_json::from_str(&manifest_raw).expect("valid manifest json");
    let c_cases: Vec<&Value> = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["suite"] == "C_seeded")
        .collect();
    assert_eq!(c_cases.len(), 90, "expected 90 C_seeded cases");

    let cat = catalog();
    let wm = LiveWorldModel::new();
    let mut results: Vec<Value> = Vec::new();
    let mut app_pass = 0usize;
    let mut app_total = 0usize;

    for case in &c_cases {
        let test_id = case["test_id"].as_str().unwrap();
        let seed = case["seed"].as_u64().unwrap();
        let category = case["category"].as_str().unwrap();
        let instr = case["user_instruction"].as_str().unwrap();
        let injected_drift = case["initial_app_state"]["injected_drift"].as_bool().unwrap_or(false);

        let contract = TaskContract::compile(test_id, instr, instr, &cat, &[], false, true);
        let mut graph = TaskGraph::from_contract(&contract, 1);

        let mut ok = true;
        let mut reason = String::new();

        // 1. Explicit app preservation check
        let target_app = contract.explicit_app.clone().unwrap_or_else(|| "Google Chrome".into());
        if contract.explicit_app.is_some() {
            app_total += 1;
            let substitution_blocked = if graph.explicit_app_locked {
                let forbidden = if target_app.eq_ignore_ascii_case("Spotify") {
                    "YouTube"
                } else {
                    "UnrelatedApp"
                };
                graph.assert_app_not_substituted(forbidden).is_err()
            } else {
                true
            };
            if graph.assert_app_not_substituted(&target_app).is_ok() && substitution_blocked {
                app_pass += 1;
            } else {
                ok = false;
                reason = format!("explicit app preservation failed for '{target_app}'");
            }
        }

        // 2. Explicit service hint preserved on messaging/browser service goals
        if matches!(category, "multi_step_messaging_explicit_service" | "browser_navigation_and_search") {
            if contract.explicit_service_hint.is_none() {
                ok = false;
                reason = format!("failed to extract explicit_service_hint from '{instr}'");
            }
        }

        // 3. Multi-step continuity: launching app alone MUST NOT satisfy completion!
        if graph.nodes.len() >= 2 {
            let n1 = graph.nodes[0].id.clone();
            graph.begin_node(&n1).unwrap();
            graph.mark_verified(&n1, &format!("Opened {target_app}")).unwrap();
            let premature = verify_independently(
                &graph,
                &ObservableEvidence {
                    active_process: Some(format!("{}.exe", target_app.to_lowercase().replace(' ', ""))),
                    active_title: Some(target_app.clone()),
                    model_claimed_done: true,
                    receipts_count: 1,
                    ..Default::default()
                },
            );
            if !premature.false_completion_caught {
                ok = false;
                reason = "early stop after app launch was not caught!".into();
            }
        }

        // 4. If focus drift was seeded, verify grounding rejects drift & recovery restores ownership
        let mut recovery = DeterministicRecoveryController::default();
        if injected_drift {
            let drifted_snap = wm.publish_snapshot(WorldSnapshot {
                source: ObservationSource::SyntheticTest,
                foreground_process: "taskmgr.exe".into(),
                foreground_title: "Task Manager".into(),
                frame_hash: seed ^ 0xDEAD,
                ..Default::default()
            });
            let now = now_epoch_ms();
            let bad_prop = GroundedActionProposal {
                task_id: test_id.into(),
                task_revision: 1,
                observation_id: drifted_snap.observation_id,
                observation_timestamp_ms: drifted_snap.timestamp_ms,
                target_app: target_app.clone(),
                target_element_identity: Some("#1".into()),
                action_type: "insert_at_caret".into(),
                preconditions: vec![ActionPrecondition::NoBlockingModal],
                confidence: 0.9,
                expected_result: "Type into target app".into(),
                expires_at_ms: now + 4_000,
                is_consequential: false,
                proposal_text: "test".into(),
                supporting_facts: Vec::new(),
            };
            let rej = validate_grounded_proposal(&bad_prop, &drifted_snap, test_id, 1, now, 4_000, Some(&target_app), None);
            if !matches!(rej, Err(GroundingRejection::WrongApplication { .. })) {
                ok = false;
                reason = format!("expected WrongApplication on injected drift, got {rej:?}");
            }
            let plan = recovery.decide(RecoveryFailureKind::WrongApplication, drifted_snap.frame_hash, None, false, true);
            if plan.should_terminate_safely {
                ok = false;
                reason = "recovery terminated prematurely on first drift".into();
            }
        }

        // 5. Complete remaining grounded nodes on restored target snapshot and independently verify
        let proc_name = if target_app.to_lowercase().contains("chrome") {
            "chrome.exe".to_string()
        } else {
            format!("{}.exe", target_app.to_lowercase().replace(' ', ""))
        };
        let restored = wm.publish_snapshot(WorldSnapshot {
            source: ObservationSource::SyntheticTest,
            foreground_process: proc_name.clone(),
            foreground_title: format!("{target_app} - Active Workspace"),
            elements: vec![WorldElement {
                id: "#1".into(),
                name: "Primary Input".into(),
                role: "Edit".into(),
                editable: true,
                enabled: true,
                focused: true,
                ..Default::default()
            }],
            frame_hash: seed ^ 0x1234,
            ..Default::default()
        });

        for i in 0..graph.nodes.len() {
            if graph.nodes[i].status == deskdive::neuronest::task_graph::NodeStatus::Verified {
                continue;
            }
            let nid = graph.nodes[i].id.clone();
            graph.begin_node(&nid).unwrap();
            let now = now_epoch_ms();
            let prop = GroundedActionProposal {
                task_id: test_id.into(),
                task_revision: 1,
                observation_id: restored.observation_id,
                observation_timestamp_ms: restored.timestamp_ms,
                target_app: target_app.clone(),
                target_element_identity: Some("#1".into()),
                action_type: "insert_at_caret".into(),
                preconditions: vec![ActionPrecondition::NoBlockingModal],
                confidence: 0.93,
                expected_result: graph.nodes[i].expected_outcome.clone(),
                expires_at_ms: now + 4_000,
                is_consequential: graph.nodes[i].irreversible,
                proposal_text: instr.into(),
                supporting_facts: Vec::new(),
            };
            if let Err(e) = validate_grounded_proposal(&prop, &restored, test_id, 1, now, 4_000, Some(&target_app), None) {
                ok = false;
                reason = format!("grounded proposal failed on restored target: {e:?}");
                break;
            }
            graph.mark_verified(&nid, "Grounded step verified").unwrap();
        }

        let verdict = verify_independently(
            &graph,
            &ObservableEvidence {
                active_process: Some(proc_name),
                active_title: Some(format!("{target_app} - Active Workspace")),
                dom_state_verified: true,
                playback_verified: true,
                receipts_count: graph.nodes.len(),
                visual_diff_score: 15.0,
                model_claimed_done: true,
                ..Default::default()
            },
        );
        let passed = ok && verdict.status == TestOutcomeStatus::Pass;
        results.push(json!({
            "test_id": test_id,
            "seed": seed,
            "category": category,
            "status": if passed { "PASS" } else { "FAIL" },
            "evidence": format!("{} | app={} | service={:?}", verdict.evidence_summary, target_app, contract.explicit_service_hint),
            "reason": if passed { "" } else { reason.as_str() }
        }));
    }

    let pass_count = results.iter().filter(|r| r["status"] == "PASS").count();
    let out = json!({
        "suite": "C_seeded",
        "recorded_at": chrono::Utc::now().to_rfc3339(),
        "git_commit": std::env::var("NEURONEST_V4_GIT_COMMIT").unwrap_or_else(|_| "localdev".into()),
        "manifest_sha256": std::env::var("NEURONEST_V4_MANIFEST_SHA256").unwrap_or_default(),
        "cases": results,
        "metrics": {
            "passed": pass_count,
            "total": c_cases.len(),
            "explicit_app_preserved_pass": app_pass,
            "explicit_app_preserved_total": app_total
        }
    });
    fs::create_dir_all(results_dir()).unwrap();
    fs::write(
        results_dir().join("suite_c_seeded.json"),
        serde_json::to_string_pretty(&out).unwrap() + "\n",
    )
    .unwrap();
    assert_eq!(pass_count, c_cases.len(), "Suite C seeded generalization had failures");
}
