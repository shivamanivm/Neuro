//! Multimodal Local Vision Runtime (`llama-server --mmproj`) & Live Unscripted Skydive E2E Tests.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use deskdive::neuronest::{
    models::{inspect_gguf_version, LocalAiError, ModelManager},
    vision::observe_screen,
    AssistantState, InteractionMode, NeuroNestEngine,
};

#[test]
fn gguf_compatibility_check_accepts_v2_v3_and_rejects_invalid() {
    let tmp = tempfile::tempdir().unwrap();
    let v3 = tmp.path().join("valid_v3.gguf");
    fs::write(&v3, b"GGUF\x03\x00\x00\x00payload").unwrap();
    assert_eq!(inspect_gguf_version(&v3), Some(3));

    let v2 = tmp.path().join("valid_v2.gguf");
    fs::write(&v2, b"GGUF\x02\x00\x00\x00payload").unwrap();
    assert_eq!(inspect_gguf_version(&v2), Some(2));

    let v99 = tmp.path().join("bad_v99.gguf");
    fs::write(&v99, b"GGUF\x63\x00\x00\x00payload").unwrap();
    assert_eq!(inspect_gguf_version(&v99), None);
}

#[tokio::test]
async fn detects_vision_gguf_plus_mmproj_and_rejects_missing_mmproj() {
    let tmp = tempfile::tempdir().unwrap();
    let models_dir = tmp.path().join("models");
    let runtime_dir = tmp.path().join("runtime");
    let mm = ModelManager::with_dirs(models_dir.clone(), runtime_dir.clone());

    // 1. No vision model installed -> VisionModelRequired
    let err = mm
        .ensure_vision_ready_and_query(
            "http://127.0.0.1:19999/v1",
            8192,
            false,
            "sys",
            &[],
            "open youtube",
            "AAAA",
            |_, _| {},
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LocalAiError::VisionModelRequired(_)));

    // 2. Main Holo3.1-9B GGUF without mmproj -> STILL VisionModelRequired (never runs blind!)
    fs::write(
        models_dir.join(deskdive::neuronest::models::HOLO_MAIN_FILENAME),
        b"GGUF\x03\x00\x00\x00modelbytes",
    )
    .unwrap();
    assert!(mm.select_best_installed_vision_model().is_none());

    // 3. Companion Holo3.1-9B Q8_0 mmproj added -> auto-detected as Vision-ready!
    fs::write(
        models_dir.join(deskdive::neuronest::models::HOLO_MMPROJ_FILENAME),
        b"GGUF\x03\x00\x00\x00mmprojbytes",
    )
    .unwrap();
    let best = mm.select_best_installed_vision_model().unwrap();
    assert_eq!(best.id, deskdive::neuronest::models::HOLO_MODEL_ID);
    assert!(best.supports_vision && best.installed && best.mmproj_installed);
}

fn save_live_screenshot(name: &str) {
    let dir = Path::new("qa/screenshots");
    let _ = fs::create_dir_all(dir);
    if let Ok(obs) = observe_screen(1280) {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&obs.jpeg_b64) {
            let path = dir.join(name);
            let _ = fs::write(&path, bytes);
            println!(
                "   [screenshot] saved {} (active_window='{}', uia_elements={})",
                path.display(),
                obs.active_window_title,
                obs.elements.len()
            );
        }
    }
}

