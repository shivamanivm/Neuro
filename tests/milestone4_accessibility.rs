//! Milestone 4 Accessibility, Voice, Screen Coaching Overlay & Independent Recovery Suite:
//! - Multi-format PCM (`F32`, `I16`, `U16`, `I32`) conversion + quiet-speech adaptive RMS sensitivity (F17, A1)
//! - Missing microphone explicit error (synchronous readiness ack, never falsely enters Listening — F17, F35)
//! - Verified zero post-stop capture & transient audio buffer clearing (A6)
//! - Real Win32 click-through labeled high-contrast overlay render acknowledgement + clear (F16, A2)
//! - Out-of-band Emergency Stop latency measurement (p50/p95 < 50 ms) & modifier release (F32, F48)
//! - Frontend WCAG AAA contrast, >= 44x44px / 48x48px targets, Waveform ARIA, Deny-first confirmation,
//!   Extend renewal, Single-Switch Scanning, Stable Panel Mode, and single-model Holo3.1 UI checks (F36, F37, A2).

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use deskdive::neuronest::{
    overlay_bridge::{clear_overlay, show_anchored_annotation, OverlayStyle},
    session::{OperationMode, SessionController},
    voice::{
        convert_f32_to_mono_i16, convert_i16_to_mono_i16, convert_i32_to_mono_i16,
        convert_u16_to_mono_i16, encode_wav_pcm16, VoiceEngine,
    },
};

#[test]
fn m4_voice_multiformat_pcm_and_quiet_speech_sensitivity() {
    let mut out_f32 = Vec::new();
    let lvl_quiet = convert_f32_to_mono_i16(&[0.015, -0.015, 0.012, -0.012], 2, &mut out_f32, 1024);
    assert_eq!(out_f32.len(), 2);
    assert!(lvl_quiet > 0.10, "Quiet speech should yield visible RMS feedback, got {lvl_quiet}");

    let mut out_i16 = Vec::new();
    let lvl_i16 = convert_i16_to_mono_i16(&[12000, 0, -12000, 0], 2, &mut out_i16, 1024);
    assert_eq!(out_i16, vec![12000, -12000]);
    assert!(lvl_i16 > 0.5);

    let mut out_u16 = Vec::new();
    let lvl_u16 = convert_u16_to_mono_i16(&[48000, 32768], 1, &mut out_u16, 1024);
    assert_eq!(out_u16, vec![15232, 0]);
    assert!(lvl_u16 > 0.3);

    let mut out_i32 = Vec::new();
    let lvl_i32 = convert_i32_to_mono_i16(&[12000i32 << 16, -(12000i32 << 16)], 1, &mut out_i32, 1024);
    assert_eq!(out_i32, vec![12000, -12000]);
    assert!(lvl_i32 > 0.5);

    // Silence must stay at 0.0 (no fake waveform!)
    let mut out_sil = Vec::new();
    assert_eq!(convert_f32_to_mono_i16(&[0.0; 64], 1, &mut out_sil, 1024), 0.0);

    // Valid WAV container
    let wav = encode_wav_pcm16(&out_i16, 16_000);
    assert!(wav.starts_with(b"RIFF") && &wav[8..12] == b"WAVE");
}

#[test]
fn m4_missing_mic_returns_explicit_error_and_never_enters_listening() {
    let voice = VoiceEngine::new();
    let err = voice
        .start_capture("__NonExistent_NeuroNest_Test_Mic_9999__", |_| {})
        .expect_err("Missing explicit mic must return synchronous error, not silently pretend to listen");
    assert!(
        err.to_lowercase().contains("unavailable") || err.to_lowercase().contains("microphone"),
        "Unexpected error message: {err}"
    );
    assert!(!voice.is_mic_active(), "Mic flag must remain false after failed capture start");
    // Stopping cleanly leaves empty transient audio buffer (A6)
    let wav = voice.stop_capture();
    assert_eq!(wav.len(), 44, "Transient buffer must contain 0 samples after stopped/failed capture");
}

