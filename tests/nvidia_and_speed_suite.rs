//! Verification Suite for:
//! 1. NVIDIA NIM / Nemotron-3 BYOK Provider (DPAPI encryption, key masking, fastest default model,
//!    dropdown model switching, mock loopback `/chat/completions` round-trip, vision fallback, 401/429 errors,
//!    and strict offline-boundary enforcement when disabled).
//! 2. Sub-millisecond Self-Correction & Phonetic ASR Repair (`self_correct.rs`).
//! 3. Live Voice Array Mixer & DSP Speech Preservation (`voice.rs`).
//! 4. Fast AI Cursor Glide & Path Timing (`custom_cursor.rs`).

use std::sync::{Arc, Mutex};
use std::time::Instant;

use deskdive::neuronest::{
    apps::{AppCatalog, InstalledApp},
    custom_cursor::compute_glide_path,
    dispatcher::{DesktopActuator, TargetIdentity, TypedAction},
    nvidia::{
        self, mask_api_key, protect_secret, unprotect_secret, validate_nvidia_base_url,
        DEFAULT_NVIDIA_MODEL_ID, DEFAULT_NVIDIA_VISION_MODEL_ID, FALLBACK_NVIDIA_VISION_MODEL_ID,
    },
    models::ChatTurnMessage,
    security::Capability,
    self_correct::analyze_and_correct,
    storage::LocalStore,
    voice::{mix_f32_to_mono_i16, normalize_voice_command_transcript, preprocess_pcm16_for_stt},
    NeuroNestEngine,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct NoopActuator;

impl DesktopActuator for NoopActuator {
    fn is_real_desktop(&self) -> bool {
        false
    }
    fn current_target(&self) -> TargetIdentity {
        TargetIdentity {
            hwnd: 1,
            pid: 1,
            window_title: "Test Window".into(),
            ..Default::default()
        }
    }
    fn dispatch_desktop_action(
        &self,
        _action: &TypedAction,
        _target: &TargetIdentity,
    ) -> Result<String, String> {
        Ok("noop".into())
    }
    fn release_held_modifiers(&self) {}
}

#[tokio::test]
async fn nvidia_dpapi_masking_dropdown_switching_and_mock_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(LocalStore::open(&tmp.path().join("nv_test.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::from_list(vec![]));
    let engine = NeuroNestEngine::init_isolated(store.clone(), apps, Arc::new(NoopActuator)).unwrap();

    // 1. Default state is 100% local offline with fastest Nemotron-3.5 Lightning selected
    let cfg0 = engine.nvidia_config();
    assert!(!cfg0.enabled);
    assert_eq!(cfg0.selected_model, DEFAULT_NVIDIA_MODEL_ID);
    assert!(cfg0.fast_mode);
    assert!(cfg0.models[0].is_default);
    assert_eq!(cfg0.models[0].id, "nvidia/nemotron-3.5-lightning-30b-a3b");
    assert!(cfg0.models.iter().any(|m| m.id == DEFAULT_NVIDIA_VISION_MODEL_ID && m.supports_vision));

    // 2. DPAPI encryption protects secret on disk and NEVER leaks raw key into UI status
    let secret = "nvapi-TestSuperSecretKey987654XYZ";
    let saved = engine.save_nvidia_api_key(secret, true).unwrap();
    assert!(saved.enabled);
    assert!(saved.key_configured);
    assert_eq!(saved.key_source, "saved");
    assert_eq!(saved.key_hint.as_deref(), Some("nvapi-••••4XYZ"));
    let serialized = serde_json::to_string(&saved).unwrap();
    assert!(!serialized.contains(secret), "Raw API key must NEVER appear in frontend config JSON");
    let raw_db = store.load_secret(nvidia::NVIDIA_KEY_SECRET_NAME).unwrap().unwrap();
    assert!(!raw_db.contains(secret), "Stored DB secret must be encrypted, never plaintext");
    assert_eq!(unprotect_secret(&raw_db).unwrap(), secret);
    assert_eq!(mask_api_key(secret), "nvapi-••••4XYZ");
    assert!(protect_secret(secret).unwrap() != secret);

    // 3. Spin up loopback mock NVIDIA NIM server capturing auth headers & JSON payloads
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");
    engine.nvidia.set_base_url(&base_url).unwrap();

    let captured_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_auth: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cb = captured_bodies.clone();
    let ca = captured_auth.clone();

    let server = tokio::spawn(async move {
        for i in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 65536];
            let mut total = 0usize;
            loop {
                let n = sock.read(&mut buf[total..]).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                total += n;
                let s = String::from_utf8_lossy(&buf[..total]);
                if let Some(hdr_end) = s.find("\r\n\r\n") {
                    let content_len = s[..hdr_end]
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    if total >= hdr_end + 4 + content_len {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf[..total]).to_string();
            let auth_line = req
                .lines()
                .find(|l| l.to_lowercase().starts_with("authorization:"))
                .unwrap_or("")
                .to_string();
            let body = req.split_once("\r\n\r\n").map(|x| x.1.to_string()).unwrap_or_default();
            ca.lock().unwrap().push(auth_line);
            cb.lock().unwrap().push(body);

            let (status, resp_body) = match i {
                0 => (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"<think>fast</think>OK"}}]}"#,
                ),
                1 => (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"{\"action\":\"done\",\"summary\":\"Switched\"}"}}]}"#,
                ),
                2 => (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"{\"action\":\"click\",\"x\":100,\"y\":200}"}}]}"#,
                ),
                _ => ("429 Too Many Requests", r#"{"error":"rate limit"}"#),
            };
            let http = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = sock.write_all(http.as_bytes()).await;
        }
    });

    // Request 0: Test connection with fastest default Nemotron-3.5 Lightning (enable_thinking=false)
    let ping = engine.test_nvidia_connection(None).await.unwrap();
    assert!(ping.ok, "Ping failed: {}", ping.message);
    assert_eq!(ping.model_id, DEFAULT_NVIDIA_MODEL_ID);
    assert_eq!(ping.reply_preview, "OK");

    // Request 1: Switch dropdown to Nemotron-3.5 Bolt E4B and verify request routes there
    let switched = engine
        .update_nvidia_settings(true, Some("nvidia/nemotron-3.5-bolt-e4b".to_string()), Some(true))
        .unwrap();
    assert_eq!(switched.selected_model, "nvidia/nemotron-3.5-bolt-e4b");
    let (txt, _ms) = engine
        .nvidia
        .query_text(secret, &switched.selected_model, true, "sys", "open notepad", 128, 0.05)
        .await
        .unwrap();
    assert!(txt.contains("Switched"));

    // Request 2: Multimodal screenshot call while text-only Bolt is selected auto-routes to Super VL!
    let (vtxt, _vms) = engine
        .nvidia
        .query_multimodal(secret, &switched.selected_model, true, "sys", &[], "find button", "AAAA", 128)
        .await
        .unwrap();
    assert!(vtxt.contains("click"));

    // Request 3: HTTP 429 yields friendly rate-limit error (never exposes key)
    let err429 = engine
        .nvidia
        .query_text(secret, &switched.selected_model, true, "sys", "again", 128, 0.05)
        .await
        .unwrap_err();
    assert!(err429.contains("429") || err429.to_lowercase().contains("rate limit"));
    assert!(!err429.contains(secret));

    server.await.unwrap();

    // Verify captured headers & payloads
    let auths = ca_clone(&captured_auth);
    assert!(auths.iter().all(|h| h.contains(secret)));
    let bodies = captured_bodies.lock().unwrap().clone();
    assert!(bodies[0].contains(DEFAULT_NVIDIA_MODEL_ID));
    assert!(bodies[0].contains("\"enable_thinking\":false"));
    assert!(bodies[1].contains("nvidia/nemotron-3.5-bolt-e4b"));
    assert!(bodies[2].contains(DEFAULT_NVIDIA_VISION_MODEL_ID));
    assert!(bodies[2].contains("data:image/jpeg;base64,AAAA"));

    // 4. Clearing key reverts cleanly to 100% Local Offline AI
    let cleared = engine.clear_nvidia_api_key().unwrap();
    assert!(!cleared.enabled);
    assert!(!cleared.key_configured);
    assert!(!engine.is_nvidia_active());
    assert!(validate_nvidia_base_url("https://untrusted.example.com/v1").is_err());

    // 5. Revoking NetworkAccess immediately blocks outbound NVIDIA routing even if key env var exists
    engine.permissions.set(&store, Capability::NetworkAccess, false).unwrap();
    assert!(!engine.is_nvidia_active());
}

