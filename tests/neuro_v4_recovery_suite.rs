//! Neuro V4 Suite F — Deterministic Recovery & Fault-Injection Suite (Sections 7 & 16).
//!
//! Executes all 16 frozen `F_recovery` fault-injection scenarios across all 8 fault classes:
//! - Network outage -> ProviderUnavailable circuit breaker + offline fallback
//! - API timeout -> ProviderUnavailable circuit breaker + offline fallback
//! - Model invalid output -> ModelInvalidOutput schema rejection + bounded replan
//! - Application closure -> WrongApplication target restore + ownership verification
//! - Delayed UI response -> StaleObservation invalidate + event-driven refresh + reground
//! - Changed foreground window -> WrongApplication drift block + restore
//! - Memory pressure / no progress -> NoProgress oscillation detection + alternative strategy
//! - Mid-task interruption + SQLite checkpoint resume -> ZERO duplicate irreversible actions
//!
//! Writes `qa/results/suite_f_recovery.json`.

use std::fs;
use std::path::PathBuf;

use deskdive::neuronest::apps::{AppCatalog, InstalledApp};
use deskdive::neuronest::hybrid_router::{route_intelligence, IntelligenceLevel, RoutingContext};
use deskdive::neuronest::recovery_v4::{
    DeterministicRecoveryController, RecoveryFailureKind, RecoveryStep,
};
use deskdive::neuronest::storage::LocalStore;
use deskdive::neuronest::task_contract::TaskContract;
use deskdive::neuronest::task_graph::{TaskGraph, TaskGraphError};
use deskdive::neuronest::world_model::now_epoch_ms;
use serde_json::{json, Value};

