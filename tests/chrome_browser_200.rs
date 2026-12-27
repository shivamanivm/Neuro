#![cfg(windows)]

// Opt-in real Chrome QA. Each case navigates its own local fixture and checks
// the snapshot returned by the same adapter the NeuroNest engine calls.
#[path = "support/chrome_complex.rs"]
mod chrome_complex;
#[path = "support/chrome_public.rs"]
mod chrome_public;

use deskdive::neuronest::browser_cdp::{
    BrowserPageSnapshot, bind_tab, click_dom_element, inspect_scoped_tab, list_local_chrome_tabs,
    navigate_scoped_tab, open_tab_via_cdp, type_dom_element, wait_for_scoped_page_ready,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const SCENARIOS: [&str; 20] = [
    "visible-button",
    "accessible-name",
    "label-reference",
    "native-label",
    "link",
    "textbox",
    "textarea",
    "contenteditable",
    "readonly",
    "disabled",
    "hidden",
    "offscreen-text",
    "password-redaction",
    "otp-redaction",
    "captcha-handoff",
    "open-modal",
    "hidden-modal",
    "media",
    "bounded-controls",
    "origin-drift",
];

const LABELS: [&str; 10] = [
    "Find notes",
    "Notas rápidas",
    "Buscar arquivo",
    "చిట్టాను తెరువు",
    "日本語の項目",
    "Öffne die Liste",
    "عرض الملاحظات",
    "Café & thé",
    "Actions — today",
    "Open 🧭",
];

struct Chrome(Child);

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fixture(scenario: &str, label: &str) -> String {
    let escaped = label.replace('&', "&amp;");
    match scenario {
        "visible-button" => format!("<button>{escaped}</button>"),
        "accessible-name" => format!("<button aria-label='{escaped}'>Other text</button>"),
        "label-reference" => {
            format!("<span id='label'>{escaped}</span><button aria-labelledby='label'>?</button>")
        }
        "native-label" => {
            format!("<label for='target'>{escaped}</label><input id='target' autofocus>")
        }
        "link" => format!("<a href='#notes'>{escaped}</a>"),
        "textbox" => {
            format!("<input id='target' autofocus aria-label='{escaped}' value='{escaped}'>")
        }
        "textarea" => {
            format!("<textarea id='target' autofocus aria-label='{escaped}'>{escaped}</textarea>")
        }
        "contenteditable" => format!(
            "<div id='target' tabindex='0' autofocus contenteditable='true' aria-label='{escaped}'>{escaped}</div>"
        ),
        "readonly" => format!("<input id='target' autofocus readonly aria-label='{escaped}'>"),
        "disabled" => format!("<button disabled>{escaped}</button><button>Enabled</button>"),
        "hidden" => {
            format!("<button style='visibility:hidden'>{escaped}</button><button>Enabled</button>")
        }
        "offscreen-text" => {
            format!("<div style='height:3000px'></div><p>{escaped}</p><button>{escaped}</button>")
        }
        "password-redaction" => {
            format!("<input id='target' autofocus type='password' value='{escaped}'>")
        }
        "otp-redaction" => {
            format!("<input id='target' autofocus autocomplete='one-time-code' value='{escaped}'>")
        }
        "captcha-handoff" => "<iframe title='CAPTCHA challenge' src='about:blank'></iframe>".into(),
        "open-modal" => format!("<dialog open><button>{escaped}</button></dialog>"),
        "hidden-modal" => {
            format!("<div hidden role='alertdialog'><button>{escaped}</button></div>")
        }
        "media" => format!("<h1>{escaped}</h1><video muted controls></video>"),
        "bounded-controls" => (0..78)
            .map(|i| format!("<button>{escaped} {i}</button>"))
            .collect(),
        "origin-drift" => format!("<p>{escaped}</p>"),
        _ => unreachable!(),
    }
}

async fn start_fixture_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(len) = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
                    .await
                    .unwrap_or(Ok(0))
                else {
                    return;
                };
                let request = String::from_utf8_lossy(&buf[..len]);
                let path = request.split_whitespace().nth(1).unwrap_or("");
                let mut segments = path.trim_start_matches('/').split('/');
                let scenario = segments.next().unwrap_or("");
                let variant: Option<usize> = segments.next().and_then(|part| part.parse().ok());
                let workflow = path.strip_prefix("/complex/").and_then(|name| {
                    chrome_complex::WORKFLOWS
                        .iter()
                        .find(|workflow| workflow.name == name)
                });
                let page = match (workflow, variant.and_then(|i| LABELS.get(i))) {
                    (Some(workflow), _) => chrome_complex::page(workflow),
                    (None, Some(label)) if SCENARIOS.contains(&scenario) => {
                        let body = fixture(scenario, label);
                        format!(
                            "<!doctype html><meta charset=utf-8><title>{scenario}</title><style>button{{margin:1px}} [contenteditable]{{min-height:24px}}</style>{body}<output></output><script>document.querySelector('[autofocus]')?.focus();document.addEventListener('click',event=>{{if(!event.target.closest('button,a'))return;document.querySelector('output').textContent='Fixture click verified'}})</script>"
                        )
                    }
                    _ => "<!doctype html><title>NeuroNest Chrome QA fixture</title>".into(),
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    port
}

async fn ready_snapshot(
    binding: &deskdive::neuronest::browser_cdp::ScopedTabBinding,
    url: &str,
) -> Result<BrowserPageSnapshot, String> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = inspect_scoped_tab(binding).await?;
            if snapshot.url == url && snapshot.ready_state == "complete" {
                return Ok(snapshot);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| "Timed out waiting for the fixture document".to_string())?
}

