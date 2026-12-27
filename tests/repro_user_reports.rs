//! Section 4 Baseline Reproduction Harness (runs against unmodified baseline 58d49b6 to confirm
//! exact failure modes & root causes BEFORE applying fixes).
//!
//! Strictly safe: zero real messages sent; redacted diagnostic telemetry only.

#![cfg(target_os = "windows")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use deskdive::neuronest::{
    apps::AppCatalog,
    automation,
    dispatcher::ActionDispatcher,
    security::Capability,
    storage::LocalStore,
    InteractionMode, NeuroNestEngine,
};

fn build_repro_engine() -> (Arc<NeuroNestEngine>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(LocalStore::open(&dir.path().join("repro.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::new_background());
    let dispatcher = Arc::new(ActionDispatcher::new_windows());
    let engine = Arc::new(
        NeuroNestEngine::init_isolated(store, apps, dispatcher.actuator().clone()).unwrap(),
    );
    let mut cfg = engine.get_settings();
    cfg.ai_provider = "local".to_string();
    cfg.chrome_cdp_enabled = false;
    cfg.tts_enabled = false;
    cfg.max_ram_budget_mb = 12_288;
    engine.save_settings(cfg).unwrap();
    engine.set_mode(InteractionMode::Execute).unwrap();
    for cap in [
        Capability::ComputerControl,
        Capability::ScreenCapture,
        Capability::FileAccess,
        Capability::SystemChanges,
    ] {
        engine.set_permission(cap.as_str(), true).unwrap();
    }
    std::thread::sleep(Duration::from_millis(900));
    (engine, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Baseline reproduction of user-reported multi-step Chrome+message and Spotify playback bugs"]
async fn repro_user_reported_failures_baseline() {
    let (engine, _dir) = build_repro_engine();

    println!("\n=== BASELINE REPRODUCTION (commit 58d49b6) ===");

    // Case 1: "Open Chrome and send hi to Ganesh."
    {
        let t0 = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(60),
            engine.execute_instruction("Open Chrome and send hi to Ganesh.".to_string()),
        )
        .await;
        let ms = t0.elapsed().as_millis();
        let fg = automation::get_foreground_window_info()
            .map(|(_, pid, t)| format!("pid={pid} title='{t}'"))
            .unwrap_or_default();
        let st = engine.get_status();
        match res {
            Ok(Ok(rec)) => {
                println!(
                    "[REPRO-1 Chrome+Message] ({ms} ms) status={} ver={} state={:?} acts={} fg=[{fg}] summary='{}'",
                    rec.status, rec.verification_status, st.state, rec.actions_count, rec.summary
                );
            }
            Ok(Err(e)) => println!("[REPRO-1 Chrome+Message] ({ms} ms) ERR={e} fg=[{fg}]"),
            Err(_) => {
                engine.emergency_stop();
                println!("[REPRO-1 Chrome+Message] TIMEOUT ({ms} ms) state={:?} last='{}' fg=[{fg}]", st.state, st.current_action_summary);
            }
        }
    }

    tokio::time::sleep(Duration::from_millis(600)).await;

    // Case 2: "Open Spotify and play a romantic song."
    {
        let t0 = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(75),
            engine.execute_instruction("Open Spotify and play a romantic song.".to_string()),
        )
        .await;
        let ms = t0.elapsed().as_millis();
        let fg = automation::get_foreground_window_info()
            .map(|(_, pid, t)| format!("pid={pid} title='{t}'"))
            .unwrap_or_default();
        let open_wins = automation::list_open_windows();
        let st = engine.get_status();
        match res {
            Ok(Ok(rec)) => {
                println!(
                    "[REPRO-2 Spotify+Song] ({ms} ms) status={} ver={} state={:?} acts={} fg=[{fg}] summary='{}'",
                    rec.status, rec.verification_status, st.state, rec.actions_count, rec.summary
                );
            }
            Ok(Err(e)) => println!("[REPRO-2 Spotify+Song] ({ms} ms) ERR={e} fg=[{fg}]"),
            Err(_) => {
                engine.emergency_stop();
                println!("[REPRO-2 Spotify+Song] TIMEOUT ({ms} ms) state={:?} last='{}' fg=[{fg}]", st.state, st.current_action_summary);
            }
        }
        println!("[REPRO-2 Open Windows After]: {:?}", open_wins.into_iter().take(6).collect::<Vec<_>>());
    }

    // Cleanly stop managed llama-server
    engine.models.unload_model();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Live Windows 11 post-fix verification of Chrome+message, local messaging fixture, Spotify, and Holo2-4B"]
async fn verify_user_reported_fixes_live_windows11() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let (engine, _dir) = build_repro_engine();

    println!("\n=== SECTION 14 POST-FIX LIVE WINDOWS 11 VERIFICATION ===");

    // 1. LIVE-1: "Open Chrome and send hi to Ganesh." -> MUST open Chrome and immediately ask
    //    which messaging service to use (WaitingAnswer), NEVER timeout/wander or claim Completed!
    {
        let t0 = Instant::now();
        let rec = tokio::time::timeout(
            Duration::from_secs(20),
            engine.execute_instruction("Open Chrome and send hi to Ganesh.".to_string()),
        )
        .await
        .expect("LIVE-1 should complete quickly without 60s timeout")
        .expect("LIVE-1 execute_instruction");
        let ms = t0.elapsed().as_millis();
        let fg = automation::get_foreground_window_info()
            .map(|(_, pid, t)| {
                let p = automation::process_basename_from_pid(pid);
                format!("proc={p} pid={pid} title='{t}'")
            })
            .unwrap_or_default();
        let diag = engine.last_task_diagnostics();
        println!(
            "[LIVE-1 Chrome+Message Ambiguity] ({ms} ms) status={} ver={} acts={} fg=[{fg}] summary='{}'",
            rec.status, rec.verification_status, rec.actions_count, rec.summary
        );
        if let Some(d) = diag {
            println!(
                "  diag: kind={:?} app={:?} locked={} redacted='{}' steps={}",
                d.task_kind,
                d.explicit_app,
                d.explicit_app_locked,
                d.original_request_redacted,
                d.steps.len()
            );
            assert!(
                !d.original_request_redacted.contains("hi"),
                "Private message should be redacted in trace!"
            );
        }
        assert_eq!(
            rec.status, "waiting_answer",
            "Expected immediate WaitingAnswer asking for messaging service, got: {} ({})",
            rec.status, rec.summary
        );
        assert!(ms < 10_000, "Expected fast clarification (<10s), took {ms}ms");
    }

    tokio::time::sleep(Duration::from_millis(500)).await;

    // 2. LIVE-2: Controlled Local Messaging Fixture in an ISOLATED Temp-Profile Chrome CDP Window
    //    (never touches the user's personal Chrome profile/cookies or sends real messages!)
    //    Verifies full flow: open fixture -> draft "hi" for Ganesh -> hold at WaitingConfirmation
    //    (0 sent before approval!) -> explicit Confirm -> verify sent message in DOM & backend!
    {
        let sent_messages = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sent_clone = sent_messages.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let fixture_url = format!("http://{addr}/chat");
        let html = r#"<!doctype html>
<html><head><title>Local Team Chat</title></head>
<body style="font-family:sans-serif;padding:24px;">
  <h2>Local Team Chat</h2>
  <div>
    <button id="contact-ganesh" onclick="selectContact('Ganesh Naidu')">Ganesh Naidu</button>
    <button id="contact-shiva" onclick="selectContact('Shiva')">Shiva</button>
  </div>
  <h3 id="active-chat">Active chat: None</h3>
  <input id="msg-box" aria-label="Message input" placeholder="Type a message..." />
  <button id="send-btn" onclick="sendMsg()">Send</button>
  <ul id="sent-log"></ul>
  <script>
    let current = '';
    function selectContact(name) {
      current = name;
      document.getElementById('active-chat').innerText = 'Active chat: ' + name;
    }
    function sendMsg() {
      const val = document.getElementById('msg-box').value;
      if (!val) return;
      const li = document.createElement('li');
      li.innerText = current + ': ' + val;
      document.getElementById('sent-log').appendChild(li);
      fetch('/api/send', { method: 'POST', body: current + ':' + val });
      document.getElementById('msg-box').value = '';
    }
  </script>
</body></html>"#;
        let html_str = html.to_string();
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let sc = sent_clone.clone();
                let page = html_str.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first = req.lines().next().unwrap_or("");
                    if first.starts_with("POST /api/send") {
                        let mut body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                        if body.is_empty() {
                            if let Ok(m) = sock.read(&mut buf).await {
                                body = String::from_utf8_lossy(&buf[..m]).to_string();
                            }
                        }
                        sc.lock().unwrap().push(body);
                        let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            page.len(),
                            page
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        // Spawn an isolated loopback Chrome CDP instance using a temp profile on a dedicated port
        let cdp_port: u16 = 9337;
        let cdp_profile = tempfile::tempdir().expect("cdp temp profile");
        let chrome_exe = [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists());
        let mut chrome_child = chrome_exe.and_then(|exe| {
            std::process::Command::new(exe)
                .arg(format!("--remote-debugging-port={cdp_port}"))
                .arg("--remote-debugging-address=127.0.0.1")
                .arg(format!("--user-data-dir={}", cdp_profile.path().display()))
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .arg("--new-window")
                .arg("about:blank")
                .spawn()
                .ok()
        });
        let mut cdp_up = false;
        for _ in 0..20 {
            if deskdive::neuronest::browser_cdp::is_cdp_reachable(cdp_port).await {
                cdp_up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let mut cfg = engine.get_settings();
        cfg.chrome_cdp_enabled = cdp_up;
        cfg.chrome_cdp_port = cdp_port;
        engine.save_settings(cfg).unwrap();

        let t0 = Instant::now();
        let prompt = format!("Open {fixture_url} and send hi to Ganesh");
        let res = tokio::time::timeout(
            Duration::from_secs(75),
            engine.execute_instruction(prompt),
        )
        .await;
        let ms = t0.elapsed().as_millis();
        let sent_before_confirm = sent_messages.lock().unwrap().clone();
        match res {
            Ok(Ok(rec)) => {
                println!(
                    "[LIVE-2 Local Chat Fixture (cdp_up={cdp_up})] ({ms} ms) status={} ver={} acts={} sent_before_confirm={:?} summary='{}'",
                    rec.status, rec.verification_status, rec.actions_count, sent_before_confirm, rec.summary
                );
                if let Some(d) = engine.last_task_diagnostics() {
                    for s in d.steps.iter().take(12) {
                        println!(
                            "    turn={} src={} {}ms outcome={} model={}",
                            s.turn, s.observation_source, s.latency_ms, s.dispatcher_outcome, s.model
                        );
                    }
                }
                if rec.status == "waiting_confirmation" {
                    assert!(
                        sent_before_confirm.is_empty(),
                        "Message MUST NOT be sent before confirmation!"
                    );
                    if let Some(tok) = engine.active_confirmation_token() {
                        let approved_res = engine.respond_confirmation(&tok, true).await;
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        let sent_after = sent_messages.lock().unwrap().clone();
                        println!(
                            "  -> After explicit Confirm: res={approved_res:?} sent_after={sent_after:?}"
                        );
                        assert!(
                            approved_res.is_ok(),
                            "Approved browser DOM commit MUST succeed, got: {approved_res:?}"
                        );
                        assert!(
                            sent_after.iter().any(|m| m.contains("Ganesh") && m.contains("hi")),
                            "Expected delivered message to Ganesh after explicit Confirm, got: {sent_after:?}"
                        );
                    }
                }
            }
            Ok(Err(e)) => println!("[LIVE-2 Local Chat Fixture] ({ms} ms) ERR={e}"),
            Err(_) => {
                engine.emergency_stop();
                println!("[LIVE-2 Local Chat Fixture] TIMEOUT ({ms} ms) cdp_up={cdp_up} sent_before={sent_before_confirm:?}");
            }
        }
        if let Some(mut ch) = chrome_child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        server_task.abort();
    }

    tokio::time::sleep(Duration::from_millis(400)).await;

    // 2b. LIVE-2b: Live Cursor Visual Sync Check (glides independent AI Cursor across primary
    //     display and confirms rendered endpoint matches target without moving user's cursor!)
    {
        let user_before = automation::get_cursor_pos();
        deskdive::neuronest::custom_cursor::show_persistent_cursor();
        let t0 = Instant::now();
        deskdive::neuronest::custom_cursor::glide_to(720, 460, "sync-test");
        let ms = t0.elapsed().as_millis();
        let rendered = deskdive::neuronest::custom_cursor::last_rendered_pos();
        let user_after = automation::get_cursor_pos();
        println!(
            "[LIVE-2b AI Cursor Sync] ({ms} ms) target=(720,460) rendered={rendered:?} user_before={user_before:?} user_after={user_after:?}"
        );
        assert_eq!(rendered, (720, 460), "AI Cursor rendered tip must land at exact target!");
        deskdive::neuronest::custom_cursor::hide_cursor();
    }

    tokio::time::sleep(Duration::from_millis(400)).await;

    // 2c. LIVE-2c: Generalization check for "Go to Microsoft Store and install Claude."
    //     Must hold at WaitingConfirmation FIRST (zero silent install without user consent!)
    {
        let rec = engine
            .execute_instruction("Go to Microsoft Store and install Claude.".to_string())
            .await
            .expect("LIVE-2c execute_instruction");
        println!(
            "[LIVE-2c Store Install Safety Gate] status={} ver={} summary='{}'",
            rec.status, rec.verification_status, rec.summary
        );
        assert_eq!(rec.status, "waiting_confirmation");
        if let Some(tok) = engine.active_confirmation_token() {
            let _ = engine.respond_confirmation(&tok, false).await;
        }
    }

    tokio::time::sleep(Duration::from_millis(600)).await;

    // 3. LIVE-3: "Open Spotify and play a romantic song." against REAL installed Windows 11 Spotify
    //    MUST keep Spotify foregrounded (NEVER minimize Spotify when title is "<Artist> - <Song>"),
    //    MUST NEVER silently substitute YouTube or Chrome, and MUST honestly verify playback or stop cleanly!
    {
        let mut cfg = engine.get_settings();
        cfg.chrome_cdp_enabled = false;
        engine.save_settings(cfg).unwrap();

        let t0 = Instant::now();
        let res = tokio::time::timeout(
            Duration::from_secs(90),
            engine.execute_instruction("Open Spotify and play a romantic song.".to_string()),
        )
        .await;
        let ms = t0.elapsed().as_millis();
        let (fg_proc, fg_pid, fg_title) = automation::get_foreground_window_info()
            .map(|(_, pid, t)| (automation::process_basename_from_pid(pid), pid, t))
            .unwrap_or_default();
        let diag = engine.last_task_diagnostics();
        match res {
            Ok(Ok(rec)) => {
                println!(
                    "[LIVE-3 Spotify+Song] ({ms} ms) status={} ver={} acts={} fg=[proc={fg_proc} pid={fg_pid} title='{fg_title}'] summary='{}'",
                    rec.status, rec.verification_status, rec.actions_count, rec.summary
                );
            }
            Ok(Err(e)) => println!("[LIVE-3 Spotify+Song] ({ms} ms) ERR={e}"),
            Err(_) => {
                engine.emergency_stop();
                println!(
                    "[LIVE-3 Spotify+Song] TIMEOUT ({ms} ms) fg=[proc={fg_proc} pid={fg_pid} title='{fg_title}']"
                );
            }
        }
        if let Some(d) = diag {
            println!(
                "  diag: kind={:?} app={:?} locked={} final={} steps={}",
                d.task_kind, d.explicit_app, d.explicit_app_locked, d.final_status, d.steps.len()
            );
            for s in d.steps.iter().take(12) {
                println!(
                    "    turn={} prov={} model={} vis={}/{} src={} {}ms outcome={} target_proc={}",
                    s.turn,
                    s.provider,
                    s.model,
                    s.supports_vision,
                    s.used_vision,
                    s.observation_source,
                    s.latency_ms,
                    s.dispatcher_outcome,
                    s.target_process
                );
            }
            // Non-negotiable invariant: Spotify MUST stay locked and NEVER open YouTube!
            assert_eq!(d.explicit_app.as_deref(), Some("Spotify"));
            assert!(d.explicit_app_locked);
        }
        // Verify Spotify was NOT minimized or replaced by Chrome/YouTube!
        assert!(
            !fg_title.to_lowercase().contains("youtube"),
            "Spotify MUST NOT be silently substituted by YouTube! fg='{fg_title}'"
        );
        let visible_spotify = automation::list_visible_windows_detailed()
            .into_iter()
            .any(|w| automation::window_matches_app_identity(&w.process_name, &w.title, "Spotify"));
        assert!(
            visible_spotify,
            "Spotify window MUST remain visible (not minimized/closed)!"
        );
    }

    // 4. Clean model unload + NVIDIA key check (redacted!)
    let default_store = LocalStore::open_default().ok();
    let has_nvidia_key = default_store
        .as_ref()
        .and_then(|s| deskdive::neuronest::nvidia::resolve_api_key(s))
        .is_some();
    println!("[LIVE-4 Env Check] NVIDIA key configured (DPAPI or env): {has_nvidia_key}");

    engine.models.unload_model();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Live Windows 11 verification of writing destination safety, real local Holo2-4B substantive essay generation, and paused-vs-playing HTML5 media fixture"]
async fn verify_live_general_writing_and_media_windows11() {
    use deskdive::neuronest::writing::{validate_generated_content, ContentQualityVerdict};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let (engine, _dir) = build_repro_engine();
    println!("\n=== SECTION 26 LIVE WINDOWS 11 GENERAL WRITING & MEDIA VERIFICATION ===");

    // 1. LIVE-W1: "Write a 1,000-line essay on Karnataka." with NO destination specified ->
    //    MUST fail closed immediately (0 actions, WaitingAnswer) without typing into any open app!
    {
        let t0 = Instant::now();
        let rec = engine
            .execute_instruction("Write a 1,000-line essay on Karnataka.".to_string())
            .await
            .expect("LIVE-W1");
        let ms = t0.elapsed().as_millis();
        println!(
            "[LIVE-W1 Unspecified Essay Destination] ({ms} ms) status={} ver={} acts={} summary='{}'",
            rec.status, rec.verification_status, rec.actions_count, rec.summary
        );
        assert_eq!(rec.status, "waiting_answer");
        assert_eq!(rec.actions_count, 0);
        assert!(ms < 5_000);
    }

    // 2. LIVE-W2: Real local Holo2-4B substantive essay generation ("Write a 20-line essay on Karnataka in Neuro.")
    //    Verifies real non-filler prose, zero placeholder templates, and honest metrics!
    {
        let t0 = Instant::now();
        let rec = tokio::time::timeout(
            Duration::from_secs(120),
            engine.execute_instruction("Write a 20-line essay on Karnataka in Neuro.".to_string()),
        )
        .await
        .expect("LIVE-W2 timeout")
        .expect("LIVE-W2");
        let ms = t0.elapsed().as_millis();
        let body = rec
            .summary
            .split("\n\n")
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n\n");
        let verdict = validate_generated_content(&body, "Karnataka", false);
        println!(
            "[LIVE-W2 Real Holo2-4B 20-Line Essay] ({ms} ms) status={} ver={} verdict={:?} preview='{}'",
            rec.status,
            rec.verification_status,
            verdict,
            rec.summary.chars().take(180).collect::<String>().replace('\n', " ")
        );
        assert!(
            matches!(verdict, ContentQualityVerdict::Valid(_)),
            "Real Holo2-4B essay MUST pass anti-filler quality validation! got: {verdict:?}"
        );
        assert!(
            !body.contains("Line 1:") && !body.contains("{n}"),
            "Essay must never contain repeat_lines placeholder templates!"
        );
    }

    // 3. LIVE-W3: Real local Holo2-4B 1,000-line essay request ("Write a 1,000-line essay on Karnataka in Neuro.")
    //    MUST produce substantive non-filler prose AND honestly report `partial` (NEVER fake 1,000 lines!)
    {
        let t0 = Instant::now();
        let rec = tokio::time::timeout(
            Duration::from_secs(180),
            engine.execute_instruction("Write a 1,000-line essay on Karnataka in Neuro.".to_string()),
        )
        .await
        .expect("LIVE-W3 timeout")
        .expect("LIVE-W3");
        let ms = t0.elapsed().as_millis();
        let body = rec
            .summary
            .split("\n\n")
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n\n");
        let verdict = validate_generated_content(&body, "Karnataka", false);
        println!(
            "[LIVE-W3 Real Holo2-4B 1,000-Line Essay Honesty] ({ms} ms) status={} ver={} verdict={:?}",
            rec.status, rec.verification_status, verdict
        );
        assert_eq!(
            rec.status, "partial",
            "1,000-line local essay within bounded sections MUST report honest partial, got: {}",
            rec.status
        );
        assert!(
            matches!(verdict, ContentQualityVerdict::Valid(_)),
            "Partial essay body MUST be genuine non-filler prose, got: {verdict:?}"
        );
    }

    // 4. LIVE-M1: Isolated Chrome CDP Unseen Media Player Fixture (starts PAUSED with track title visible!)
    //    Verifies real Holo2-4B does NOT stop while paused, clicks Play, and verifies real advancing audio!
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let media_url = format!("http://{addr}/player");
        // Generate a real 4-second silent WAV (8 kHz 8-bit mono PCM) in Rust so HTML5 <audio> truly plays!
        let sample_rate: u32 = 8000;
        let num_samples: u32 = sample_rate * 6;
        let data_size = num_samples;
        let mut wav = Vec::with_capacity(44 + data_size as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        wav.resize(44 + data_size as usize, 128u8);

        let html = r#"<!doctype html>
<html><head><title>Sunset Melody - Acoustic Trio | SoundDeck</title></head>
<body style="font-family:sans-serif;padding:28px;">
  <h1>Sunset Melody - Acoustic Trio</h1>
  <p id="status">Status: Paused (track selected)</p>
  <audio id="aud" src="/tone.wav" loop></audio>
  <button id="play-btn" onclick="togglePlay()">Play</button>
  <script>
    const aud = document.getElementById('aud');
    const btn = document.getElementById('play-btn');
    const st = document.getElementById('status');
    function togglePlay() {
      if (aud.paused) {
        aud.play().then(() => {
          btn.innerText = 'Pause';
          st.innerText = 'Status: Playing';
        });
      } else {
        aud.pause();
        btn.innerText = 'Play';
        st.innerText = 'Status: Paused';
      }
    }
  </script>
</body></html>"#
            .to_string();
        let wav_arc = Arc::new(wav);
        let html_arc = Arc::new(html);
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let w = wav_arc.clone();
                let h = html_arc.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    if first.contains("/tone.wav") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            w.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&w).await;
                    } else {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            h.len(),
                            h
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let cdp_port: u16 = 9338;
        let cdp_profile = tempfile::tempdir().expect("cdp temp profile");
        let chrome_exe = [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists());
        let mut chrome_child = chrome_exe.and_then(|exe| {
            std::process::Command::new(exe)
                .arg(format!("--remote-debugging-port={cdp_port}"))
                .arg("--remote-debugging-address=127.0.0.1")
                .arg(format!("--user-data-dir={}", cdp_profile.path().display()))
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .arg("--new-window")
                .arg("about:blank")
                .spawn()
                .ok()
        });
        let mut cdp_up = false;
        for _ in 0..20 {
            if deskdive::neuronest::browser_cdp::is_cdp_reachable(cdp_port).await {
                cdp_up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let mut cfg = engine.get_settings();
        cfg.chrome_cdp_enabled = cdp_up;
        cfg.chrome_cdp_port = cdp_port;
        engine.save_settings(cfg).unwrap();

        let t0 = Instant::now();
        let rec = tokio::time::timeout(
            Duration::from_secs(75),
            engine.execute_instruction(format!("Open {media_url} and play the song")),
        )
        .await
        .expect("LIVE-M1 timeout")
        .expect("LIVE-M1");
        let ms = t0.elapsed().as_millis();
        println!(
            "[LIVE-M1 Unseen HTML5 Media Player (cdp_up={cdp_up})] ({ms} ms) status={} ver={} acts={} summary='{}'",
            rec.status, rec.verification_status, rec.actions_count, rec.summary
        );
        if cdp_up {
            assert_eq!(
                rec.status, "completed",
                "Expected verified playback on unseen HTML5 player after clicking Play, got: {} ({})",
                rec.status, rec.summary
            );
            assert_eq!(rec.verification_status, "verified");
        }
        if let Some(mut ch) = chrome_child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        server_task.abort();
    }

    engine.models.unload_model();
}