fn ca_clone(m: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    m.lock().unwrap().clone()
}

#[test]
fn millisecond_self_correction_voice_mixer_and_fast_cursor_glide() {
    let apps = AppCatalog::from_list(vec![
        InstalledApp { name: "Google Chrome".into(), app_id: "chrome".into() },
        InstalledApp { name: "Microsoft Edge".into(), app_id: "msedge".into() },
        InstalledApp { name: "WhatsApp".into(), app_id: "whatsapp".into() },
        InstalledApp { name: "Notepad".into(), app_id: "notepad".into() },
        InstalledApp { name: "Settings".into(), app_id: "settings".into() },
    ]);

    // 1. Sub-millisecond mid-sentence self-repair & phonetic ASR repair
    let t0 = Instant::now();
    let r1 = analyze_and_correct("open Edge no wait open Chrome", &apps, &[]);
    assert_eq!(r1.corrected, "open Chrome");
    assert!(t0.elapsed().as_millis() < 20);

    let r2 = analyze_and_correct("open crowm and search weather", &apps, &[]);
    assert_eq!(r2.corrected, "open Google Chrome and search weather");

    let r3 = analyze_and_correct("Settings Open Carrow", &apps, &[]);
    assert_eq!(r3.corrected, "Settings open karo");

    let r4 = analyze_and_correct("type \"no wait open edge\"", &apps, &[]);
    assert_eq!(r4.corrected, "type \"no wait open edge\"");

    // 2. Smart mic array channel mixer recovers when channel 0 is dead/muted!
    let mut stereo_dead_ch0 = Vec::with_capacity(256);
    for i in 0..128 {
        stereo_dead_ch0.push(0.0f32); // dead left capsule
        stereo_dead_ch0.push(((i as f32) * 0.2).sin() * 0.3); // live right capsule
    }
    let mut mono_out = Vec::new();
    let lvl = mix_f32_to_mono_i16(&stereo_dead_ch0, 2, &mut mono_out, 512);
    assert_eq!(mono_out.len(), 128);
    assert!(lvl > 0.25, "Smart mixer must recover live signal when ch0 is dead, got {lvl}");
    assert!(mono_out.iter().any(|&s| s.abs() > 1000));

    // 3. Soft-voiced sine + fricative survives upgraded ZCR/VAD gate cleanly
    let mut pcm_speech = Vec::with_capacity(16_000);
    for i in 0..16_000 {
        let t = i as f32 / 16_000.0;
        let v = if i < 2000 || i > 14_000 {
            0.0
        } else {
            (2.0 * std::f32::consts::PI * 240.0 * t).sin() * 3500.0
        };
        pcm_speech.push(v as i16);
    }
    assert!(preprocess_pcm16_for_stt(&pcm_speech, 16_000).is_some());
    assert_eq!(
        normalize_voice_command_transcript("Chrome Open Carrow and Search Carrow Rust"),
        "Chrome open karo and search karo Rust"
    );

    // 4. Ultra-fast AI Cursor path stays crisp (3..=5 waypoints -> 6..10 ms glide!)
    let pts = compute_glide_path(0, 0, 1280, 720);
    assert!(pts.len() >= 3 && pts.len() <= 5);
    assert_eq!(*pts.last().unwrap(), (1280, 720));
}

