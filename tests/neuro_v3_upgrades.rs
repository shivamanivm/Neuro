//! Neuro V3 Comprehensive Regression Test Suite.
//! Covers single-pass DSP & clipping detection, real Whisper verbose_json decoder calibration,
//! unquoted dictation boundary protection, conversational ordinal/alternate follow-up resolution,
//! memory TTL pruning + Jaccard deduplication + user deletion, structured failure recovery,
//! fast zero-PowerShell native hardware detection + process-tree RAM telemetry, and >60-candidate
//! browser DOM ranking.

use std::time::Instant;

use deskdive::neuronest::{
    apps::{AppCatalog, InstalledApp},
    browser_cdp::{format_ranked_dom_table, rank_dom_controls, BrowserPageSnapshot, DomInteractiveControl},
    desktop_agent::FailureClass,
    hardware::HardwareManager,
    memory,
    self_correct,
    session::{RecentResultItem, SessionController},
    storage::LocalStore,
    voice::{
        assess_voice_transcript_confidence_with_decoder, parse_whisper_verbose_json,
        preprocess_pcm16_for_stt,
    },
};

#[test]
fn v3_single_pass_dsp_measures_clipping_and_recovers_quiet_speech() {
    // 1. Quiet 48 kHz speech with 300 ms leading silence + 800 ms voiced 350 Hz + 200 ms trailing silence
    let sr = 48_000u32;
    let mut pcm = vec![0i16; (sr as usize * 300) / 1000];
    for i in 0..((sr as usize * 800) / 1000) {
        let t = i as f32 / sr as f32;
        let sample = ((2.0 * std::f32::consts::PI * 350.0 * t).sin() * 1400.0) as i16;
        pcm.push(sample);
    }
    pcm.extend(vec![0i16; (sr as usize * 200) / 1000]);

    let prep = preprocess_pcm16_for_stt(&pcm, sr).expect("quiet 48kHz speech must pass VAD");
    assert!(prep.active_speech_ms >= 600);
    assert!(prep.clipped_ratio < 0.001, "quiet signal should report ~0 clipping");
    assert!(prep.peak_dbfs < -20.0 && prep.peak_dbfs > -40.0);
    assert!(prep.raw_duration_ms >= 1200);

    // 2. Clipped signal must report accurate non-zero clipped_ratio
    let mut clipped = vec![0i16; 1600];
    for i in 0..8000 {
        let val = if (i / 12) % 2 == 0 { 32760 } else { -32760 };
        clipped.push(val);
    }
    let prep_clip = preprocess_pcm16_for_stt(&clipped, 16_000).expect("clipped speech detected");
    assert!(
        prep_clip.clipped_ratio > 0.50,
        "expected >50% clipped_ratio, got {}",
        prep_clip.clipped_ratio
    );
}

#[test]
fn v3_verbose_json_parses_real_decoder_probabilities_and_rejects_ghost_segments() {
    let payload = serde_json::json!({
        "task": "transcribe",
        "language": "english",
        "text": " Open the calculator. Thank you.",
        "detected_language": "english",
        "detected_language_probability": 0.997,
        "segments": [
            {
                "id": 0,
                "text": " Open the calculator.",
                "avg_logprob": -0.107,
                "no_speech_prob": 0.002,
                "words": [
                    { "word": " Open", "probability": 0.82 },
                    { "word": " calculator", "probability": 0.98 }
                ]
            },
            {
                "id": 1,
                "text": " Thank you.",
                "avg_logprob": -1.45,
                "no_speech_prob": 0.88
            }
        ]
    });

    let (text, stats) = parse_whisper_verbose_json(&payload);
    assert_eq!(text, "Open the calculator.");
    assert!((stats.avg_logprob.unwrap() - (-0.107)).abs() < 0.01);
    assert!((stats.no_speech_prob.unwrap() - 0.002).abs() < 0.01);
    assert_eq!(stats.detected_language.as_deref(), Some("english"));
    assert!((stats.min_word_prob.unwrap() - 0.82).abs() < 0.01);

    let high_conf = assess_voice_transcript_confidence_with_decoder(
        &text,
        22.0,
        1100,
        Some(&stats),
        0.0,
        640,
    );
    assert!(high_conf.confidence > 0.85 && !high_conf.needs_clarification);
    assert_eq!(high_conf.transcription_ms, 640);

    // Low decoder logprob + high no_speech_prob MUST trigger clarification even at decent SNR!
    let weak_payload = serde_json::json!({
        "segments": [{
            "text": "mumble thing",
            "avg_logprob": -1.65,
            "no_speech_prob": 0.68
        }]
    });
    let (weak_txt, weak_stats) = parse_whisper_verbose_json(&weak_payload);
    let low_conf = assess_voice_transcript_confidence_with_decoder(
        &weak_txt,
        16.0,
        900,
        Some(&weak_stats),
        0.0,
        500,
    );
    assert!(
        low_conf.needs_clarification && low_conf.confidence < 0.55,
        "expected calibrated low confidence, got {:.2}",
        low_conf.confidence
    );
}

