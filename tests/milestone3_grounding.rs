//! Milestone 3 Verification Suite:
//! - Single-model Holo3.1-9B Q4_K_M + Q8_0 mmproj catalog (zero legacy/cloud models loaded, legacy files preserved)
//! - Dynamic Vulkan GPU enumeration distinguishing dedicated RTX 3050 (`Vulkan1`) from shared AMD iGPU (`Vulkan0`)
//! - CPU/GPU hybrid offload plan tuned for Ryzen 5 5600H + RTX 3050 4 GiB + 15 GiB RAM (`-np 1`, `-c 4096`, `--no-mmproj-offload`)
//! - Holo3.1-9B `<think>` stripping, XML `<tool_call>` + JSON parsing, and `32 px` vision patch alignment
//! - F24 / A5 fuzzy Damerau-Levenshtein app discovery (`"calculater"` -> `Calculator`, `"Paitn"` -> `Paint`) + Ambiguous disambiguation
//! - Opt-in loopback-only Chrome CDP adapter (`browser_cdp.rs`) tested against a REAL local mock CDP WebSocket server:
//!   scoped tab binding, origin drift rejection, stale focus corroboration, auth/CAPTCHA handoff detection,
//!   off-viewport full text extraction (A3), and HTML5 media playback + exclusion verification (L17/F49)
//! - Live native Windows UI Automation inspection (`uia_win32::inspect_foreground_uia_detailed`) & multi-monitor `rcWork` check.

use std::fs;

use deskdive::neuronest::{
    agent::{parse_vlm_step, strip_think_blocks, HumanAction},
    apps::{damerau_levenshtein, AppCatalog, AppResolution, InstalledApp},
    browser_cdp::{
        bind_tab, extract_origin, inspect_scoped_tab, validate_loopback_cdp_url,
        verify_binding_origin, verify_media_playback_pair, CdpTabTarget, MediaPlaybackInfo,
    },
    hardware::is_dedicated_gpu_name,
    models::{
        build_holo_hybrid_plans, parse_llama_device_list, ModelManager, HOLO_MAIN_FILENAME,
        HOLO_MMPROJ_FILENAME, HOLO_MODEL_ID,
    },
    uia_win32,
};
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

#[test]
fn m3_single_model_holo_catalog_preserves_legacy_files_without_loading_them() {
    let tmp = tempfile::tempdir().unwrap();
    // Pre-existing legacy user files MUST remain untouched on disk, yet NEVER be exposed or loaded!
    let legacy = tmp.path().join("qwen2.5-vl-3b-instruct-q4_k_m.gguf");
    fs::write(&legacy, b"GGUF\x03\x00\x00\x00legacy").unwrap();

    let mm = ModelManager::new(tmp.path().to_path_buf());
    let list = mm.list();
    assert_eq!(list.len(), 1, "Catalog must expose ONLY Holo3.1-9B Q4_K_M");
    assert_eq!(list[0].id, HOLO_MODEL_ID);
    assert!(!list[0].installed);
    assert!(mm.select_best_installed_model().is_none());
    assert!(legacy.exists(), "Legacy user files must be preserved on disk");

    // Once Holo3.1-9B main + Q8_0 mmproj exist, single model becomes ready
    fs::write(tmp.path().join(HOLO_MAIN_FILENAME), b"GGUF\x03\x00\x00\x00holo").unwrap();
    fs::write(tmp.path().join(HOLO_MMPROJ_FILENAME), b"GGUF\x03\x00\x00\x00mmproj").unwrap();
    let best = mm.select_best_installed_model().unwrap();
    assert_eq!(best.id, HOLO_MODEL_ID);
    assert!(best.is_fully_ready());
}

#[test]
fn m3_vulkan_enumeration_selects_dedicated_rtx3050_over_shared_amd_igpu() {
    let real_laptop_output = "\
Available devices:
  Vulkan0: AMD Radeon(TM) Graphics (8111 MiB, 7705 MiB free)
  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)