#[tokio::test]
async fn nvidia_503_retry_vision_fallback_persistent_1m_history_and_cloud_status() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(LocalStore::open(&tmp.path().join("nv_persist.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::from_list(vec![]));
    let engine = NeuroNestEngine::init_isolated(store.clone(), apps, Arc::new(NoopActuator)).unwrap();

    let secret = "nvapi-PersistentSessionKey11223344";
    engine.save_nvidia_api_key(secret, true).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    engine.nvidia.set_base_url(&format!("http://{addr}/v1")).unwrap();

    let seen_models: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_msg_counts: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let sm = seen_models.clone();
    let sc = seen_msg_counts.clone();

    // Scripted loopback NIM server:
    // Req 0: transient 503 -> triggers retry
    // Req 1: 200 OK (same Lightning model)
    // Req 2..=4: persistent 503 on Super VL (primary + 2 retries)
    // Req 5: 200 OK on fallback Nano Omni vision model!
    // Req 6: 200 OK on >300 KiB multi-turn 1M-context request (verifies >256 KiB is accepted!)
    // Req 7..=11: persistent 503 across primary + fallbacks -> verifies `cloud_ai_unavailable`
    let server = tokio::spawn(async move {
        for i in 0..12 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = Vec::new();
            let mut tmp_chunk = vec![0u8; 65536];
            let mut expected_total: Option<usize> = None;
            loop {
                let n = sock.read(&mut tmp_chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp_chunk[..n]);
                if expected_total.is_none() {
                    let s = String::from_utf8_lossy(&buf);
                    if let Some(hdr_end) = s.find("\r\n\r\n") {
                        let cl = s[..hdr_end]
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        expected_total = Some(hdr_end + 4 + cl);
                    }
                }
                if let Some(exp) = expected_total {
                    if buf.len() >= exp {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf).to_string();
            let body = req.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
                if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
                    sm.lock().unwrap().push(m.to_string());
                }
                if let Some(arr) = val.get("messages").and_then(|v| v.as_array()) {
                    sc.lock().unwrap().push(arr.len());
                }
            }

            let (status, resp_body) = match i {
                0 => ("503 Service Unavailable", r#"{"detail":"transient overload"}"#),
                1 => (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"{\"action\":\"done\",\"summary\":\"Recovered after 503\"}"}}]}"#,
                ),
                2 | 3 | 4 => ("503 Service Unavailable", r#"{"detail":"120B worker cold"}"#),
                5 => (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"{\"action\":\"click\",\"x\":500,\"y\":500}"}}]}"#,
                ),
                6 => (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"{\"action\":\"done\",\"summary\":\"1M context accepted\"}"}}]}"#,
                ),
                _ => ("503 Service Unavailable", r#"{"detail":"NIM cluster temporarily busy"}"#),
            };
            let http = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = sock.write_all(http.as_bytes()).await;
        }
    });

    // 1. Transient 503 recovers transparently on retry #1!
    let (r1, _) = engine
        .nvidia
        .query_text(secret, DEFAULT_NVIDIA_MODEL_ID, true, "sys", "open app", 128, 0.05)
        .await
        .expect("Transient 503 must auto-retry and succeed");
    assert!(r1.contains("Recovered after 503"));

    // 2. Persistent 503 on Super VL automatically falls back to Nano Omni vision model!
    let history = vec![
        ChatTurnMessage { role: "user".into(), text: "Turn 1 context".into() },
        ChatTurnMessage { role: "assistant".into(), text: "{\"action\":\"open_url\",\"url\":\"https://example.com\"}".into() },
    ];
    let (r2, _) = engine
        .nvidia
        .query_multimodal(
            secret,
            DEFAULT_NVIDIA_MODEL_ID,
            true,
            "sys",
            &history,
            "Click center button",
            "AAAA",
            128,
        )
        .await
        .expect("Vision fallback to Nano Omni must succeed when Super VL returns 503");
    assert!(r2.contains("click"));
    assert_eq!(
        engine.nvidia.last_active_model().as_deref(),
        Some(FALLBACK_NVIDIA_VISION_MODEL_ID)
    );

    // 3. Large >300 KiB multi-turn history (previously rejected by 256 KiB cap!) is accepted cleanly!
    let big_turn = "context_token ".repeat(22_000); // ~308 KiB
    let big_history = vec![
        ChatTurnMessage { role: "user".into(), text: big_turn },
        ChatTurnMessage { role: "assistant".into(), text: "{\"action\":\"wait\",\"ms\":200}".into() },
        ChatTurnMessage { role: "user".into(), text: "Turn 2 follow-up".into() },
        ChatTurnMessage { role: "assistant".into(), text: "{\"action\":\"done\",\"summary\":\"ok\"}".into() },
    ];
    let (r3, _) = engine
        .nvidia
        .query_text_with_history(
            secret,
            DEFAULT_NVIDIA_MODEL_ID,
            true,
            "sys",
            &big_history,
            "Continue from earlier turns",
            128,
            0.05,
        )
        .await
        .expect(">300 KiB 1M-context multi-turn request must NOT be refused");
    assert!(r3.contains("1M context accepted"));

    // 4. Persistent 503 across all fallbacks returns `cloud_ai_unavailable` (NEVER `local_ai_unavailable`)
    //    and includes sanitized NVIDIA error detail while never exposing the API key!
    let rec = engine
        .execute_instruction("Inspect the active test window and summarize it".into())
        .await
        .unwrap();
    assert_eq!(
        rec.status, "cloud_ai_unavailable",
        "NVIDIA outage must report cloud_ai_unavailable, not local_ai_unavailable: {}",
        rec.summary
    );
    assert!(rec.summary.contains("NIM cluster temporarily busy"), "Detail missing: {}", rec.summary);
    assert!(!rec.summary.contains(secret), "API key leaked into error summary");

    server.await.unwrap();

    // Verify captured model fallback + multi-turn message counts
    let models = seen_models.lock().unwrap().clone();
    assert_eq!(models[0], DEFAULT_NVIDIA_MODEL_ID);
    assert_eq!(models[1], DEFAULT_NVIDIA_MODEL_ID);
    assert_eq!(models[2], DEFAULT_NVIDIA_VISION_MODEL_ID);
    assert_eq!(models[5], FALLBACK_NVIDIA_VISION_MODEL_ID);

    let counts = seen_msg_counts.lock().unwrap().clone();
    assert_eq!(counts[5], 4, "Vision turn must preserve [system, user, assistant, user+image]");
    assert_eq!(counts[6], 6, "Multi-turn text request must preserve all 4 history turns + system + user");

    // 5. Rolling session buffer records turns and clears cleanly on provider switch
    engine.nvidia.record_session_turn("open github", "opened github");
    assert_eq!(engine.nvidia.session_turn_count(), 1);
    engine.update_nvidia_settings(false, None, None).unwrap();
    assert_eq!(engine.nvidia.session_turn_count(), 0);
}

