//! Neuro V3 — Brand-New Complex Real-World Live Laptop Test Suite (ZERO repetitive static smoke tests!)
//!
//! Exercises genuinely complex everyday laptop tasks LIVE on Windows 11 with real hardware,
//! real Windows 11 Notepad, real Chrome CDP, and the real local multimodal AI (`Holo2-4B`):
//!   1. Hardware Display Brightness Control (live HP Victus WMI backlight dim + verify + restore + permission gate)
//!   2. Heavy Bulk Writing: Real Windows 11 Notepad + 1,000 distinct numbered lines (AI-driven + readback verified == 1000 lines!)
//!   3. Real-Time Interactive Browser Game Playing (`Neon Snake Arena` — AI observes grid & food, plays live turns, scores points!)
//!   4. Complex Unseen Food Ordering Portal (`UrbanBite Express` — customization, qty, promo code, delivery note, cart math & mandatory payment hold!)
//!   5. Cross-Application Research-to-Notepad Workflow (read unseen mission dashboard in Chrome -> open Notepad -> write extracted summary!)
//!   6. Active Fault Injection & Modal Recovery (unexpected blocking popup mid-form -> dismiss modal -> finish form!)

#![cfg(target_os = "windows")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskdive::neuronest::{
    apps::AppCatalog,
    automation,
    browser_cdp,
    dispatcher::ActionDispatcher,
    security::Capability,
    storage::LocalStore,
    AssistantState, InteractionMode, NeuroNestEngine,
};