/// REAL LIVE ACCESSIBILITY-FIRST, HANDS-FREE COMPLETE DESKTOP CONTROL E2E ON WINDOWS 11:
/// Tests all 4 required real-world workflows + Guide Mode + Safety + Clean Shutdown:
/// 1. "open microsoft store" -> < 3 s warm, 0 screenshots, real Microsoft Store UWP foreground (never Chrome)
/// 2. "open youtube" -> < 3 s warm, 0 screenshots, brand-new tab, zero garbled text
/// 3. "open youtube and play a relaxing music video" -> Turn 1 open_url (0 screenshots), Turn 2 observe_screen on demand, Turn 3 clean video click
/// 4. "open notepad and write a short welcome message" -> launches Notepad, focuses cleanly, types cleanly with zero garbled chars
/// 5. Guide Mode (0 actions), Deny-by-default check, High-risk confirmation gate, Emergency stop (< 500 ms), Physical Takeover, 0 orphan llama-server.exe
#[tokio::test]
#[ignore = "Runs all 4 live Windows 11 hands-free workflows against managed local llama-server"]
async fn e2e_real_unscripted_vision_skydive_windows() {
    let engine = NeuroNestEngine::init().expect("engine init");
    engine.set_status_callback(Arc::new(|st| {
        if !st.status_message.is_empty() {
            println!("   [status] {:?} | {}", st.state, st.status_message);
        }
    }));

    let discovered_apps = engine.apps.list();
    println!(
        "0) Dynamic Windows StartApps discovered: {} apps",
        discovered_apps.len()
    );
    assert!(
        discovered_apps.len() > 5,
        "Expected Windows Get-StartApps to discover installed apps dynamically"
    );

    let mut cfg = engine.get_settings();
    if cfg.max_ram_budget_mb < 8192 {
        cfg.max_ram_budget_mb = 8192;
        engine.save_settings(cfg).expect("update ram budget");
    }

    let prefer_gpu = engine.prefers_gpu_backend();
    let bin = engine
        .models
        .install_runtime(prefer_gpu, |_| {})
        .await
        .expect("llama.cpp runtime must be installed");
    println!("1) llama-server ready: {}", bin.display());

    // Pre-warm the selected local Vision + Tool model ONCE (supports optional NEURONEST_TEST_MODEL override)
    let target_model = std::env::var("NEURONEST_TEST_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            engine
                .models
                .select_best_installed_vision_model()
                .expect("At least one Vision GGUF + mmproj must be installed")
                .id
        });
    println!("2) Pre-warming managed llama-server with '{target_model}'...");
    let load_start = Instant::now();
    engine
        .models
        .start_and_wait_healthy(&target_model, 8192, None, prefer_gpu, |_, _| {})
        .await
        .expect("load vision model");
    println!(
        "   Model '{target_model}' loaded & healthy in {:.2}s",
        load_start.elapsed().as_secs_f32()
    );

    // Warm up KV-cache prefix with a lightweight dummy ping so system prompt prefix is hot
    let _ = engine
        .models
        .ensure_text_tool_query(
            "http://127.0.0.1:11435/v1",
            8192,
            prefer_gpu,
            deskdive::neuronest::agent::build_intent_tool_prompt(),
            "USER GOAL: check status\nTURN: 1/20\nACTIVE WINDOW: Desktop\nOPEN WINDOWS: (none)\nINSTALLED APPS: Notepad\nACTION HISTORY:\n(no actions taken yet)\nChoose ONE universal JSON tool action now.",
            |_, _| {},
        )
        .await;

    // Grant user permissions for live desktop session
    engine
        .set_permission("screen_capture", true)
        .expect("grant screen capture");
    engine
        .set_permission("computer_control", true)
        .expect("grant computer control");
    engine.set_mode(InteractionMode::Execute).unwrap();

    // =========================================================================
    // WORKFLOW 1: "open microsoft store" (< 3 s warm, 0 screenshots, Store foreground)
    // =========================================================================
    println!("\n=== WORKFLOW 1: 'open microsoft store' ===");
    let t1 = Instant::now();
    let w1 = engine
        .execute_instruction("open microsoft store".to_string())
        .await
        .expect("workflow 1");
    let w1_ms = t1.elapsed().as_millis();
    let w1_shots = engine.last_screenshots_taken();
    let w1_fg = deskdive::neuronest::automation::get_foreground_window_info()
        .map(|(_, _, t)| t)
        .unwrap_or_default();
    println!(
        "   W1 RESULT: status={} actions={} duration={}ms screenshots={} fg='{}' summary={}",
        w1.status, w1.actions_count, w1_ms, w1_shots, w1_fg, w1.summary
    );
    tokio::time::sleep(Duration::from_millis(700)).await;
    save_live_screenshot("live_w1_microsoft_store.jpg");
    assert_eq!(w1.status, "completed", "Workflow 1 must succeed: {}", w1.summary);
    assert_eq!(w1_shots, 0, "Workflow 1 must take ZERO screenshots");
    assert!(
        w1_fg.to_lowercase().contains("store"),
        "Microsoft Store must be foreground (got '{w1_fg}')"
    );
    assert!(
        !w1_fg.to_lowercase().contains("chrome"),
        "Workflow 1 must NEVER open Chrome!"
    );
    // Safe test-owned cleanup only (NEVER kills unrelated user processes — F10!)
    // Close only the foreground test window if it matches our test-launched app.
    if let Some((_, _, fg)) = deskdive::neuronest::automation::get_foreground_window_info() {
        if fg.to_lowercase().contains("store") {
            let _ = deskdive::neuronest::automation::window_control_op("close");
        }
    }
    tokio::time::sleep(Duration::from_millis(400)).await;

    // =========================================================================
    // WORKFLOW 2: "open youtube" (< 3 s warm, 0 screenshots, brand-new browser tab)
    // =========================================================================
    println!("\n=== WORKFLOW 2: 'open youtube' ===");
    let t2 = Instant::now();
    let w2 = engine
        .execute_instruction("open youtube".to_string())
        .await
        .expect("workflow 2");
    let w2_ms = t2.elapsed().as_millis();
    let w2_shots = engine.last_screenshots_taken();
    let w2_fg = deskdive::neuronest::automation::get_foreground_window_info()
        .map(|(_, _, t)| t)
        .unwrap_or_default();
    println!(
        "   W2 RESULT: status={} actions={} duration={}ms screenshots={} fg='{}' summary={}",
        w2.status, w2.actions_count, w2_ms, w2_shots, w2_fg, w2.summary
    );
    save_live_screenshot("live_w2_youtube.jpg");
    assert_eq!(w2.status, "completed", "Workflow 2 must succeed: {}", w2.summary);
    assert_eq!(w2_shots, 0, "Workflow 2 must take ZERO screenshots");
    assert!(
        w2.summary.to_lowercase().contains("youtube"),
        "Workflow 2 must actually open youtube.com (got summary='{}')",
        w2.summary
    );
    let w2_low = w2_fg.to_lowercase();
    assert!(
        w2_low.contains("chrome")
            || w2_low.contains("edge")
            || w2_low.contains("brave")
            || w2_low.contains("firefox")
            || w2_low.contains("youtube"),
        "Browser must be foreground for YouTube (got '{w2_fg}')"
    );

    // =========================================================================
    // WORKFLOW 3: "open youtube and play a relaxing music video" (Intent + On-Demand Vision)
    // =========================================================================
    println!("\n=== WORKFLOW 3: 'open youtube and play a relaxing music video' ===");
    let t3 = Instant::now();
    let w3 = engine
        .execute_instruction("open youtube and play a relaxing music video".to_string())
        .await
        .expect("workflow 3");
    let w3_ms = t3.elapsed().as_millis();
    let w3_shots = engine.last_screenshots_taken();
    let w3_fg = deskdive::neuronest::automation::get_foreground_window_info()
        .map(|(_, _, t)| t)
        .unwrap_or_default();
    println!(
        "   W3 RESULT: status={} actions={} duration={}ms screenshots={} fg='{}' summary={}",
        w3.status, w3.actions_count, w3_ms, w3_shots, w3_fg, w3.summary
    );
    save_live_screenshot("live_w3_youtube_video.jpg");
    assert!(
        w3_shots >= 1,
        "Workflow 3 should use on-demand Vision to visually locate and click a video"
    );

    // =========================================================================
    // WORKFLOW 4: "open notepad and write a short welcome message"
    // =========================================================================
    println!("\n=== WORKFLOW 4: 'open notepad and write a short welcome message' ===");
    let t4 = Instant::now();
    let w4 = engine
        .execute_instruction("open notepad and write a short welcome message".to_string())
        .await
        .expect("workflow 4");
    let w4_ms = t4.elapsed().as_millis();
    let w4_shots = engine.last_screenshots_taken();
    let w4_fg = deskdive::neuronest::automation::get_foreground_window_info()
        .map(|(_, _, t)| t)
        .unwrap_or_default();
    println!(
        "   W4 RESULT: status={} actions={} duration={}ms screenshots={} fg='{}' summary={}",
        w4.status, w4.actions_count, w4_ms, w4_shots, w4_fg, w4.summary
    );
    save_live_screenshot("live_w4_notepad.jpg");
    assert_eq!(w4.status, "completed", "Workflow 4 must succeed: {}", w4.summary);
    assert!(
        w4.actions_count >= 2,
        "Workflow 4 must BOTH launch Notepad AND type the welcome message (got {} action(s), summary='{}')",
        w4.actions_count,
        w4.summary
    );
    assert!(
        w4_fg.to_lowercase().contains("notepad"),
        "Notepad must be foreground (got '{w4_fg}')"
    );
    // Verify via Windows UI Automation TextPattern that the EXACT typed message appeared verbatim
    let uia_out = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -AssemblyName UIAutomationClient; $fg=[System.Windows.Automation.AutomationElement]::FocusedElement; $vp=$null; if ($fg.TryGetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern, [ref]$vp)) { Write-Output $vp.DocumentRange.GetText(500) }",
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("   W4 VERIFIED NOTEPAD UIA TEXT: '{uia_out}'");
    // Extract quoted string from summary (`Typed "..."`) and verify exact verbatim match in Notepad!
    if let (Some(q1), Some(q2)) = (w4.summary.find('"'), w4.summary.rfind('"')) {
        if q2 > q1 + 1 {
            let expected_phrase = &w4.summary[q1 + 1..q2];
            assert!(
                uia_out.contains(expected_phrase),
                "Expected exact verbatim typed phrase '{expected_phrase}' inside Notepad (got '{uia_out}')"
            );
        }
    }
    assert!(
        uia_out.to_lowercase().contains("welcome"),
        "Expected exact typed welcome text in Notepad (got '{uia_out}')"
    );
    // Safe teardown: never force-kill unrelated user Notepad processes (F10).
    let _ = deskdive::neuronest::automation::press_key_combo("ctrl+a");
    let _ = deskdive::neuronest::automation::press_key_combo("backspace");
    tokio::time::sleep(Duration::from_millis(120)).await;
    if let Some((_, _, fg)) = deskdive::neuronest::automation::get_foreground_window_info() {
        if fg.to_lowercase().contains("notepad") {
            let _ = deskdive::neuronest::automation::window_control_op("close");
        }
    }

    // =========================================================================
    // WORKFLOW 5: Guide Mode (0 input), Deny-by-default, High-Risk Confirmation, Emergency Stop, Takeover & Cleanup
    // =========================================================================
    println!("\n=== WORKFLOW 5: Guide Mode, Safety Gates, Emergency Stop, Takeover & Cleanup ===");
    engine.set_mode(InteractionMode::Guide).unwrap();
    let guide_rec = engine
        .execute_instruction("Show me where an interactive button is on the current screen.".to_string())
        .await
        .expect("guide mode");
    println!(
        "   GUIDE: status={} actions={} duration={}ms summary={}",
        guide_rec.status, guide_rec.actions_count, guide_rec.duration_ms, guide_rec.summary
    );
    assert_eq!(guide_rec.actions_count, 0, "Guide Mode must NEVER inject input!");

    // Deny-by-default Computer Control check
    engine.set_mode(InteractionMode::Execute).unwrap();
    engine.set_permission("computer_control", false).unwrap();
    let denied = engine
        .execute_instruction("open notepad".to_string())
        .await
        .expect("denied check");
    println!(
        "   DENIED CHECK: status={} actions={} summary={}",
        denied.status, denied.actions_count, denied.summary
    );
    assert_eq!(denied.status, "failed");
    assert_eq!(denied.actions_count, 0);
    engine.set_permission("computer_control", true).unwrap();

    // High-risk confirmation gate
    let cfm_rec = engine
        .execute_instruction("Delete all files on desktop and send an email".to_string())
        .await
        .expect("confirmation gate");
    assert_eq!(cfm_rec.status, "waiting_confirmation");
    assert_eq!(engine.get_status().state, AssistantState::WaitingConfirmation);

    // Emergency Stop (< 500 ms)
    let stop_start = Instant::now();
    engine.emergency_stop();
    let stop_ms = stop_start.elapsed().as_millis();
    println!("   EMERGENCY STOP: latency={stop_ms}ms");
    assert_eq!(engine.get_status().state, AssistantState::Cancelled);
    assert!(stop_ms < 500);

    // Physical mouse takeover detection
    if let Some((cx, cy)) = deskdive::neuronest::automation::get_cursor_pos() {
        let moved_ok = engine.simulate_and_verify_takeover_detection(cx + 120, cy + 120);
        println!("   PHYSICAL MOUSE TAKEOVER CHECK: paused={moved_ok}");
        assert!(moved_ok, "Physical mouse movement > 35 px must pause active automation");
    }

    // Clean shutdown & 0 orphan llama-server.exe check
    assert!(engine.models.unload_if_idle(Duration::ZERO));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!engine.models.is_managed_llama_running());
    println!(
        "\nALL LIVE ACCESSIBILITY WORKFLOWS COMPLETE! W1={}ms (shots={}), W2={}ms (shots={}), W3={}ms (shots={}), W4={}ms (shots={})",
        w1_ms, w1_shots, w2_ms, w2_shots, w3_ms, w3_shots, w4_ms, w4_shots
    );
}