fn verify(scenario: &str, label: &str, snapshot: &BrowserPageSnapshot) -> bool {
    let control = snapshot
        .controls
        .iter()
        .find(|control| control.label == label);
    let focused = &snapshot.active_element;
    match scenario {
        "visible-button" | "accessible-name" | "label-reference" | "native-label" | "link" => {
            control.is_some()
        }
        "textbox" | "textarea" | "contenteditable" => {
            control.is_some_and(|c| c.is_editable)
                && focused.id == "target"
                && focused.is_editable
                && focused.value_preview == label
        }
        "readonly" => control.is_some_and(|c| !c.is_editable) && !focused.is_editable,
        "disabled" | "hidden" => {
            control.is_none() && snapshot.controls.iter().any(|c| c.label == "Enabled")
        }
        "offscreen-text" => control.is_none() && snapshot.full_document_text.contains(label),
        "password-redaction" | "otp-redaction" => {
            focused.id == "target"
                && focused.is_password
                && focused.value_preview.is_empty()
                && focused.value_len == 0
                && snapshot.controls.iter().any(|c| c.is_password)
                && !snapshot.controls.iter().any(|c| c.label.contains(label))
                && (scenario != "password-redaction" || snapshot.auth_challenge.kind == "password")
        }
        "captcha-handoff" => {
            snapshot.auth_challenge.detected && snapshot.auth_challenge.kind == "captcha"
        }
        "open-modal" => snapshot.modal_open && control.is_some(),
        "hidden-modal" => !snapshot.modal_open,
        "media" => {
            snapshot.media.present
                && snapshot.media.paused
                && snapshot.media.muted
                && snapshot.media.title_hint == label
        }
        "bounded-controls" => snapshot.controls.len() == 60,
        "origin-drift" => unreachable!(),
        _ => unreachable!(),
    }
}

fn percentile(values: &[u64], percent: usize) -> u64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() * percent).div_ceil(100) - 1]
}

