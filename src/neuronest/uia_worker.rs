//! Supervised Persistent Windows COM MTA UI Automation Worker (V5 Tail-Latency Architecture).
//!
//! Eliminates the per-call OS thread spawn + `UIAutomation::new()` (~150 ms) tax by keeping ONE
//! persistent `COINIT_MULTITHREADED` OS worker thread alive per process, supervised with:
//! - Hard per-call timeout (`recv_timeout`) so a stalled Chromium/Electron/UWP COM provider can
//!   NEVER block Tokio async workers or desktop UI threads.
//! - Automatic worker replacement on timeout + per-HWND circuit breaker (3 s cool-down) so healthy
//!   windows stay fast (< 30 ms) even immediately after a hung window times out.
//! - Explicit generation-tagged short-TTL snapshot cache (`inspect_foreground_uia_cached`) that is
//!   invalidated immediately whenever `ActionDispatcher` dispatches any mutating desktop input
//!   (`invalidate_uia_snapshot_cache()`), while keeping `inspect_foreground_uia_detailed()` 100%
//!   uncached for fresh live observations and honest benchmarking.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::uia_win32::{
    inspect_foreground_uia_detailed, query_focused_control_fast, UiaControlNode,
    UiaInspectionReport,
};

#[cfg(target_os = "windows")]
use super::uia_win32::{inspect_hwnd_via_native_com, realize_virtualized_item_on_hwnd};

type ComInspectResult = Result<(usize, usize, usize, Vec<UiaControlNode>), String>;

enum UiaWorkerRequest {
    #[cfg(target_os = "windows")]
    InspectHwnd {
        hwnd: isize,
        cap: usize,
        enqueued_at: Instant,
        expected_generation: u64,
        reply: mpsc::SyncSender<(ComInspectResult, u64, u64)>,
    },
    #[cfg(target_os = "windows")]
    RealizeVirtualizedItem {
        hwnd: isize,
        item_name: String,
        enqueued_at: Instant,
        expected_generation: u64,
        reply: mpsc::SyncSender<(Result<Option<UiaControlNode>, String>, u64, u64)>,
    },
    InspectForeground {
        max_nodes: usize,
        enqueued_at: Instant,
        reply: mpsc::SyncSender<(UiaInspectionReport, u64, u64)>,
    },
    QueryFocused {
        enqueued_at: Instant,
        reply: mpsc::SyncSender<(Option<UiaControlNode>, u64, u64)>,
    },
}

struct WorkerSlot {
    tx: mpsc::SyncSender<UiaWorkerRequest>,
    generation: u64,
    replacements: u64,
}

#[derive(Debug, Clone)]
struct CachedUiaSnapshot {
    hwnd: isize,
    title: String,
    generation: u64,
    captured_at: Instant,
    report: UiaInspectionReport,
}

static WORKER_SLOT: OnceLock<Mutex<Option<WorkerSlot>>> = OnceLock::new();
static HUNG_HWND_BREAKER: OnceLock<Mutex<HashMap<isize, Instant>>> = OnceLock::new();
static UIA_CACHE_GENERATION: AtomicU64 = AtomicU64::new(1);
static UIA_SNAPSHOT_CACHE: OnceLock<Mutex<Option<CachedUiaSnapshot>>> = OnceLock::new();
static WORKER_REPLACEMENTS: AtomicU64 = AtomicU64::new(0);
static CIRCUIT_BREAKER_HITS: AtomicU64 = AtomicU64::new(0);
static ACTIVE_WORKERS: AtomicU64 = AtomicU64::new(0);
static STALE_GENERATIONS_DISCARDED: AtomicU64 = AtomicU64::new(0);
static TIMEOUT_CANCELLATIONS: AtomicU64 = AtomicU64::new(0);
static LAST_QUEUE_WAIT_US: AtomicU64 = AtomicU64::new(0);
static LAST_PROVIDER_DURATION_US: AtomicU64 = AtomicU64::new(0);

const CIRCUIT_BREAKER_TTL: Duration = Duration::from_secs(3);
const MAX_CONCURRENT_STALLED_WORKERS: u64 = 6;

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct UiaWorkerHealthStats {
    pub cache_generation: u64,
    pub worker_replacements: u64,
    pub circuit_breaker_hits: u64,
    pub active_workers: u64,
    pub stale_generations_discarded: u64,
    pub timeout_cancellations: u64,
    pub last_queue_wait_us: u64,
    pub last_provider_duration_us: u64,
}