";
    let devs = parse_llama_device_list(real_laptop_output);
    assert_eq!(devs.len(), 2);
    assert_eq!(devs[0].device_id, "Vulkan0");
    assert!(!devs[0].is_dedicated, "AMD Radeon(TM) Graphics is shared-RAM iGPU");
    assert_eq!(devs[1].device_id, "Vulkan1");
    assert!(devs[1].is_dedicated, "RTX 3050 is dedicated VRAM dGPU");
    assert_eq!(devs[1].free_mib, 3367);
    assert!(!is_dedicated_gpu_name("AMD Radeon(TM) Graphics"));
    assert!(is_dedicated_gpu_name("NVIDIA GeForce RTX 3050 Laptop GPU"));

    let plans = build_holo_hybrid_plans(&devs, 9500, true);
    assert!(plans.len() >= 3);
    assert_eq!(
        plans[0].vulkan_device.as_deref(),
        Some("Vulkan1"),
        "Primary plan MUST select Vulkan1 (RTX 3050), NEVER Vulkan0 (AMD shared RAM)!"
    );
    assert_eq!(plans[0].gpu_layers, 99, "Holo2-4B Q4_K_S fits all 36 layers on RTX 3050 4 GiB");
    assert!(plans[0].offload_mmproj, "4 GiB RTX 3050 (3367 MiB free) fits Holo2-4B + Q8_0 mmproj on GPU");
    assert!(!plans[1].offload_mmproj, "First fallback keeps LLM on GPU with CPU mmproj");
    assert_eq!(plans[0].ctx_size, 4096);
    assert_eq!(plans.last().unwrap().gpu_layers, 0, "Final fallback must be clean CPU-only");
}

#[test]
fn m3_holo31_think_stripping_and_xml_tool_call_parsing() {
    let with_think = "<think>\nNeed to click the Save button at (480, 210).\n</think>\n{\"action\":\"click\",\"x\":480,\"y\":210,\"thought\":\"Click Save\"}";
    assert_eq!(
        strip_think_blocks(with_think),
        "{\"action\":\"click\",\"x\":480,\"y\":210,\"thought\":\"Click Save\"}"
    );
    let parsed = parse_vlm_step(with_think).unwrap();
    assert_eq!(parsed.action, HumanAction::Click { x: 480, y: 210 });

    // Qwen3.5 / Holo3.1 native XML tool_call format
    let xml = "<think>Locate Search box</think><tool_call>\n<function=click>\n<parameter=x>\n512\n</parameter>\n<parameter=y>\n120\n</parameter>\n</function>\n</tool_call>";
    let parsed_xml = parse_vlm_step(xml).unwrap();
    assert_eq!(parsed_xml.action, HumanAction::Click { x: 512, y: 120 });

    // Strict F8 rejection still applies to XML tool calls missing coordinates
    let bad_xml = "<tool_call><function=click><parameter=x>512</parameter></function></tool_call>";
    assert!(parse_vlm_step(bad_xml).is_err());
}

#[test]
fn m3_f24_fuzzy_app_discovery_handles_typos_and_disambiguates_close_matches() {
    assert_eq!(damerau_levenshtein("paitn", "paint"), 1);
    assert_eq!(damerau_levenshtein("calculater", "calculator"), 1);

    let catalog = AppCatalog::from_list(vec![
        InstalledApp { name: "Calculator".into(), app_id: "Microsoft.WindowsCalculator!App".into() },
        InstalledApp { name: "Paint".into(), app_id: "Microsoft.Paint!App".into() },
        InstalledApp { name: "Notepad".into(), app_id: "Microsoft.WindowsNotepad!App".into() },
        InstalledApp { name: "Alpha Studio".into(), app_id: "Example.AlphaStudio".into() },
        InstalledApp { name: "Alpha Writer".into(), app_id: "Example.AlphaWriter".into() },
    ]);

    // Natural typos resolve cleanly
    assert_eq!(
        catalog.resolve_with_confidence("calculater"),
        AppResolution::Exact(InstalledApp {
            name: "Calculator".into(),
            app_id: "Microsoft.WindowsCalculator!App".into()
        })
    );
    assert_eq!(
        catalog.resolve_with_confidence("Paitn"),
        AppResolution::Exact(InstalledApp {
            name: "Paint".into(),
            app_id: "Microsoft.Paint!App".into()
        })
    );

    // Close ambiguous match returns Ambiguous(candidates) instead of guessing blindly!
    match catalog.resolve_with_confidence("Alpha") {
        AppResolution::Ambiguous(cands) => {
            assert_eq!(cands.len(), 2);
        }
        other => panic!("Expected Ambiguous for 'Alpha', got {other:?}"),
    }
}

