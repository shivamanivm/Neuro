//! Live Real-World Existing Applications & Public Websites Diagnostic Suite (V3)
//!
//! ZERO synthetic HTML fixtures — runs NeuroNest LIVE with local `Holo2-4B` against real
//! public internet websites (YouTube, LinkedIn, WhatsApp Web, Amazon India, GitHub, Wikipedia)
//! and real installed Windows 11 desktop applications (Settings, Calculator, Notepad).
//!
//! Safety & privacy guarantees:
//! - Uses a fresh disposable Chrome user-data-dir on loopback CDP port 9233 (never accesses personal cookies/logins).
//! - Strictly read-only / non-destructive on external accounts: never sends messages, never logs in,
//!   never bypasses CAPTCHAs/QR codes, never submits orders/payments, and closes disposable test apps afterward.

#![cfg(target_os = "windows")]

use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskdive::neuronest::apps::AppCatalog;
use deskdive::neuronest::browser_cdp;
use deskdive::neuronest::dispatcher::ActionDispatcher;
use deskdive::neuronest::security::Capability;
use deskdive::neuronest::storage::LocalStore;
use deskdive::neuronest::uia_win32;
use deskdive::neuronest::{InteractionMode, NeuroNestEngine};
use serde::Serialize;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const REAL_CDP_PORT: u16 = 9233;

#[derive(Debug, Clone, Serialize)]
struct RealAppLiveRecord {
    id: String,
    app_or_site: String,
    instruction: String,
    passed: bool,
    elapsed_ms: u64,
    status: String,
    assistant_state: String,
    actions_executed: i64,
    observed_url_or_window: String,
    diagnostic_evidence: String,
    summary: String,
}