#[test]
fn v3_dictation_protection_preserves_unquoted_body_while_repairing_command_prefix() {
    let cat = AppCatalog::from_list(vec![
        InstalledApp {
            name: "Google Chrome".into(),
            app_id: "chrome.exe".into(),
        },
        InstalledApp {
            name: "Notepad".into(),
            app_id: "notepad.exe".into(),
        },
    ]);

    let r1 = self_correct::analyze_and_correct(
        "open notpad and write hello um wait no actually dear Ganesh",
        &cat,
        &[],
    );
    assert_eq!(
        r1.corrected,
        "open Notepad and write hello um wait no actually dear Ganesh"
    );

    let r2 = self_correct::analyze_and_correct(
        "type sorry no wait keep this exact dictated sentence",
        &cat,
        &[],
    );
    assert_eq!(
        r2.corrected,
        "type sorry no wait keep this exact dictated sentence"
    );

    let r3 = self_correct::analyze_and_correct("open Edge no wait open crowm", &cat, &[]);
    assert_eq!(r3.corrected, "open Google Chrome");
}

#[test]
fn v3_conversational_followups_resolve_ordinals_alternates_and_continuations() {
    let session = SessionController::new();
    session.record_recent_results(vec![
        RecentResultItem {
            index: 1,
            label: "Rust Programming Language".into(),
            url_or_target: Some("https://www.rust-lang.org".into()),
        },
        RecentResultItem {
            index: 2,
            label: "The Rust Book".into(),
            url_or_target: Some("https://doc.rust-lang.org/book/".into()),
        },
        RecentResultItem {
            index: 3,
            label: "Rust by Example".into(),
            url_or_target: Some("https://doc.rust-lang.org/rust-by-example/".into()),
        },
    ]);

    let second = session
        .resolve_conversational_followup("Now open the second result")
        .expect("should resolve second result");
    assert!(second.contains("The Rust Book"), "got: {second}");

    let alternate = session
        .resolve_conversational_followup("Go back and choose the other one")
        .expect("should resolve alternate result");
    assert!(alternate.contains("Rust by Example"), "got: {alternate}");

    let last = session
        .resolve_conversational_followup("Open the last result")
        .expect("should resolve last result");
    assert!(last.contains("Rust by Example"), "got: {last}");

    // Continuation when a previous goal exists
    session.record_last_goal("Download monthly report from portal");
    let cont = session
        .resolve_conversational_followup("Continue what you were doing earlier")
        .expect("should resume previous goal");
    assert!(cont.contains("Download monthly report"), "got: {cont}");

    // Ambiguous deictic with no highlighted target must ask for clarification
    let err = session
        .resolve_conversational_followup("Click that one")
        .expect_err("ambiguous deictic should ask");
    assert!(err.to_lowercase().contains("which item"));
}

#[test]
fn v3_memory_ttl_pruning_semantic_dedup_and_user_deletion() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = LocalStore::open(&tmp.path().join("v3_mem.sqlite")).expect("open store");

    // Near-duplicate memories of same kind should merge rather than proliferate
    memory::record_task_learning(
        &store,
        "workflow",
        "Open Chrome and check Rust documentation",
        "Opened Rust docs",
        &["Turn 1: open_url -> VERIFIED".into()],
    );
    memory::record_task_learning(
        &store,
        "workflow",
        "Open Chrome check Rust documentation page",
        "Opened Rust docs cleanly",
        &["Turn 1: open_url -> VERIFIED".into()],
    );

    let list = memory::list_memories_for_ui(&store, 20);
    assert_eq!(list.len(), 1, "near-duplicate workflow memories must merge");
    assert_eq!(list[0].success_count, 2);

    // Individual deletion
    let deleted = memory::delete_memory(&store, &list[0].id).expect("delete memory");
    assert!(deleted);
    assert!(memory::list_memories_for_ui(&store, 20).is_empty());

    // Clear all memories
    memory::record_task_learning(&store, "answer", "Battery status query", "85%", &[]);
    let cleared = memory::clear_all_memories(&store).expect("clear all");
    assert_eq!(cleared, 1);
    assert!(memory::list_memories_for_ui(&store, 20).is_empty());
}