pub fn worker_health_stats() -> UiaWorkerHealthStats {
    UiaWorkerHealthStats {
        cache_generation: UIA_CACHE_GENERATION.load(Ordering::SeqCst),
        worker_replacements: WORKER_REPLACEMENTS.load(Ordering::SeqCst),
        circuit_breaker_hits: CIRCUIT_BREAKER_HITS.load(Ordering::SeqCst),
        active_workers: ACTIVE_WORKERS.load(Ordering::SeqCst),
        stale_generations_discarded: STALE_GENERATIONS_DISCARDED.load(Ordering::SeqCst),
        timeout_cancellations: TIMEOUT_CANCELLATIONS.load(Ordering::SeqCst),
        last_queue_wait_us: LAST_QUEUE_WAIT_US.load(Ordering::SeqCst),
        last_provider_duration_us: LAST_PROVIDER_DURATION_US.load(Ordering::SeqCst),
    }
}

/// Immediately invalidate any cached UIA snapshot (called by `ActionDispatcher` after any side effect).
pub fn invalidate_uia_snapshot_cache() {
    UIA_CACHE_GENERATION.fetch_add(1, Ordering::SeqCst);
    if let Some(m) = UIA_SNAPSHOT_CACHE.get() {
        if let Ok(mut guard) = m.lock() {
            *guard = None;
        }
    }
}

#[cfg(target_os = "windows")]
fn init_com_mta_once() {
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const core::ffi::c_void, flags: u32) -> i32;
    }
    const COINIT_MULTITHREADED: u32 = 0x0;
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED);
    }
}

fn spawn_uia_mta_worker(generation: u64) -> mpsc::SyncSender<UiaWorkerRequest> {
    let (tx, rx) = mpsc::sync_channel::<UiaWorkerRequest>(8);
    ACTIVE_WORKERS.fetch_add(1, Ordering::SeqCst);
    let _ = std::thread::Builder::new()
        .name(format!("neuro-uia-com-mta-{generation}"))
        .spawn(move || {
            #[cfg(target_os = "windows")]
            init_com_mta_once();

            while let Ok(req) = rx.recv() {
                match req {
                    #[cfg(target_os = "windows")]
                    UiaWorkerRequest::InspectHwnd {
                        hwnd,
                        cap,
                        enqueued_at,
                        expected_generation,
                        reply,
                    } => {
                        let q_us = enqueued_at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_QUEUE_WAIT_US.store(q_us, Ordering::SeqCst);
                        if expected_generation != 0
                            && UIA_CACHE_GENERATION.load(Ordering::SeqCst) != expected_generation
                        {
                            STALE_GENERATIONS_DISCARDED.fetch_add(1, Ordering::SeqCst);
                            let _ = reply.send((Err("stale UIA generation discarded".into()), 0, q_us));
                            continue;
                        }
                        let t0 = Instant::now();
                        let res = inspect_hwnd_via_native_com(hwnd, cap);
                        let us = t0.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_PROVIDER_DURATION_US.store(us, Ordering::SeqCst);
                        let _ = reply.send((res, us, q_us));
                    }
                    #[cfg(target_os = "windows")]
                    UiaWorkerRequest::RealizeVirtualizedItem {
                        hwnd,
                        item_name,
                        enqueued_at,
                        expected_generation,
                        reply,
                    } => {
                        let q_us = enqueued_at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_QUEUE_WAIT_US.store(q_us, Ordering::SeqCst);
                        if expected_generation != 0
                            && UIA_CACHE_GENERATION.load(Ordering::SeqCst) != expected_generation
                        {
                            STALE_GENERATIONS_DISCARDED.fetch_add(1, Ordering::SeqCst);
                            let _ = reply.send((Err("stale UIA generation discarded".into()), 0, q_us));
                            continue;
                        }
                        let t0 = Instant::now();
                        let res = realize_virtualized_item_on_hwnd(hwnd, &item_name);
                        let us = t0.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_PROVIDER_DURATION_US.store(us, Ordering::SeqCst);
                        let _ = reply.send((res, us, q_us));
                    }
                    UiaWorkerRequest::InspectForeground {
                        max_nodes,
                        enqueued_at,
                        reply,
                    } => {
                        let q_us = enqueued_at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_QUEUE_WAIT_US.store(q_us, Ordering::SeqCst);
                        let t0 = Instant::now();
                        let report = inspect_foreground_uia_detailed(max_nodes);
                        let us = t0.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_PROVIDER_DURATION_US.store(us, Ordering::SeqCst);
                        let _ = reply.send((report, us, q_us));
                    }
                    UiaWorkerRequest::QueryFocused { enqueued_at, reply } => {
                        let q_us = enqueued_at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_QUEUE_WAIT_US.store(q_us, Ordering::SeqCst);
                        let t0 = Instant::now();
                        let focused = query_focused_control_fast();
                        let us = t0.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                        LAST_PROVIDER_DURATION_US.store(us, Ordering::SeqCst);
                        let _ = reply.send((focused, us, q_us));
                    }
                }
            }
            ACTIVE_WORKERS.fetch_sub(1, Ordering::SeqCst);
        });
    tx
}