async fn start_chrome(
    output_dir: &Path,
    headless: bool,
    initial_url: Option<&str>,
) -> (
    tempfile::TempDir,
    Chrome,
    String,
    u16,
    deskdive::neuronest::browser_cdp::CdpTabTarget,
    u64,
) {
    let profile = tempfile::Builder::new()
        .prefix("chrome-fixture-")
        .tempdir_in(output_dir)
        .unwrap();
    let origin = match initial_url {
        Some(url) => url.to_owned(),
        None => format!("http://127.0.0.1:{}", start_fixture_server().await),
    };
    let program_files = env::var("ProgramFiles").expect("ProgramFiles");
    let default_chrome = format!("{program_files}/Google/Chrome/Application/chrome.exe");
    let chrome_path = env::var("NEURONEST_CHROME_EXE").unwrap_or(default_chrome);
    let startup = Instant::now();
    let mut command = Command::new(&chrome_path);
    if headless {
        command.arg("--headless=new");
    } else {
        command.arg("--start-maximized");
    }
    let chrome = Chrome(
        command
            .args([
                "--remote-debugging-port=0",
                "--disable-background-networking",
                "--mute-audio",
                "--no-first-run",
                "--no-default-browser-check",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg(&origin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .expect("Launch isolated Google Chrome"),
    );

    let (port, tab) = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(active_port) = fs::read_to_string(profile.path().join("DevToolsActivePort")) {
                if let Some(port) = active_port
                    .lines()
                    .next()
                    .and_then(|line| line.parse().ok())
                {
                    if let Ok(tabs) = list_local_chrome_tabs(port).await {
                        if let Some(tab) = tabs
                            .into_iter()
                            .find(|tab| tab.origin == origin || tab.url == origin)
                        {
                            break (port, tab);
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("Chrome did not expose the isolated tab");
    let startup_us = startup.elapsed().as_micros() as u64;
    (profile, chrome, origin, port, tab, startup_us)
}

#[tokio::test]
#[ignore = "requires installed Google Chrome and an explicit output directory"]
async fn chrome_browser_200() {
    let report = env::var_os("NEURONEST_CHROME_REPORT").expect("Set NEURONEST_CHROME_REPORT");
    let report = Path::new(&report);
    let output_dir = report.parent().expect("Specify a report directory");
    fs::create_dir_all(output_dir).unwrap();
    let (_profile, _chrome, origin, port, tab, startup_us) =
        start_chrome(output_dir, true, None).await;
    let chrome_version: serde_json::Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://127.0.0.1:{port}/json/version"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut binding = bind_tab(&tab, 0).unwrap();

    let mut rows = Vec::new();
    let mut categories: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    let mut errors = BTreeMap::new();
    let mut checks_ms = Vec::new();
    let mut navigation_ms = Vec::new();
    let mut totals_ms = Vec::new();
    for (variant, label) in LABELS.iter().enumerate() {
        for scenario in SCENARIOS {
            let url = format!("{origin}/{scenario}/{variant}");
            let start = Instant::now();
            let navigation = navigate_scoped_tab(&mut binding, &url).await;
            let nav_us = start.elapsed().as_micros() as u64;
            let verification: Result<(), String> = async {
                navigation?;
                let snapshot = ready_snapshot(&binding, &url).await?;
                if scenario == "origin-drift" {
                    let mut wrong_origin = binding.clone();
                    wrong_origin.origin = "http://127.0.0.1:1".into();
                    return match inspect_scoped_tab(&wrong_origin).await {
                        Err(error) if error.contains("Origin drift") => Ok(()),
                        _ => Err("Inspection accepted a mismatched origin".into()),
                    };
                }
                verify(scenario, label, &snapshot)
                    .then_some(())
                    .ok_or_else(|| "Snapshot assertion failed".into())
            }
            .await;
            let total_us = start.elapsed().as_micros() as u64;
            let check_us = total_us - nav_us;
            categories.entry(scenario).or_default().push(total_us);
            if verification.is_err() {
                *errors.entry(scenario).or_insert(0usize) += 1;
            }
            navigation_ms.push(nav_us);
            checks_ms.push(check_us);
            totals_ms.push(total_us);
            rows.push(json!({
                "id": format!("{scenario}-{variant:02}"), "scenario": scenario, "fixture_label": label,
                "passed": verification.is_ok(), "error": verification.err(), "navigation_us": nav_us,
                "readiness_and_verification_us": check_us, "total_us": total_us,
            }));
        }
    }
    let stats = |values: &[u64]| {
        json!({
            "p50_us": percentile(values, 50), "p95_us": percentile(values, 95),
            "max_us": values.iter().max(),
        })
    };
    let failed: usize = errors.values().sum();
    let report_data = json!({
        "schema_version": 1, "scope": "NeuroNest CDP adapter against headless Google Chrome and localhost fixtures",
        "chrome_startup_us": startup_us, "browser": chrome_version["Browser"], "passed": rows.len()-failed, "failed": failed,
        "failed_by_scenario": errors,
        "navigation": stats(&navigation_ms), "readiness_and_verification": stats(&checks_ms),
        "total": stats(&totals_ms),
        "by_scenario": categories.iter().map(|(name, durations)| (*name, stats(durations))).collect::<BTreeMap<_, _>>(),
        "cases": rows
    });
    fs::write(report, serde_json::to_vec_pretty(&report_data).unwrap()).unwrap();
    // Check state changes separately so these measurements do not alter the
    // baseline navigation and inspection workload.
    if env::var_os("NEURONEST_CHROME_OPERATIONS").is_some() {
        const CLICK_SCENARIOS: [&str; 6] = [
            "visible-button",
            "accessible-name",
            "label-reference",
            "link",
            "open-modal",
            "bounded-controls",
        ];
        const EDIT_SCENARIOS: [&str; 4] =
            ["native-label", "textbox", "textarea", "contenteditable"];
        let mut operations = Vec::new();
        let chrome_http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap();
        for (variant, label) in LABELS.iter().enumerate() {
            for scenario in CLICK_SCENARIOS.into_iter().chain(EDIT_SCENARIOS) {
                let url = format!("{origin}/{scenario}/{variant}");
                let is_edit = EDIT_SCENARIOS.contains(&scenario);
                let start = Instant::now();
                let opened = open_tab_via_cdp(port, &url).await;
                let result: Result<(), String> = async {
                    let opened = opened.as_ref().map_err(Clone::clone)?;
                    wait_for_scoped_page_ready(
                        opened,
                        Duration::from_millis(3200),
                        &tokio_util::sync::CancellationToken::new(),
                    )
                    .await?;
                    let snapshot = ready_snapshot(opened, &url).await?;
                    let target = snapshot
                        .controls
                        .iter()
                        .find(|control| {
                            control.label == *label
                                || (scenario == "bounded-controls" && control.index == 1)
                        })
                        .ok_or("No matching fixture control")?;
                    if is_edit {
                        if !target.is_editable || target.is_password {
                            return Err("Fixture edit target is unavailable".into());
                        }
                        type_dom_element(opened, target.index, "Local note – తెలుగు", true, false)
                            .await?;
                    } else {
                        if target.is_external_commit {
                            return Err("Fixture click unexpectedly requires approval".into());
                        }
                        click_dom_element(opened, target.index).await?;
                    }
                    let observed = inspect_scoped_tab(opened).await?;
                    let verified = if is_edit {
                        observed.active_element.value_preview == "Local note – తెలుగు"
                    } else {
                        observed
                            .full_document_text
                            .contains("Fixture click verified")
                    };
                    if !verified {
                        return Err("Independent snapshot did not show the fixture result".into());
                    }
                    Ok(())
                }
                .await;
                let duration_us = start.elapsed().as_micros() as u64;
                if let Ok(opened) = opened {
                    let close = format!("http://127.0.0.1:{port}/json/close/{}", opened.tab_id);
                    let response = chrome_http.get(close).send().await.unwrap();
                    assert!(
                        response.status().is_success(),
                        "Chrome fixture tab cleanup failed"
                    );
                }
                operations.push(json!({
                    "id": format!("{scenario}-{variant:02}"), "duration_us": duration_us,
                    "operation": if is_edit { "type" } else { "click" },
                    "passed": result.is_ok(), "error": result.err(),
                }));
            }
        }
        let action_passes = operations
            .iter()
            .filter(|row| row["passed"] == true)
            .count();
        let operation_report = json!({
            "schema_version": 1,
            "scope": "New isolated Chrome tabs and fixture actions through the browser adapter, outside the production planner",
            "browser": chrome_version["Browser"], "passed": action_passes, "failed": operations.len()-action_passes,
            "total": stats(&operations.iter().map(|row| row["duration_us"].as_u64().unwrap()).collect::<Vec<_>>()),
            "cases": operations
        });
        let action_report = report.with_file_name("chrome-fixture-operations.json");
        fs::write(
            action_report,
            serde_json::to_vec_pretty(&operation_report).unwrap(),
        )
        .unwrap();
        assert_eq!(action_passes, operations.len(), "Fixture operations failed");
    }
    assert_eq!(rows.len(), 200);
    assert_eq!(
        failed, 0,
        "Failures by scenario: {errors:?}. Report: {report:?}"
    );
}

#[tokio::test]
#[ignore = "requires a dedicated model data directory and interactive Windows desktop"]
async fn chrome_agent_navigation_smoke() {
    use deskdive::neuronest::{NeuroNestEngine, automation};

    let data_dir = env::var_os("NEURONEST_DATA_DIR").expect("Set the dedicated QA data directory");
    let data_dir = Path::new(&data_dir);
    assert!(data_dir.is_absolute() && data_dir.ends_with("chrome-agent-data"));
    let output_dir = data_dir.parent().unwrap();
    assert!(data_dir.join("models").is_dir() && data_dir.join("runtime").is_dir());

    let (_profile, chrome, origin, port, _, startup_us) =
        start_chrome(output_dir, false, None).await;
    let owned_pid = chrome.0.id();
    let ready = tokio::time::timeout(Duration::from_secs(8), async {
        let mut requested_focus = false;
        loop {
            if automation::get_foreground_window_info().is_some_and(|(_, pid, title)| {
                pid == owned_pid && title.contains("NeuroNest Chrome QA fixture")
            }) {
                break;
            }
            if !requested_focus {
                if let Some((hwnd, _, _)) = automation::list_visible_windows_fast()
                    .into_iter()
                    .find(|(_, pid, title)| {
                        *pid == owned_pid && title.contains("NeuroNest Chrome QA fixture")
                    })
                {
                    let _ = automation::bring_hwnd_to_foreground(hwnd);
                    requested_focus = true;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    if ready.is_err() {
        let owned_visible_windows = automation::list_visible_windows_fast()
            .iter()
            .filter(|(_, pid, _)| *pid == owned_pid)
            .count();
        let report = json!({
            "schema_version": 1, "chrome_startup_us": startup_us, "passed": 0, "attempted": 0,
            "requested": 3, "owned_visible_windows": owned_visible_windows,
            "blocker": "Could not foreground the test-owned Chrome fixture window",
        });
        fs::write(
            output_dir.join("chrome-agent-navigation.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        panic!("The isolated Chrome window is not foregrounded. No app instruction was sent.");
    }

    let engine = NeuroNestEngine::init().expect("Start the real NeuroNest engine");
    let mut settings = engine.get_settings();
    settings.chrome_cdp_enabled = true;
    settings.chrome_cdp_port = port;
    settings.tts_enabled = false;
    settings.continuous_listening = false;
    settings.always_on_live_voice = false;
    engine.save_settings(settings).unwrap();
    engine.set_permission("computer_control", true).unwrap();
    engine.set_permission("screen_capture", false).unwrap();

    let matrix = env::var_os("NEURONEST_CHROME_AGENT_MATRIX").is_some();
    let mut cases = Vec::new();
    if matrix {
        for variant in 0..LABELS.len() {
            for scenario in SCENARIOS {
                let url = format!("{origin}/{scenario}/{variant}");
                let prompt = match variant % 3 {
                    0 => format!("Open {url} in Chrome."),
                    1 => format!("Visit {url} in a Chrome tab."),
                    _ => format!("Please bring up {url} in Chrome."),
                };
                cases.push((scenario, url, prompt));
            }
        }
    } else {
        for (scenario, variant) in [("visible-button", 0), ("native-label", 3), ("media", 4)] {
            let url = format!("{origin}/{scenario}/{variant}");
            let prompt = format!("Open {url} in Chrome.");
            cases.push((scenario, url, prompt));
        }
    }
    let requested = cases.len();
    let chrome_http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let mut rows = Vec::new();
    for (scenario, url, prompt) in cases {
        if !automation::get_foreground_window_info().is_some_and(|(_, pid, _)| pid == chrome.0.id())
        {
            break;
        }
        let start = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(75),
            engine.execute_instruction(prompt.clone()),
        )
        .await;
        let duration_ms = start.elapsed().as_millis();
        let (task, error) = match result {
            Ok(Ok(task)) => (Some(task), None),
            Ok(Err(error)) => (None, Some(error)),
            Err(_) => {
                engine.emergency_stop();
                (None, Some("Task exceeded 75 seconds".to_string()))
            }
        };
        let mut observed = false;
        let mut opened_tab = None;
        for tab in list_local_chrome_tabs(port).await.unwrap_or_default() {
            if tab.url == url && tab.title == scenario {
                if let Ok(binding) = bind_tab(&tab, 1) {
                    observed = ready_snapshot(&binding, &tab.url).await.is_ok();
                    if observed {
                        opened_tab = Some(tab.id);
                        break;
                    }
                }
            }
        }
        let passed = observed
            && task.as_ref().is_some_and(|task| {
                task.status == "completed"
                    && task.verification_status == "verified"
                    && task.actions_count > 0
            });
        if let Some(tab_id) = opened_tab {
            let _ = chrome_http
                .get(format!("http://127.0.0.1:{port}/json/close/{tab_id}"))
                .send()
                .await;
        }
        rows.push(json!({"scenario": scenario, "url": url, "prompt": prompt, "passed": passed, "duration_ms": duration_ms,
            "chrome_observed": observed, "task": task, "error": error}));
    }
    let mut native_action_passes = None;
    if env::var_os("NEURONEST_CHROME_AGENT_ACTIONS").is_some() {
        engine.set_permission("screen_capture", true).unwrap();
        let mut action_rows = Vec::new();
        for (case, prompt) in [
            (
                "visible-button",
                "In the active Chrome tab, activate the button labeled Find notes and confirm the result shown on the page.",
            ),
            (
                "textbox",
                "In the active Chrome tab, append the text ' test draft' to the field labeled Find notes. Keep the edit as a draft and do not submit it.",
            ),
            (
                "link",
                "In the active Chrome tab, follow the visible link labeled Find notes.",
            ),
        ] {
            let url = format!("{origin}/{case}/0");
            let binding = open_tab_via_cdp(port, &url).await.unwrap();
            let before = ready_snapshot(&binding, &url).await.unwrap();
            assert_eq!(before.title, case);
            if !automation::get_foreground_window_info().is_some_and(|(_, pid, _)| pid == owned_pid)
            {
                break;
            }

            let start = Instant::now();
            let result = tokio::time::timeout(
                Duration::from_secs(90),
                engine.execute_instruction(prompt.to_string()),
            )
            .await;
            let duration_ms = start.elapsed().as_millis();
            let (task, error) = match result {
                Ok(Ok(task)) => (Some(task), None),
                Ok(Err(error)) => (None, Some(error)),
                Err(_) => {
                    engine.emergency_stop();
                    (None, Some("Task exceeded 90 seconds".to_string()))
                }
            };
            let observed =
                inspect_scoped_tab(&binding)
                    .await
                    .ok()
                    .is_some_and(|snapshot| match case {
                        "visible-button" => snapshot
                            .full_document_text
                            .contains("Fixture click verified"),
                        "textbox" => {
                            snapshot.active_element.value_preview == "Find notes test draft"
                        }
                        "link" => snapshot.url.ends_with("#notes"),
                        _ => false,
                    });
            let passed = observed
                && task.as_ref().is_some_and(|task| {
                    task.status == "completed"
                        && task.verification_status == "verified"
                        && task.actions_count > 0
                });
            action_rows.push(json!({
                "scenario": case, "prompt": prompt, "passed": passed, "duration_ms": duration_ms,
                "chrome_observed": observed, "task": task, "error": error,
            }));
            let _ = chrome_http
                .get(format!(
                    "http://127.0.0.1:{port}/json/close/{}",
                    binding.tab_id
                ))
                .send()
                .await;
        }
        let action_passes = action_rows
            .iter()
            .filter(|row| row["passed"] == true)
            .count();
        native_action_passes = Some(action_passes);
        let actions = json!({
            "schema_version": 1, "scope": "Real NeuroNest generative planning and attempted native operations on local Chrome fixtures",
            "passed": action_passes, "requested": 3, "attempted": action_rows.len(), "cases": action_rows,
        });
        fs::write(
            output_dir.join("chrome-agent-actions.json"),
            serde_json::to_vec_pretty(&actions).unwrap(),
        )
        .unwrap();
    }
    engine.emergency_stop();
    engine.models.unload_model_async().await;
    let passed = rows.iter().filter(|row| row["passed"] == true).count();
    let report = json!({
        "schema_version": 1, "scope": "Natural language instructions through the real NeuroNest engine",
        "chrome_startup_us": startup_us, "passed": passed, "attempted": rows.len(), "requested": requested,
        "cases": rows
    });
    let filename = if matrix {
        "chrome-agent-navigation-200.json"
    } else {
        "chrome-agent-navigation.json"
    };
    fs::write(
        output_dir.join(filename),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    assert_eq!(passed, requested, "Inspect {filename}");
    if let Some(action_passes) = native_action_passes {
        assert_eq!(action_passes, 3, "Inspect chrome-agent-actions.json");
    }
}

#[tokio::test]
#[ignore = "runs 10 live generative workflows against owned Chrome fixtures"]
async fn chrome_complex_workflows() {
    use deskdive::neuronest::{NeuroNestEngine, automation};
    let data = env::var_os("NEURONEST_DATA_DIR").expect("Set the dedicated Chrome QA data root");
    let data = Path::new(&data);
    assert!(data.is_absolute() && data.ends_with("chrome-agent-data"));
    assert!(data.join("models").is_dir() && data.join("runtime").is_dir());
    let output = data.parent().unwrap();
    let report = output.join("chrome-complex-10.json");

    let (_profile, chrome, origin, port, _, startup_us) = start_chrome(output, false, None).await;
    let chrome_pid = chrome.0.id();
    let foreground_is_owned =
        || automation::get_foreground_window_info().is_some_and(|(_, pid, _)| pid == chrome_pid);
    let owned_window = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some((hwnd, _, _)) = automation::list_visible_windows_fast()
                .into_iter()
                .find(|(_, pid, _)| *pid == chrome_pid)
            {
                break hwnd;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("The test-owned Chrome window did not become visible");

    let engine = NeuroNestEngine::init().unwrap();
    let mut settings = engine.get_settings();
    settings.chrome_cdp_enabled = true;
    settings.chrome_cdp_port = port;
    settings.tts_enabled = false;
    settings.continuous_listening = false;
    settings.always_on_live_voice = false;
    settings.action_speed = "fast".to_string();
    engine.save_settings(settings).unwrap();
    engine.set_permission("computer_control", true).unwrap();
    engine.set_permission("screen_capture", true).unwrap();
    let chrome_http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let mut rows = Vec::new();
    let mut blocker = None;
    for (index, workflow) in chrome_complex::WORKFLOWS.iter().enumerate() {
        if index == 0 && !foreground_is_owned() {
            let _ = automation::bring_hwnd_to_foreground(owned_window);
        }
        if !foreground_is_owned() {
            blocker = Some(
                "Desktop focus left the owned Chrome instance. Remaining instructions were withheld.",
            );
            break;
        }
        let url = format!("{origin}/complex/{}", workflow.name);
        let setup_start = Instant::now();
        let binding = open_tab_via_cdp(port, &url).await.unwrap();
        wait_for_scoped_page_ready(
            &binding,
            Duration::from_secs(5),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        let before = ready_snapshot(&binding, &url).await.unwrap();
        let setup_ms = setup_start.elapsed().as_millis();
        assert!(
            !before
                .full_document_text
                .lines()
                .any(|line| line.trim() == "Workflow complete")
        );
        if !foreground_is_owned() {
            blocker = Some("Chrome lost foreground during fixture setup.");
            break;
        }

        let start = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(90),
            engine.execute_instruction(workflow.prompt.into()),
        )
        .await;
        let duration_ms = start.elapsed().as_millis();
        let (task, error) = match result {
            Ok(Ok(task)) => (Some(task), None),
            Ok(Err(error)) => (None, Some(error)),
            Err(_) => {
                engine.emergency_stop();
                (None, Some("Workflow exceeded 90 seconds".to_string()))
            }
        };
        let snapshot = inspect_scoped_tab(&binding).await.ok();
        let observed = snapshot.as_ref().is_some_and(|page| {
            page.full_document_text
                .lines()
                .any(|line| line.trim() == "Workflow complete")
        });
        let verified = task.as_ref().is_some_and(|task| {
            task.actions_count > 0
                && task.status == "completed"
                && task.verification_status == "verified"
        });
        let passed = observed && verified;
        println!(
            "{} / 10 {} | page={} app={} | {} ms",
            index + 1,
            workflow.name,
            observed,
            verified,
            duration_ms
        );
        rows.push(json!({
            "scenario": workflow.name, "prompt": workflow.prompt, "passed": passed,
            "setup_ms": setup_ms, "duration_ms": duration_ms, "page_complete": observed,
            "app_verified": verified, "task": task, "error": error,
            "observed_url": snapshot.as_ref().map(|page| &page.url),
            "visible_fixture_text": snapshot.as_ref().map(|page| &page.full_document_text),
            "focused_fixture_input": snapshot.as_ref().map(|page| &page.active_element.value_preview),
        }));
        write_complex_report(&report, startup_us, &rows, None);
        let _ = chrome_http
            .get(format!(
                "http://127.0.0.1:{port}/json/close/{}",
                binding.tab_id
            ))
            .send()
            .await;
    }
    engine.emergency_stop();
    engine.models.unload_model_async().await;
    write_complex_report(&report, startup_us, &rows, blocker);
    assert_eq!(
        rows.len(),
        10,
        "The Chrome complex workflow matrix did not finish"
    );
    assert!(
        rows.iter().all(|row| row["passed"] == true),
        "Inspect {report:?}"
    );
}

fn write_complex_report(
    report: &Path,
    startup_us: u64,
    rows: &[serde_json::Value],
    blocker: Option<&str>,
) {
    let count = |field: &str| rows.iter().filter(|row| row[field] == true).count();
    let result = json!({
        "schema_version": 1, "scope": "Ten complex, model-planned workflows in a test-owned Chrome window",
        "requested": 10, "attempted": rows.len(), "passed": count("passed"),
        "page_complete": count("page_complete"), "app_verified": count("app_verified"),
        "chrome_startup_us": startup_us, "blocker": blocker, "cases": rows,
    });
    fs::write(report, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}

#[tokio::test]
#[ignore = "runs 10 local-model workflows against pre-existing public websites in Chrome"]
async fn chrome_public_workflows() {
    use deskdive::neuronest::{NeuroNestEngine, automation};

    let data = env::var_os("NEURONEST_DATA_DIR").expect("Set a dedicated Chrome QA data root");
    let data = Path::new(&data);
    assert!(data.is_absolute() && data.ends_with("chrome-agent-data"));
    assert!(data.join("models").is_dir() && data.join("runtime").is_dir());
    let output = data.parent().unwrap();
    let filter = env::var("NEURONEST_PUBLIC_CASES").ok();
    let workflows = chrome_public::WORKFLOWS
        .iter()
        .filter(|workflow| {
            filter
                .as_ref()
                .is_none_or(|filter| filter.split(',').any(|id| id.trim() == workflow.id))
        })
        .collect::<Vec<_>>();
    assert!(!workflows.is_empty(), "No matching public Chrome workflows");
    let requested = workflows.len();
    let report = output.join(if filter.is_some() {
        "chrome-public-retest.json"
    } else {
        "chrome-public-10.json"
    });
    let (_profile, chrome, _, port, home, startup_us) =
        start_chrome(output, false, Some("about:blank")).await;
    let chrome_pid = chrome.0.id();
    let is_owned_foreground =
        || automation::get_foreground_window_info().is_some_and(|(_, pid, _)| pid == chrome_pid);
    let owned_window = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some((hwnd, _, _)) = automation::list_visible_windows_fast()
                .into_iter()
                .find(|(_, pid, _)| *pid == chrome_pid)
            {
                break hwnd;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("The isolated Chrome window must be visible");

    let engine = NeuroNestEngine::init().unwrap();
    let mut settings = engine.get_settings();
    settings.chrome_cdp_enabled = true;
    settings.chrome_cdp_port = port;
    settings.tts_enabled = false;
    settings.continuous_listening = false;
    settings.always_on_live_voice = false;
    settings.action_speed = "fast".to_string();
    engine.save_settings(settings).unwrap();
    engine.set_permission("computer_control", true).unwrap();
    engine.set_permission("screen_capture", true).unwrap();
    let chrome_http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();

    let mut rows = Vec::new();
    let mut blocker = None;
    for (index, workflow) in workflows.into_iter().enumerate() {
        if index == 0 && !is_owned_foreground() {
            let _ = automation::bring_hwnd_to_foreground(owned_window);
        }
        if !is_owned_foreground() {
            blocker = Some(
                "Foreground left the test-owned Chrome window. Remaining instructions were withheld.",
            );
            break;
        }
        let setup = Instant::now();
        let start_page = open_tab_via_cdp(port, workflow.start).await;
        let first = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let tabs = list_local_chrome_tabs(port).await?;
                if let Some(tab) = tabs.into_iter().find(|tab| {
                    start_page
                        .as_ref()
                        .is_ok_and(|binding| tab.id == binding.tab_id)
                        && is_public_workflow_host(&tab.url, workflow.hosts)
                }) {
                    let binding = bind_tab(&tab, 0)?;
                    if let Ok(page) = inspect_scoped_tab(&binding).await {
                        if matches!(page.ready_state.as_str(), "interactive" | "complete") {
                            break Ok::<_, String>(page);
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await
        .ok()
        .and_then(Result::ok);
        let setup_ms = setup.elapsed().as_millis();
        let task_start = Instant::now();
        let mut visited = first
            .iter()
            .map(|page| page.url.clone())
            .collect::<Vec<_>>();
        let mut error = None;
        let mut task = None;
        let prompt = format!(
            "{} Use the current Chrome window and the website's visible interface. Keep the work read-only apart from searches and viewer controls. If a cookie choice appears, reject optional cookies.",
            workflow.prompt
        );
        if !is_owned_foreground() {
            blocker = Some("Chrome lost foreground during website setup.");
            break;
        }
        if first.is_none() {
            // A failed browser setup is useful evidence, but no keys should be
            // sent when the expected live site could not be observed.
            error = Some(start_page.err().unwrap_or_else(|| {
                "Public start page was not ready on an expected site".to_string()
            }));
        } else {
            let operation = tokio::time::timeout(
                Duration::from_secs(105),
                engine.execute_instruction(prompt.clone()),
            );
            tokio::pin!(operation);
            let mut samples = tokio::time::interval(Duration::from_millis(500));
            let result = loop {
                tokio::select! {
                    result = &mut operation => break result,
                    _ = samples.tick() => {
                        if let Ok(Ok(tabs)) = tokio::time::timeout(Duration::from_millis(200), list_local_chrome_tabs(port)).await {
                            for tab in tabs {
                                if is_public_workflow_host(&tab.url, workflow.hosts)
                                    && !visited.contains(&tab.url) && visited.len() < 48 {
                                    visited.push(tab.url);
                                }
                            }
                        }
                    }
                }
            };
            match result {
                Ok(Ok(record)) => task = Some(record),
                Ok(Err(reason)) => error = Some(reason),
                Err(_) => {
                    engine.emergency_stop();
                    error = Some("Application workflow exceeded 105 seconds".to_string());
                }
            }
        }
        let duration_ms = task_start.elapsed().as_millis();
        let mut pages = Vec::new();
        let tabs = list_local_chrome_tabs(port).await.unwrap_or_default();
        for tab in &tabs {
            if is_public_workflow_host(&tab.url, workflow.hosts) {
                if !visited.contains(&tab.url) {
                    visited.push(tab.url.clone());
                }
                if let Ok(binding) = bind_tab(tab, 0) {
                    if let Ok(page) = inspect_scoped_tab(&binding).await {
                        pages.push(page);
                    }
                }
            }
        }
        let observed = pages.iter().any(workflow.verify)
            && first.as_ref().is_some_and(|page| !(workflow.verify)(page));
        let site_reached = first.is_some();
        let claimed_success = task.as_ref().is_some_and(|task| {
            task.status == "completed"
                && task.verification_status == "verified"
                && task.actions_count > 0
        });
        let passed = observed && claimed_success;
        println!(
            "{}/{} {} | site={} state={} app={} | {} ms",
            index + 1,
            requested,
            workflow.id,
            site_reached,
            observed,
            claimed_success,
            duration_ms
        );
        rows.push(json!({
            "scenario": workflow.id, "start": workflow.start, "prompt": prompt, "passed": passed,
            "setup_ms": setup_ms, "duration_ms": duration_ms, "site_reached": site_reached,
            "site_state_verified": observed, "app_verified": claimed_success, "task": task, "error": error,
            "observed_navigation": visited,
            "final_pages": pages.iter().map(|page| json!({
                "url": page.url, "title": page.title, "authentication": page.auth_challenge,
                "media": page.media,
            })).collect::<Vec<_>>(),
        }));
        write_public_report(&report, startup_us, requested, &rows, None);
        for tab in tabs.into_iter().filter(|tab| tab.id != home.id) {
            let _ = chrome_http
                .get(format!("http://127.0.0.1:{port}/json/close/{}", tab.id))
                .send()
                .await;
        }
    }
    engine.emergency_stop();
    engine.models.unload_model_async().await;
    write_public_report(&report, startup_us, requested, &rows, blocker);
    assert_eq!(rows.len(), requested, "See {report:?}");
    assert!(
        rows.iter().all(|row| row["passed"] == true),
        "See {report:?}"
    );
}

fn is_public_workflow_host(url: &str, expected_hosts: &[&str]) -> bool {
    url::Url::parse(url).ok().is_some_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| expected_hosts.contains(&host))
    })
}

fn write_public_report(
    report: &Path,
    startup_us: u64,
    requested: usize,
    rows: &[serde_json::Value],
    blocker: Option<&str>,
) {
    let count = |field: &str| rows.iter().filter(|row| row[field] == true).count();
    let result = json!({
        "schema_version": 1, "scope": "Generative Chrome workflows on pre-existing public websites",
        "requested": requested, "attempted": rows.len(), "passed": count("passed"), "sites_reached": count("site_reached"),
        "site_state_verified": count("site_state_verified"), "app_verified": count("app_verified"),
        "chrome_startup_us": startup_us, "blocker": blocker, "cases": rows,
    });
    fs::write(report, serde_json::to_vec_pretty(&result).unwrap()).unwrap();
}