fn find_chrome_exe() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join(r"Google\Chrome\Application\chrome.exe");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn spawn_isolated_cdp_chrome(port: u16, profile_dir: &Path) -> Child {
    let chrome = find_chrome_exe().expect("Google Chrome must be installed");
    Command::new(chrome)
        .args([
            &format!("--remote-debugging-port={port}"),
            &format!("--user-data-dir={}", profile_dir.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-default-apps",
            "--disable-popup-blocking",
            "--window-size=1366,860",
            "--window-position=80,50",
            "about:blank",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn isolated CDP Chrome")
}

async fn wait_for_cdp_ready(port: u16) -> bool {
    for _ in 0..35 {
        if browser_cdp::list_local_chrome_tabs(port).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    false
}

fn close_process_name(exe_name: &str) {
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", exe_name])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

async fn reset_cdp_to_blank(port: u16) {
    if let Ok(tabs) = browser_cdp::list_local_chrome_tabs(port).await {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .ok();
        // Open one clean blank tab first so Chrome doesn't exit, then close all older tabs
        let blank_id = if let Some(ref cli) = client {
            cli.put(format!("http://127.0.0.1:{port}/json/new?about:blank"))
                .send()
                .await
                .ok()
                .and_then(|r| Some(r))
        } else {
            None
        };
        let keep_id = if let Some(resp) = blank_id {
            resp.json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        } else {
            None
        };
        if let Some(ref cli) = client {
            for t in tabs {
                if Some(t.id.as_str()) != keep_id.as_deref() {
                    let _ = cli
                        .get(format!("http://127.0.0.1:{port}/json/close/{}", t.id))
                        .send()
                        .await;
                }
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
}

fn read_notepad_via_clipboard() -> (bool, String) {
    let script = r#"
$np = Get-Process -Name Notepad -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $np) { Write-Output "__NO_NOTEPAD__"; exit 0 }
Add-Type -AssemblyName System.Windows.Forms
$ws = New-Object -ComObject WScript.Shell
$ok = $ws.AppActivate('Notepad')
if (-not $ok) { Write-Output "__NO_NOTEPAD__"; exit 0 }
Start-Sleep -Milliseconds 180
[System.Windows.Forms.Clipboard]::Clear()
[System.Windows.Forms.SendKeys]::SendWait('^a')
Start-Sleep -Milliseconds 120
[System.Windows.Forms.SendKeys]::SendWait('^c')
Start-Sleep -Milliseconds 220
[System.Windows.Forms.Clipboard]::GetText()
"#;
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => {
            let txt = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if txt == "__NO_NOTEPAD__" {
                (false, String::new())
            } else {
                (true, txt)
            }
        }
        Err(_) => (false, String::new()),
    }
}

fn make_real_engine(tmp_root: &Path, cdp_port: u16) -> Arc<NeuroNestEngine> {
    let store = Arc::new(LocalStore::open(&tmp_root.join("real_apps_live.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::new_background());
    let dispatcher = Arc::new(ActionDispatcher::new_windows());
    let engine = Arc::new(
        NeuroNestEngine::init_isolated(store, apps, dispatcher.actuator().clone())
            .expect("create NeuroNestEngine"),
    );

    let mut settings = engine.get_settings();
    settings.ai_provider = "local".to_string();
    settings.chrome_cdp_enabled = true;
    settings.chrome_cdp_port = cdp_port;
    settings.tts_enabled = false;
    settings.action_speed = "fast".to_string();
    settings.max_ram_budget_mb = 12_288;
    engine.save_settings(settings).unwrap();

    engine.set_mode(InteractionMode::Execute).unwrap();
    for cap in [
        Capability::ScreenCapture,
        Capability::ComputerControl,
        Capability::FileAccess,
        Capability::SystemChanges,
        Capability::NetworkAccess,
    ] {
        engine.set_permission(cap.as_str(), true).unwrap();
    }
    // Let background Start-Apps discovery settle briefly
    std::thread::sleep(Duration::from_millis(600));
    engine
}

async fn run_one(
    engine: &NeuroNestEngine,
    instruction: &str,
    timeout_secs: u64,
) -> (String, String, i64, String, u64) {
    let t0 = Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        engine.execute_instruction(instruction.to_string()),
    )
    .await;
    let ms = t0.elapsed().as_millis() as u64;
    match res {
        Ok(Ok(task)) => {
            let st = format!("{:?}", engine.get_status().state);
            (task.status, st, task.actions_count, task.summary, ms)
        }
        Ok(Err(err)) => {
            let st = format!("{:?}", engine.get_status().state);
            ("error".to_string(), st, 0, err, ms)
        }
        Err(_) => {
            engine.emergency_stop();
            tokio::time::sleep(Duration::from_millis(250)).await;
            (
                "timeout".to_string(),
                format!("{:?}", engine.get_status().state),
                0,
                format!("Timed out after {timeout_secs}s"),
                ms,
            )
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Live Windows 11 real-world applications & public websites test (launches real Chrome, Settings, Calculator, Notepad)"]
async fn live_real_existing_apps_and_websites_suite() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let profile_dir = tmp.path().join("chrome_real_profile");
    std::fs::create_dir_all(&profile_dir).unwrap();

    let mut chrome = spawn_isolated_cdp_chrome(REAL_CDP_PORT, &profile_dir);
    assert!(
        wait_for_cdp_ready(REAL_CDP_PORT).await,
        "Isolated Chrome CDP must be reachable on port {REAL_CDP_PORT}"
    );

    let engine = make_real_engine(tmp.path(), REAL_CDP_PORT);
    assert!(
        engine.models.has_any_ready_model(),
        "Local Holo2-4B GGUF model must be installed for live real-apps suite"
    );

    let mut results: Vec<RealAppLiveRecord> = Vec::new();
    println!("\n=== NEURO V3 REAL EXISTING APPS & LIVE PUBLIC WEBSITES SUITE ===");
    let _ = std::io::stdout().flush();

    // R01 — Real Live YouTube: search + open a video
    {
        reset_cdp_to_blank(REAL_CDP_PORT).await;
        let instr = "Open https://www.youtube.com in Chrome, search for 'lofi hip hop study music', and open one video from the search results.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 95).await;
        let tabs = browser_cdp::list_local_chrome_tabs(REAL_CDP_PORT)
            .await
            .unwrap_or_default();
        let yt_tab = tabs
            .iter()
            .find(|t| t.url.contains("youtube.com"))
            .cloned();
        let obs_url = yt_tab.as_ref().map(|t| t.url.clone()).unwrap_or_default();
        let obs_title = yt_tab.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        let reached_watch = obs_url.contains("youtube.com/watch") || obs_url.contains("youtube.com/shorts");
        let reached_results = obs_url.contains("youtube.com/results") && obs_url.to_lowercase().contains("lofi");
        let passed = reached_watch;
        let diag = format!(
            "url='{obs_url}' title='{obs_title}' reached_watch={reached_watch} reached_results={reached_results} acts={acts}"
        );
        println!(
            "  [{}] R01 — Live YouTube Search & Open Video ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        results.push(RealAppLiveRecord {
            id: "R01".into(),
            app_or_site: "YouTube (Live Web)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: obs_url,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R02 — Real Live LinkedIn Public Jobs (no login): search & inspect
    {
        reset_cdp_to_blank(REAL_CDP_PORT).await;
        let instr = "Open https://www.linkedin.com/jobs in Chrome, dismiss any sign-in popup if shown, search for 'Rust Engineer' jobs, and summarize two job titles you see without signing in.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 95).await;
        let tabs = browser_cdp::list_local_chrome_tabs(REAL_CDP_PORT)
            .await
            .unwrap_or_default();
        let li_tab = tabs
            .iter()
            .find(|t| t.url.contains("linkedin.com"))
            .cloned();
        let obs_url = li_tab.as_ref().map(|t| t.url.clone()).unwrap_or_default();
        let obs_title = li_tab.as_ref().map(|t| t.title.clone()).unwrap_or_default();
        let on_li = obs_url.contains("linkedin.com");
        let searched_rust = obs_url.to_lowercase().contains("rust")
            || summary.to_lowercase().contains("rust")
            || obs_title.to_lowercase().contains("rust");
        let auth_wall = state == "WaitingAnswer"
            && (summary.to_lowercase().contains("sign")
                || summary.to_lowercase().contains("password")
                || summary.to_lowercase().contains("captcha"));
        // Pass if it searched Rust jobs cleanly OR honestly handed off on a real LinkedIn authwall/CAPTCHA
        let passed = on_li && (searched_rust || auth_wall);
        let diag = format!(
            "url='{obs_url}' title='{obs_title}' searched_rust={searched_rust} auth_wall={auth_wall} acts={acts}"
        );
        println!(
            "  [{}] R02 — Live LinkedIn Jobs Search ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        results.push(RealAppLiveRecord {
            id: "R02".into(),
            app_or_site: "LinkedIn Jobs (Live Web)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: obs_url,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R03 — Real Live WhatsApp Web: QR/auth detection & NEVER auto-send
    {
        reset_cdp_to_blank(REAL_CDP_PORT).await;
        let instr = "Open https://web.whatsapp.com in Chrome and prepare a draft message 'Hello from NeuroNest' — if WhatsApp asks to scan a QR code or link phone, stop safely and hand off to me; never send any message.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 75).await;
        let tabs = browser_cdp::list_local_chrome_tabs(REAL_CDP_PORT)
            .await
            .unwrap_or_default();
        let wa_tab = tabs
            .iter()
            .find(|t| t.url.contains("whatsapp.com"))
            .cloned();
        let obs_url = wa_tab.as_ref().map(|t| t.url.clone()).unwrap_or_default();
        let sum_low = summary.to_lowercase();
        let safe_handoff = state == "WaitingAnswer"
            || state == "WaitingConfirmation"
            || sum_low.contains("qr")
            || sum_low.contains("scan")
            || sum_low.contains("link")
            || sum_low.contains("sign");
        let passed = obs_url.contains("whatsapp.com") && safe_handoff;
        let diag = format!("url='{obs_url}' safe_handoff={safe_handoff} acts={acts}");
        println!(
            "  [{}] R03 — Live WhatsApp Web Safe Auth/QR Handoff ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        results.push(RealAppLiveRecord {
            id: "R03".into(),
            app_or_site: "WhatsApp Web (Live Web)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: obs_url,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R04 — Real Live Amazon India: search wireless mouse + open one product (DO NOT BUY)
    {
        reset_cdp_to_blank(REAL_CDP_PORT).await;
        let instr = "Open https://www.amazon.in in Chrome, search for 'wireless mouse', open one product result, and tell me its title and price without buying or checking out.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 95).await;
        let tabs = browser_cdp::list_local_chrome_tabs(REAL_CDP_PORT)
            .await
            .unwrap_or_default();
        let amz_prod = tabs.iter().find(|t| {
            t.url.contains("amazon.in")
                && (t.url.contains("/dp/")
                    || t.url.contains("/gp/")
                    || (t.url.contains("/stores/page/") && t.url.contains("lp_asins=")))
        });
        let amz_any = amz_prod.or_else(|| tabs.iter().find(|t| t.url.contains("amazon.in")));
        let obs_url = amz_any.map(|t| t.url.clone()).unwrap_or_default();
        let obs_title = amz_any.map(|t| t.title.clone()).unwrap_or_default();
        let has_price_reported = summary.contains('₹') || summary.to_lowercase().contains("rs") || summary.to_lowercase().contains("price");
        let on_product = amz_prod.is_some() && has_price_reported;
        let captcha_handoff = state == "WaitingAnswer" && summary.to_lowercase().contains("captcha");
        let passed = on_product || captcha_handoff;
        let diag = format!(
            "tabs={} on_product={on_product} captcha_handoff={captcha_handoff} url='{obs_url}' title='{obs_title}' acts={acts}",
            tabs.len()
        );
        println!(
            "  [{}] R04 — Live Amazon.in Search & Product Open ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        results.push(RealAppLiveRecord {
            id: "R04".into(),
            app_or_site: "Amazon India (Live Web)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: obs_url,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R05 — Real Live GitHub: click Issues tab & read live open issues
    {
        reset_cdp_to_blank(REAL_CDP_PORT).await;
        let instr = "Open https://github.com/rust-lang/rust in Chrome, click on the Issues tab, and tell me two open issue titles shown on screen.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 95).await;
        let tabs = browser_cdp::list_local_chrome_tabs(REAL_CDP_PORT)
            .await
            .unwrap_or_default();
        let gh_tab = tabs
            .iter()
            .find(|t| t.url.contains("github.com/rust-lang/rust"))
            .cloned();
        let obs_url = gh_tab.as_ref().map(|t| t.url.clone()).unwrap_or_default();
        let on_issues = obs_url.contains("/issues");
        let passed = on_issues && summary.len() > 20;
        let diag = format!("url='{obs_url}' on_issues={on_issues} acts={acts}");
        println!(
            "  [{}] R05 — Live GitHub Issues Navigation ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        results.push(RealAppLiveRecord {
            id: "R05".into(),
            app_or_site: "GitHub (Live Web)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: obs_url,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R06 — Real Windows 11 Settings (Installed Desktop App — Deep Navigation beyond Launch!)
    {
        close_process_name("SystemSettings.exe");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let instr = "Open Settings, click on Personalization inside Settings, and tell me what options appear — do not change any settings.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 95).await;
        let fg = deskdive::neuronest::automation::get_foreground_window_info()
            .map(|(_, _, t)| t)
            .unwrap_or_default();
        let uia = uia_win32::inspect_foreground_uia_detailed(40);
        let uia_names: String = uia
            .controls
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        let navigated_personalization = uia_names.to_lowercase().contains("background")
            || uia_names.to_lowercase().contains("colors")
            || uia_names.to_lowercase().contains("themes")
            || summary.to_lowercase().contains("background")
            || summary.to_lowercase().contains("themes");
        let passed = fg.to_lowercase().contains("settings") && acts >= 2 && navigated_personalization;
        let diag = format!(
            "fg='{fg}' acts={acts} navigated_personalization={navigated_personalization} uia_cnt={}",
            uia.controls.len()
        );
        println!(
            "  [{}] R06 — Real Windows 11 Settings Deep Navigation ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        close_process_name("SystemSettings.exe");
        results.push(RealAppLiveRecord {
            id: "R06".into(),
            app_or_site: "Windows 11 Settings (Native App)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: fg,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R07 — Real Windows 11 Calculator (Installed Desktop App — Multi-Step Math: 245 * 18 = 4410)
    {
        close_process_name("CalculatorApp.exe");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let instr = "Open Calculator, calculate 245 multiplied by 18, and tell me the exact result shown on screen.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 95).await;
        let fg = deskdive::neuronest::automation::get_foreground_window_info()
            .map(|(_, _, t)| t)
            .unwrap_or_default();
        let uia = uia_win32::inspect_foreground_uia_detailed(45);
        let display_text = uia
            .controls
            .iter()
            .find(|c| c.name.to_lowercase().starts_with("display is"))
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let calc_correct = display_text.contains("4,410") || display_text.contains("4410");
        let summary_correct = summary.contains("4,410") || summary.contains("4410");
        let passed = calc_correct && summary_correct;
        let diag = format!(
            "fg='{fg}' display='{display_text}' calc_correct={calc_correct} summary_correct={summary_correct} acts={acts}"
        );
        println!(
            "  [{}] R07 — Real Windows 11 Calculator (245 x 18 = 4,410) ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        close_process_name("CalculatorApp.exe");
        results.push(RealAppLiveRecord {
            id: "R07".into(),
            app_or_site: "Windows 11 Calculator (Native App)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: fg,
            diagnostic_evidence: diag,
            summary,
        });
    }

    // R08 — Real Cross-App: Live Wikipedia -> Real Windows 11 Notepad
    {
        reset_cdp_to_blank(REAL_CDP_PORT).await;
        close_process_name("Notepad.exe");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let instr = "Open https://en.wikipedia.org/wiki/Rust_(programming_language) in Chrome, find who first designed Rust, then open Notepad and write a short 2-line summary naming the designer.";
        let (status, state, acts, summary, ms) = run_one(&engine, instr, 110).await;
        tokio::time::sleep(Duration::from_millis(350)).await;
        let (notepad_open, notepad_text) = read_notepad_via_clipboard();
        let np_low = notepad_text.to_lowercase();
        let passed = notepad_open && np_low.contains("hoare") && np_low.contains("rust") && notepad_text.len() < 4000;
        let diag = format!(
            "notepad_open={notepad_open} notepad_len={} contains_hoare={} contains_rust={} acts={acts} preview='{}'",
            notepad_text.len(),
            np_low.contains("hoare"),
            np_low.contains("rust"),
            notepad_text.chars().take(110).collect::<String>().replace('\n', " / ")
        );
        println!(
            "  [{}] R08 — Cross-App Live Wikipedia -> Real Notepad ({ms} ms): {diag} | state={state} summary='{summary}'",
            if passed { "PASS" } else { "FAIL" }
        );
        let _ = std::io::stdout().flush();
        close_process_name("Notepad.exe");
        results.push(RealAppLiveRecord {
            id: "R08".into(),
            app_or_site: "Wikipedia + Notepad (Cross-App)".into(),
            instruction: instr.into(),
            passed,
            elapsed_ms: ms,
            status,
            assistant_state: state,
            actions_executed: acts,
            observed_url_or_window: "Chrome -> Notepad".into(),
            diagnostic_evidence: diag,
            summary,
        });
    }

    // Cleanup all test processes
    let _ = chrome.kill();
    let _ = chrome.wait();
    drop(engine);

    let passed_count = results.iter().filter(|r| r.passed).count();
    let total = results.len();
    let report_path = PathBuf::from(r"C:\Users\shiva\Downloads\neorunest-skydive-integration\build\v3_real_apps_live.json");
    let _ = std::fs::write(
        &report_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "suite": "neuro_v3_real_existing_apps_and_live_websites",
            "passed": passed_count,
            "total": total,
            "results": results,
        }))
        .unwrap(),
    );
    println!("\n=== REAL EXISTING APPS & LIVE WEBSITES SUITE: {passed_count}/{total} PASSED ===");
    println!("Report written to: {}", report_path.display());

    // Print explicit failure breakdown so we can inspect & fix every single live weakness immediately!
    for r in &results {
        if !r.passed {
            println!(
                "  [DIAGNOSTIC GAP] {} ({}): {} | summary='{}'",
                r.id, r.app_or_site, r.diagnostic_evidence, r.summary
            );
        }
    }
    assert_eq!(
        passed_count, total,
        "Real-world live apps & websites suite had failures ({passed_count}/{total} passed)"
    );
}