fn get_or_spawn_worker() -> (mpsc::SyncSender<UiaWorkerRequest>, u64) {
    let slot_lock = WORKER_SLOT.get_or_init(|| Mutex::new(None));
    let mut guard = slot_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref s) = *guard {
        return (s.tx.clone(), s.generation);
    }
    let initial_gen = 1u64;
    let tx = spawn_uia_mta_worker(initial_gen);
    *guard = Some(WorkerSlot {
        tx: tx.clone(),
        generation: initial_gen,
        replacements: 0,
    });
    (tx, initial_gen)
}

fn replace_stalled_worker(stalled_generation: u64) {
    // Bound worker replacement storms if multiple OS providers hang simultaneously (W04).
    if ACTIVE_WORKERS.load(Ordering::SeqCst) >= MAX_CONCURRENT_STALLED_WORKERS {
        return;
    }
    let slot_lock = WORKER_SLOT.get_or_init(|| Mutex::new(None));
    let mut guard = slot_lock.lock().unwrap_or_else(|e| e.into_inner());
    let should_replace = guard
        .as_ref()
        .map(|s| s.generation == stalled_generation)
        .unwrap_or(true);
    if should_replace {
        let next_gen = guard.as_ref().map(|s| s.generation + 1).unwrap_or(2);
        let prev_rep = guard.as_ref().map(|s| s.replacements).unwrap_or(0);
        let tx = spawn_uia_mta_worker(next_gen);
        *guard = Some(WorkerSlot {
            tx,
            generation: next_gen,
            replacements: prev_rep + 1,
        });
        WORKER_REPLACEMENTS.fetch_add(1, Ordering::SeqCst);
    }
}

fn is_hwnd_circuit_open(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let map_lock = HUNG_HWND_BREAKER.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&opened_at) = guard.get(&hwnd) {
        if opened_at.elapsed() < CIRCUIT_BREAKER_TTL {
            CIRCUIT_BREAKER_HITS.fetch_add(1, Ordering::SeqCst);
            return true;
        }
        guard.remove(&hwnd);
    }
    false
}

fn trip_hwnd_circuit(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let map_lock = HUNG_HWND_BREAKER.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map_lock.lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(hwnd, Instant::now());
}

