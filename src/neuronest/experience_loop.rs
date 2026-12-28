//! Controlled Local Experience Learning, Failure Clustering & Calibrated Confidence System.
//!
//! Records privacy-safe, redacted task experiences into SQLite (`task_experiences` table):
//! - Separates observed/verified results from unverified claims (never treats silence as success!).
//! - Clusters recurring failures by `(failure_kind, target_app_family)` to detect repeated mistakes.
//! - Extracts candidate troubleshooting hints and reusable workflow drafts for `skills_v5`.
//! - Tracks empirical confidence calibration (`Brier score`, `ECE`) across intent, voice, RAG,
//!   visual target localization, tool selection, and task completion claims.
//! - Strictly respects `private_session_mode` and refuses secrets/credentials/PII!

use std::collections::HashMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::redact_sensitive_text;
use super::storage::LocalStore;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskExperienceRecord {
    pub experience_id: String,
    pub run_id: String,
    pub redacted_request: String,
    pub task_kind: String,
    pub app_family: Option<String>,
    pub strategy: String,
    pub verified_success: bool,
    pub failure_kind: Option<String>,
    pub recovery_strategy: Option<String>,
    pub predicted_confidence: f32,
    pub duration_ms: u64,
    pub actions_count: usize,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureCluster {
    pub failure_kind: String,
    pub app_family: String,
    pub count: usize,
    pub sample_recovery: Option<String>,
    pub repeated_mistake_alert: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CalibrationMetrics {
    pub sample_count: usize,
    pub accuracy: f32,
    pub mean_predicted_confidence: f32,
    pub brier_score: f32,
    pub expected_calibration_error: f32,
}

/// Ensure SQLite schema for controlled task experiences exists.
pub fn ensure_experience_tables(store: &LocalStore) -> Result<(), String> {
    store
        .exec_batch_raw(
            "CREATE TABLE IF NOT EXISTS task_experiences (
                experience_id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                redacted_request TEXT NOT NULL,
                task_kind TEXT NOT NULL,
                app_family TEXT,
                strategy TEXT NOT NULL,
                verified_success INTEGER NOT NULL,
                failure_kind TEXT,
                recovery_strategy TEXT,
                predicted_confidence REAL NOT NULL,
                duration_ms INTEGER NOT NULL,
                actions_count INTEGER NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_te_app_fail ON task_experiences(app_family, failure_kind);",
        )
        .map_err(|e| e.to_string())
}

/// Record a privacy-safe, redacted experience after a completed or failed run.
/// Skips silently when `private_session_mode` is true or when raw secrets appear.
#[allow(clippy::too_many_arguments)]
pub fn record_experience(
    store: &LocalStore,
    private_session_mode: bool,
    run_id: &str,
    raw_request: &str,
    task_kind: &str,
    app_family: Option<&str>,
    strategy: &str,
    verified_success: bool,
    failure_kind: Option<&str>,
    recovery_strategy: Option<&str>,
    predicted_confidence: f32,
    duration_ms: u64,
    actions_count: usize,
) -> Result<Option<TaskExperienceRecord>, String> {
    if private_session_mode {
        return Ok(None);
    }
    if super::intelligence::contains_secret_or_token(raw_request) {
        return Ok(None);
    }
    ensure_experience_tables(store)?;
    let rec = TaskExperienceRecord {
        experience_id: format!("exp_{}", &Uuid::new_v4().simple().to_string()[..12]),
        run_id: run_id.to_string(),
        redacted_request: redact_sensitive_text(raw_request).chars().take(180).collect(),
        task_kind: task_kind.to_string(),
        app_family: app_family.map(|s| s.trim().to_ascii_lowercase()),
        strategy: strategy.chars().take(80).collect(),
        verified_success,
        failure_kind: failure_kind.map(|s| s.chars().take(64).collect()),
        recovery_strategy: recovery_strategy.map(|s| redact_sensitive_text(s).chars().take(120).collect()),
        predicted_confidence: predicted_confidence.clamp(0.0, 1.0),
        duration_ms,
        actions_count,
        created_at: Utc::now().to_rfc3339(),
    };
    store.insert_task_experience(&rec)?;
    Ok(Some(rec))
}

/// Cluster recent failures by `(failure_kind, app_family)` to identify repeated mistakes and
/// surface previously successful recovery strategies.
pub fn cluster_failures(store: &LocalStore, limit: usize) -> Vec<FailureCluster> {
    let Ok(items) = store.list_task_experiences(limit.clamp(10, 500)) else {
        return Vec::new();
    };
    let mut map: HashMap<(String, String), (usize, Option<String>)> = HashMap::new();
    let mut successful_recoveries: HashMap<String, String> = HashMap::new();

    for exp in &items {
        if exp.verified_success {
            if let (Some(fk), Some(rec)) = (&exp.failure_kind, &exp.recovery_strategy) {
                successful_recoveries.entry(fk.clone()).or_insert_with(|| rec.clone());
            }
        }
    }
    for exp in items {
        if exp.verified_success {
            continue;
        }
        let Some(fk) = exp.failure_kind else {
            continue;
        };
        let app = exp.app_family.unwrap_or_else(|| "general".to_string());
        let entry = map.entry((fk.clone(), app)).or_insert((0, None));
        entry.0 += 1;
        if entry.1.is_none() {
            entry.1 = exp
                .recovery_strategy
                .or_else(|| successful_recoveries.get(&fk).cloned());
        }
    }

    let mut out: Vec<FailureCluster> = map
        .into_iter()
        .map(|((fk, app), (count, sample_recovery))| FailureCluster {
            failure_kind: fk,
            app_family: app,
            count,
            sample_recovery,
            repeated_mistake_alert: count >= 2,
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count));
    out
}

/// Compute empirical confidence calibration (`Brier score`, `ECE`, `accuracy`) over stored
/// predictions vs independently verified outcomes (`Section 11`).
pub fn compute_calibration_metrics(samples: &[(f32, bool)]) -> CalibrationMetrics {
    if samples.is_empty() {
        return CalibrationMetrics::default();
    }
    let n = samples.len() as f32;
    let mut brier_sum = 0.0f32;
    let mut conf_sum = 0.0f32;
    let mut correct_sum = 0.0f32;

    // 5 equal-width calibration bins: [0,0.2), [0.2,0.4), [0.4,0.6), [0.6,0.8), [0.8,1.0]
    let mut bin_count = [0usize; 5];
    let mut bin_conf = [0.0f32; 5];
    let mut bin_acc = [0.0f32; 5];

    for &(raw_conf, outcome) in samples {
        let p = raw_conf.clamp(0.0, 1.0);
        let y = if outcome { 1.0f32 } else { 0.0f32 };
        brier_sum += (p - y) * (p - y);
        conf_sum += p;
        correct_sum += y;
        let idx = ((p * 5.0).floor() as usize).min(4);
        bin_count[idx] += 1;
        bin_conf[idx] += p;
        bin_acc[idx] += y;
    }

    let mut ece = 0.0f32;
    for i in 0..5 {
        if bin_count[i] > 0 {
            let bc = bin_count[i] as f32;
            ece += (bc / n) * ((bin_acc[i] / bc) - (bin_conf[i] / bc)).abs();
        }
    }

    CalibrationMetrics {
        sample_count: samples.len(),
        accuracy: correct_sum / n,
        mean_predicted_confidence: conf_sum / n,
        brier_score: brier_sum / n,
        expected_calibration_error: ece,
    }
}

/// Format verified troubleshooting hints from past recovery experiences for `app_family`
/// to guide replanning without ever claiming completion from past sessions.
pub fn format_troubleshooting_hints(store: &LocalStore, app_family: Option<&str>) -> String {
    let clusters = cluster_failures(store, 120);
    let target = app_family.map(|s| s.trim().to_ascii_lowercase());
    let relevant: Vec<&FailureCluster> = clusters
        .iter()
        .filter(|c| {
            c.repeated_mistake_alert
                && c.sample_recovery.is_some()
                && (target.as_deref() == Some(c.app_family.as_str()) || c.app_family == "general")
        })
        .take(3)
        .collect();
    if relevant.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = relevant
        .into_iter()
        .map(|c| {
            format!(
                "- Past failure '{}' on {} ({}x) -> try: {}",
                c.failure_kind,
                c.app_family,
                c.count,
                c.sample_recovery.as_deref().unwrap_or("")
            )
        })
        .collect();
    format!("LEARNED RECOVERY HINTS:\n{}\n", lines.join("\n"))
}

/// Evaluate whether a candidate workflow/model version regressed relative to a baseline
/// pass rate & latency budget (for automatic rollback gating!).
pub fn detect_workflow_regression(
    baseline_pass_rate: f32,
    candidate_pass_rate: f32,
    baseline_p95_ms: u64,
    candidate_p95_ms: u64,
) -> (bool, String) {
    if candidate_pass_rate + 0.03 < baseline_pass_rate {
        return (
            true,
            format!(
                "Accuracy regression: {:.1}% < baseline {:.1}%",
                candidate_pass_rate * 100.0,
                baseline_pass_rate * 100.0
            ),
        );
    }
    if baseline_p95_ms > 0 && candidate_p95_ms > (baseline_p95_ms.saturating_mul(135) / 100) {
        return (
            true,
            format!(
                "Latency regression: P95 {} ms > 1.35x baseline {} ms",
                candidate_p95_ms, baseline_p95_ms
            ),
        );
    }
    (false, "Candidate passed regression gate".to_string())
}