#[test]
fn v3_failure_classification_drives_distinct_recovery_directives() {
    assert_eq!(
        FailureClass::classify("Element D12 not found in live DOM", None, false),
        FailureClass::ElementNotFound
    );
    assert_eq!(
        FailureClass::classify("Origin drift detected before DOM click", None, false),
        FailureClass::FocusDrifted
    );
    assert_eq!(
        FailureClass::classify("no verified change", Some(0.1), false),
        FailureClass::NoVisualChange
    );
    assert_eq!(
        FailureClass::classify("Click blocked", None, true),
        FailureClass::ModalBlocking
    );
    assert_eq!(
        FailureClass::classify("Security policy refused action", None, false),
        FailureClass::PermissionOrSafetyBlocked
    );
    assert_eq!(
        FailureClass::classify("Timed out waiting for CDP response", None, false),
        FailureClass::TimeoutOrTransient
    );
    assert!(FailureClass::FocusDrifted
        .recovery_directive()
        .contains("re-focus"));
    assert!(FailureClass::NoVisualChange
        .recovery_directive()
        .contains("switch modality"));
}

#[test]
fn v3_fast_native_hardware_detection_and_process_tree_telemetry() {
    let t0 = Instant::now();
    let hw = HardwareManager::detect();
    let elapsed_ms = t0.elapsed().as_millis();
    assert!(
        elapsed_ms < 1000,
        "HardwareManager::detect() must avoid blocking PowerShell/WMI spawns (took {elapsed_ms} ms)"
    );
    let profile = hw.profile();
    assert!(profile.cpu_cores >= 1);
    assert!(profile.total_ram_mb >= 512);

    let metrics = hw.sample_metrics_with_tree(
        Some(120),
        Some(450),
        "Local Vision AI (holo2-4b)".into(),
        None,
        None,
        "Level 2 · Local Multimodal Vision".into(),
    );
    assert!(metrics.total_tree_ram_mb >= metrics.process_ram_mb);
    assert_eq!(
        metrics.active_routing_tier,
        "Level 2 · Local Multimodal Vision"
    );
}

#[test]
fn v3_browser_dom_ranking_supports_over_60_candidates_and_off_viewport_hints() {
    let mut controls = Vec::new();
    for i in 1..=120usize {
        let label = if i == 115 {
            "Proceed to Checkout"
        } else {
            "Navigation Link"
        };
        controls.push(DomInteractiveControl {
            index: i,
            tag: "button".into(),
            role: "button".into(),
            label: label.into(),
            w: 120,
            h: 36,
            ..Default::default()
        });
    }
    let snap = BrowserPageSnapshot {
        url: "https://shop.example.test/cart".into(),
        origin: "https://shop.example.test".into(),
        title: "Shopping Cart".into(),
        controls,
        total_interactive_count: 145,
        off_viewport_goal_matches: 3,
        ..Default::default()
    };

    let ranked = rank_dom_controls(&snap.controls, "Click Proceed to Checkout", 20);
    assert_eq!(ranked[0].index, 115, "control #115 beyond old 60-item cap must rank #1");
    let table = format_ranked_dom_table(&snap, "Click Proceed to Checkout", 20);
    assert!(table.contains("D115: \"Proceed to Checkout\""));
    assert!(table.contains("3 additional matching control(s) exist outside the current viewport"));
}

#[test]
fn v3_bulk_repeat_lines_and_brightness_control_parsing() {
    // 1. Verify `repeat_lines: 1000` expands cleanly into 1,000 numbered lines inside parse_vlm_step
    let raw = r#"{"action":"type","text":"Line {n}: Bulk report entry","repeat_lines":1000,"replace":false,"submit":false,"thought":"Write 1000 lines"}"#;
    let parsed = deskdive::neuronest::agent::parse_vlm_step(raw).expect("parse 1000-line action");
    match parsed.action {
        deskdive::neuronest::agent::HumanAction::Type { text, .. } => {
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.len(), 1000);
            assert_eq!(lines[0], "Line 1: Bulk report entry");
            assert_eq!(lines[999], "Line 1000: Bulk report entry");
        }
        other => panic!("expected Type action, got {other:?}"),
    }

    // 2. Verify brightness instant actions parse cleanly without hardcoding apps
    let cat = AppCatalog::from_list(vec![]);
    let dim = deskdive::neuronest::live_stream::try_parse_instant_action("reduce screen brightness", &cat, false);
    assert_eq!(
        dim,
        Some(deskdive::neuronest::live_stream::InstantAction::PressShortcut {
            keys: "brightness_down".into(),
            label: "Reduce Brightness".into()
        })
    );
    let set40 = deskdive::neuronest::live_stream::try_parse_instant_action("set brightness to 40%", &cat, false);
    assert_eq!(
        set40,
        Some(deskdive::neuronest::live_stream::InstantAction::PressShortcut {
            keys: "brightness:40".into(),
            label: "Set Brightness 40%".into()
        })
    );
}