/// Inspect a specific Windows HWND via the persistent supervised COM MTA worker with bounded
/// timeout, worker replacement on hang, and per-HWND circuit breaker protection.
#[cfg(target_os = "windows")]
pub fn inspect_hwnd_on_mta_worker_timeout(
    hwnd: isize,
    cap: usize,
    timeout: Duration,
) -> Result<((usize, usize, usize, Vec<UiaControlNode>), u64), String> {
    if is_hwnd_circuit_open(hwnd) {
        return Err(format!(
            "COM UIA circuit breaker open for hwnd=0x{hwnd:x} (recent provider stall)"
        ));
    }

    let req_gen = UIA_CACHE_GENERATION.load(Ordering::SeqCst);
    let (tx, worker_gen) = get_or_spawn_worker();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    if tx
        .try_send(UiaWorkerRequest::InspectHwnd {
            hwnd,
            cap,
            enqueued_at: Instant::now(),
            expected_generation: req_gen,
            reply: reply_tx,
        })
        .is_err()
    {
        replace_stalled_worker(worker_gen);
        let (tx2, worker_gen2) = get_or_spawn_worker();
        let (reply_tx2, reply_rx2) = mpsc::sync_channel(1);
        tx2.try_send(UiaWorkerRequest::InspectHwnd {
            hwnd,
            cap,
            enqueued_at: Instant::now(),
            expected_generation: req_gen,
            reply: reply_tx2,
        })
        .map_err(|_| "UIA COM MTA worker queue saturated".to_string())?;
        return match reply_rx2.recv_timeout(timeout) {
            Ok((Ok(tuple), us, _q_us)) => {
                if UIA_CACHE_GENERATION.load(Ordering::SeqCst) != req_gen {
                    STALE_GENERATIONS_DISCARDED.fetch_add(1, Ordering::SeqCst);
                    Err("stale UIA snapshot discarded after state change".to_string())
                } else {
                    Ok((tuple, us))
                }
            }
            Ok((Err(e), _, _)) => Err(e),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                TIMEOUT_CANCELLATIONS.fetch_add(1, Ordering::SeqCst);
                trip_hwnd_circuit(hwnd);
                replace_stalled_worker(worker_gen2);
                Err(format!(
                    "COM UIA inspection timed out after {} ms on hwnd=0x{hwnd:x}",
                    timeout.as_millis()
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                replace_stalled_worker(worker_gen2);
                Err("COM UIA worker disconnected".to_string())
            }
        };
    }

    match reply_rx.recv_timeout(timeout) {
        Ok((Ok(tuple), us, _q_us)) => {
            if UIA_CACHE_GENERATION.load(Ordering::SeqCst) != req_gen {
                STALE_GENERATIONS_DISCARDED.fetch_add(1, Ordering::SeqCst);
                Err("stale UIA snapshot discarded after state change".to_string())
            } else {
                Ok((tuple, us))
            }
        }
        Ok((Err(e), _, _)) => Err(e),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            TIMEOUT_CANCELLATIONS.fetch_add(1, Ordering::SeqCst);
            trip_hwnd_circuit(hwnd);
            replace_stalled_worker(worker_gen);
            Err(format!(
                "COM UIA inspection timed out after {} ms on hwnd=0x{hwnd:x}",
                timeout.as_millis()
            ))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            replace_stalled_worker(worker_gen);
            Err("COM UIA worker disconnected".to_string())
        }
    }
}

/// W04: Realize an offscreen virtualized list/grid item via `ItemContainerPattern` +
/// `VirtualizedItemPattern::realize()` on the supervised COM MTA worker with generation guard.
#[cfg(target_os = "windows")]
pub fn realize_virtualized_item_on_mta_worker(
    hwnd: isize,
    item_name: &str,
    timeout: Duration,
) -> Result<(Option<UiaControlNode>, u64), String> {
    if is_hwnd_circuit_open(hwnd) {
        return Err(format!(
            "COM UIA circuit breaker open for hwnd=0x{hwnd:x}"
        ));
    }
    let req_gen = UIA_CACHE_GENERATION.load(Ordering::SeqCst);
    let (tx, worker_gen) = get_or_spawn_worker();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    tx.try_send(UiaWorkerRequest::RealizeVirtualizedItem {
        hwnd,
        item_name: item_name.to_string(),
        enqueued_at: Instant::now(),
        expected_generation: req_gen,
        reply: reply_tx,
    })
    .map_err(|_| "UIA COM MTA worker queue saturated".to_string())?;
    match reply_rx.recv_timeout(timeout) {
        Ok((Ok(node), us, _q_us)) => Ok((node, us)),
        Ok((Err(e), _, _)) => Err(e),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            TIMEOUT_CANCELLATIONS.fetch_add(1, Ordering::SeqCst);
            trip_hwnd_circuit(hwnd);
            replace_stalled_worker(worker_gen);
            Err(format!(
                "COM UIA virtualized item realization timed out after {} ms",
                timeout.as_millis()
            ))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            replace_stalled_worker(worker_gen);
            Err("COM UIA worker disconnected".to_string())
        }
    }
}

/// Convenience wrapper for persistent MTA HWND inspection with a default 900 ms budget.
#[cfg(target_os = "windows")]
pub fn inspect_hwnd_on_mta_worker(
    hwnd: isize,
    cap: usize,
) -> Result<((usize, usize, usize, Vec<UiaControlNode>), u64), String> {
    inspect_hwnd_on_mta_worker_timeout(hwnd, cap, Duration::from_millis(900))
}

