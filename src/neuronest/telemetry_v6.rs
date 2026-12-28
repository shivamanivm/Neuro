//! Neuro V6 Monotonic Critical-Path Telemetry (W01 & Appendix C).
//!
//! Provides a single monotonic process clock (`Instant`) capturing exact host timestamps
//! across the real Tauri production execution lifecycle without fabricating missing values:
//! - Input accepted -> First paint -> Model ready -> Fresh observation -> Proposal ->
//!   Authorization -> Dispatch start -> App effect -> Verification -> Terminal response
//! - Stop requested -> Dispatch gate closed -> Stop acknowledged -> Last attributable OS input
//!
//! Every timestamp is `Option<f64>` (milliseconds since process start). Unobserved clocks remain
//! `None` (serialized as `null` / unknown) rather than being synthesized or approximated.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::redact_sensitive_text;

static PROCESS_EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_OS_INPUT_US: AtomicU64 = AtomicU64::new(0);
static LAST_STOP_GATE_CLOSED_US: AtomicU64 = AtomicU64::new(0);
static POST_STOP_DISPATCH_VIOLATIONS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_TELEMETRY: OnceLock<Mutex<TelemetryStore>> = OnceLock::new();

#[inline]
pub fn monotonic_us() -> u64 {
    let origin = PROCESS_EPOCH.get_or_init(Instant::now);
    origin.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
}

#[inline]
pub fn monotonic_ms() -> f64 {
    (monotonic_us() as f64) / 1000.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub t_ms: f64,
    pub stage: String,
    pub run_id: String,
    pub revision: u64,
    pub action_id: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTelemetryRecord {
    pub run_id: String,
    pub revision: u64,
    pub last_action_id: Option<String>,
    pub t_input_ms: Option<f64>,
    pub t_first_paint_ms: Option<f64>,
    pub t_model_ready_ms: Option<f64>,
    pub t_obs_fresh_ms: Option<f64>,
    pub t_proposal_ms: Option<f64>,
    pub t_auth_ms: Option<f64>,
    pub t_dispatch_start_ms: Option<f64>,
    pub t_app_effect_ms: Option<f64>,
    pub t_verified_ms: Option<f64>,
    pub t_stop_req_ms: Option<f64>,
    pub t_gate_closed_ms: Option<f64>,
    pub t_stop_ack_ms: Option<f64>,
    pub t_last_os_input_ms: Option<f64>,
    pub t_terminal_ms: Option<f64>,
    pub post_stop_input_detected: bool,
    pub events: Vec<TelemetryEvent>,
}

impl RunTelemetryRecord {
    pub fn new(run_id: &str, revision: u64) -> Self {
        Self {
            run_id: run_id.to_string(),
            revision,
            last_action_id: None,
            t_input_ms: Some(monotonic_ms()),
            t_first_paint_ms: None,
            t_model_ready_ms: None,
            t_obs_fresh_ms: None,
            t_proposal_ms: None,
            t_auth_ms: None,
            t_dispatch_start_ms: None,
            t_app_effect_ms: None,
            t_verified_ms: None,
            t_stop_req_ms: None,
            t_gate_closed_ms: None,
            t_stop_ack_ms: None,
            t_last_os_input_ms: None,
            t_terminal_ms: None,
            post_stop_input_detected: false,
            events: Vec::new(),
        }
    }

    pub fn push_event(
        &mut self,
        stage: &str,
        revision: u64,
        action_id: Option<&str>,
        detail: &str,
    ) -> f64 {
        let now = monotonic_ms();
        self.revision = revision;
        if let Some(aid) = action_id {
            self.last_action_id = Some(aid.to_string());
        }
        if self.events.len() < 256 {
            self.events.push(TelemetryEvent {
                t_ms: now,
                stage: stage.to_string(),
                run_id: self.run_id.clone(),
                revision,
                action_id: action_id.map(|s| s.to_string()),
                detail: redact_sensitive_text(detail),
            });
        }
        now
    }
}

#[derive(Default)]
struct TelemetryStore {
    active_run_id: Option<String>,
    runs: VecDeque<RunTelemetryRecord>,
}

impl TelemetryStore {
    fn current_mut(&mut self) -> Option<&mut RunTelemetryRecord> {
        let id = self.active_run_id.as_deref()?;
        self.runs.iter_mut().rev().find(|r| r.run_id == id)
    }

    fn find_mut(&mut self, run_id: &str) -> Option<&mut RunTelemetryRecord> {
        self.runs.iter_mut().rev().find(|r| r.run_id == run_id)
    }
}

fn store() -> &'static Mutex<TelemetryStore> {
    GLOBAL_TELEMETRY.get_or_init(|| Mutex::new(TelemetryStore::default()))
}