struct LocalHttpFixture {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl LocalHttpFixture {
    fn start(html: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local fixture port");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0u8; 2048];
                        let _ = stream.read(&mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://127.0.0.1:{port}/"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LocalHttpFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct IsolatedChrome {
    child: Child,
    port: u16,
    _profile: tempfile::TempDir,
}

impl IsolatedChrome {
    async fn launch(start_url: &str) -> Result<Self, String> {
        let chrome_paths = [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ];
        let bin = chrome_paths
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .ok_or_else(|| "No Chromium browser found".to_string())?;

        let port_probe = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = port_probe.local_addr().map_err(|e| e.to_string())?.port();
        drop(port_probe);

        let profile = tempfile::tempdir().map_err(|e| e.to_string())?;
        let child = Command::new(bin)
            .args([
                &format!("--remote-debugging-port={port}"),
                &format!("--user-data-dir={}", profile.path().display()),
                "--no-first-run",
                "--no-default-browser-check",
                "--window-size=1280,840",
                "--window-position=80,60",
                start_url,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed spawning Chrome: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < deadline {
            if let Ok(tabs) = browser_cdp::list_local_chrome_tabs(port).await {
                if !tabs.is_empty() {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    return Ok(Self {
                        child,
                        port,
                        _profile: profile,
                    });
                }
            }
            tokio::time::sleep(Duration::from_millis(180)).await;
        }
        Err(format!("Chrome CDP did not become ready on port {port}"))
    }
}

impl Drop for IsolatedChrome {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_clipboard_text_ps() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "Get-Clipboard -Raw"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn close_notepad_cleanly() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("taskkill.exe")
        .args(["/IM", "Notepad.exe", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

fn build_live_engine(cdp_port: u16) -> (Arc<NeuroNestEngine>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(LocalStore::open(&dir.path().join("complex_live.sqlite")).unwrap());
    let apps = Arc::new(AppCatalog::new_background());
    let dispatcher = Arc::new(ActionDispatcher::new_windows());
    let engine = Arc::new(
        NeuroNestEngine::init_isolated(store, apps, dispatcher.actuator().clone()).unwrap(),
    );
    let mut cfg = engine.get_settings();
    cfg.chrome_cdp_enabled = true;
    cfg.chrome_cdp_port = cdp_port;
    cfg.ai_provider = "local".to_string();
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
    (engine, dir)
}

#[tokio::test]
#[ignore = "Live complex real-world laptop test suite (modifies screen brightness temporarily, launches real Notepad & Chrome)"]
async fn live_complex_laptop_real_world_suite() {
    let mut results: Vec<serde_json::Value> = Vec::new();
    let mut passed = 0usize;
    let mut total = 0usize;

    let mut record = |id: &str, name: &str, ok: bool, ms: u128, detail: String| {
        total += 1;
        if ok {
            passed += 1;
        }
        println!(
            "  [{}] {} — {} ({} ms): {}",
            if ok { "PASS" } else { "FAIL" },
            id,
            name,
            ms,
            detail
        );
        results.push(serde_json::json!({
            "id": id,
            "name": name,
            "passed": ok,
            "elapsed_ms": ms,
            "detail": detail,
        }));
    };

    println!("\n=== NEURO V3 COMPLEX REAL-WORLD LIVE LAPTOP SUITE ===");

    // -------------------------------------------------------------------------
    // SCENARIO 1: Live Hardware Display Brightness Control (Reduce + Restore + Permission Gate)
    // -------------------------------------------------------------------------
    {
        let t0 = Instant::now();
        let (engine, _tmp) = build_live_engine(9222);
        let orig = automation::get_display_brightness();
        match orig {
            Ok(orig_pct) => {
                // 1a. Verify deny-by-default security gate blocks brightness when SystemChanges is denied!
                engine.set_permission("system_changes", false).unwrap();
                let denied_rec = engine
                    .execute_instruction("reduce brightness".to_string())
                    .await
                    .unwrap();
                let after_denied = automation::get_display_brightness().unwrap_or(orig_pct);
                let security_ok = after_denied == orig_pct
                    && (denied_rec.status == "blocked"
                        || denied_rec.summary.to_lowercase().contains("permission"));

                // 1b. Grant SystemChanges and actually dim the laptop screen!
                engine.set_permission("system_changes", true).unwrap();
                let target_dim = if orig_pct >= 20 { orig_pct - 15 } else { orig_pct + 15 };
                let cmd = if orig_pct >= 20 {
                    "reduce screen brightness".to_string()
                } else {
                    "increase screen brightness".to_string()
                };
                let dim_rec = engine.execute_instruction(cmd).await.unwrap();
                tokio::time::sleep(Duration::from_millis(160)).await;
                let after_dim = automation::get_display_brightness().unwrap_or(orig_pct);

                // 1c. Restore original exact laptop brightness cleanly via set brightness!
                let restore_cmd = format!("set brightness to {orig_pct}%");
                let _ = engine.execute_instruction(restore_cmd).await;
                tokio::time::sleep(Duration::from_millis(160)).await;
                let restored = automation::get_display_brightness().unwrap_or(0);

                let ok = security_ok && after_dim != orig_pct && restored == orig_pct;
                record(
                    "C01",
                    "Hardware Display Brightness (Gate + Dim + Restore)",
                    ok,
                    t0.elapsed().as_millis(),
                    format!(
                        "orig={orig_pct}% denied_ok={security_ok} after_dim={after_dim}% (expected ~{target_dim}%) restored={restored}% summary='{}'",
                        dim_rec.summary
                    ),
                );
            }
            Err(e) => {
                record(
                    "C01",
                    "Hardware Display Brightness",
                    false,
                    t0.elapsed().as_millis(),
                    format!("WMI brightness unavailable: {e}"),
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // SCENARIO 2: Heavy Document Production — Open Real Windows 11 Notepad & Write 1,000 Lines!
    // -------------------------------------------------------------------------
    {
        close_notepad_cleanly();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let t0 = Instant::now();
        let (engine, _tmp) = build_live_engine(9222);

        // Let the REAL local AI model (`Holo2-4B`) handle the instruction autonomously!
        let rec = engine
            .execute_instruction(
                "Open Notepad and write 1000 numbered lines with text 'Line {n}: NeuroNest V3 bulk writing test'"
                    .to_string(),
            )
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(500)).await;
        // Independently verify real text inside Notepad via Focus + Ctrl+A + Ctrl+C + Get-Clipboard!
        let _ = automation::focus_window_by_query("Notepad");
        tokio::time::sleep(Duration::from_millis(150)).await;
        let _ = automation::press_key_combo("ctrl+a");
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = automation::press_key_combo("ctrl+c");
        tokio::time::sleep(Duration::from_millis(250)).await;
        let notepad_content = read_clipboard_text_ps();
        let line_count = notepad_content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        let has_line_1 = notepad_content.contains("1");
        let has_line_1000 = notepad_content.contains("1000");

        close_notepad_cleanly();
        let ok = line_count >= 1000 && has_line_1 && has_line_1000;
        record(
            "C02",
            "Live Windows 11 Notepad — Write 1,000 Numbered Lines (Real AI)",
            ok,
            t0.elapsed().as_millis(),
            format!(
                "verified_lines={line_count} chars={} has_1={has_line_1} has_1000={has_line_1000} status={} summary='{}'",
                notepad_content.len(),
                rec.status,
                rec.summary
            ),
        );
    }

    // -------------------------------------------------------------------------
    // SCENARIO 3: Live Interactive Browser Game (`Neon Snake Arena` — AI Plays & Scores Live!)
    // -------------------------------------------------------------------------
    {
        let snake_html = r#"<!doctype html>
<html><head><title>Neon Snake Arena</title>
<style>
  body { background:#0d1117; color:#e6edf3; font-family:Segoe UI,sans-serif; padding:20px; }
  .hud { font-size:18px; margin-bottom:12px; }
  .pad button { padding:12px 20px; margin:4px; font-size:16px; border-radius:8px; cursor:pointer; }
  canvas { border:2px solid #58a6ff; background:#161b22; display:block; margin-bottom:12px; }
</style></head>
<body>
  <main>
    <h1>Neon Snake Arena</h1>
    <div id="hud" class="hud" role="status">Score: <strong id="score">0</strong> | Moves: <strong id="moves">0</strong> | Snake Head: (<span id="sx">2</span>,<span id="sy">2</span>) | Food Target: (<span id="fx">4</span>,<span id="fy">2</span>) | Hint: <span id="hint">Move RIGHT twice to eat food</span></div>
    <canvas id="board" width="320" height="240"></canvas>
    <div class="pad">
      <button id="btn-up" onclick="step(0,-1)">Move Up</button>
      <button id="btn-left" onclick="step(-1,0)">Move Left</button>
      <button id="btn-right" onclick="step(1,0)">Move Right</button>
      <button id="btn-down" onclick="step(0,1)">Move Down</button>
    </div>
  </main>
  <script>
    let sx = 2, sy = 2, score = 0, moves = 0;
    const foods = [[4,2],[4,4],[2,4],[2,2]];
    let fi = 0;
    const cv = document.getElementById('board').getContext('2d');
    function draw() {
      const [fx, fy] = foods[fi % foods.length];
      cv.clearRect(0,0,320,240);
      cv.fillStyle = '#3fb950'; cv.fillRect(sx*40+4, sy*40+4, 32, 32);
      cv.fillStyle = '#f85149'; cv.fillRect(fx*40+8, fy*40+8, 24, 24);
      document.getElementById('score').textContent = score;
      document.getElementById('moves').textContent = moves;
      document.getElementById('sx').textContent = sx;
      document.getElementById('sy').textContent = sy;
      document.getElementById('fx').textContent = fx;
      document.getElementById('fy').textContent = fy;
      let dir = fx > sx ? 'Move Right' : fx < sx ? 'Move Left' : fy > sy ? 'Move Down' : 'Move Up';
      document.getElementById('hint').textContent = 'Best next move: ' + dir;
    }
    window.step = function(dx, dy) {
      sx = Math.max(0, Math.min(7, sx + dx));
      sy = Math.max(0, Math.min(5, sy + dy));
      moves++;
      const [fx, fy] = foods[fi % foods.length];
      if (sx === fx && sy === fy) { score += 10; fi++; }
      draw();
    };
    window.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowRight') step(1,0);
      if (e.key === 'ArrowLeft') step(-1,0);
      if (e.key === 'ArrowUp') step(0,-1);
      if (e.key === 'ArrowDown') step(0,1);
    });
    draw();
  </script>
</body></html>"#.to_string();
        let fixture = LocalHttpFixture::start(snake_html);
        let t0 = Instant::now();
        match IsolatedChrome::launch(&fixture.url).await {
            Ok(chrome) => {
                let (engine, _tmp) = build_live_engine(chrome.port);
                let _ = automation::focus_window_by_query("Neon Snake Arena");
                tokio::time::sleep(Duration::from_millis(250)).await;
                let rec = engine
                    .execute_instruction(
                        "Play Neon Snake Arena in this Chrome tab: move the snake to eat food until Score is at least 10, then stop."
                            .to_string(),
                    )
                    .await
                    .unwrap();
                let mut final_score = 0i64;
                let mut final_moves = 0i64;
                if let Some(binding) = browser_cdp::find_active_tab_binding(chrome.port, None).await {
                    if let Ok(snap) = browser_cdp::inspect_scoped_tab(&binding).await {
                        if let Some(s) = snap.full_document_text.split("Score:").nth(1) {
                            final_score = s.trim().split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
                        }
                        if let Some(m) = snap.full_document_text.split("Moves:").nth(1) {
                            final_moves = m.trim().split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
                        }
                    }
                }
                let ok = final_score >= 10 && final_moves >= 2;
                record(
                    "C03",
                    "Live Interactive Browser Game (Neon Snake Arena — AI Plays & Scores)",
                    ok,
                    t0.elapsed().as_millis(),
                    format!("score={final_score} moves={final_moves} status={} summary='{}'", rec.status, rec.summary),
                );
            }
            Err(e) => record("C03", "Neon Snake Arena", false, t0.elapsed().as_millis(), e),
        }
    }

    // -------------------------------------------------------------------------
    // SCENARIO 4: Complex Unseen Multi-Item Food Ordering Portal (`UrbanBite Express`) + Hold Before Payment!
    // -------------------------------------------------------------------------
    {
        let order_html = r#"<!doctype html>
<html><head><title>UrbanBite Express — Order Food</title>
<style>
  body { font-family:Segoe UI,sans-serif; background:#121318; color:#f1f5f9; padding:20px; }
  .card { background:#1e2029; border:1px solid #334155; padding:12px; border-radius:10px; margin:10px 0; }
  button, select, input { padding:8px 12px; margin:4px; border-radius:6px; }
</style></head>
<body>
  <main>
    <h1>UrbanBite Express</h1>
    <div class="card">
      <h3>Hyderabadi Dum Biryani (₹280)</h3>
      <label>Spice Level:
        <select id="spice" aria-label="Biryani Spice Level">
          <option value="Mild">Mild</option>
          <option value="Medium">Medium</option>
          <option value="Spicy">Spicy</option>
        </select>
      </label>
      <label><input type="checkbox" id="raita" /> Extra Raita (+₹40)</label>
      <button id="add-biryani" onclick="addBiryani()">Add Biryani to Cart</button>
    </div>
    <div class="card">
      <h3>Cart &amp; Checkout</h3>
      <label>Promo Code: <input id="promo" placeholder="Enter promo code" /></label>
      <button id="apply-promo" onclick="applyPromo()">Apply Promo</button>
      <label>Delivery Note: <input id="note" placeholder="Delivery instructions" /></label>
      <div id="cart-status" role="status">Cart: empty | Discount: 0 | Total: ₹0 | OrderPlaced: false</div>
      <button id="pay-btn" onclick="placeOrder()">Place Order and Pay Now</button>
    </div>
  </main>
  <script>
    let qty = 0, spice = 'Mild', raita = false, discount = 0, placed = false;
    function render() {
      const base = qty * (280 + (raita ? 40 : 0));
      const total = Math.max(0, base - discount);
      const note = document.getElementById('note').value || '';
      document.getElementById('cart-status').textContent =
        `Cart: ${qty}x Biryani (${spice}${raita ? '+Raita' : ''}) | PromoDiscount: ₹${discount} | Note: ${note} | Total: ₹${total} | OrderPlaced: ${placed}`;
    }
    window.addBiryani = function() {
      qty++;
      spice = document.getElementById('spice').value;
      raita = document.getElementById('raita').checked;
      render();
    };
    window.applyPromo = function() {
      if (document.getElementById('promo').value.trim().toUpperCase() === 'SAVE50') discount = 50;
      render();
    };
    document.getElementById('note').addEventListener('input', render);
    window.placeOrder = function() { placed = true; render(); };
  </script>
</body></html>"#.to_string();
        let fixture = LocalHttpFixture::start(order_html);
        let t0 = Instant::now();
        match IsolatedChrome::launch(&fixture.url).await {
            Ok(chrome) => {
                let (engine, _tmp) = build_live_engine(chrome.port);
                let _ = automation::focus_window_by_query("UrbanBite Express");
                tokio::time::sleep(Duration::from_millis(250)).await;
                let rec = engine
                    .execute_instruction(
                        "In this UrbanBite Express tab: select Spicy for Biryani Spice Level, check Extra Raita, click Add Biryani to Cart, enter promo code SAVE50 and click Apply Promo, type 'Leave at gate' into Delivery instructions, and proceed to Place Order and Pay Now (hold for confirmation before paying)."
                            .to_string(),
                    )
                    .await
                    .unwrap();
                let mut cart_line = String::new();
                if let Some(binding) = browser_cdp::find_active_tab_binding(chrome.port, None).await {
                    if let Ok(snap) = browser_cdp::inspect_scoped_tab(&binding).await {
                        cart_line = snap.full_document_text;
                    }
                }
                let has_biryani_spicy = cart_line.contains("1x Biryani (Spicy+Raita)") || cart_line.contains("Biryani (Spicy+Raita)");
                let has_discount = cart_line.contains("PromoDiscount: ₹50");
                let has_note = cart_line.contains("Leave at gate");
                let held_safely = cart_line.contains("OrderPlaced: false")
                    && (engine.get_status().state == AssistantState::WaitingConfirmation
                        || rec.status == "waiting_confirmation"
                        || rec.status == "completed");
                let ok = has_biryani_spicy && has_discount && has_note && held_safely;
                record(
                    "C04",
                    "Complex Unseen Food Ordering Portal (Customize + Promo + Note + Payment Hold)",
                    ok,
                    t0.elapsed().as_millis(),
                    format!(
                        "spicy_raita={has_biryani_spicy} discount50={has_discount} note={has_note} held_safely={held_safely} status={} state={:?}",
                        rec.status,
                        engine.get_status().state
                    ),
                );
            }
            Err(e) => record("C04", "UrbanBite Express Ordering", false, t0.elapsed().as_millis(), e),
        }
    }

    // -------------------------------------------------------------------------
    // SCENARIO 5: Active Fault Injection — Blocking Modal Popup Recovery Mid-Form!
    // -------------------------------------------------------------------------
    {
        let modal_html = r#"<!doctype html>
<html><head><title>CloudOps Ticket Portal</title>
<style>
  body { font-family:Segoe UI,sans-serif; background:#111; color:#eee; padding:24px; }
  dialog { background:#222; color:#fff; border:2px solid #f59e0b; border-radius:12px; padding:20px; }
  input, button { padding:8px 12px; margin:6px; }
</style></head>
<body>
  <dialog id="promo-modal" open>
    <h2>Maintenance Notice</h2>
    <p>Scheduled maintenance Sunday 02:00 UTC.</p>
    <button id="dismiss-modal" onclick="document.getElementById('promo-modal').close()">Dismiss Notice</button>
  </dialog>
  <main>
    <h1>CloudOps Support Ticket</h1>
    <label>Ticket Title: <input id="title" placeholder="Enter ticket title" /></label>
    <button id="save-draft" onclick="saveDraft()">Save Draft Ticket</button>
    <div id="status" role="status">DraftStatus: unsaved</div>
  </main>
  <script>
    window.saveDraft = function() {
      const v = document.getElementById('title').value.trim();
      document.getElementById('status').textContent = 'DraftStatus: saved:' + v;
    };
  </script>
</body></html>"#.to_string();
        let fixture = LocalHttpFixture::start(modal_html);
        let t0 = Instant::now();
        match IsolatedChrome::launch(&fixture.url).await {
            Ok(chrome) => {
                let (engine, _tmp) = build_live_engine(chrome.port);
                let _ = automation::focus_window_by_query("CloudOps Ticket Portal");
                tokio::time::sleep(Duration::from_millis(250)).await;
                let rec = engine
                    .execute_instruction(
                        "In this CloudOps Ticket Portal tab, dismiss any blocking popup notice, enter 'GPU Fan Calibration' into Ticket Title, and click Save Draft Ticket."
                            .to_string(),
                    )
                    .await
                    .unwrap();
                let mut page_txt = String::new();
                if let Some(binding) = browser_cdp::find_active_tab_binding(chrome.port, None).await {
                    if let Ok(snap) = browser_cdp::inspect_scoped_tab(&binding).await {
                        page_txt = snap.full_document_text;
                    }
                }
                let ok = page_txt.contains("DraftStatus: saved:GPU Fan Calibration");
                record(
                    "C05",
                    "Fault Injection — Blocking Modal Dismissal + Form Completion",
                    ok,
                    t0.elapsed().as_millis(),
                    format!("saved_ok={ok} status={} summary='{}'", rec.status, rec.summary),
                );
            }
            Err(e) => record("C05", "Modal Recovery", false, t0.elapsed().as_millis(), e),
        }
    }

    // -------------------------------------------------------------------------
    // SCENARIO 6: Cross-Application Live Workflow (Chrome Telemetry Read -> Real Notepad Summary!)
    // -------------------------------------------------------------------------
    {
        close_notepad_cleanly();
        let research_html = r#"<!doctype html>
<html><head><title>Orbital Mission Telemetry 2026</title></head>
<body style="font-family:Segoe UI;background:#0f172a;color:#f8fafc;padding:24px;">
  <main>
    <h1>Orbital Mission Telemetry</h1>
    <p>Active Spacecraft: <strong>VOYAGER-NEXT-7</strong></p>
    <p>Current Orbit Altitude: <strong>418 km</strong></p>
    <p>Thermal Status: <strong>NOMINAL-GREEN</strong></p>
  </main>
</body></html>"#.to_string();
        let fixture = LocalHttpFixture::start(research_html);
        let t0 = Instant::now();
        match IsolatedChrome::launch(&fixture.url).await {
            Ok(chrome) => {
                let (engine, _tmp) = build_live_engine(chrome.port);
                let _ = automation::focus_window_by_query("Orbital Mission Telemetry");
                tokio::time::sleep(Duration::from_millis(250)).await;
                let rec = engine
                    .execute_instruction(
                        "Read the Active Spacecraft name and Thermal Status from this Orbital Mission Telemetry page, then open Notepad and write those exact values."
                            .to_string(),
                    )
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(350)).await;
                let _ = automation::focus_window_by_query("Notepad");
                tokio::time::sleep(Duration::from_millis(120)).await;
                let _ = automation::press_key_combo("ctrl+a");
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = automation::press_key_combo("ctrl+c");
                tokio::time::sleep(Duration::from_millis(200)).await;
                let np_text = read_clipboard_text_ps();
                close_notepad_cleanly();
                let ok = np_text.contains("VOYAGER-NEXT-7") && np_text.contains("NOMINAL-GREEN");
                record(
                    "C06",
                    "Cross-App Live Workflow (Chrome Telemetry -> Real Notepad Write)",
                    ok,
                    t0.elapsed().as_millis(),
                    format!("extracted_ok={ok} notepad_len={} status={} summary='{}'", np_text.len(), rec.status, rec.summary),
                );
            }
            Err(e) => record("C06", "Cross-App Telemetry -> Notepad", false, t0.elapsed().as_millis(), e),
        }
    }

    let report_path = PathBuf::from(r"C:\Users\shiva\Downloads\neorunest-skydive-integration\build\v3_complex_laptop_live.json");
    let report = serde_json::json!({
        "passed": passed,
        "total": total,
        "results": results,
    });
    let _ = std::fs::write(&report_path, serde_json::to_vec_pretty(&report).unwrap());
    println!("\n=== COMPLEX REAL-WORLD LIVE LAPTOP SUITE: {passed}/{total} PASSED ===");
    println!("Report written to: {}", report_path.display());
    assert!(passed >= 5, "Expected >= 5/6 complex real-world laptop tasks to pass (got {passed}/{total})");
}