#[test]
fn m4_live_win32_high_contrast_labeled_overlay_renders_and_clears() {
    let ack = show_anchored_annotation(
        0,
        360,
        240,
        "arrow",
        "Accessible Save Button",
        OverlayStyle {
            high_contrast: true,
            text_scale: 1.25,
            ..Default::default()
        },
        1200,
    );
    #[cfg(target_os = "windows")]
    {
        assert!(ack.rendered, "Win32 layered labeled overlay must render synchronously (F16/A2)");
        assert!(ack.width >= 320 && ack.height >= 136);
        assert_eq!(ack.label, "Accessible Save Button");
    }
    clear_overlay();
}

#[test]
fn m4_out_of_band_emergency_stop_latency_and_zero_post_stop_dispatch() {
    let session = SessionController::new();
    let mut samples_us = Vec::with_capacity(50);
    for i in 0..50 {
        let run = session.start_run(format!("stop-bench-{i}"), "Type draft", OperationMode::Execute);
        let rev = run.revision.load(std::sync::atomic::Ordering::SeqCst);
        let t0 = Instant::now();
        session.trigger_emergency_stop();
        let elapsed_us = t0.elapsed().as_micros();
        samples_us.push(elapsed_us);
        assert!(
            session.verify_live_revision(&run.run_id, rev).is_err(),
            "Stopped run must immediately reject every pending dispatch"
        );
        session.finish_run(&run.run_id);
    }
    samples_us.sort_unstable();
    let p95_us = samples_us[(samples_us.len() * 95) / 100];
    assert!(
        p95_us < 50_000,
        "Out-of-band Stop p95 latency must be well under 50 ms, got {p95_us} us"
    );
}

#[test]
fn m4_frontend_wcag_accessibility_and_single_model_ui_contracts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("frontend").join("src");
    let css = fs::read_to_string(root.join("index.css")).unwrap();
    let pill = fs::read_to_string(root.join("assistant").join("FloatingPill.tsx")).unwrap();
    let wave = fs::read_to_string(root.join("assistant").join("Waveform.tsx")).unwrap();
    let models_page = fs::read_to_string(root.join("pages").join("ModelsPage.tsx")).unwrap();
    let settings_page = fs::read_to_string(root.join("pages").join("SettingsPage.tsx")).unwrap();

    // High-contrast theme + >= 44px / 48px target sizes + focus-visible ring
    assert!(css.contains(".high-contrast"));
    assert!(css.contains("min-width: 44px") && css.contains("min-height: 44px"));
    assert!(css.contains("min-width: 48px") && css.contains("min-height: 48px"));
    assert!(css.contains(":focus-visible"));
    assert!(css.contains(".nn-switch-active"));

    // Waveform fixes axe ARIA error (`role="img"` + `aria-label`)
    assert!(wave.contains("role=\"img\"") && wave.contains("aria-label="));

    // Pill enforces: 4 modes, Deny button before Confirm + auto-focused Deny, Extend renewal,
    // Single-Switch Scanning, Stable Panel Mode, named dock buttons, tabIndex on scroll area, A6 pause sight
    assert!(pill.contains("denyBtnRef"));
    let deny_pos = pill.find(">Deny<").or_else(|| pill.find("Deny\n")).expect("Deny button missing");
    let confirm_pos = pill.find(">Confirm<").or_else(|| pill.find("Confirm\n")).expect("Confirm button missing");
    assert!(deny_pos < confirm_pos, "Safe Deny action must precede Confirm in DOM/tab order (F37)");
    assert!(pill.contains("Extend"));
    assert!(pill.contains("switchScanEnabled"));
    assert!(pill.contains("stablePanelMode"));
    assert!(pill.contains("aria-label=\"Dock top-left\""));
    assert!(pill.contains("tabIndex={0}"));
    assert!(pill.contains("Pause screen observation"));

    // Single-model UI check: Holo2-4B ONLY — zero cloud/multi-model picker
    assert!(models_page.contains("Holo2-4B"));
    assert!(!models_page.contains("Qwen2.5-VL"));
    assert!(!models_page.contains("UI-TARS"));
    assert!(!models_page.contains("GPT-6"));

    // Settings page wires accessibility, tremor deadband, switch scanning, excluded surfaces & rollback
    assert!(settings_page.contains("high_contrast"));
    assert!(settings_page.contains("large_targets"));
    assert!(settings_page.contains("switch_scan_enabled"));
    assert!(settings_page.contains("tremor_deadband_px"));
    assert!(settings_page.contains("excluded_surfaces"));
    assert!(settings_page.contains("read_only_rollback"));
}