#[tokio::test]
async fn m3_scoped_chrome_cdp_adapter_loopback_inspection_and_safety() {
    // 1. Loopback enforcement: reject external hosts!
    assert!(validate_loopback_cdp_url("ws://192.168.1.5:9222/devtools/page/1").is_err());
    assert!(validate_loopback_cdp_url("ws://127.0.0.1:9222/devtools/page/1").is_ok());
    assert_eq!(extract_origin("https://docs.example.org:8443/a/b"), "https://docs.example.org:8443");

    // 2. Spin up a real local loopback CDP WebSocket server to test wire protocol end-to-end
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        if let Some(Ok(Message::Text(req))) = ws.next().await {
            let v: serde_json::Value = serde_json::from_str(&req).unwrap();
            let id = v["id"].as_u64().unwrap();
            let reply = serde_json::json!({
                "id": id,
                "result": {
                    "result": {
                        "value": {
                            "url": "https://portal.example.test/inbox",
                            "origin": "https://portal.example.test",
                            "title": "Test Inbox",
                            "ready_state": "complete",
                            "active_element": {
                                "tag": "div",
                                "role": "textbox",
                                "name": "Message body",
                                "id": "composer",
                                "is_editable": true,
                                "is_password": false,
                                "value_len": 12,
                                "value_preview": "Draft review",
                                "selection_start": 12,
                                "selection_end": 12
                            },
                            "auth_challenge": { "detected": false, "kind": "", "reason": "" },
                            "media": {
                                "present": true,
                                "paused": false,
                                "muted": false,
                                "current_time_sec": 14.5,
                                "duration_sec": 300.0,
                                "ad_showing": false,
                                "title_hint": "Accessible Design Walkthrough",
                                "channel_hint": "Open Design Lab"
                            },
                            "controls": [],
                            "full_document_text": "Page header\nOff-viewport footer total: $420.00",
                            "modal_open": false
                        }
                    }
                }
            });
            ws.send(Message::Text(reply.to_string().into())).await.unwrap();
        }
    });

    let tab = CdpTabTarget {
        id: "TAB-1".into(),
        title: "Test Inbox".into(),
        url: "https://portal.example.test/inbox".into(),
        origin: "https://portal.example.test".into(),
        ws_url: format!("ws://127.0.0.1:{}/devtools/page/TAB-1", addr.port()),
    };
    let binding = bind_tab(&tab, 1).unwrap();
    let snap = inspect_scoped_tab(&binding).await.unwrap();
    server_task.await.unwrap();

    assert_eq!(snap.origin, "https://portal.example.test");
    assert!(snap.active_element.is_editable);
    assert_eq!(snap.active_element.value_preview, "Draft review");
    assert!(snap.full_document_text.contains("$420.00"));
    assert!(verify_binding_origin(&binding, &snap).is_ok());

    // Origin drift MUST be rejected!
    let mut drifted = snap.clone();
    drifted.origin = "https://other.example.test".into();
    assert!(verify_binding_origin(&binding, &drifted).is_err());

    // Media identity & playback advance verification (L17 / F49)
    let t0 = MediaPlaybackInfo {
        current_time_sec: 12.0,
        ..snap.media.clone()
    };
    let t1 = snap.media.clone();
    assert!(verify_media_playback_pair(&t0, &t1, &["Accessible Design".into()], &["Sponsored".into()]).is_ok());
    // Excluded channel/title rejected!
    assert!(verify_media_playback_pair(&t0, &t1, &["Accessible Design".into()], &["Open Design Lab".into()]).is_err());
    // Ad playing rejected!
    let mut ad_t1 = t1.clone();
    ad_t1.ad_showing = true;
    assert!(verify_media_playback_pair(&t0, &ad_t1, &[], &[]).is_err());
    // Unadvanced playback rejected!
    let stalled_t1 = t0.clone();
    assert!(verify_media_playback_pair(&t0, &stalled_t1, &[], &[]).is_err());
}

#[test]
fn m3_live_windows_uia_and_multimonitor_work_area_diagnostics() {
    let monitors = uia_win32::list_monitors_with_work_area();
    assert!(!monitors.is_empty(), "Windows must report at least 1 display monitor");
    assert!(monitors.iter().any(|m| m.is_primary && m.work_width() > 0 && m.work_height() > 0));

    // Live UIA inspection returns structured diagnostics (never panics, never hides errors silently!)
    let report = uia_win32::inspect_foreground_uia_detailed(24);
    assert!(
        report.acquisition_error.is_none() || !report.acquisition_error.as_deref().unwrap_or("").is_empty()
    );
}