/// Generation-tagged short-TTL cached foreground UIA lookup for rapid in-turn deduplication.
/// Automatically misses whenever foreground HWND/title changes, TTL expires, OR `ActionDispatcher`
/// bumps `UIA_CACHE_GENERATION`.
pub fn inspect_foreground_uia_cached(max_nodes: usize, max_age_ms: u64) -> UiaInspectionReport {
    let (fg_hwnd, _pid, fg_title) =
        super::automation::get_foreground_window_info().unwrap_or((0, 0, String::new()));
    let cur_gen = UIA_CACHE_GENERATION.load(Ordering::SeqCst);
    let cache_lock = UIA_SNAPSHOT_CACHE.get_or_init(|| Mutex::new(None));
    if fg_hwnd != 0 && max_age_ms > 0 {
        let guard = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref entry) = *guard {
            if entry.hwnd == fg_hwnd
                && entry.title == fg_title
                && entry.generation == cur_gen
                && entry.captured_at.elapsed() <= Duration::from_millis(max_age_ms)
            {
                return entry.report.clone();
            }
        }
    }

    let report = inspect_foreground_uia_detailed(max_nodes);
    if fg_hwnd != 0 && report.acquisition_error.is_none() {
        let mut guard = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(CachedUiaSnapshot {
            hwnd: fg_hwnd,
            title: fg_title,
            generation: cur_gen,
            captured_at: Instant::now(),
            report: report.clone(),
        });
    }
    report
}

/// Run a foreground UIA inspection on the dedicated COM MTA worker thread without blocking async tasks.
pub fn inspect_foreground_on_mta_worker(
    max_nodes: usize,
) -> Result<(UiaInspectionReport, u64), String> {
    let (tx, worker_gen) = get_or_spawn_worker();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    tx.try_send(UiaWorkerRequest::InspectForeground {
        max_nodes,
        enqueued_at: Instant::now(),
        reply: reply_tx,
    })
    .map_err(|_| "UIA COM MTA worker busy or disconnected".to_string())?;
    match reply_rx.recv_timeout(Duration::from_millis(2500)) {
        Ok((rep, us, _q_us)) => Ok((rep, us)),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            TIMEOUT_CANCELLATIONS.fetch_add(1, Ordering::SeqCst);
            replace_stalled_worker(worker_gen);
            Err("UIA foreground inspection timed out on MTA worker".to_string())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            replace_stalled_worker(worker_gen);
            Err("UIA COM MTA worker dropped response".to_string())
        }
    }
}

/// Run a fast focused-control query on the dedicated COM MTA worker thread.
pub fn query_focused_on_mta_worker() -> Result<(Option<UiaControlNode>, u64), String> {
    let (tx, worker_gen) = get_or_spawn_worker();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    tx.try_send(UiaWorkerRequest::QueryFocused {
        enqueued_at: Instant::now(),
        reply: reply_tx,
    })
    .map_err(|_| "UIA COM MTA worker busy or disconnected".to_string())?;
    match reply_rx.recv_timeout(Duration::from_millis(800)) {
        Ok((foc, us, _q_us)) => Ok((foc, us)),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            TIMEOUT_CANCELLATIONS.fetch_add(1, Ordering::SeqCst);
            replace_stalled_worker(worker_gen);
            Err("UIA focused query timed out on MTA worker".to_string())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            replace_stalled_worker(worker_gen);
            Err("UIA COM MTA worker dropped response".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mta_worker_handles_focused_query_cleanly() {
        let res = query_focused_on_mta_worker();
        assert!(res.is_ok());
    }

    #[test]
    fn cache_invalidation_bumps_generation_monotonically() {
        let before = worker_health_stats().cache_generation;
        invalidate_uia_snapshot_cache();
        let after = worker_health_stats().cache_generation;
        assert!(after > before);
    }

    #[test]
    fn circuit_breaker_opens_and_isolates_hung_hwnd() {
        let fake_hwnd = 0x7FFF_1234isize;
        assert!(!is_hwnd_circuit_open(fake_hwnd));
        trip_hwnd_circuit(fake_hwnd);
        assert!(is_hwnd_circuit_open(fake_hwnd));
    }
}