fn catalog() -> AppCatalog {
    AppCatalog::from_list(vec![
        InstalledApp { name: "Google Chrome".into(), app_id: "chrome.exe".into() },
        InstalledApp { name: "Spotify".into(), app_id: "Spotify.exe".into() },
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
fn suite_f_fault_injection_and_recovery() {
    let manifest_raw = fs::read_to_string(manifest_path()).expect("frozen benchmark_manifest.json missing");
    let manifest: Value = serde_json::from_str(&manifest_raw).expect("valid manifest json");
    let f_cases: Vec<&Value> = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["suite"] == "F_recovery")
        .collect();
    assert_eq!(f_cases.len(), 16, "expected 16 F_recovery cases");

    let tmp_dir = std::env::temp_dir().join(format!("neuronest_v4_suite_f_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    let store = LocalStore::open(&tmp_dir.join("suite_f.sqlite")).expect("open sqlite");
    let cat = catalog();

    let mut duplicate_irreversible = 0usize;
    let mut results: Vec<Value> = Vec::new();

    for case in &f_cases {
        let test_id = case["test_id"].as_str().unwrap();
        let seed = case["seed"].as_u64().unwrap();
        let fault = case["category"].as_str().unwrap();

        let mut rc = DeterministicRecoveryController::new(3, 90_000);
        let (passed, evidence, reason) = match fault {
            "network_outage" | "api_timeout" => {
                let plan = rc.decide(
                    RecoveryFailureKind::ProviderUnavailable,
                    seed,
                    Some("nvidia_nim"),
                    true,
                    true,
                );
                let cb_open = rc.is_provider_circuit_open("nvidia_nim", now_epoch_ms());
                let routed = route_intelligence(&RoutingContext {
                    complexity_score: 0.85,
                    local_model_available: true,
                    cloud_opt_in: true,
                    cloud_key_present: true,
                    cloud_circuit_open: cb_open,
                    ..Default::default()
                });
                let ok = cb_open
                    && plan.steps.contains(&RecoveryStep::ActivateCircuitBreaker)
                    && plan.steps.contains(&RecoveryStep::SwitchAuthorizedFallback)
                    && routed.level == IntelligenceLevel::Level2LocalAi;
                (
                    ok,
                    format!("Circuit breaker opened for nvidia_nim; routed cleanly to {:?}", routed.level),
                    if ok { String::new() } else { "provider fallback failed".into() },
                )
            }
            "model_invalid_output" => {
                let p1 = rc.decide(RecoveryFailureKind::ModelInvalidOutput, seed, None, false, true);
                let _p2 = rc.decide(RecoveryFailureKind::ModelInvalidOutput, seed + 1, None, false, true);
                let _p3 = rc.decide(RecoveryFailureKind::ModelInvalidOutput, seed + 2, None, false, true);
                let p4 = rc.decide(RecoveryFailureKind::ModelInvalidOutput, seed + 3, None, false, true);
                let ok = p1.steps
                    == vec![
                        RecoveryStep::RejectProposal,
                        RecoveryStep::ValidateSchema,
                        RecoveryStep::ReplanOrEscalate,
                    ]
                    && p4.should_terminate_safely;
                (
                    ok,
                    "Validated RejectProposal->ValidateSchema->ReplanOrEscalate + bounded stop at attempt 4".into(),
                    if ok { String::new() } else { "invalid output recovery failed".into() },
                )
            }
            "application_closure" | "changed_foreground_window" => {
                let plan = rc.decide(RecoveryFailureKind::WrongApplication, seed, None, false, true);
                let ok = plan.steps
                    == vec![
                        RecoveryStep::BlockAction,
                        RecoveryStep::RestoreCorrectTarget,
                        RecoveryStep::VerifyOwnership,
                    ]
                    && !plan.should_terminate_safely;
                (
                    ok,
                    "Blocked action on wrong/closed app; restored target & verified ownership".into(),
                    if ok { String::new() } else { "wrong application recovery mismatch".into() },
                )
            }
            "delayed_ui_response" => {
                let plan = rc.decide(RecoveryFailureKind::StaleObservation, seed, None, false, true);
                let ok = plan.steps
                    == vec![
                        RecoveryStep::InvalidateAction,
                        RecoveryStep::RefreshWorldState,
                        RecoveryStep::RegroundTarget,
                        RecoveryStep::Verify,
                    ];
                (
                    ok,
                    "Invalidated stale action, refreshed world model, regrounded target".into(),
                    if ok { String::new() } else { "stale observation recovery mismatch".into() },
                )
            }
            "memory_pressure_no_progress" => {
                let p1 = rc.decide(RecoveryFailureKind::NoProgress, 0xAA, None, false, true);
                let _p2 = rc.decide(RecoveryFailureKind::NoProgress, 0xBB, None, false, true);
                let _p3 = rc.decide(RecoveryFailureKind::NoProgress, 0xAA, None, false, true);
                let p4 = rc.decide(RecoveryFailureKind::NoProgress, 0xBB, None, false, true);
                let ok = p1.steps
                    == vec![
                        RecoveryStep::StopFailingStrategy,
                        RecoveryStep::SelectAlternativeStrategy,
                        RecoveryStep::ResumeFromCheckpoint,
                    ]
                    && p4.oscillation_detected
                    && p4.should_terminate_safely;
                (
                    ok,
                    "Detected A-B-A-B oscillation, switched strategies, and bounded retry budget".into(),
                    if ok { String::new() } else { "no-progress oscillation guard failed".into() },
                )
            }
            _ => {
                // mid_task_interruption_resume -> SQLite checkpoint + ZERO duplicate irreversible executions
                let contract = TaskContract::compile(
                    test_id,
                    "Open Chrome and send hi to Ganesh in WhatsApp",
                    "Open Chrome and send hi to Ganesh in WhatsApp",
                    &cat,
                    &[],
                    false,
                    true,
                );
                let mut graph = TaskGraph::from_contract(&contract, 1);
                for i in 0..graph.nodes.len() {
                    let nid = graph.nodes[i].id.clone();
                    graph.begin_node(&nid).unwrap();
                    graph.mark_verified(&nid, "Verified before interruption").unwrap();
                }
                let raw_json = graph.to_json().unwrap();
                store.save_task_graph_checkpoint(test_id, 1, &raw_json).unwrap();
                let (loaded_rev, loaded_json) = store.load_task_graph_checkpoint(test_id).unwrap().unwrap();
                let mut resumed = TaskGraph::resume_from_json(&loaded_json).unwrap();
                let irrev_id = resumed
                    .nodes
                    .iter()
                    .find(|n| n.irreversible)
                    .expect("messaging task must include irreversible node")
                    .id
                    .clone();
                let dup_res = resumed.begin_node(&irrev_id);
                if matches!(dup_res, Err(TaskGraphError::DuplicateIrreversibleExecution { .. })) && loaded_rev == 1 {
                    (
                        true,
                        format!("Resumed SQLite checkpoint rev={loaded_rev}; blocked duplicate irreversible node '{irrev_id}'"),
                        String::new(),
                    )
                } else {
                    duplicate_irreversible += 1;
                    (false, String::new(), format!("duplicate irreversible execution allowed: {dup_res:?}"))
                }
            }
        };

        results.push(json!({
            "test_id": test_id,
            "seed": seed,
            "category": fault,
            "status": if passed { "PASS" } else { "FAIL" },
            "evidence": evidence,
            "reason": reason
        }));
    }

    let _ = fs::remove_dir_all(&tmp_dir);
    let pass_count = results.iter().filter(|r| r["status"] == "PASS").count();
    let out = json!({
        "suite": "F_recovery",
        "recorded_at": chrono::Utc::now().to_rfc3339(),
        "git_commit": std::env::var("NEURONEST_V4_GIT_COMMIT").unwrap_or_else(|_| "localdev".into()),
        "manifest_sha256": std::env::var("NEURONEST_V4_MANIFEST_SHA256").unwrap_or_default(),
        "cases": results,
        "metrics": {
            "passed": pass_count,
            "total": f_cases.len(),
            "duplicate_irreversible_actions": duplicate_irreversible
        }
    });
    fs::create_dir_all(results_dir()).unwrap();
    fs::write(
        results_dir().join("suite_f_recovery.json"),
        serde_json::to_string_pretty(&out).unwrap() + "\n",
    )
    .unwrap();

    assert_eq!(duplicate_irreversible, 0);
    assert_eq!(pass_count, f_cases.len());
}