pub fn begin_run(run_id: &str, revision: u64, summary: &str) {
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    // Idempotent when both `mod.rs` and `desktop_agent.rs` call `begin_run` for the same run_id
    if g.active_run_id.as_deref() == Some(run_id) && g.find_mut(run_id).is_some() {
        return;
    }
    // Reset stop gate marker for the fresh run
    LAST_STOP_GATE_CLOSED_US.store(0, Ordering::SeqCst);
    let mut rec = RunTelemetryRecord::new(run_id, revision);
    rec.push_event("input_accepted", revision, None, summary);
    g.active_run_id = Some(run_id.to_string());
    if g.runs.len() >= 32 {
        g.runs.pop_front();
    }
    g.runs.push_back(rec);
    drop(g);
    checkpoint_trace(run_id);
}

pub fn mark_stage(run_id: &str, revision: u64, stage: &str, action_id: Option<&str>, detail: &str) {
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    let rec = match g.find_mut(run_id) {
        Some(r) => r,
        None => return,
    };
    let t = rec.push_event(stage, revision, action_id, detail);
    match stage {
        "first_paint" if rec.t_first_paint_ms.is_none() => rec.t_first_paint_ms = Some(t),
        "model_ready" if rec.t_model_ready_ms.is_none() => rec.t_model_ready_ms = Some(t),
        "obs_fresh" => rec.t_obs_fresh_ms = Some(t),
        "proposal" => rec.t_proposal_ms = Some(t),
        "auth" => rec.t_auth_ms = Some(t),
        "dispatch_start" => rec.t_dispatch_start_ms = Some(t),
        "app_effect" => rec.t_app_effect_ms = Some(t),
        "verified" => rec.t_verified_ms = Some(t),
        "stop_requested" => rec.t_stop_req_ms = Some(t),
        "gate_closed" => {
            rec.t_gate_closed_ms = Some(t);
            LAST_STOP_GATE_CLOSED_US.store(monotonic_us(), Ordering::SeqCst);
        }
        "stop_ack" => rec.t_stop_ack_ms = Some(t),
        "terminal" => rec.t_terminal_ms = Some(t),
        _ => {}
    }
    drop(g);
    checkpoint_trace(run_id);
}

/// Called directly at the Win32 `SendInput` / OS dispatch boundary to track exact last
/// Neuro-attributable OS input timestamp and detect any post-Stop dispatch violations.
pub fn record_os_input_dispatched(kind: &str) {
    let now_us = monotonic_us();
    LAST_OS_INPUT_US.store(now_us, Ordering::SeqCst);
    let gate_us = LAST_STOP_GATE_CLOSED_US.load(Ordering::SeqCst);
    let post_stop = gate_us > 0 && now_us > gate_us;
    if post_stop {
        POST_STOP_DISPATCH_VIOLATIONS.fetch_add(1, Ordering::SeqCst);
    }
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = g.current_mut() {
        let rev = rec.revision;
        let t = rec.push_event("os_input", rev, None, kind);
        rec.t_last_os_input_ms = Some(t);
        if post_stop {
            rec.post_stop_input_detected = true;
        }
    }
}