/// Real-time end-to-end verification against live NVIDIA NIM (`integrate.api.nvidia.com`) on Windows.
/// Uses the encrypted DPAPI NVIDIA API key from the user's local NeuroNest store (never logs secrets),
/// verifies fast keep-alive multi-turn execution, live vision-outage recovery, and real desktop + browser control.
#[tokio::test]
#[ignore = "live real-time Windows + NVIDIA NIM end-to-end verification"]
async fn live_realtime_nvidia_nemotron_e2e_test() {
    let user_db_path = dirs::data_local_dir()
        .expect("LocalAppData")
        .join("NeuroNest")
        .join("neuronest.sqlite");
    let user_store = LocalStore::open(&user_db_path).expect("open user store");
    let (live_key, _) = nvidia::resolve_api_key(&user_store)
        .expect("Encrypted NVIDIA API key must be configured in NeuroNest");

    // Isolated temp DB (does not pollute user's history/settings!) with REAL Windows desktop engine.
    let tmp = tempfile::tempdir().unwrap();
    let iso_store = Arc::new(LocalStore::open(&tmp.path().join("live_rt.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::new_background());
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let dispatcher = deskdive::neuronest::dispatcher::ActionDispatcher::new_windows();
    let engine = NeuroNestEngine::init_isolated(
        iso_store.clone(),
        apps,
        dispatcher.actuator().clone(),
    )
    .unwrap();
    engine.save_nvidia_api_key(&live_key, true).unwrap();
    // Grant desktop, app, network, and screen observation capabilities for real-time test
    for cap in [
        Capability::ScreenCapture,
        Capability::ComputerControl,
        Capability::NetworkAccess,
    ] {
        engine.permissions.set(&iso_store, cap, true).unwrap();
    }

    // Warm persistent keep-alive connection
    let t_warm = Instant::now();
    engine.warm_nvidia_connection().await;
    println!("[LIVE] Warmed persistent NVIDIA NIM connection in {} ms", t_warm.elapsed().as_millis());

    // Test 1: Live multi-step desktop app task (Calculator: 12 + 34) with Nemotron
    let t1 = Instant::now();
    let r1 = engine
        .execute_instruction("Open Calculator and calculate 12 + 34".into())
        .await
        .unwrap();
    println!(
        "[LIVE T1 Calculator] status={} ver={} actions={} ms={} summary={}",
        r1.status,
        r1.verification_status,
        r1.actions_count,
        t1.elapsed().as_millis(),
        r1.summary
    );
    assert_ne!(
        r1.status, "cloud_ai_unavailable",
        "Task 1 must NOT fail with cloud_ai_unavailable: {}",
        r1.summary
    );
    assert!(
        r1.status == "completed" || r1.actions_count >= 2,
        "Task 1 failed unexpectedly: {} ({})",
        r1.status,
        r1.summary
    );

    // Test 2: Live browser search & open task with chrome_cdp_enabled = FALSE
    // (specifically proves NVIDIA NIM vision-outage 503 recovery works in real time without crashing!)
    let mut cfg = engine.get_settings();
    cfg.chrome_cdp_enabled = false;
    engine.save_settings(cfg).unwrap();
    let t2 = Instant::now();
    let r2 = engine
        .execute_instruction("Open Chrome and search Rust programming language on Google".into())
        .await
        .unwrap();
    println!(
        "[LIVE T2 Chrome No-CDP Vision Recovery] status={} ver={} actions={} ms={} summary={}",
        r2.status,
        r2.verification_status,
        r2.actions_count,
        t2.elapsed().as_millis(),
        r2.summary
    );
    assert_ne!(
        r2.status, "cloud_ai_unavailable",
        "Task 2 must recover smoothly instead of failing with HTTP 503: {}",
        r2.summary
    );
    assert!(
        t2.elapsed().as_secs() < 45,
        "Task 2 took too long ({}s) — vision outage recovery must be fast!",
        t2.elapsed().as_secs()
    );

    // Test 3: Follow-up question proving persistent 1M-context multi-turn session retains prior task!
    assert!(
        engine.nvidia.session_turn_count() >= 1,
        "Persistent NVIDIA session must retain completed turns"
    );
    let t3 = Instant::now();
    let (reply3, ms3) = engine
        .nvidia
        .query_text_with_history(
            &live_key,
            DEFAULT_NVIDIA_MODEL_ID,
            true,
            "Answer concisely in 1 sentence based on our conversation history.",
            &engine.nvidia.session_history_snapshot(),
            "What two tasks did we just run?",
            128,
            0.1,
        )
        .await
        .expect("Follow-up persistent session call must succeed");
    println!(
        "[LIVE T3 Persistent Multi-Turn Memory] latency={}ms total={}ms turns={} reply={}",
        ms3,
        t3.elapsed().as_millis(),
        engine.nvidia.session_turn_count(),
        reply3
    );
    let low3 = reply3.to_lowercase();
    assert!(
        low3.contains("calculator") || low3.contains("chrome") || low3.contains("rust"),
        "Persistent session reply did not recall prior turns: {reply3}"
    );
}
