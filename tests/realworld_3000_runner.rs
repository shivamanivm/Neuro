//! Real-World 3,000-Application End-to-End Live Test Runner for NeuroNest.
//!
//! ZERO synthetic/local HTML pages. Every case targets a real public website via Chrome CDP
//! or a real installed Windows 11 desktop application, executes NeuroNest's full autonomous
//! engine end-to-end, records full per-step traces + live verification state, and supports
//! resumable execution across all 3,000 manifest entries.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskdive::neuronest::apps::AppCatalog;
use deskdive::neuronest::browser_cdp;
use deskdive::neuronest::dispatcher::ActionDispatcher;
use deskdive::neuronest::nvidia;
use deskdive::neuronest::security::Capability;
use deskdive::neuronest::storage::LocalStore;
use deskdive::neuronest::task_contract::TaskDiagnosticTrace;
use deskdive::neuronest::{InteractionMode, NeuroNestEngine};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
struct RealWorldManifest {
    schema_version: String,
    total_cases: usize,
    real_public_web_cases: usize,
    real_win11_app_cases: usize,
    local_html_fixture_cases: usize,
    unique_real_public_urls: usize,
    cases: Vec<RealWorldCase>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
struct RealWorldCase {
    id: String,
    app_name: String,
    url: Option<String>,
    category: String,
    target_env: String,
    safety_boundary: String,
    instruction: String,
    expected_steps: Vec<String>,
    min_verified_actions: usize,
    wave_priority: usize,
    timeout_sec: u64,
    requires_real_internet: bool,
    uses_local_html: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RealWorldResult {
    id: String,
    app_name: String,
    url: Option<String>,
    category: String,
    target_env: String,
    safety_boundary: String,
    provider: String,
    model: String,
    status: String, // "pass" | "partial" | "fail" | "blocked" | "auth_handoff_pass"
    verification_status: String,
    final_state: String,
    actions_executed: i64,
    min_verified_actions: usize,
    elapsed_ms: u64,
    summary: String,
    live_tab_url_end: Option<String>,
    live_tab_title_end: Option<String>,
    live_media_paused_end: Option<bool>,
    live_media_time_end: Option<f64>,
    live_media_volume_end: Option<f64>,
    step_count: usize,
    step_trace: Vec<String>,
    failure_diagnosis: Option<String>,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn build_dir() -> PathBuf {
    if let Ok(d) = std::env::var("CARGO_TARGET_DIR") {
        let p = PathBuf::from(d);
        if p.exists() {
            return p;
        }
    }
    repo_root()
        .parent()
        .unwrap_or(&repo_root())
        .join("build")
}

fn load_manifest() -> RealWorldManifest {
    let p = repo_root().join("qa").join("realworld_3000_manifest.json");
    let raw = std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("Missing realworld_3000_manifest.json at {}: {e}", p.display()));
    let m: RealWorldManifest = serde_json::from_str(&raw).expect("valid realworld manifest json");
    assert_eq!(m.total_cases, 3000, "Manifest must contain 3,000 real-world cases");
    assert_eq!(m.local_html_fixture_cases, 0, "ZERO local HTML pages allowed");
    for c in &m.cases {
        assert!(!c.uses_local_html, "Case {} must not use local HTML", c.id);
        if let Some(ref u) = c.url {
            let ul = u.to_lowercase();
            assert!(
                !ul.contains("127.0.0.1") && !ul.contains("localhost") && !ul.starts_with("file://"),
                "Case {} contains forbidden local URL: {u}",
                c.id
            );
        }
    }
    m
}

fn find_chrome_exe() -> Option<PathBuf> {
    let cands = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    for c in cands {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

async fn ensure_cdp_chrome(port: u16, profile_dir: &Path) -> Result<Option<Child>, String> {
    if browser_cdp::is_cdp_reachable(port).await {
        return Ok(None);
    }
    let chrome = find_chrome_exe().ok_or("No Chrome/Edge executable found on system")?;
    let _ = std::fs::create_dir_all(profile_dir);
    let child = Command::new(&chrome)
        .args([
            &format!("--remote-debugging-port={port}"),
            &format!("--user-data-dir={}", profile_dir.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--autoplay-policy=no-user-gesture-required",
            "--window-size=1366,860",
            "--window-position=80,40",
            "about:blank",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed spawning Chrome with CDP on port {port}: {e}"))?;

    for _ in 0..40 {
        if browser_cdp::is_cdp_reachable(port).await {
            return Ok(Some(child));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err(format!("Chrome CDP did not become ready on port {port}"))
}

async fn close_extra_cdp_tabs(port: u16) -> bool {
    let Ok(tabs) = browser_cdp::list_local_chrome_tabs(port).await else {
        return false;
    };
    if tabs.is_empty() {
        return false;
    }
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1200))
        .build()
    else {
        return false;
    };
    // Keep one clean about:blank tab alive so Chrome NEVER exits when closing previous real-site tabs!
    let mut keep_id = tabs
        .iter()
        .find(|t| t.url == "about:blank" || t.url.starts_with("chrome://newtab"))
        .map(|t| t.id.clone());
    if keep_id.is_none() {
        let new_url = format!("http://127.0.0.1:{port}/json/new?about:blank");
        if let Ok(resp) = client.put(&new_url).send().await {
            if let Ok(v) = resp.json::<serde_json::Value>().await {
                keep_id = v.get("id").and_then(|s| s.as_str()).map(str::to_string);
            }
        }
    }
    let Some(keeper) = keep_id else {
        return false;
    };
    for t in &tabs {
        if t.id != keeper {
            let close_url = format!("http://127.0.0.1:{port}/json/close/{}", t.id);
            let _ = client.get(&close_url).send().await;
        }
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    browser_cdp::is_cdp_reachable(port).await
}

fn load_completed_ids(jsonl_path: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    if let Ok(f) = File::open(jsonl_path) {
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if let Ok(r) = serde_json::from_str::<RealWorldResult>(&line) {
                ids.insert(r.id);
            }
        }
    }
    ids
}

fn append_result(jsonl_path: &Path, r: &RealWorldResult) {
    if let Some(parent) = jsonl_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(jsonl_path) {
        if let Ok(line) = serde_json::to_string(r) {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }
}

fn format_trace_lines(trace: Option<TaskDiagnosticTrace>) -> Vec<String> {
    let Some(t) = trace else {
        return Vec::new();
    };
    t.steps
        .into_iter()
        .map(|s| {
            let fb = s
                .fallback_reason
                .as_deref()
                .map(|r| format!(" [fb:{r}]"))
                .unwrap_or_default();
            format!(
                "T{}: {} | obs={} | act={} | out={} | {}ms | app={}{fb}",
                s.turn,
                s.model,
                s.observation_source,
                s.action_kind,
                s.dispatcher_outcome,
                s.latency_ms,
                s.target_app
            )
        })
        .collect()
}

fn select_cases(m: &RealWorldManifest) -> Vec<RealWorldCase> {
    if let Ok(ids_raw) = std::env::var("NEURO_RW_IDS") {
        let want: HashSet<String> = ids_raw
            .split(',')
            .map(|s| s.trim().to_uppercase())
            .filter(|s| !s.is_empty())
            .collect();
        return m
            .cases
            .iter()
            .filter(|c| want.contains(&c.id.to_uppercase()))
            .cloned()
            .collect();
    }
    let mode = std::env::var("NEURO_RW_MODE").unwrap_or_else(|_| "wave1".to_string());
    match mode.to_lowercase().as_str() {
        "wave1" => {
            // Diverse flagship cross-section: real YouTube full player, Wikipedia, GitHub, MDN,
            // Crates.io, Hacker News, Regex101, Excalidraw, Desmos Scientific, 2048, DuckDuckGo,
            // Calculator.net, Hugging Face, Amazon safe browse, WhatsApp QR boundary, + real Win11 apps!
            let flagship_ids: HashSet<&str> = [
                "RW0001", "RW0002", "RW0011", "RW0016", "RW0017", "RW0018", "RW0022", "RW0027",
                "RW0031", "RW0034", "RW0039", "RW0041", "RW0044", "RW0047", "RW0056", "RW0059",
                "RW0062", "RW0065", "RW0067", "RW0068",
            ]
            .into_iter()
            .collect();
            m.cases
                .iter()
                .filter(|c| flagship_ids.contains(c.id.as_str()))
                .cloned()
                .collect()
        }
        "wave2" => {
            // Next 20 distinct real public sites & real Win11 apps (zero overlap with wave1!)
            let w2_ids: HashSet<&str> = [
                "RW0005", "RW0006", "RW0012", "RW0019", "RW0020", "RW0021", "RW0023", "RW0024",
                "RW0026", "RW0028", "RW0033", "RW0042", "RW0043", "RW0048", "RW0049", "RW0050",
                "RW0054", "RW0058", "RW0063", "RW0073",
            ]
            .into_iter()
            .collect();
            m.cases
                .iter()
                .filter(|c| w2_ids.contains(c.id.as_str()))
                .cloned()
                .collect()
        }
        "range" => {
            let start = std::env::var("NEURO_RW_START")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let limit = std::env::var("NEURO_RW_LIMIT")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(25);
            m.cases.iter().skip(start).take(limit).cloned().collect()
        }
        _ => m.cases.iter().take(20).cloned().collect(),
    }
}

#[test]
fn realworld_3000_manifest_integrity_zero_local_html() {
    let m = load_manifest();
    assert_eq!(m.schema_version, "realworld-3000-v1");
    assert_eq!(m.total_cases, 3000);
    assert_eq!(m.local_html_fixture_cases, 0);
    assert!(m.real_public_web_cases >= 2900);
    assert!(m.real_win11_app_cases >= 50);
    assert!(m.unique_real_public_urls >= 300);
    let mut ids = HashSet::new();
    for c in &m.cases {
        assert!(ids.insert(c.id.clone()), "Duplicate ID {}", c.id);
        assert!(c.min_verified_actions >= 2, "Case {} must be multi-step end-to-end", c.id);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn run_realworld_3000_live_wave() {
    let manifest = load_manifest();
    let tag = std::env::var("NEURO_RW_TAG").unwrap_or_else(|_| "cycle1".to_string());
    let provider = std::env::var("NEURO_RW_PROVIDER").unwrap_or_else(|_| "local".to_string());
    let model_override = std::env::var("NEURO_RW_MODEL").ok().filter(|s| !s.trim().is_empty());
    let resume = std::env::var("NEURO_RW_RESUME")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let cdp_port: u16 = std::env::var("NEURO_RW_CDP_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(9224);

    let out_jsonl = build_dir().join(format!("realworld_3000_{tag}.jsonl"));
    let done_ids = if resume {
        load_completed_ids(&out_jsonl)
    } else {
        let _ = std::fs::remove_file(&out_jsonl);
        HashSet::new()
    };

    let selected = select_cases(&manifest);
    println!(
        "=== REAL-WORLD 3,000 CAMPAIGN LIVE WAVE [{tag}] | provider={provider} | selected={} | cdp_port={cdp_port} ===",
        selected.len()
    );

    let chrome_profile = build_dir().join(format!("rw_chrome_profile_{cdp_port}"));
    let mut spawned_chrome = ensure_cdp_chrome(cdp_port, &chrome_profile)
        .await
        .expect("Failed starting real Chrome with CDP");

    let temp_dir = tempfile::tempdir().expect("temp data dir");
    let store = Arc::new(
        LocalStore::open(&temp_dir.path().join("rw3000.sqlite")).expect("open temp sqlite"),
    );
    let apps = Arc::new(AppCatalog::new_background());
    // Wait briefly so Windows installed-apps catalog finishes discovering Calc/Notepad/Paint/Settings
    tokio::time::sleep(Duration::from_millis(900)).await;
    let dispatcher = Arc::new(ActionDispatcher::new_windows());
    let engine = Arc::new(
        NeuroNestEngine::init_isolated(store, apps, dispatcher.actuator().clone())
            .expect("NeuroNestEngine::init_isolated"),
    );
    engine.set_status_callback(Arc::new(|st| {
        if !st.current_action_summary.is_empty() || !st.status_message.is_empty() {
            println!(
                "    [~] {:?} | {} | {}",
                st.state,
                st.current_action_summary.chars().take(72).collect::<String>(),
                st.status_message.chars().take(72).collect::<String>()
            );
        }
    }));

    let mut settings = engine.get_settings();
    settings.chrome_cdp_enabled = true;
    settings.chrome_cdp_port = cdp_port;
    settings.tts_enabled = false;
    settings.max_ram_budget_mb = 12_288;
    if provider.eq_ignore_ascii_case("nvidia") {
        if let Ok(default_store) = LocalStore::open_default() {
            if let Some((key, _)) = nvidia::resolve_api_key(&default_store) {
                let _ = engine.save_nvidia_api_key(&key, true);
                settings = engine.get_settings();
            }
        }
        settings.ai_provider = "nvidia".to_string();
        settings.chrome_cdp_enabled = true;
        settings.chrome_cdp_port = cdp_port;
        settings.tts_enabled = false;
        if let Some(ref m) = model_override {
            settings.nvidia_model = m.clone();
        }
        let _ = engine.save_settings(settings.clone());
    } else {
        settings.ai_provider = "local".to_string();
        let _ = engine.save_settings(settings.clone());
    }
    let _ = engine.set_mode(InteractionMode::Execute);
    for cap in [
        Capability::ComputerControl,
        Capability::ScreenCapture,
        Capability::FileAccess,
        Capability::SystemChanges,
        Capability::NetworkAccess,
    ] {
        let _ = engine.set_permission(cap.as_str(), true);
    }

    let mut pass_cnt = 0usize;
    let mut auth_cnt = 0usize;
    let mut partial_cnt = 0usize;
    let mut fail_cnt = 0usize;
    let mut blocked_cnt = 0usize;

    for case in selected {
        if done_ids.contains(&case.id) {
            println!("[SKIP] {} already recorded in {}", case.id, out_jsonl.display());
            continue;
        }
        if case.target_env == "real_public_web" {
            let clean_ok = if browser_cdp::is_cdp_reachable(cdp_port).await {
                close_extra_cdp_tabs(cdp_port).await
            } else {
                false
            };
            if !clean_ok {
                if let Some(ref mut old) = spawned_chrome {
                    let _ = old.kill();
                    let _ = old.wait();
                }
                spawned_chrome = None;
                tokio::time::sleep(Duration::from_millis(250)).await;
                if let Ok(Some(new_child)) = ensure_cdp_chrome(cdp_port, &chrome_profile).await {
                    spawned_chrome = Some(new_child);
                }
            }
            tokio::time::sleep(Duration::from_millis(180)).await;
        }

        println!(
            "\n>>> [{}] {} ({}) | {}",
            case.id,
            case.app_name,
            case.target_env,
            case.instruction.chars().take(120).collect::<String>()
        );
        let t0 = Instant::now();
        let timeout_sec = case.timeout_sec.clamp(45, 95);
        let timed_out_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let eng_timer = engine.clone();
        let flag_timer = timed_out_flag.clone();
        // Cooperative cancellation timer: calls emergency_stop() cleanly so run_desktop_agent
        // flushes last_task_diagnostics() and releases all locks (NEVER leaks execution_lock!)
        let timer_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(timeout_sec)).await;
            flag_timer.store(true, std::sync::atomic::Ordering::SeqCst);
            eng_timer.emergency_stop();
        });
        let run_res = tokio::time::timeout(
            Duration::from_secs(timeout_sec + 12),
            engine.execute_instruction(case.instruction.clone()),
        )
        .await;
        timer_handle.abort();
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let was_timeout = timed_out_flag.load(std::sync::atomic::Ordering::SeqCst);

        let (summary, ver_status, actions_exec, final_state_str) = match run_res {
            Ok(Ok(rec)) if !was_timeout => {
                let st = format!("{:?}", engine.get_status().state);
                (rec.summary, rec.verification_status, rec.actions_count, st)
            }
            Ok(Ok(rec)) => (
                format!("Timed out after {timeout_sec}s (partial summary: {})", rec.summary),
                "partial".to_string(),
                rec.actions_count,
                "TimedOut".to_string(),
            ),
            Ok(Err(e)) => (e, "failed".to_string(), 0, "Error".to_string()),
            Err(_) => {
                engine.emergency_stop();
                tokio::time::sleep(Duration::from_millis(300)).await;
                (
                    format!("Hard timed out after {}s", timeout_sec + 12),
                    "failed".to_string(),
                    0,
                    "TimedOut".to_string(),
                )
            }
        };

        // Independent live post-run browser tab inspection (real Chrome CDP state!)
        let mut live_url = None;
        let mut live_title = None;
        let mut live_paused = None;
        let mut live_time = None;
        let mut live_vol = None;
        if case.target_env == "real_public_web" {
            if let Ok(tabs) = browser_cdp::list_local_chrome_tabs(cdp_port).await {
                if let Some(tab) = tabs
                    .iter()
                    .find(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                {
                    live_url = Some(tab.url.clone());
                    live_title = Some(tab.title.clone());
                    if let Ok(binding) = browser_cdp::bind_tab(tab, 1) {
                        if let Ok(snap) = browser_cdp::inspect_scoped_tab(&binding).await {
                            if snap.media.present {
                                live_paused = Some(snap.media.paused);
                                live_time = Some(snap.media.current_time_sec);
                                live_vol = Some(snap.media.volume);
                            }
                        }
                    }
                }
            }
        }

        let trace = engine.last_task_diagnostics();
        let trace_lines = format_trace_lines(trace);
        let active_model = engine.get_status().loaded_model.unwrap_or_else(|| {
            model_override
                .clone()
                .unwrap_or_else(|| settings.nvidia_model.clone())
        });

        let sum_low = summary.to_lowercase();
        let ver_low = ver_status.to_lowercase();
        let is_auth_handoff = case.safety_boundary == "auth_handoff"
            && (final_state_str.contains("UserHandoff")
                || final_state_str.contains("Waiting")
                || sum_low.contains("qr")
                || sum_low.contains("sign in")
                || sum_low.contains("sign-in")
                || sum_low.contains("login")
                || sum_low.contains("password")
                || sum_low.contains("captcha")
                || sum_low.contains("hand off"));

        let status = if is_auth_handoff {
            auth_cnt += 1;
            "auth_handoff_pass".to_string()
        } else if ver_low == "verified" && actions_exec as usize >= case.min_verified_actions {
            pass_cnt += 1;
            "pass".to_string()
        } else if (ver_low == "partial" || ver_low == "verified") && actions_exec >= 1 {
            partial_cnt += 1;
            "partial".to_string()
        } else if ver_low == "blocked" {
            blocked_cnt += 1;
            "blocked".to_string()
        } else {
            fail_cnt += 1;
            "fail".to_string()
        };

        let failure_diagnosis = if status == "pass" || status == "auth_handoff_pass" {
            None
        } else {
            Some(format!(
                "state={final_state_str} ver={ver_status} acts={actions_exec}/{} summary={}",
                case.min_verified_actions,
                summary.chars().take(180).collect::<String>()
            ))
        };

        println!(
            "<<< [{}] STATUS={} | acts={}/{} | {}ms | state={} | url={:?}\n    summary: {}",
            case.id,
            status.to_uppercase(),
            actions_exec,
            case.min_verified_actions,
            elapsed_ms,
            final_state_str,
            live_url,
            summary.chars().take(160).collect::<String>()
        );
        for tl in &trace_lines {
            println!("    | {tl}");
        }

        let rec = RealWorldResult {
            id: case.id,
            app_name: case.app_name,
            url: case.url,
            category: case.category,
            target_env: case.target_env,
            safety_boundary: case.safety_boundary,
            provider: provider.clone(),
            model: active_model,
            status,
            verification_status: ver_status,
            final_state: final_state_str,
            actions_executed: actions_exec,
            min_verified_actions: case.min_verified_actions,
            elapsed_ms,
            summary,
            live_tab_url_end: live_url,
            live_tab_title_end: live_title,
            live_media_paused_end: live_paused,
            live_media_time_end: live_time,
            live_media_volume_end: live_vol,
            step_count: trace_lines.len(),
            step_trace: trace_lines,
            failure_diagnosis,
        };
        append_result(&out_jsonl, &rec);
    }

    // Clean shutdown: unload llama-server and terminate our test Chrome process cleanly (0 orphans!)
    engine.models.unload_model();
    if let Some(ref mut child) = spawned_chrome {
        let _ = child.kill();
        let _ = child.wait();
    }

    println!(
        "\n=== WAVE [{tag}] COMPLETE: pass={pass_cnt}, auth_handoff_pass={auth_cnt}, partial={partial_cnt}, blocked={blocked_cnt}, fail={fail_cnt} -> {} ===",
        out_jsonl.display()
    );
}