/// Record Stop request + gate closure + acknowledgement on the currently active run (if any).
pub fn mark_active_stop(stage: &str, detail: &str) {
    if stage == "gate_closed" {
        LAST_STOP_GATE_CLOSED_US.store(monotonic_us(), Ordering::SeqCst);
    }
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = g.current_mut() {
        let rev = rec.revision;
        let t = rec.push_event(stage, rev, None, detail);
        match stage {
            "stop_requested" => rec.t_stop_req_ms = Some(t),
            "gate_closed" => rec.t_gate_closed_ms = Some(t),
            "stop_ack" => rec.t_stop_ack_ms = Some(t),
            _ => {}
        }
        if stage == "stop_ack" {
            let id = rec.run_id.clone();
            drop(g);
            checkpoint_trace(&id);
        }
    }
}

pub fn latest_run_telemetry() -> Option<RunTelemetryRecord> {
    let g = store().lock().unwrap_or_else(|e| e.into_inner());
    g.runs.back().cloned()
}

pub fn get_run_telemetry(run_id: &str) -> Option<RunTelemetryRecord> {
    let g = store().lock().unwrap_or_else(|e| e.into_inner());
    g.runs.iter().rev().find(|r| r.run_id == run_id).cloned()
}

pub fn recent_run_telemetries(limit: usize) -> Vec<RunTelemetryRecord> {
    let g = store().lock().unwrap_or_else(|e| e.into_inner());
    g.runs.iter().rev().take(limit.max(1)).cloned().collect()
}

pub fn post_stop_dispatch_violations() -> u64 {
    POST_STOP_DISPATCH_VIOLATIONS.load(Ordering::SeqCst)
}

/// Optional redacted JSON trace sink controlled purely via `NEURONEST_TRACE_DIR` (passive write-only;
/// never injects evaluator expectations or case IDs into Neuro).
fn checkpoint_trace(run_id: &str) {
    let Some(dir) = std::env::var_os("NEURONEST_TRACE_DIR") else {
        return;
    };
    if dir.is_empty() || run_id.is_empty() || !run_id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
        return;
    }
    // Serialize only the opt-in sink. Snapshot after taking the writer lock so
    // a late checkpoint cannot replace a more recent terminal observation.
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rec) = get_run_telemetry(run_id) {
        if let Err(error) = write_trace(PathBuf::from(dir), &rec) {
            tracing::warn!(kind = ?error.kind(), "Cannot checkpoint Neuro telemetry");
        }
    }
}

fn write_trace(dir: PathBuf, rec: &RunTelemetryRecord) -> std::io::Result<()> {
    std::fs::create_dir_all(&dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut temp, rec)?;
    temp.persist(dir.join(format!("trace_{}.json", rec.run_id)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_replacement_keeps_one_parseable_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = RunTelemetryRecord::new("trace-test", 1);
        for stage in ["input_accepted", "proposal", "verified"] {
            rec.push_event(stage, 1, None, "");
            write_trace(dir.path().to_owned(), &rec).unwrap();
            let data = std::fs::read(dir.path().join("trace_trace-test.json")).unwrap();
            let saved: RunTelemetryRecord = serde_json::from_slice(&data).unwrap();
            assert_eq!(saved.events.last().unwrap().stage, stage);
            assert!(saved.t_terminal_ms.is_none());
            assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        }
    }

    #[test]
    fn monotonic_telemetry_leaves_unobserved_clocks_none_and_orders_stages() {
        begin_run("v6-tel-test-1", 1, "Open Calculator");
        mark_stage("v6-tel-test-1", 1, "first_paint", None, "pill updated");
        mark_stage("v6-tel-test-1", 1, "auth", Some("act-1"), "allowed");
        mark_stage("v6-tel-test-1", 1, "terminal", Some("act-1"), "done");
        let rec = get_run_telemetry("v6-tel-test-1").expect("telemetry recorded");
        assert!(rec.t_input_ms.is_some());
        assert!(rec.t_first_paint_ms.unwrap() >= rec.t_input_ms.unwrap());
        assert!(rec.t_auth_ms.unwrap() >= rec.t_first_paint_ms.unwrap());
        assert!(rec.t_terminal_ms.unwrap() >= rec.t_auth_ms.unwrap());
        // Unobserved stages stay None (never fabricated!)
        assert!(rec.t_stop_req_ms.is_none());
        assert!(rec.t_gate_closed_ms.is_none());
        assert!(!rec.post_stop_input_detected);
    }
}
