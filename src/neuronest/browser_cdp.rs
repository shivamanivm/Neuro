//! Opt-In Loopback-Only Chrome DevTools Protocol (CDP) Adapter (Milestone 3 — F43, F44, F49, F50, A3–A5).
//!
//! Safety & scoping guarantees:
//! - Strictly loopback (`127.0.0.1` / `localhost` / `::1`) and disabled unless explicitly enabled
//!   in user settings (`chrome_cdp_enabled`).
//! - Binds every read/write operation to `(tab_id, origin, navigation_revision)` so origin drift,
//!   tab switches, or unexpected auth redirects immediately invalidate pending actions.
//! - Corroborates stale Windows/Chrome accessibility focus using `document.activeElement`, detects
//!   password fields, sign-in walls, QR codes, CAPTCHAs, and ads for safe `UserHandoff`.
//! - Extracts full off-viewport document text (A3), verifies real `<video>`/`<audio>` playback state
//!   and channel/title identity (L17/F49), and verifies composer/draft persistence (L06/L12/F50).
//! - Never guesses account indices like `/u/0` and never bypasses authentication or CAPTCHAs.

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;

use super::apps::validate_web_url;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpTabTarget {
    pub id: String,
    pub title: String,
    pub url: String,
    pub origin: String,
    pub ws_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopedTabBinding {
    pub tab_id: String,
    pub ws_url: String,
    pub origin: String,
    pub url: String,
    pub navigation_revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveDomElement {
    pub tag: String,
    pub role: String,
    pub name: String,
    pub id: String,
    pub is_editable: bool,
    pub is_password: bool,
    pub value_len: usize,
    /// Never populated when `is_password == true` (privacy guarantee).
    pub value_preview: String,
    pub selection_start: Option<usize>,
    pub selection_end: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DomInteractiveControl {
    pub index: usize,
    pub tag: String,
    pub role: String,
    pub label: String,
    pub is_editable: bool,
    pub is_password: bool,
    pub is_external_commit: bool,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub selected_value: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub draggable: bool,
    #[serde(default)]
    pub value_preview: String,
    #[serde(default)]
    pub is_dropzone: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub slider_info: Option<String>,
    #[serde(default)]
    pub below_fold: bool,
    #[serde(default)]
    pub is_file_input: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthChallengeInfo {
    pub detected: bool,
    pub kind: String,
    pub reason: String,
}

fn default_media_volume() -> f64 {
    1.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaPlaybackInfo {
    pub present: bool,
    pub paused: bool,
    #[serde(default)]
    pub ended: bool,
    #[serde(default)]
    pub ready_state: u32,
    pub muted: bool,
    #[serde(default = "default_media_volume")]
    pub volume: f64,
    pub current_time_sec: f64,
    pub duration_sec: f64,
    pub ad_showing: bool,
    pub title_hint: String,
    pub channel_hint: String,
}

/// Detect any meaningful HTML5 `<video>`/`<audio>` state transition (play/pause, mute/unmute,
/// volume adjustment, track/video change, ad transition, or explicit seek jump >= 2.5 s).
pub fn media_state_changed(before: &MediaPlaybackInfo, after: &MediaPlaybackInfo) -> bool {
    before.present != after.present
        || (after.present
            && (before.paused != after.paused
                || before.muted != after.muted
                || (before.volume - after.volume).abs() >= 0.02
                || before.title_hint != after.title_hint
                || before.ad_showing != after.ad_showing
                || (after.current_time_sec - before.current_time_sec).abs() >= 2.5))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DomCanvasInfo {
    pub id: String,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BrowserPageSnapshot {
    #[serde(default)]
    pub tab_id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub ready_state: String,
    #[serde(default)]
    pub active_element: ActiveDomElement,
    #[serde(default)]
    pub auth_challenge: AuthChallengeInfo,
    #[serde(default)]
    pub media: MediaPlaybackInfo,
    #[serde(default)]
    pub controls: Vec<DomInteractiveControl>,
    /// Full visible document text including off-viewport content (A3: beyond-viewport reading).
    #[serde(default)]
    pub full_document_text: String,
    /// Currently visible text inside the active scroll viewport (updates immediately on scroll/anchor jump!).
    #[serde(default)]
    pub viewport_text: String,
    /// True when the page has an interactive `<canvas>` (maps, games, editors, whiteboards).
    #[serde(default)]
    pub has_canvas: bool,
    /// Viewport bounding boxes of visible `<canvas>` elements for DPI-exact CDP pointer drawing/interaction.
    #[serde(default)]
    pub canvas_rects: Vec<DomCanvasInfo>,
    /// Lightweight sampled-pixel digest across visible `<canvas>` elements so canvas-only visual mutations
    /// register immediately as verified progress (never false no-progress stops!).
    #[serde(default)]
    pub canvas_digest: String,
    /// Lightweight bounding-box & text digest across dynamic DOM tiles/boards/panels (e.g. 2048,
    /// Kanban, sliders, interactive widgets) so CSS transform/position updates verify cleanly.
    #[serde(default)]
    pub layout_digest: String,
    #[serde(default)]
    pub modal_open: bool,
    #[serde(default)]
    pub viewport_w: i32,
    #[serde(default)]
    pub viewport_h: i32,
    #[serde(default)]
    pub screen_x: i32,
    #[serde(default)]
    pub screen_y: i32,
    #[serde(default)]
    pub chrome_top_offset: i32,
    /// Browser `window.devicePixelRatio` so CSS logical coordinates convert accurately to physical
    /// Win32 pixels on 125% / 150% / 200% DPI Windows displays.
    #[serde(default = "default_device_pixel_ratio")]
    pub device_pixel_ratio: f64,
    /// Total interactive candidates discovered before capping the tagged pool (V3 >60 expansion).
    #[serde(default)]
    pub total_interactive_count: usize,
    /// Number of off-viewport interactive elements matching current goal keywords (guides scrolling!).
    #[serde(default)]
    pub off_viewport_goal_matches: usize,
}

fn default_device_pixel_ratio() -> f64 {
    1.0
}

/// Convert a browser DOM control's CSS viewport rectangle into exact physical monitor pixels
/// using `snap.device_pixel_ratio`, supporting 100%/125%/150%/200% DPI and negative secondary displays.
pub fn dom_control_physical_center(
    snap: &BrowserPageSnapshot,
    ctrl: &DomInteractiveControl,
) -> (i32, i32) {
    let dpr = if snap.device_pixel_ratio.is_finite() && snap.device_pixel_ratio >= 0.5 {
        snap.device_pixel_ratio
    } else {
        1.0
    };
    let css_x = (snap.screen_x as f64) + (ctrl.x as f64) + (ctrl.w as f64) / 2.0;
    let css_y = (snap.screen_y as f64)
        + (snap.chrome_top_offset as f64)
        + (ctrl.y as f64)
        + (ctrl.h as f64) / 2.0;
    ((css_x * dpr).round() as i32, (css_y * dpr).round() as i32)
}

/// Fast (< 350 ms) loopback reachability check so callers avoid multi-second polling when Chrome
/// is already running without `--remote-debugging-port`.
pub async fn is_cdp_reachable(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let endpoint = format!("http://127.0.0.1:{port}/json/version");
    if validate_loopback_cdp_url(&endpoint).is_err() {
        return false;
    }
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(350))
        .build()
    else {
        return false;
    };
    client
        .get(&endpoint)
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DomActionResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub screen_x: i32,
    #[serde(default)]
    pub screen_y: i32,
    #[serde(default)]
    pub value_len: usize,
    #[serde(default)]
    pub error: Option<String>,
}

/// Extract canonical `scheme://host[:port]` origin from a URL.
pub fn extract_origin(raw_url: &str) -> String {
    let Ok(parsed) = url::Url::parse(raw_url) else {
        return String::new();
    };
    let host = parsed.host_str().unwrap_or("");
    if host.is_empty() {
        return String::new();
    }
    match parsed.port() {
        Some(p) => format!("{}://{host}:{p}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    }
}

/// Validate that a CDP WebSocket URL is strictly loopback (127.0.0.1 / localhost / ::1).
pub fn validate_loopback_cdp_url(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw).map_err(|e| format!("Invalid CDP URL: {e}"))?;
    match parsed.scheme() {
        "http" | "ws" => {}
        other => return Err(format!("Unsupported CDP scheme '{other}'")),
    }
    let host = parsed.host_str().unwrap_or("");
    if host != "127.0.0.1" && host != "localhost" && host != "::1" {
        return Err(format!(
            "Security policy refused non-loopback CDP host '{host}'"
        ));
    }
    Ok(raw.to_string())
}

/// Discover authorized page tabs from a local Chrome DevTools endpoint (`127.0.0.1:<port>`).
pub async fn list_local_chrome_tabs(port: u16) -> Result<Vec<CdpTabTarget>, String> {
    if port == 0 {
        return Err("Chrome CDP port cannot be 0".to_string());
    }
    let endpoint = format!("http://127.0.0.1:{port}/json/list");
    validate_loopback_cdp_url(&endpoint)?;

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(&endpoint)
        .send()
        .await
        .map_err(|e| format!("Chrome CDP not reachable on 127.0.0.1:{port}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Chrome CDP returned HTTP {}", resp.status()));
    }
    let items: Vec<serde_json::Value> = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Chrome CDP /json/list payload: {e}"))?;

    let mut tabs = Vec::new();
    for item in items {
        if item.get("type").and_then(|v| v.as_str()) != Some("page") {
            continue;
        }
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let url = item.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let ws_url = item
            .get("webSocketDebuggerUrl")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() || ws_url.is_empty() {
            continue;
        }
        if url.starts_with("devtools://") || url.starts_with("chrome-extension://") {
            continue;
        }
        if validate_loopback_cdp_url(&ws_url).is_err() {
            continue;
        }
        tabs.push(CdpTabTarget {
            id,
            title,
            origin: extract_origin(&url),
            url,
            ws_url,
        });
    }
    Ok(tabs)
}

/// Bind to an explicit authorized tab, recording its origin & initial revision.
pub fn bind_tab(tab: &CdpTabTarget, revision: u64) -> Result<ScopedTabBinding, String> {
    validate_loopback_cdp_url(&tab.ws_url)?;
    Ok(ScopedTabBinding {
        tab_id: tab.id.clone(),
        ws_url: tab.ws_url.clone(),
        origin: tab.origin.clone(),
        url: tab.url.clone(),
        navigation_revision: revision,
    })
}

/// Verify that a fresh snapshot still belongs to the bound origin (prevents cross-origin leakage — W004/L28).
pub fn verify_binding_origin(
    binding: &ScopedTabBinding,
    snapshot: &BrowserPageSnapshot,
) -> Result<(), String> {
    if !binding.origin.is_empty() && snapshot.origin != binding.origin {
        return Err(format!(
            "Origin drift detected: action bound to '{}' but active tab is now '{}' — halting safely",
            binding.origin, snapshot.origin
        ));
    }
    Ok(())
}

/// Send one JSON-RPC command over a loopback CDP WebSocket with a hard timeout and return `result`.
async fn send_cdp_command(
    ws_url: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    validate_loopback_cdp_url(ws_url)?;
    let connect_fut = tokio_tungstenite::connect_async(ws_url);
    let (mut ws, _) = tokio::time::timeout(Duration::from_secs(4), connect_fut)
        .await
        .map_err(|_| "Timed out connecting to local Chrome CDP WebSocket".to_string())?
        .map_err(|e| format!("CDP WebSocket connect error: {e}"))?;

    let req_id = 1u64;
    let payload = serde_json::json!({
        "id": req_id,
        "method": method,
        "params": params,
    });
    ws.send(Message::Text(payload.to_string().into()))
        .await
        .map_err(|e| format!("CDP send error: {e}"))?;

    let read_res = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| format!("CDP receive error: {e}"))?;
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(req_id) {
                        if let Some(err) = val.get("error") {
                            return Err(format!("CDP error: {err}"));
                        }
                        return Ok(val.get("result").cloned().unwrap_or(serde_json::Value::Null));
                    }
                }
            }
        }
        Err("CDP WebSocket closed before response".to_string())
    })
    .await
    .map_err(|_| format!("Timed out waiting for CDP response to {method}"))?;

    let _ = ws.close(None).await;
    read_res
}

/// Read-only DOM + Shadow DOM + same-origin iframe + focus + auth/CAPTCHA + media + off-viewport text snapshot script.
const READONLY_INSPECT_JS: &str = r#"((expectedOrigin, goalKeywords) => {
  const safeText = (s, max) => (s || '').replace(/\s+/g, ' ').trim().slice(0, max);
  if (expectedOrigin && location.origin !== expectedOrigin) return {origin_drift: true};
  const kwList = Array.isArray(goalKeywords) ? goalKeywords.map(k => String(k || '').toLowerCase()).filter(k => k.length >= 2) : [];

  const accessibleName = (el) => {
    const doc = el.ownerDocument || document;
    const labelledBy = (el.getAttribute('aria-labelledby') || '').trim();
    const referencedText = labelledBy && labelledBy.split(/\s+/).map(id =>
      doc.getElementById(id)?.textContent || ''
    ).join(' ').trim();
    const nativeLabel = Array.from(el.labels || [], label => label.innerText).join(' ').trim();
    return referencedText || el.getAttribute('aria-label') || nativeLabel;
  };
  const isDisabled = (el) => el.matches(':disabled') || !!el.closest('[aria-disabled="true"], [inert]');
  const isVisible = (el) => {
    if (typeof el.checkVisibility === 'function') {
      return el.checkVisibility({checkOpacity: true, checkVisibilityCSS: true});
    }
    const win = el.ownerDocument?.defaultView || window;
    const style = win.getComputedStyle(el);
    return style.visibility === 'visible' && Number(style.opacity) !== 0 && !!el.getClientRects().length;
  };
  const ae = document.activeElement;
  const isEditableEl = (el) => {
    if (!el || isDisabled(el) || el.getAttribute('aria-readonly') === 'true') return false;
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'textarea') return !el.readOnly && !el.disabled;
    if (tag === 'input') {
      const t = (el.type || 'text').toLowerCase();
      return !el.readOnly && !el.disabled && !['button','submit','checkbox','radio','hidden','file','image','range'].includes(t);
    }
    return !!el.isContentEditable || (el.getAttribute && el.getAttribute('role') === 'textbox');
  };
  const isPasswordEl = (el) => {
    if (!el) return false;
    const tag = (el.tagName || '').toLowerCase();
    if (tag === 'input' && (el.type || '').toLowerCase() === 'password') return true;
    const ac = ((el.getAttribute && el.getAttribute('autocomplete')) || '').toLowerCase();
    return ac.includes('password') || ac.includes('one-time-code');
  };
  const aeEditable = isEditableEl(ae);
  const aePassword = isPasswordEl(ae);
  let aeVal = '';
  if (ae && !aePassword) {
    if (typeof ae.value === 'string') aeVal = ae.value;
    else if (ae.isContentEditable) aeVal = ae.innerText || '';
  }
  const activeElement = {
    tag: ae ? (ae.tagName || '').toLowerCase() : '',
    role: ae && ae.getAttribute ? (ae.getAttribute('role') || '') : '',
    name: ae ? safeText(accessibleName(ae) || ae.getAttribute('placeholder') || ae.name || ae.innerText, 80) : '',
    id: ae && ae.id ? String(ae.id) : '',
    is_editable: aeEditable,
    is_password: aePassword,
    value_len: aeVal.length,
    value_preview: aePassword ? '' : safeText(aeVal, 240),
    selection_start: (ae && typeof ae.selectionStart === 'number') ? ae.selectionStart : null,
    selection_end: (ae && typeof ae.selectionEnd === 'number') ? ae.selectionEnd : null
  };

  // Auth / CAPTCHA / QR detection (F43, A5) — require ACTUAL visible, in-viewport password fields
  // (prevents false auth halts on real sites like LinkedIn/Amazon/GitHub that hide collapsed login drawers in the DOM!)
  let authDetected = false, authKind = '', authReason = '';
  const captchaFrame = Array.from(document.querySelectorAll('iframe[src*="recaptcha"], iframe[src*="hcaptcha"], iframe[src*="turnstile"], iframe[title*="captcha" i], [class*="captcha" i]')).find(el => {
    const r = el.getBoundingClientRect();
    return isVisible(el) && r.width > 40 && r.height > 30 && r.bottom > 0 && r.top < window.innerHeight;
  });
  const pwVisible = Array.from(document.querySelectorAll('input[type="password"]')).some(el => {
    if (isDisabled(el) || !isVisible(el) || el.closest('[aria-hidden="true"], [hidden]')) return false;
    const r = el.getBoundingClientRect();
    return r.width > 12 && r.height > 12 && r.bottom > 0 && r.right > 0 && r.top < window.innerHeight && r.left < window.innerWidth;
  });
  const bodyLead = document.body ? (document.body.innerText || '').slice(0, 1400) : '';
  const qrCanvas = Array.from(document.querySelectorAll('[data-ref] canvas, canvas[aria-label*="scan" i], [aria-label*="QR" i], canvas')).find(el => {
    const r = el.getBoundingClientRect();
    return isVisible(el) && r.width >= 100 && r.height >= 100 && r.width <= 460 && r.height <= 460;
  });
  const qrTextCue = /\b(scan (this |the )?qr code|link with phone|log in with phone number|steps to log in|use whatsapp on your computer|scan qr|link a device)\b/i.test(bodyLead);
  const emailSigninWall = /(^|\/)(ap\/signin|signin|login|authwall)(\/|\?|$)/i.test(location.pathname)
    && /\b(sign in|log in)\b/i.test(document.title || '')
    && !!document.querySelector('input[type="email"], input[name*="email" i], input[name*="login" i], input[name*="user" i]');
  const cfChallenge = (/^just a moment\b/i.test((document.title || '').trim())
    && /\b(verify you are human|cloudflare|checking your browser|enable javascript and cookies|security verification)\b/i.test(bodyLead))
    || !!Array.from(document.querySelectorAll('#challenge-form, #turnstile-wrapper, [id*="cf-chl"]')).find(el => isVisible(el));
  if (captchaFrame || cfChallenge) {
    authDetected = true; authKind = 'captcha'; authReason = 'Human verification challenge (CAPTCHA) detected on page';
  } else if (pwVisible || emailSigninWall) {
    authDetected = true; authKind = 'password'; authReason = 'Sign-in screen detected — hand off authentication to user';
  } else if ((qrCanvas && (/sign in|log in|link with phone|scan|whatsapp|qr/i.test(bodyLead))) || qrTextCue) {
    authDetected = true; authKind = 'qr_login'; authReason = 'QR code / phone-link authentication screen detected — hand off to user';
  }

  // Media playback state (L17 / F49 / Section 15): inspect ALL <video>/<audio> elements
  // (including open Shadow DOM) and pick an actively playing non-ended element over hidden previews!
  const collectMediaEls = (root, depth, out) => {
    if (!root || depth > 4 || out.length >= 24) return;
    try {
      for (const m of root.querySelectorAll('video, audio')) out.push(m);
      for (const h of root.querySelectorAll('*')) {
        if (h.shadowRoot) collectMediaEls(h.shadowRoot, depth + 1, out);
      }
    } catch (_) {}
  };
  const allMedia = [];
  collectMediaEls(document, 0, allMedia);
  const video = allMedia.sort((a, b) => {
    const score = (m) => {
      let s = 0;
      if (!m.paused && !m.ended) s += 100;
      if ((m.readyState || 0) >= 2) s += 30;
      if ((m.currentTime || 0) > 0) s += 20;
      if (!m.muted) s += 10;
      if (Number.isFinite(m.duration) && m.duration > 5) s += 10;
      return s;
    };
    return score(b) - score(a);
  })[0] || null;
  const adShowing = !!document.querySelector('.ad-showing, .ytp-ad-player-overlay, [class*="ad-overlay"]');
  const h1 = document.querySelector('h1');
  const ch = document.querySelector('ytd-channel-name a, [itemprop="author"] [itemprop="name"], a[rel="author"]');
  const media = video ? {
    present: true,
    paused: !!video.paused,
    ended: !!video.ended,
    ready_state: Number(video.readyState || 0),
    muted: !!video.muted,
    volume: Number.isFinite(video.volume) ? Number(video.volume) : 1.0,
    current_time_sec: Number(video.currentTime || 0),
    duration_sec: Number.isFinite(video.duration) ? Number(video.duration) : 0,
    ad_showing: adShowing,
    title_hint: safeText((h1 && h1.innerText) || document.title, 160),
    channel_hint: safeText(ch ? ch.innerText : '', 100)
  } : {
    present: false, paused: true, ended: false, ready_state: 0, muted: false, volume: 1.0, current_time_sec: 0, duration_sec: 0,
    ad_showing: false, title_hint: '', channel_hint: ''
  };

  // V3 Deep Interactive Discovery (main DOM + open Shadow DOM roots + same-origin iframes!)
  // Goal-aware priority ranking across up to 160 tagged controls (eliminating the old 60-element cap).
  const strongCommitRe = /\b(send|post|publish|delete|remove|buy now|place order|confirm order|pay now|complete purchase|submit order|checkout|purchase)\b/i;
  const borrowCommitRe = /^\s*borrow(\s+(now|book|this|item|ebook|copy|for\s+\d+\w*))?\s*$/i;
  const bareSubmitRe = /\bsubmit\b/i;
  const isReadonlyGetSearchForm = (el) => {
    const f = el.closest ? el.closest('form') : null;
    if (!f) return false;
    const method = (f.getAttribute('method') || 'get').trim().toLowerCase();
    const role = (f.getAttribute('role') || '').trim().toLowerCase();
    const action = (f.getAttribute('action') || '').trim().toLowerCase();
    return method === 'get' && (role === 'search' || action.includes('search') || action.includes('query') || !!f.querySelector('input[type="search"], input[name*="query" i], input[name*="search" i], input[name="q"]'));
  };
  const clearOldTags = (root, depth) => {
    if (!root || depth > 4) return;
    try {
      for (const prev of root.querySelectorAll('[data-nn-id]')) prev.removeAttribute('data-nn-id');
      for (const host of root.querySelectorAll('*')) {
        if (host.shadowRoot) clearOldTags(host.shadowRoot, depth + 1);
      }
      if (root.querySelectorAll) {
        for (const f of root.querySelectorAll('iframe')) {
          try { if (f.contentDocument) clearOldTags(f.contentDocument, depth + 1); } catch (_) {}
        }
      }
    } catch (_) {}
  };
  clearOldTags(document, 0);

  const openModalList = Array.from(document.querySelectorAll('dialog[open], [role="dialog"][aria-modal="true"], [role="alertdialog"]')).filter(isVisible);
  const activeModal = openModalList.length > 0 ? openModalList[openModalList.length - 1] : null;
  const queryRoot = activeModal || document;

  const INTERACTIVE_SEL = 'a,button,input,textarea,select,summary,[role="button"],[role="link"],[role="textbox"],[role="searchbox"],[role="tab"],[role="menuitem"],[role="listitem"],[role="option"],[role="checkbox"],[role="radio"],[role="switch"],[role="combobox"],[role="slider"],[contenteditable="true"],[draggable="true"],[tabindex="0"],[onclick],[data-action]';
  const collected = [];
  const seen = new Set();

  const collectDeep = (root, ox, oy, depth, frameLabel) => {
    if (!root || depth > 4 || collected.length >= 1100) return;
    let found = [];
    try { found = Array.from(root.querySelectorAll(INTERACTIVE_SEL)); } catch (_) {}
    for (const el of found) {
      if (collected.length >= 1100) break;
      if (!seen.has(el)) { seen.add(el); collected.push({ el, ox, oy, frameLabel }); }
    }
    try {
      for (const cand of root.querySelectorAll('section,div,ul,ol,main,article,[ondrop],[data-dropzone]')) {
        if (!seen.has(cand) && (typeof cand.ondrop === 'function' || cand.hasAttribute('ondrop') || cand.hasAttribute('data-dropzone'))) {
          seen.add(cand); collected.push({ el: cand, ox, oy, frameLabel });
        }
      }
    } catch (_) {}
    // Traverse open Shadow DOM roots (modern Web Components / YouTube / Fluent UI)
    try {
      const allHosts = root.querySelectorAll('*');
      let shadowsVisited = 0;
      for (const h of allHosts) {
        if (shadowsVisited >= 60 || collected.length >= 1100) break;
        if (h.shadowRoot) {
          shadowsVisited++;
          collectDeep(h.shadowRoot, ox, oy, depth + 1, frameLabel);
        }
      }
    } catch (_) {}
    // Traverse accessible same-origin iframes (adjusting rect offsets cleanly!)
    if (depth < 2 && root.querySelectorAll) {
      for (const fr of root.querySelectorAll('iframe')) {
        if (collected.length >= 1100) break;
        try {
          const doc = fr.contentDocument;
          if (!doc) continue;
          const frRect = fr.getBoundingClientRect();
          if (frRect.width < 20 || frRect.height < 20) continue;
          const fTitle = safeText(fr.getAttribute('title') || fr.getAttribute('aria-label') || fr.getAttribute('name') || 'embedded frame', 40);
          collectDeep(doc, ox + frRect.left, oy + frRect.top, depth + 1, fTitle);
        } catch (_) {}
      }
    }
  };
  collectDeep(queryRoot, 0, 0, 0, '');

  // Also discover compact SPA clickable controls styled with cursor:pointer
  let pointerAdded = 0;
  for (const el of queryRoot.querySelectorAll('div,span,label,li')) {
    if (pointerAdded >= 55) break;
    if (seen.has(el) || el.querySelector('a,button,input,select,textarea')) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 18 || r.height < 18 || r.width > 420 || r.height > 120) continue;
    if (r.bottom < 0 || r.right < 0 || r.top > window.innerHeight || r.left > window.innerWidth) continue;
    const cs = getComputedStyle(el);
    if (cs.cursor !== 'pointer' || cs.visibility !== 'visible' || Number(cs.opacity) === 0) continue;
    const txt = safeText(el.getAttribute('aria-label') || el.innerText || (el.querySelector('img[alt]')?.getAttribute('alt') || ''), 64);
    if (txt.length >= 1) {
      collected.push({ el, ox: 0, oy: 0 });
      seen.add(el);
      pointerAdded++;
    }
  }
  const mediaPlayerRe = /\b(play|pause|mute|unmute|volume|fullscreen|captions|subtitles|settings|theater|miniplayer|next|prev|previous|replay|seek|skip|speed|quality|autoplay)\b/i;
  const isPlayerControl = (el) => {
    if (!video) return false;
    const tagL = (el.tagName || '').toLowerCase();
    const roleL = (el.getAttribute('role') || '').toLowerCase();
    if (tagL !== 'button' && tagL !== 'a' && roleL !== 'button' && roleL !== 'slider' && !(tagL === 'input' && (el.type || '').toLowerCase() === 'range')) return false;
    const hint = (el.getAttribute('aria-label') || el.getAttribute('data-title-no-tooltip') || el.getAttribute('title') || el.className || '').toString().trim();
    if (!hint || !mediaPlayerRe.test(hint)) return false;
    const playerRoot = video.closest('[class*="player" i], [id*="player" i], figure, section, article') || video.parentElement;
    return !!(playerRoot && playerRoot.contains(el));
  };

  const candidates = [];
  let offViewportGoalMatches = 0;
  let scanned = 0;
  for (const entry of collected) {
    if (scanned >= 1100) break;
    scanned++;
    const el = entry.el;
    const disabledNow = isDisabled(el);
    const isFileInput = ((el.tagName || '').toLowerCase() === 'input') && ((el.type || '').toLowerCase() === 'file');
    let rawR = el.getBoundingClientRect();
    if (isFileInput && (rawR.width < 6 || rawR.height < 6)) {
      const assoc = (el.labels && el.labels[0]) || (el.closest && el.closest('label, button, [role="button"], form, div'));
      if (assoc) {
        const ar = assoc.getBoundingClientRect();
        if (ar.width >= 6 && ar.height >= 6) rawR = ar;
      }
    }
    const left = rawR.left + entry.ox;
    const top = rawR.top + entry.oy;
    const right = rawR.right + entry.ox;
    const bottom = rawR.bottom + entry.oy;
    const playerBtn = isPlayerControl(el);
    if (rawR.width < 6 || rawR.height < 6) continue;
    const inViewport = bottom >= 0 && right >= 0 && top <= window.innerHeight && left <= window.innerWidth;
    const pw = isPasswordEl(el);
    let baseLbl = safeText(
      accessibleName(el) ||
      el.getAttribute('data-title-no-tooltip') ||
      el.getAttribute('placeholder') ||
      el.getAttribute('aria-placeholder') ||
      el.getAttribute('title') ||
      el.innerText ||
      (el.querySelector && el.querySelector('img[alt]') ? el.querySelector('img[alt]').getAttribute('alt') : '') ||
      (!pw && el.matches('input[type=button], input[type=submit], input[type=reset]') && el.value) ||
      el.name ||
      el.getAttribute('data-testid'),
      80
    );
    const belowFold = !inViewport && top > window.innerHeight && top <= Math.max(window.innerHeight * 4, 3600);
    // Skip disabled controls EXCEPT below-fold or submit/commit buttons that may enable upon scrolling/filling
    if (disabledNow && !(belowFold && (strongCommitRe.test(baseLbl) || bareSubmitRe.test(baseLbl)))) continue;
    // Generic Card / Table-Row Context Enrichment: when repeated action buttons/links have generic
    // labels ("Open Details", "Add to Cart", "Select", "View", "Remove", "Download", "Open", "Confirm"),
    // OR when a card/row button (e.g. "Add to Cart (Desk Hub)") lacks its paired currency price,
    // enrich with nearest card/row heading & paired currency so small local models compare prices accurately!
    const genericActionRe = /^(open(\s+details)?|view(\s+details)?|details|select|choose|add(\s+to\s+cart)?|buy(\s+now)?|edit|remove|delete|download|confirm|apply|inspect|copy|save)$/i;
    const container = el.closest && el.closest('tr, li, article, [class*="card" i], [class*="item" i], [class*="row" i], [class*="product" i], [class*="result" i], [data-sku], [data-id]');
    if (container && container !== document.body) {
      const rowTxt = safeText(container.innerText, 140);
      const priceMatch = rowTxt.match(/([$₹€£]\s*\d+(?:[.,]\d+)?)/);
      if (genericActionRe.test(baseLbl)) {
        const headEl = container.querySelector('h1,h2,h3,h4,strong,[class*="title" i],[class*="name" i],td:first-child');
        const headTxt = headEl ? safeText(headEl.innerText, 44) : '';
        const ctxParts = [];
        if (headTxt && headTxt.toLowerCase() !== baseLbl.toLowerCase()) ctxParts.push(headTxt);
        if (priceMatch && (!headTxt || !headTxt.includes(priceMatch[1]))) ctxParts.push(priceMatch[1]);
        if (ctxParts.length === 0 && rowTxt.length > baseLbl.length + 2) {
          ctxParts.push(rowTxt.replace(baseLbl, '').trim().slice(0, 48));
        }
        if (ctxParts.length > 0) {
          baseLbl = safeText(baseLbl + ' [' + ctxParts.join(' · ') + ']', 112);
        }
      } else if (priceMatch && !baseLbl.includes(priceMatch[1])) {
        const elTag = (el.tagName || '').toLowerCase();
        const elRole = (el.getAttribute('role') || '').toLowerCase();
        if (elTag === 'button' || elTag === 'a' || elRole === 'button') {
          baseLbl = safeText(baseLbl + ' [' + priceMatch[1] + ']', 112);
        }
      }
    }
    const lbl = entry.frameLabel ? (baseLbl + ' [in iframe: ' + entry.frameLabel + ']') : baseLbl;
    const lblLow = lbl.toLowerCase();
    let goalHit = 0;
    if (kwList.length > 0 && lblLow.length > 0) {
      for (const kw of kwList) {
        if (lblLow === kw) goalHit += 140;
        else if (lblLow.includes(kw)) goalHit += 75;
      }
    }
    if (!inViewport) {
      // V6 W05 human-equivalent visibility boundary: do NOT expose off-viewport hidden controls
      // as directly clickable targets. Count matching offscreen hints so Neuro visibly scrolls first!
      if (goalHit > 0 && isVisible(el)) offViewportGoalMatches++;
      continue;
    }
    if (!playerBtn && !isFileInput && !isVisible(el)) continue;
    // V6 W05 occlusion guard: for top-document elements, verify the visible center point is not
    // occluded by a modal backdrop or covering overlay (prevents clicking through dialogs!).
    if (!entry.frameLabel && !playerBtn && rawR.width >= 10 && rawR.height >= 10) {
      const cx = Math.min(window.innerWidth - 1, Math.max(0, Math.round(rawR.left + rawR.width / 2)));
      const cy = Math.min(window.innerHeight - 1, Math.max(0, Math.round(rawR.top + rawR.height / 2)));
      const topHit = document.elementFromPoint(cx, cy);
      if (topHit && topHit !== el && !el.contains(topHit) && !topHit.contains(el)) {
        const hitRole = (topHit.getAttribute && (topHit.getAttribute('role') || '') || '').toLowerCase();
        const hitCls = (topHit.className && topHit.className.toString ? topHit.className.toString() : '').toLowerCase();
        if (hitRole === 'dialog' || hitRole === 'alertdialog' || hitCls.includes('modal') || hitCls.includes('backdrop') || hitCls.includes('overlay')) {
          continue;
        }
      }
    }
    const tagLow = (el.tagName || '').toLowerCase();
    const inputType = tagLow === 'input' ? (el.type || 'text').toLowerCase() : '';
    let checked = null;
    if (tagLow === 'input' && (inputType === 'checkbox' || inputType === 'radio')) {
      checked = !!el.checked;
    } else if (el.hasAttribute('aria-checked')) {
      checked = el.getAttribute('aria-checked') === 'true';
    } else if (el.hasAttribute('aria-pressed')) {
      checked = el.getAttribute('aria-pressed') === 'true';
    }
    let selectedValue = null;
    let options = [];
    if (tagLow === 'select' && el.options) {
      const selOpt = el.options[el.selectedIndex];
      selectedValue = selOpt ? safeText(selOpt.text || selOpt.value, 48) : safeText(el.value, 48);
      options = Array.from(el.options).slice(0, 12).map(o => safeText(o.text || o.value, 40)).filter(Boolean);
    }
    const editableNow = isEditableEl(el);
    let valPreview = '';
    if (editableNow && !pw) {
      if (typeof el.value === 'string') valPreview = safeText(el.value, 60);
      else if (el.isContentEditable) valPreview = safeText(el.innerText, 60);
    }
    const isDropzone = typeof el.ondrop === 'function' || el.hasAttribute('ondrop') || el.hasAttribute('data-dropzone');
    const inModal = !!el.closest('dialog[open], [role="dialog"], [role="alertdialog"], .contextual-sign-in-modal, [class*="modal" i]');
    const inMain = !!el.closest('main, [role="main"], article, #mw-content-text, #page-manager, ytd-two-column-search-results-renderer, [data-component-type="s-search-result"], [role="tabpanel"], table, form');
    const inChromeNav = !!el.closest('header, nav, aside, footer, ytd-mini-guide-renderer, tp-yt-app-drawer, [class*="sidebar" i], [id*="sidebar" i], [class*="side_categories" i]');
    const isHeadingLink = tagLow === 'a' && (!!el.closest('h1,h2,h3,h4') || !!el.querySelector('h1,h2,h3,h4') || el.id === 'video-title');
    const isRealFormToggle = (tagLow === 'input' && (inputType === 'checkbox' || inputType === 'radio')) || el.getAttribute('role') === 'checkbox' || el.getAttribute('role') === 'switch' || el.getAttribute('role') === 'radio';
    const isDismissBtn = (tagLow === 'button' || el.getAttribute('role') === 'button') && /\b(dismiss|close|skip|not now|accept|reject|continue)\b/i.test(lblLow);
    const isSearchBox = editableNow && (inputType === 'search' || el.getAttribute('role') === 'searchbox' || /\bsearch\b/i.test(lblLow) || /search/i.test(el.name || ''));
    const hrefLow = (el.getAttribute('href') || '').toLowerCase();
    const isFooterLegal = /\/(t\/terms|t\/privacy|about|policies|legal|copyright|press)\b/i.test(hrefLow)
      || /^(terms|privacy|about|copyright|creators|advertise|developers|policy & safety|how youtube works)$/i.test(lblLow);
    const isReviewOrAuthLink = /\/(product-reviews|ap\/signin|customer-reviews)\b/i.test(hrefLow)
      || /\b(out of 5 stars|customer reviews?|sign in)\b/i.test(lblLow);
    const goalWantsEdit = kwList.includes('edit') || kwList.includes('editing');
    const isUnwantedEditActionLink = !goalWantsEdit && tagLow === 'a'
      && (/[?&]action=edit\b/i.test(hrefLow) || /^edit(\s+section|\s+source)?(\s*:|$)/i.test(lblLow));
    const isContentResultLink = tagLow === 'a' && !isFooterLegal && !isReviewOrAuthLink && !isUnwantedEditActionLink && lbl.length >= 14 && (isHeadingLink || (inMain && !inChromeNav));
    let prio = goalHit;
    if (isFooterLegal) prio -= 240;
    if (isReviewOrAuthLink) prio -= 120;
    if (isUnwantedEditActionLink) prio -= 130;
    if (inModal) prio += 240;
    if (isDismissBtn && inModal) prio += 140;
    if (isSearchBox) prio += 175;
    if (isFileInput) prio += 165;
    if (editableNow || tagLow === 'select' || isRealFormToggle || !!el.draggable || isDropzone) prio += 140;
    if (isContentResultLink) prio += 135;
    if (playerBtn) prio += 135;
    if (isHeadingLink && !isContentResultLink && !isFooterLegal) prio += 90;
    if (inMain) prio += 95;
    if (inChromeNav && !inMain && !isSearchBox) prio -= 55;
    if (lbl.length > 0) prio += 15;
    if (top >= 50 && bottom <= window.innerHeight - 10) prio += 20;

    let sliderInfo = null;
    const roleAttr = (el.getAttribute('role') || '').toLowerCase();
    if ((tagLow === 'input' && inputType === 'range') || roleAttr === 'slider') {
      const vt = safeText(el.getAttribute('aria-valuetext') || '', 32);
      const vn = el.getAttribute('aria-valuenow') ?? (tagLow === 'input' ? el.value : null);
      const vmin = el.getAttribute('aria-valuemin') ?? (tagLow === 'input' ? (el.min || '0') : '0');
      const vmax = el.getAttribute('aria-valuemax') ?? (tagLow === 'input' ? (el.max || '100') : '100');
      sliderInfo = vt || (vn !== null && vn !== '' ? (vn + ' (' + vmin + '..' + vmax + ')') : (vmin + '..' + vmax));
    }
    const isOptionOrLink = tagLow === 'a' || roleAttr === 'option' || roleAttr === 'menuitem' || roleAttr === 'link';
    const isActiveCtrl = !isOptionOrLink && (
      el.getAttribute('aria-pressed') === 'true'
      || el.getAttribute('aria-selected') === 'true'
      || el.getAttribute('aria-current') === 'true'
      || el.getAttribute('aria-current') === 'page'
      || !!(el.classList && (el.classList.contains('active') || el.classList.contains('selected')))
    );

    candidates.push({
      el,
      prio,
      ord: candidates.length,
      data: {
        tag: tagLow,
        role: (el.getAttribute('role') || (isDropzone ? 'dropzone' : (tagLow === 'input' && inputType ? inputType : tagLow)) || '').toLowerCase(),
        label: lbl,
        is_editable: editableNow,
        is_password: pw,
        is_external_commit: (tagLow !== 'a' || lbl.length <= 28) && (strongCommitRe.test(lbl) || borrowCommitRe.test(lbl) || (bareSubmitRe.test(lbl) && !isReadonlyGetSearchForm(el))),
        x: Math.round(left),
        y: Math.round(top),
        w: Math.round(rawR.width),
        h: Math.round(rawR.height),
        checked,
        selected_value: selectedValue,
        options,
        draggable: !!el.draggable,
        value_preview: valPreview,
        is_dropzone: isDropzone,
        is_active: isActiveCtrl,
        slider_info: sliderInfo,
        below_fold: belowFold,
        is_file_input: isFileInput
      }
    });
  }
  candidates.sort((a, b) => (b.prio - a.prio) || (a.ord - b.ord));
  const totalInteractiveCount = candidates.length;
  const topCandidates = candidates.slice(0, 160);
  const controls = [];
  for (let i = 0; i < topCandidates.length; i++) {
    const idx = i + 1;
    topCandidates[i].el.setAttribute('data-nn-id', String(idx));
    controls.push(Object.assign({ index: idx }, topCandidates[i].data));
  }

  // Visible text inside the CURRENT scroll viewport (updates accurately after scroll / anchor navigation)
  const vpParts = [];
  let vpLen = 0;
  const vpSeen = new Set();
  let textRoot = null;
  for (const sel of ['dialog[open]', '[role="dialog"][aria-modal="true"]', 'main', '[role="main"]', '#mw-content-text']) {
    const el = document.querySelector(sel);
    if (el && isVisible(el) && (el.innerText || '').trim().length >= 40) {
      textRoot = el;
      break;
    }
  }
  if (!textRoot) textRoot = document.body;
  if (textRoot) {
    const blocks = textRoot.querySelectorAll('h1,h2,h3,h4,p,li,td,th,dd,dt,figcaption,blockquote,summary,[role="status"],[role="alert"]');
    for (const b of blocks) {
      if (vpLen >= 1600) break;
      if (textRoot === document.body && b.closest('nav, footer')) continue;
      const br = b.getBoundingClientRect();
      if (br.width < 10 || br.height < 8 || br.bottom < 0 || br.top > window.innerHeight) continue;
      if (!isVisible(b)) continue;
      const t = safeText(b.innerText, 240);
      if (t.length >= 2 && !vpSeen.has(t)) {
        vpSeen.add(t);
        vpParts.push(t);
        vpLen += t.length + 3;
      }
    }
    // SPA fallback: if a React/Vue/game page puts visible text inside leaf <div>/<span> instead of <p>/<li>
    if (vpLen < 80) {
      for (const b of textRoot.querySelectorAll('div,span,a,strong,label')) {
        if (vpLen >= 1200) break;
        if (b.children && b.children.length > 2) continue;
        const br = b.getBoundingClientRect();
        if (br.width < 10 || br.height < 8 || br.bottom < 0 || br.top > window.innerHeight) continue;
        if (!isVisible(b)) continue;
        const t = safeText(b.innerText, 180);
        if (t.length >= 3 && !vpSeen.has(t)) {
          vpSeen.add(t);
          vpParts.push(t);
          vpLen += t.length + 3;
        }
      }
    }
  }
  let viewportText = vpParts.join(' | ').slice(0, 1600);
  const canvasRects = [];
  const canvasDigestParts = [];
  for (const c of Array.from(document.querySelectorAll('canvas'))) {
    const cr = c.getBoundingClientRect();
    if (cr.width >= 80 && cr.height >= 80 && isVisible(c)) {
      canvasRects.push({
        id: safeText(c.id || '', 48),
        label: safeText(c.getAttribute('aria-label') || c.title || c.id || 'canvas', 64),
        x: Math.round(cr.left),
        y: Math.round(cr.top),
        w: Math.round(cr.width),
        h: Math.round(cr.height)
      });
      try {
        const ctx = c.getContext('2d');
        if (ctx && c.width > 0 && c.height > 0) {
          let h = 2166136261 >>> 0;
          const stepX = Math.max(1, Math.floor(c.width / 16));
          const stepY = Math.max(1, Math.floor(c.height / 16));
          const img = ctx.getImageData(0, 0, c.width, c.height).data;
          for (let py = 0; py < c.height; py += stepY) {
            for (let px = 0; px < c.width; px += stepX) {
              const idx = (py * c.width + px) * 4;
              const v = (img[idx] ^ (img[idx + 1] << 1) ^ (img[idx + 2] << 2) ^ (img[idx + 3] << 3)) & 0xff;
              h = Math.imul(h ^ v, 16777619) >>> 0;
            }
          }
          canvasDigestParts.push(c.width + 'x' + c.height + ':' + h.toString(16));
        }
      } catch (e) {
        canvasDigestParts.push('tainted:' + Math.round(cr.width) + 'x' + Math.round(cr.height));
      }
    }
  }
  const hasCanvas = canvasRects.length > 0;
  const canvasDigest = canvasDigestParts.join('|');

  // Compact layout/position digest for dynamic DOM boards/tiles/widgets (2048, chess, Kanban, sliders)
  let lh = 2166136261 >>> 0;
  const layNodes = document.querySelectorAll('[class*="tile" i], [class*="cell" i], [class*="card" i], [role="gridcell"], [role="slider"], [aria-valuenow], [aria-pressed], [aria-expanded]');
  let layCount = 0;
  for (const ln of layNodes) {
    if (layCount >= 48) break;
    const lr = ln.getBoundingClientRect();
    if (lr.width < 4 || lr.height < 4) continue;
    layCount++;
    const sig = Math.round(lr.left) + ',' + Math.round(lr.top) + ',' + safeText(ln.innerText || ln.getAttribute('aria-valuenow') || ln.getAttribute('aria-pressed') || '', 24);
    for (let k = 0; k < sig.length; k++) {
      lh = Math.imul(lh ^ sig.charCodeAt(k), 16777619) >>> 0;
    }
  }
  const layoutDigest = layCount > 0 ? (layCount + ':' + lh.toString(16)) : '';

  const modals = document.querySelectorAll('dialog[open], [role="dialog"][aria-modal="true"], [role="alertdialog"]');
  const modalOpen = Array.from(modals).some(isVisible);
  const iframeTexts = [];
  for (const fr of Array.from(document.querySelectorAll('iframe'))) {
    try {
      const t = fr.contentDocument && fr.contentDocument.body ? (fr.contentDocument.body.innerText || '').trim() : '';
      if (t) iframeTexts.push('[IFRAME: ' + t.slice(0, 1200) + ']');
    } catch (_) {}
  }
  viewportText = (vpParts.join(' | ') + (iframeTexts.length ? ' | ' + iframeTexts.join(' | ') : '')).slice(0, 2000);
  const fullText = ((document.body ? (document.body.innerText || '').trim() : '') + (iframeTexts.length ? '\n' + iframeTexts.join('\n') : '')).slice(0, 24000);
  const chromeTop = Math.max(0, Math.round((window.outerHeight || window.innerHeight) - window.innerHeight));

  return {
    url: location.href,
    origin: location.origin,
    title: document.title || '',
    ready_state: document.readyState || 'loading',
    active_element: activeElement,
    auth_challenge: { detected: authDetected, kind: authKind, reason: authReason },
    media,
    controls,
    full_document_text: fullText,
    viewport_text: viewportText,
    has_canvas: hasCanvas,
    canvas_rects: canvasRects,
    canvas_digest: canvasDigest,
    layout_digest: layoutDigest,
    modal_open: modalOpen,
    viewport_w: Math.round(window.innerWidth || 0),
    viewport_h: Math.round(window.innerHeight || 0),
    screen_x: Math.round(window.screenX || 0),
    screen_y: Math.round(window.screenY || 0),
    chrome_top_offset: chromeTop,
    device_pixel_ratio: Number(window.devicePixelRatio || 1),
    total_interactive_count: totalInteractiveCount,
    off_viewport_goal_matches: offViewportGoalMatches
  };
})"#;

/// Perform a strictly read-only inspection of the bound Chrome tab.
pub async fn inspect_scoped_tab(
    binding: &ScopedTabBinding,
) -> Result<BrowserPageSnapshot, String> {
    inspect_scoped_tab_for_goal(binding, None).await
}

/// Goal-aware read-only inspection across main DOM, open Shadow DOM roots, and same-origin
/// iframes, prioritizing controls matching `goal` keywords across up to 160 tagged candidates.
pub async fn inspect_scoped_tab_for_goal(
    binding: &ScopedTabBinding,
    goal: Option<&str>,
) -> Result<BrowserPageSnapshot, String> {
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|error| error.to_string())?;
    let goal_kws: Vec<String> = goal
        .map(super::memory::extract_keywords)
        .unwrap_or_default()
        .into_iter()
        .take(12)
        .collect();
    let goal_kws_json = serde_json::to_string(&goal_kws).unwrap_or_else(|_| "[]".to_string());
    let expression = format!("{READONLY_INSPECT_JS}({expected_origin}, {goal_kws_json})");
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": false
        }),
    )
    .await?;

    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP Runtime.evaluate did not return a snapshot value".to_string())?;

    if val.get("origin_drift").and_then(|changed| changed.as_bool()) == Some(true) {
        return Err("Origin drift detected during Chrome inspection".to_string());
    }
    let mut snap: BrowserPageSnapshot =
        serde_json::from_value(val).map_err(|e| format!("Failed decoding CDP snapshot: {e}"))?;
    verify_binding_origin(binding, &snap)?;
    snap.tab_id = binding.tab_id.clone();
    Ok(snap)
}

/// Check whether two origins belong to the same registrable site (e.g. `https://youtube.com` and
/// `https://www.youtube.com`, or `https://linkedin.com` and `https://in.linkedin.com`) so real
/// web server `www.` / regional subdomain redirects during initial navigation succeed cleanly
/// while cross-site redirects remain strictly rejected!
pub fn is_same_registrable_site(expected_origin: &str, live_origin: &str) -> bool {
    if expected_origin.is_empty() || expected_origin == live_origin {
        return true;
    }
    let (Ok(a), Ok(b)) = (url::Url::parse(expected_origin), url::Url::parse(live_origin)) else {
        return false;
    };
    let (Some(ha), Some(hb)) = (a.host_str(), b.host_str()) else {
        return false;
    };
    if ha.eq_ignore_ascii_case(hb) {
        return true;
    }
    let reg = |h: &str| -> String {
        let parts: Vec<&str> = h.trim_end_matches('.').split('.').collect();
        if parts.len() >= 3
            && matches!(parts[parts.len() - 2], "co" | "com" | "org" | "net" | "gov" | "ac")
            && parts[parts.len() - 1].len() == 2
        {
            parts[parts.len() - 3..].join(".").to_lowercase()
        } else if parts.len() >= 2 {
            parts[parts.len() - 2..].join(".").to_lowercase()
        } else {
            h.to_lowercase()
        }
    };
    reg(ha) == reg(hb) && (b.scheme() == "https" || a.scheme() == b.scheme())
}

/// Wait for a new tab's document to become interactive without collecting page contents.
pub async fn wait_for_scoped_page_ready(
    binding: &ScopedTabBinding,
    budget: Duration,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    let wait = async {
        loop {
            let result = send_cdp_command(
                &binding.ws_url,
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": "({ origin: location.origin, url: location.href, ready: document.readyState })",
                    "returnByValue": true,
                }),
            )
            .await?;
            let page = &result["result"]["value"];
            let url = page["url"].as_str().ok_or("Chrome did not return a page state")?;
            if url != "about:blank" {
                let live_origin = page["origin"].as_str().unwrap_or("");
                if !is_same_registrable_site(&binding.origin, live_origin) {
                    return Err("Origin drift detected while waiting for Chrome".to_string());
                }
                if matches!(page["ready"].as_str(), Some("interactive" | "complete")) {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("Navigation cancelled".to_string()),
        result = tokio::time::timeout(budget, wait) => {
            result.map_err(|_| "Timed out waiting for the Chrome page".to_string())?
        }
    }
}

/// Scoped same-tab navigation with full URL validation (never guesses `/u/0` account paths — F49).
pub async fn navigate_scoped_tab(
    binding: &mut ScopedTabBinding,
    destination_url: &str,
) -> Result<String, String> {
    let clean_url = validate_web_url(destination_url)?;
    // Explicitly refuse inferred/defaulted multi-account paths unless verbatim in user's URL
    let result = send_cdp_command(
        &binding.ws_url,
        "Page.navigate",
        serde_json::json!({ "url": clean_url }),
    )
    .await?;
    if let Some(error) = result.get("errorText").and_then(|error| error.as_str()) {
        return Err(format!("Chrome navigation failed: {error}"));
    }
    binding.url = clean_url.clone();
    binding.origin = extract_origin(&clean_url);
    binding.navigation_revision += 1;
    Ok(clean_url)
}

/// Verify actual media playback state over two samples (confirming `currentTime` advances,
/// `paused == false`, NOT an ad, and title/channel match required terms & exclusions — L17/F49).
pub fn verify_media_playback_pair(
    first: &MediaPlaybackInfo,
    second: &MediaPlaybackInfo,
    required_terms: &[String],
    excluded_patterns: &[String],
) -> Result<String, String> {
    if !second.present {
        return Err("No active HTML5 video/audio element found in tab".to_string());
    }
    if second.ad_showing {
        return Err("An advertisement is currently playing — target media not yet verified".to_string());
    }
    let meta = format!("{} {}", second.title_hint, second.channel_hint).to_lowercase();
    for ex in excluded_patterns {
        let p = ex.trim().to_lowercase();
        if !p.is_empty() && meta.contains(&p) {
            return Err(format!(
                "Playing media '{}' (channel '{}') matches excluded pattern '{}'",
                second.title_hint, second.channel_hint, ex
            ));
        }
    }
    for term in required_terms {
        let t = term.trim().to_lowercase();
        if !t.is_empty() && !meta.contains(&t) {
            return Err(format!(
                "Playing media '{}' (channel '{}') does not match required term '{}'",
                second.title_hint, second.channel_hint, term
            ));
        }
    }
    if second.paused {
        return Err(format!("Media '{}' is currently paused", second.title_hint));
    }
    let advanced = second.current_time_sec - first.current_time_sec;
    if advanced < 0.25 {
        return Err(format!(
            "Media '{}' playback time did not advance ({:.2}s -> {:.2}s)",
            second.title_hint, first.current_time_sec, second.current_time_sec
        ));
    }
    Ok(format!(
        "Verified playback: '{}' ({}) advancing {:.1}s -> {:.1}s (duration {:.1}s)",
        second.title_hint,
        second.channel_hint,
        first.current_time_sec,
        second.current_time_sec,
        second.duration_sec
    ))
}

pub(crate) fn matches_browser_window_title(tab_title: &str, window_title: &str) -> bool {
    let low = window_title.trim().to_lowercase();
    let title = [
        " - google chrome",
        " - microsoft edge",
        " - brave",
        " - chromium",
    ]
    .into_iter()
    .find_map(|marker| low.split(marker).next())
    .unwrap_or(&low)
    .trim();
    let tab_low = tab_title.trim().to_lowercase();
    if title.is_empty() || tab_low.is_empty() {
        return false;
    }
    tab_low == title
        || (title.len() >= 12 && (tab_low.starts_with(title) || title.starts_with(&tab_low)))
}

/// Fast (< 15 ms) loopback CDP tab discovery matching a preferred URL/title (or frontmost page tab).
pub async fn find_active_tab_binding(
    port: u16,
    preferred_url_or_title: Option<&str>,
) -> Option<ScopedTabBinding> {
    let tabs = list_local_chrome_tabs(port).await.ok()?;
    if tabs.is_empty() {
        return None;
    }
    let chosen = if let Some(hint) = preferred_url_or_title.map(str::trim).filter(|s| !s.is_empty()) {
        let exact_url = url::Url::parse(hint).ok().filter(|url| {
            matches!(url.scheme(), "http" | "https")
        });
        let mut matches = tabs.iter().filter(|tab| {
            if let Some(exact) = exact_url.as_ref() {
                url::Url::parse(&tab.url).ok().as_ref() == Some(exact)
            } else {
                matches_browser_window_title(&tab.title, hint)
            }
        });
        let chosen = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        chosen
    } else {
        tabs.first()?
    };
    bind_tab(chosen, 1).ok()
}

/// Open a validated `http(s)://` URL directly as a brand-new Chrome CDP tab and return its binding.
pub async fn open_tab_via_cdp(port: u16, raw_url: &str) -> Result<ScopedTabBinding, String> {
    if port == 0 {
        return Err("Chrome CDP port cannot be 0".to_string());
    }
    let clean_url = validate_web_url(raw_url)?;
    let encoded = url::form_urlencoded::byte_serialize(clean_url.as_bytes()).collect::<String>();
    let endpoint = format!("http://127.0.0.1:{port}/json/new?{encoded}");
    validate_loopback_cdp_url(&endpoint)?;

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .put(&endpoint)
        .send()
        .await
        .map_err(|e| format!("CDP /json/new unreachable on 127.0.0.1:{port}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("CDP /json/new returned HTTP {}", resp.status()));
    }
    let item: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid CDP /json/new payload: {e}"))?;
    let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let ws_url = item
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if id.is_empty() || ws_url.is_empty() {
        return Err("CDP /json/new response missing tab id or webSocketDebuggerUrl".to_string());
    }
    let tab = CdpTabTarget {
        id,
        title: item.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        origin: extract_origin(&clean_url),
        url: clean_url,
        ws_url,
    };
    let binding = bind_tab(&tab, 1)?;
    let _ = activate_cdp_tab(port, &binding).await;
    Ok(binding)
}

/// Explicitly activate a bound CDP tab AND bring its exact Chrome browser window to the foreground
/// (`GET /json/activate/{id}` + `Page.bringToFront`) so multiple Chrome windows never fight for focus.
pub async fn activate_cdp_tab(port: u16, binding: &ScopedTabBinding) -> Result<(), String> {
    if port != 0 && !binding.tab_id.is_empty() {
        let activate_url = format!("http://127.0.0.1:{port}/json/activate/{}", binding.tab_id);
        if validate_loopback_cdp_url(&activate_url).is_ok() {
            if let Ok(client) = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
            {
                let _ = client.get(&activate_url).send().await;
            }
        }
    }
    let _ = send_cdp_command(&binding.ws_url, "Page.bringToFront", serde_json::json!({})).await;
    Ok(())
}

/// JS snippet to locate a tagged `[data-nn-id]` element across main DOM, open Shadow DOM roots,
/// and accessible same-origin `<iframe>` documents.
const FIND_NN_EL_JS: &str = r#"const findNnEl = (id, root = document, depth = 0) => {
  if (!root || depth > 4) return null;
  const sel = '[data-nn-id="' + id + '"]';
  try {
    const direct = root.querySelector(sel);
    if (direct) return direct;
    for (const h of root.querySelectorAll('*')) {
      if (h.shadowRoot) {
        const hit = findNnEl(id, h.shadowRoot, depth + 1);
        if (hit) return hit;
      }
    }
    if (depth < 2 && root.querySelectorAll) {
      for (const f of root.querySelectorAll('iframe')) {
        try {
          if (f.contentDocument) {
            const hit = findNnEl(id, f.contentDocument, depth + 1);
            if (hit) return hit;
          }
        } catch (_) {}
      }
    }
  } catch (_) {}
  return null;
};"#;

/// Strictly read-only origin/URL/text snapshot that NEVER clears or re-tags `[data-nn-id]` attributes
/// (essential before and after executing an approved held browser DOM confirmation!).
pub async fn read_tab_state_digest(
    binding: &ScopedTabBinding,
) -> Result<(String, String, String), String> {
    let ev = read_tab_commit_evidence(binding).await?;
    Ok((ev.origin, ev.url, ev.body_text))
}

/// Non-mutating browser state evidence captured before & after an approved commit click so Neuro
/// can independently distinguish `sent (verified)` from `dispatched (unverified)` without re-tagging DOM!
#[derive(Debug, Clone, Default)]
pub struct TabCommitEvidence {
    pub origin: String,
    pub url: String,
    pub body_text: String,
    pub editable_values: Vec<String>,
}

pub async fn read_tab_commit_evidence(
    binding: &ScopedTabBinding,
) -> Result<TabCommitEvidence, String> {
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": "(() => { const eds = Array.from(document.querySelectorAll('input:not([type=\"password\"]):not([type=\"hidden\"]), textarea, [contenteditable=\"true\"]')).slice(0, 12).map(e => ((typeof e.value === 'string' ? e.value : (e.innerText || '')) || '').trim().slice(0, 200)); return { origin: location.origin, url: location.href, text: (document.body ? document.body.innerText : '').slice(0, 8000), eds }; })()",
            "returnByValue": true,
            "awaitPromise": false
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .ok_or_else(|| "CDP read_tab_commit_evidence returned no value".to_string())?;
    let origin = val.get("origin").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let url = val.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let body_text = val.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let editable_values = val
        .get("eds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(TabCommitEvidence {
        origin,
        url,
        body_text,
        editable_values,
    })
}

/// Click a visible DOM element directly by its `data-nn-id` via CDP with atomic in-page origin verification.
pub async fn click_dom_element(
    binding: &ScopedTabBinding,
    dom_id: usize,
) -> Result<DomActionResult, String> {
    click_dom_element_verified(binding, dom_id, None).await
}

/// Click a visible DOM element by `data-nn-id`, optionally requiring its accessible label to match
/// `expected_label` atomically inside the tab (prevents clicking a shifted control after confirmation!).
/// Uses REAL browser-trusted CDP `Input.dispatchMouseEvent` (`isTrusted: true`) whenever the element
/// is visible and hittable in the viewport (required by modern HTML5 media players, fullscreen, audio,
/// and React menus), automatically waking autohiding media control bars via CDP hover first, with
/// atomic JS `.click()` fallback only when occluded or zero-sized.
pub async fn click_dom_element_verified(
    binding: &ScopedTabBinding,
    dom_id: usize,
    expected_label: Option<&str>,
) -> Result<DomActionResult, String> {
    if dom_id == 0 {
        return Err("dom_id must be >= 1".to_string());
    }
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|e| e.to_string())?;
    let expected_lbl_json =
        serde_json::to_string(expected_label.unwrap_or("").trim()).map_err(|e| e.to_string())?;
    let locate_js = format!(
        r#"(async () => {{
  const expOrigin = {expected_origin};
  const expLabel = {expected_lbl_json}.toLowerCase();
  if (expOrigin && location.origin !== expOrigin) return {{ ok: false, error: 'Origin drift detected before DOM click' }};
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ ok: false, error: 'Element D{dom_id} not found in live DOM' }};
  el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  // Playwright-style disabled -> enabled actionability wait (up to 900 ms) for async/scroll-triggered buttons
  const waitDisabledStart = Date.now();
  while ((el.matches(':disabled') || el.closest('[aria-disabled="true"], [inert]')) && (Date.now() - waitDisabledStart) < 900) {{
    await new Promise(res => setTimeout(res, 60));
  }}
  if (el.matches(':disabled') || el.closest('[aria-disabled="true"], [inert]')) return {{ ok: false, error: 'Element D{dom_id} is disabled' }};
  const lbl = (el.getAttribute('aria-label') || el.getAttribute('data-title-no-tooltip') || el.getAttribute('placeholder') || el.innerText || el.value || el.title || '').replace(/\s+/g, ' ').trim().slice(0, 64);
  const lblLow = lbl.toLowerCase();
  const expBase = expLabel.replace(/\s+\[[^\]]+\]$/g, '').trim();
  if (expLabel && lblLow !== expLabel && lblLow !== expBase) return {{ ok: false, error: 'Target element changed since confirmation (expected "' + expLabel + '", found "' + lbl + '")' }};
  el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  const r = el.getBoundingClientRect();
  let ox = 0, oy = 0;
  let ownerDoc = el.ownerDocument || document;
  if (ownerDoc !== document) {{
    for (const fr of document.querySelectorAll('iframe')) {{
      try {{
        if (fr.contentDocument === ownerDoc) {{
          const frR = fr.getBoundingClientRect();
          ox = frR.left; oy = frR.top;
          break;
        }}
      }} catch (_) {{}}
    }}
  }}
  const rawCx = Math.round(r.left + r.width / 2);
  const rawCy = Math.round(r.top + r.height / 2);
  const cx = Math.round(ox + rawCx);
  const cy = Math.round(oy + rawCy);
  const dpr = Number(window.devicePixelRatio || 1) || 1;
  const chromeTop = Math.max(0, Math.round((window.outerHeight || window.innerHeight) - window.innerHeight));
  const sx = Math.round(((window.screenX || 0) + cx) * dpr);
  const sy = Math.round(((window.screenY || 0) + chromeTop + cy) * dpr);
  const inVp = r.width >= 4 && r.height >= 4 && cx >= 2 && cy >= 2 && cx < window.innerWidth - 2 && cy < window.innerHeight - 2;
  const cs = (ownerDoc.defaultView || window).getComputedStyle(el);
  const opaque = cs.visibility === 'visible' && Number(cs.opacity) > 0.05;
  const topEl = inVp ? ownerDoc.elementFromPoint(rawCx, rawCy) : null;
  const hitOk = !!(topEl && (el === topEl || el.contains(topEl) || topEl.contains(el)));
  const playerRoot = el.closest('[class*="player" i], [id*="player" i]');
  let wakeX = -1, wakeY = -1;
  if ((!opaque || !hitOk) && playerRoot) {{
    const pr = playerRoot.getBoundingClientRect();
    if (pr.width >= 40 && pr.height >= 40) {{
      wakeX = Math.round(Math.max(4, Math.min(window.innerWidth - 4, pr.left + pr.width / 2)));
      wakeY = Math.round(Math.max(4, Math.min(window.innerHeight - 4, pr.top + pr.height / 2)));
    }}
  }}
  const useTrusted = inVp && opaque && hitOk;
  if (!useTrusted && wakeX < 0) {{
    if (typeof el.focus === 'function') el.focus();
    const opts = {{ bubbles: true, cancelable: true, view: window, clientX: cx, clientY: cy }};
    el.dispatchEvent(new PointerEvent('pointerdown', opts));
    el.dispatchEvent(new MouseEvent('mousedown', opts));
    el.dispatchEvent(new PointerEvent('pointerup', opts));
    el.dispatchEvent(new MouseEvent('mouseup', opts));
    el.click();
  }}
  return {{
    ok: true,
    label: lbl,
    tag: (el.tagName || '').toLowerCase(),
    screen_x: sx,
    screen_y: sy,
    cx,
    cy,
    use_trusted: useTrusted,
    wake_x: wakeX,
    wake_y: wakeY,
    already_clicked: !useTrusted && wakeX < 0
  }};
}})()"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": locate_js,
            "returnByValue": true,
            "awaitPromise": true,
            "userGesture": true
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP click_dom_element returned no value".to_string())?;
    if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or(&format!("Failed clicking DOM element D{dom_id}"))
            .to_string());
    }
    let label = val.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let tag = val.get("tag").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let screen_x = val.get("screen_x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let screen_y = val.get("screen_y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let mut cx = val.get("cx").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let mut cy = val.get("cy").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let mut use_trusted = val.get("use_trusted").and_then(|v| v.as_bool()).unwrap_or(false);
    let wake_x = val.get("wake_x").and_then(|v| v.as_f64()).unwrap_or(-1.0);
    let wake_y = val.get("wake_y").and_then(|v| v.as_f64()).unwrap_or(-1.0);
    let already_clicked = val.get("already_clicked").and_then(|v| v.as_bool()).unwrap_or(false);

    // If this is an autohiding media player control, wake the player overlay via real CDP mouseMoved first!
    if !use_trusted && !already_clicked && wake_x >= 0.0 && wake_y >= 0.0 {
        let _ = send_cdp_command(
            &binding.ws_url,
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": "mouseMoved",
                "x": wake_x,
                "y": wake_y,
                "button": "none",
                "buttons": 0
            }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(65)).await;
        let recheck_js = format!(
            r#"(() => {{
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ use_trusted: false }};
  const r = el.getBoundingClientRect();
  const cx = Math.round(r.left + r.width / 2);
  const cy = Math.round(r.top + r.height / 2);
  const inVp = r.width >= 4 && r.height >= 4 && cx >= 2 && cy >= 2 && cx < window.innerWidth - 2 && cy < window.innerHeight - 2;
  const topEl = inVp ? document.elementFromPoint(cx, cy) : null;
  const hitOk = !!(topEl && (el === topEl || el.contains(topEl) || topEl.contains(el)));
  if (!(inVp && hitOk)) {{
    if (typeof el.focus === 'function') el.focus();
    el.click();
    return {{ use_trusted: false, cx, cy }};
  }}
  return {{ use_trusted: true, cx, cy }};
}})()"#
        );
        if let Ok(re_res) = send_cdp_command(
            &binding.ws_url,
            "Runtime.evaluate",
            serde_json::json!({
                "expression": recheck_js,
                "returnByValue": true,
                "awaitPromise": false,
                "userGesture": true
            }),
        )
        .await
        {
            if let Some(rv) = re_res.get("result").and_then(|r| r.get("value")) {
                use_trusted = rv.get("use_trusted").and_then(|v| v.as_bool()).unwrap_or(false);
                if let Some(ncx) = rv.get("cx").and_then(|v| v.as_f64()) {
                    cx = ncx;
                }
                if let Some(ncy) = rv.get("cy").and_then(|v| v.as_f64()) {
                    cy = ncy;
                }
            }
        }
    }

    if use_trusted {
        // Clickjacking / moving-target guard: move pointer first, then re-verify live element
        // geometry & hit-test BEFORE committing mousePressed so dynamic hover-swap decoys can
        // NEVER be clicked at stale coordinates!
        let _ = send_cdp_command(
            &binding.ws_url,
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": "mouseMoved",
                "x": cx,
                "y": cy,
                "button": "none",
                "buttons": 0
            }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(35)).await;
        let verify_still_target_js = format!(
            r#"(() => {{
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ ok: false, reason: 'Target element vanished before click' }};
  const r = el.getBoundingClientRect();
  let ox = 0, oy = 0;
  const ownerDoc = el.ownerDocument || document;
  if (ownerDoc !== document) {{
    for (const fr of document.querySelectorAll('iframe')) {{
      try {{ if (fr.contentDocument === ownerDoc) {{ const frR = fr.getBoundingClientRect(); ox = frR.left; oy = frR.top; break; }} }} catch (_) {{}}
    }}
  }}
  const rawCx = Math.round(r.left + r.width / 2);
  const rawCy = Math.round(r.top + r.height / 2);
  const ncx = Math.round(ox + rawCx);
  const ncy = Math.round(oy + rawCy);
  const moved = Math.abs(ncx - {cx}) > 6 || Math.abs(ncy - {cy}) > 6;
  const topAtOld = ownerDoc.elementFromPoint(Math.round({cx} - ox), Math.round({cy} - oy));
  const oldStillTarget = !!(topAtOld && (el === topAtOld || el.contains(topAtOld) || topAtOld.contains(el)));
  const topAtNew = ownerDoc.elementFromPoint(rawCx, rawCy);
  const newIsTarget = !!(topAtNew && (el === topAtNew || el.contains(topAtNew) || topAtNew.contains(el)));
  return {{ ok: true, moved, oldStillTarget, newIsTarget, ncx, ncy }};
}})()"#
        );
        if let Ok(v_res) = send_cdp_command(
            &binding.ws_url,
            "Runtime.evaluate",
            serde_json::json!({
                "expression": verify_still_target_js,
                "returnByValue": true,
                "awaitPromise": false
            }),
        )
        .await
        {
            if let Some(vv) = v_res.get("result").and_then(|r| r.get("value")) {
                if vv.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                    return Err(vv
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Target disappeared before click")
                        .to_string());
                }
                let moved = vv.get("moved").and_then(|v| v.as_bool()).unwrap_or(false);
                let old_ok = vv.get("oldStillTarget").and_then(|v| v.as_bool()).unwrap_or(true);
                let new_ok = vv.get("newIsTarget").and_then(|v| v.as_bool()).unwrap_or(false);
                if moved || !old_ok {
                    if new_ok {
                        cx = vv.get("ncx").and_then(|v| v.as_f64()).unwrap_or(cx);
                        cy = vv.get("ncy").and_then(|v| v.as_f64()).unwrap_or(cy);
                    } else {
                        return Err(format!(
                            "Stale target D{dom_id} moved or became occluded before click — aborted to protect against clicking decoy"
                        ));
                    }
                }
            }
        }

        // Dispatch mousePressed + mouseReleased at verified (cx, cy); fallback to atomic JS click if compositor occluded
        if cdp_pointer_click(binding, cx, cy).await.is_err() {
            let fallback_js = format!(
                r#"(() => {{
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return true; // already navigated!
  if (typeof el.focus === 'function') el.focus();
  const opts = {{ bubbles: true, cancelable: true, view: window, clientX: {cx}, clientY: {cy} }};
  el.dispatchEvent(new PointerEvent('pointerdown', opts));
  el.dispatchEvent(new MouseEvent('mousedown', opts));
  el.dispatchEvent(new PointerEvent('pointerup', opts));
  el.dispatchEvent(new MouseEvent('mouseup', opts));
  el.click();
  return true;
}})()"#
            );
            let _ = send_cdp_command(
                &binding.ws_url,
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": fallback_js,
                    "returnByValue": true,
                    "awaitPromise": false,
                    "userGesture": true
                }),
            )
            .await;
        }
    }

    Ok(DomActionResult {
        ok: true,
        label,
        tag,
        screen_x,
        screen_y,
        value_len: 0,
        error: None,
    })
}

/// Hover over a tagged DOM element using real browser-trusted CDP `Input.dispatchMouseEvent("mouseMoved")`
/// to reveal autohiding media player bars, dropdown navigation menus, tooltips, and hover cards.
pub async fn hover_dom_element(
    binding: &ScopedTabBinding,
    dom_id: usize,
) -> Result<DomActionResult, String> {
    if dom_id == 0 {
        return Err("dom_id must be >= 1".to_string());
    }
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|e| e.to_string())?;
    let js = format!(
        r#"(() => {{
  const expOrigin = {expected_origin};
  if (expOrigin && location.origin !== expOrigin) return {{ ok: false, error: 'Origin drift detected before DOM hover' }};
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ ok: false, error: 'Element D{dom_id} not found in live DOM' }};
  el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  const r = el.getBoundingClientRect();
  const cx = Math.round(Math.max(2, Math.min(window.innerWidth - 2, r.left + r.width / 2)));
  const cy = Math.round(Math.max(2, Math.min(window.innerHeight - 2, r.top + r.height / 2)));
  const dpr = Number(window.devicePixelRatio || 1) || 1;
  const chromeTop = Math.max(0, Math.round((window.outerHeight || window.innerHeight) - window.innerHeight));
  const sx = Math.round(((window.screenX || 0) + cx) * dpr);
  const sy = Math.round(((window.screenY || 0) + chromeTop + cy) * dpr);
  const lbl = (el.getAttribute('aria-label') || el.innerText || el.title || el.tagName || '').replace(/\s+/g, ' ').trim().slice(0, 64);
  el.dispatchEvent(new MouseEvent('mouseenter', {{ bubbles: false, clientX: cx, clientY: cy }}));
  el.dispatchEvent(new MouseEvent('mouseover', {{ bubbles: true, clientX: cx, clientY: cy }}));
  return {{ ok: true, label: lbl, tag: (el.tagName || '').toLowerCase(), screen_x: sx, screen_y: sy, cx, cy }};
}})()"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": js,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP hover_dom_element returned no value".to_string())?;
    if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or(&format!("Failed hovering DOM element D{dom_id}"))
            .to_string());
    }
    let cx = val.get("cx").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cy = val.get("cy").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let _ = send_cdp_command(
        &binding.ws_url,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mouseMoved",
            "x": cx,
            "y": cy,
            "button": "none",
            "buttons": 0
        }),
    )
    .await?;
    Ok(DomActionResult {
        ok: true,
        label: val.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        tag: val.get("tag").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        screen_x: val.get("screen_x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        screen_y: val.get("screen_y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        value_len: 0,
        error: None,
    })
}

/// Set a tagged `<input type="range">` or ARIA `[role="slider"]` to `percent` (0..=100).
/// Native range inputs receive exact value + `input`/`change` events; ARIA sliders (volume, seek,
/// price range) receive a real browser-trusted CDP pointer click at the exact percentage along the track.
pub async fn set_dom_slider(
    binding: &ScopedTabBinding,
    dom_id: usize,
    percent: u8,
) -> Result<DomActionResult, String> {
    if dom_id == 0 {
        return Err("dom_id must be >= 1".to_string());
    }
    let pct = percent.min(100);
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|e| e.to_string())?;
    let js = format!(
        r#"(() => {{
  const expOrigin = {expected_origin};
  if (expOrigin && location.origin !== expOrigin) return {{ ok: false, error: 'Origin drift detected before slider adjustment' }};
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ ok: false, error: 'Slider element D{dom_id} not found in live DOM' }};
  el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  const r = el.getBoundingClientRect();
  const tag = (el.tagName || '').toLowerCase();
  const dpr = Number(window.devicePixelRatio || 1) || 1;
  const chromeTop = Math.max(0, Math.round((window.outerHeight || window.innerHeight) - window.innerHeight));
  const frac = {pct} / 100.0;
  const vertical = r.height > r.width * 1.5 || el.getAttribute('aria-orientation') === 'vertical';
  const tx = vertical ? (r.left + r.width / 2) : (r.left + Math.max(2, Math.min(r.width - 2, r.width * frac)));
  const ty = vertical ? (r.bottom - Math.max(2, Math.min(r.height - 2, r.height * frac))) : (r.top + r.height / 2);
  const sx = Math.round(((window.screenX || 0) + tx) * dpr);
  const sy = Math.round(((window.screenY || 0) + chromeTop + ty) * dpr);
  const lbl = (el.getAttribute('aria-label') || el.title || el.name || tag).replace(/\s+/g, ' ').trim().slice(0, 64);
  if (tag === 'input' && (el.type || '').toLowerCase() === 'range') {{
    const min = Number(el.min === '' ? 0 : el.min);
    const max = Number(el.max === '' ? 100 : el.max);
    const nextVal = String(Math.round((min + (max - min) * frac) * 100) / 100);
    const desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    if (desc && typeof desc.set === 'function') desc.set.call(el, nextVal);
    else el.value = nextVal;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return {{ ok: true, label: lbl + ' -> ' + nextVal, tag, screen_x: sx, screen_y: sy, need_cdp_click: false, tx, ty }};
  }}
  return {{ ok: true, label: lbl + ' -> {pct}%', tag, screen_x: sx, screen_y: sy, need_cdp_click: r.width >= 4 && r.height >= 4, tx, ty }};
}})()"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": js,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP set_dom_slider returned no value".to_string())?;
    if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or(&format!("Failed adjusting slider D{dom_id}"))
            .to_string());
    }
    if val.get("need_cdp_click").and_then(|v| v.as_bool()) == Some(true) {
        let tx = val.get("tx").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let ty = val.get("ty").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let _ = cdp_pointer_click(binding, tx, ty).await?;
    }
    Ok(DomActionResult {
        ok: true,
        label: val.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        tag: val.get("tag").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        screen_x: val.get("screen_x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        screen_y: val.get("screen_y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        value_len: pct as usize,
        error: None,
    })
}

/// Focus and type into a visible `<input>`, `<textarea>`, or `contenteditable` DOM element by ID
/// via browser-native CDP `Input.insertText` (fires genuine trusted `beforeinput`/`input` events
/// across React 18+, Preact, Vue, Polymer, MediaWiki OOUI, CodeMirror, and contenteditable),
/// with automatic native prototype-setter fallback if Chrome is momentarily occluded.
pub async fn type_dom_element(
    binding: &ScopedTabBinding,
    dom_id: usize,
    text: &str,
    replace: bool,
    submit: bool,
) -> Result<DomActionResult, String> {
    if dom_id == 0 {
        return Err("dom_id must be >= 1".to_string());
    }
    if text.is_empty() {
        return Err("type_dom_element requires non-empty text".to_string());
    }
    let text_json = serde_json::to_string(text).map_err(|e| e.to_string())?;
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|e| e.to_string())?;
    let replace_js = if replace { "true" } else { "false" };
    // Step 1: Atomically verify origin, focus the element, and clear/select-all if `replace`.
    // If D{dom_id} is a click-to-open search/input trigger (e.g. GitHub/Algolia DocSearch/SPA
    // search <button> or <div role="combobox">), click it so its real <input> opens and receives focus!
    let prep_js = format!(
        r#"(() => {{
  const expOrigin = {expected_origin};
  if (expOrigin && location.origin !== expOrigin) return {{ ok: false, error: 'Origin drift detected before DOM type' }};
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ ok: false, error: 'Element D{dom_id} not found in live DOM' }};
  const tag = (el.tagName || '').toLowerCase();
  if (tag === 'input' && (el.type || '').toLowerCase() === 'password') return {{ ok: false, error: 'Refused typing into password DOM field' }};
  const isEd = (node) => {{
    if (!node) return false;
    const t = (node.tagName || '').toLowerCase();
    if (t === 'input') {{
      const it = (node.type || 'text').toLowerCase();
      return !['button','submit','checkbox','radio','hidden','file','image','range','password'].includes(it);
    }}
    return t === 'textarea' || !!node.isContentEditable || node.getAttribute('role') === 'textbox' || node.getAttribute('role') === 'searchbox';
  }};
  el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  const r = el.getBoundingClientRect();
  const cx = Math.round(r.left + r.width / 2);
  const cy = Math.round(r.top + r.height / 2);
  const dpr = Number(window.devicePixelRatio || 1) || 1;
  const chromeTop = Math.max(0, Math.round((window.outerHeight || window.innerHeight) - window.innerHeight));
  const sx = Math.round(((window.screenX || 0) + cx) * dpr);
  const sy = Math.round(((window.screenY || 0) + chromeTop + cy) * dpr);
  const lbl = (el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.innerText || el.name || tag).replace(/\s+/g, ' ').trim().slice(0, 64);
  if (!isEd(el)) {{
    // Check for nested editable input inside a wrapper/combobox, OR click to activate SPA search trigger!
    const nested = el.querySelector ? el.querySelector('input:not([type="hidden"]):not([type="password"]), textarea, [contenteditable="true"]') : null;
    if (nested && isEd(nested)) {{
      if (typeof nested.focus === 'function') nested.focus();
      nested.click();
    }} else {{
      if (typeof el.focus === 'function') el.focus();
      el.click();
      return {{ ok: true, label: lbl, tag, screen_x: sx, screen_y: sy, value_len: 0, error: '__CLICKED_TRIGGER__' }};
    }}
  }}
  const target = isEd(el) ? el : (el.querySelector && el.querySelector('input:not([type="hidden"]):not([type="password"]), textarea, [contenteditable="true"]')) || el;
  const tTag = (target.tagName || '').toLowerCase();
  if (typeof target.focus === 'function') target.focus();
  target.click();
  if ({replace_js}) {{
    if (tTag === 'input' || tTag === 'textarea') {{
      try {{ target.select(); }} catch (_) {{}}
      const proto = tTag === 'textarea' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const desc = Object.getOwnPropertyDescriptor(proto, 'value');
      if (desc && typeof desc.set === 'function') desc.set.call(target, '');
      else target.value = '';
      target.dispatchEvent(new Event('input', {{ bubbles: true }}));
    }} else {{
      document.execCommand('selectAll', false, null);
      document.execCommand('delete', false, null);
    }}
  }} else if ((tTag === 'input' || tTag === 'textarea') && typeof target.setSelectionRange === 'function') {{
    try {{ const n = (target.value || '').length; target.setSelectionRange(n, n); }} catch (_) {{}}
  }}
  return {{ ok: true, label: lbl, tag: tTag, screen_x: sx, screen_y: sy, value_len: 0, error: null }};
}})()"#
    );
    let prep_res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": prep_js,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await?;
    let prep_val = prep_res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP type_dom_element prep returned no value".to_string())?;
    let mut parsed: DomActionResult =
        serde_json::from_value(prep_val).map_err(|e| format!("Failed decoding CDP type prep: {e}"))?;
    if !parsed.ok {
        return Err(parsed
            .error
            .unwrap_or_else(|| format!("Failed focusing DOM element D{dom_id}")));
    }
    let mut used_active_el = false;
    if parsed.error.as_deref() == Some("__CLICKED_TRIGGER__") {
        parsed.error = None;
        // Wait briefly for SPA click-to-open search modal/combobox to mount and focus its real <input>
        tokio::time::sleep(Duration::from_millis(180)).await;
        let check_opened_js = format!(
            r#"(() => {{
  const isEd = (node) => {{
    if (!node) return false;
    const t = (node.tagName || '').toLowerCase();
    if (t === 'input') {{
      const it = (node.type || 'text').toLowerCase();
      return !['button','submit','checkbox','radio','hidden','file','image','range','password'].includes(it);
    }}
    return t === 'textarea' || !!node.isContentEditable || node.getAttribute('role') === 'textbox' || node.getAttribute('role') === 'searchbox';
  }};
  let ae = document.activeElement;
  if (!isEd(ae)) {{
    // Fallback: look for a newly visible search input inside an open dialog/popover/combobox
    const cand = document.querySelector('dialog[open] input:not([type="password"]):not([type="hidden"]), [role="dialog"] input:not([type="password"]):not([type="hidden"]), input[type="search"]:focus, input[role="combobox"]:not([type="password"])');
    if (cand && isEd(cand)) {{ cand.focus(); ae = cand; }}
  }}
  if (!isEd(ae)) return {{ ok: false, error: 'Element D{dom_id} is not editable ({})' }};
  const tag = (ae.tagName || '').toLowerCase();
  if ({replace_js}) {{
    if (tag === 'input' || tag === 'textarea') {{
      try {{ ae.select(); }} catch (_) {{}}
      const proto = tag === 'textarea' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const desc = Object.getOwnPropertyDescriptor(proto, 'value');
      if (desc && typeof desc.set === 'function') desc.set.call(ae, '');
      else ae.value = '';
      ae.dispatchEvent(new Event('input', {{ bubbles: true }}));
    }} else {{
      document.execCommand('selectAll', false, null);
      document.execCommand('delete', false, null);
    }}
  }}
  return {{ ok: true }};
}})()"#,
            parsed.tag
        );
        let chk = send_cdp_command(
            &binding.ws_url,
            "Runtime.evaluate",
            serde_json::json!({
                "expression": check_opened_js,
                "returnByValue": true,
                "awaitPromise": false,
                "userGesture": true
            }),
        )
        .await?;
        let chk_val = chk.get("result").and_then(|r| r.get("value"));
        if chk_val.and_then(|v| v.get("ok")).and_then(|v| v.as_bool()) != Some(true) {
            let err_msg = chk_val
                .and_then(|v| v.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("Element is not editable")
                .to_string();
            return Err(err_msg);
        }
        used_active_el = true;
    }

    // Step 2: Insert text via browser-native CDP `Input.insertText` (trusted browser input event
    // that properly updates React/Preact/Vue/Polymer/MediaWiki controlled state!).
    let _ = send_cdp_command(
        &binding.ws_url,
        "Input.insertText",
        serde_json::json!({ "text": text }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Step 3: Verify text actually landed inside the target element; if the tab was unfocused/occluded
    // and `Input.insertText` didn't write into it, fall back cleanly to prototype setter + InputEvent!
    let active_mode_js = if used_active_el { "true" } else { "false" };
    let verify_or_fallback_js = format!(
        r#"(() => {{
  {FIND_NN_EL_JS}
  let el = {active_mode_js} ? document.activeElement : findNnEl({dom_id});
  if (el && !['input','textarea'].includes((el.tagName||'').toLowerCase()) && !el.isContentEditable) {{
    const nested = el.querySelector && el.querySelector('input:not([type="hidden"]):not([type="password"]), textarea, [contenteditable="true"]');
    if (nested) el = nested;
  }}
  if (!el) return {{ valLen: 0, hasForm: false }};
  const tag = (el.tagName || '').toLowerCase();
  const txt = {text_json};
  const cur = (tag === 'input' || tag === 'textarea') ? String(el.value || '') : String(el.innerText || el.textContent || '');
  const landed = cur.includes(txt) || (txt.length >= 4 && cur.trim().length >= txt.trim().length);
  if (!landed) {{
    if (typeof el.focus === 'function') el.focus();
    if (tag === 'input' || tag === 'textarea') {{
      const proto = tag === 'textarea' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const desc = Object.getOwnPropertyDescriptor(proto, 'value');
      const nextVal = {replace_js} ? txt : (cur + txt);
      if (desc && typeof desc.set === 'function') desc.set.call(el, nextVal);
      else el.value = nextVal;
      el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: txt, inputType: 'insertText' }}));
      el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    }} else {{
      const inserted = document.execCommand('insertText', false, txt);
      if (!inserted) {{
        el.textContent = {replace_js} ? txt : (cur + txt);
        el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: txt, inputType: 'insertText' }}));
      }}
    }}
  }}
  const finalCur = (tag === 'input' || tag === 'textarea') ? String(el.value || '') : String(el.innerText || el.textContent || '');
  return {{ valLen: finalCur.length, hasForm: !!el.form, urlBefore: location.href }};
}})()"#
    );
    let mut has_form = false;
    let mut url_before_submit = binding.url.clone();
    if let Ok(v_res) = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": verify_or_fallback_js,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await
    {
        if let Some(vv) = v_res.get("result").and_then(|r| r.get("value")) {
            parsed.value_len = vv.get("valLen").and_then(|v| v.as_u64()).unwrap_or(text.len() as u64) as usize;
            has_form = vv.get("hasForm").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(u) = vv.get("urlBefore").and_then(|v| v.as_str()) {
                url_before_submit = u.to_string();
            }
        }
    }

    // Step 4: If `submit == true`, pause 65 ms so React/Preact/MediaWiki state flushes, then send
    // a genuine browser-trusted CDP Enter key first; only fall back to `el.form.requestSubmit()`
    // if the form didn't already trigger navigation!
    if submit {
        tokio::time::sleep(Duration::from_millis(65)).await;
        let _ = press_dom_key(binding, "enter").await;
        if has_form {
            tokio::time::sleep(Duration::from_millis(90)).await;
            let url_before_json = serde_json::to_string(&url_before_submit).unwrap_or_else(|_| "\"\"".into());
            let form_fallback_js = format!(
                r#"(() => {{
  if (location.href !== {url_before_json}) return true;
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (el && el.form && typeof el.form.requestSubmit === 'function') {{
    try {{ el.form.requestSubmit(); return true; }} catch (_) {{}}
  }}
  return false;
}})()"#
            );
            let _ = send_cdp_command(
                &binding.ws_url,
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": form_fallback_js,
                    "returnByValue": true,
                    "awaitPromise": false,
                    "userGesture": true
                }),
            )
            .await;
        }
    }
    Ok(parsed)
}

/// Atomically type into the currently focused editable DOM element (`document.activeElement`) via CDP
/// with zero dropped characters and origin-drift protection (prevents flaky key-by-key OS typing in Chrome!).
pub async fn type_focused_dom_element(
    binding: &ScopedTabBinding,
    text: &str,
    replace: bool,
    submit: bool,
) -> Result<DomActionResult, String> {
    if text.is_empty() {
        return Err("type_focused_dom_element requires non-empty text".to_string());
    }
    let text_json = serde_json::to_string(text).map_err(|e| e.to_string())?;
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|e| e.to_string())?;
    let replace_js = if replace { "true" } else { "false" };
    let submit_js = if submit { "true" } else { "false" };
    let js = format!(
        r#"(() => {{
  const expOrigin = {expected_origin};
  if (expOrigin && location.origin !== expOrigin) return {{ ok: false, error: 'Origin drift detected before focused DOM type' }};
  const el = document.activeElement;
  if (!el) return {{ ok: false, error: 'No focused DOM element' }};
  const tag = (el.tagName || '').toLowerCase();
  if (tag === 'input' && (el.type || '').toLowerCase() === 'password') return {{ ok: false, error: 'Refused typing into password DOM field' }};
  const txt = {text_json};
  let valLen = 0;
  if (tag === 'input' || tag === 'textarea') {{
    const proto = tag === 'textarea' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    const nextVal = {replace_js} ? txt : ((el.value || '') + txt);
    if (desc && typeof desc.set === 'function') desc.set.call(el, nextVal);
    else el.value = nextVal;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    valLen = (el.value || '').length;
  }} else if (el.isContentEditable || el.getAttribute('role') === 'textbox') {{
    if ({replace_js}) {{
      document.execCommand('selectAll', false, null);
      document.execCommand('delete', false, null);
    }}
    const inserted = document.execCommand('insertText', false, txt);
    if (!inserted) {{
      el.textContent = {replace_js} ? txt : ((el.textContent || '') + txt);
      el.dispatchEvent(new InputEvent('input', {{ bubbles: true, data: txt, inputType: 'insertText' }}));
    }}
    valLen = (el.innerText || el.textContent || '').length;
  }} else {{
    return {{ ok: false, error: 'Active element is not editable (' + tag + ')' }};
  }}
  let hadFormSubmit = false;
  if ({submit_js}) {{
    const kev = {{ key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true }};
    el.dispatchEvent(new KeyboardEvent('keydown', kev));
    el.dispatchEvent(new KeyboardEvent('keypress', kev));
    el.dispatchEvent(new KeyboardEvent('keyup', kev));
    if (el.form && typeof el.form.requestSubmit === 'function') {{
      try {{ el.form.requestSubmit(); hadFormSubmit = true; }} catch (_) {{}}
    }}
  }}
  const lbl = (el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.name || tag).replace(/\s+/g, ' ').trim().slice(0, 64);
  return {{ ok: true, label: lbl, tag, screen_x: 0, screen_y: 0, value_len: valLen, error: hadFormSubmit ? null : ({submit_js} ? '__NEED_CDP_ENTER__' : null) }};
}})()"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": js,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP type_focused_dom_element returned no value".to_string())?;
    let mut parsed: DomActionResult =
        serde_json::from_value(val).map_err(|e| format!("Failed decoding CDP focused type result: {e}"))?;
    if parsed.ok {
        if parsed.error.as_deref() == Some("__NEED_CDP_ENTER__") {
            parsed.error = None;
            let _ = press_dom_key(binding, "enter").await;
        }
        Ok(parsed)
    } else {
        Err(parsed
            .error
            .unwrap_or_else(|| "Failed typing into focused DOM element".to_string()))
    }
}

/// Select an option on a visible `<select>` DOM element by visible text or value (fires input + change).
pub async fn select_dom_option(
    binding: &ScopedTabBinding,
    dom_id: usize,
    option_text: &str,
) -> Result<DomActionResult, String> {
    if dom_id == 0 {
        return Err("dom_id must be >= 1".to_string());
    }
    let opt_json = serde_json::to_string(option_text.trim()).map_err(|e| e.to_string())?;
    let expected_origin = serde_json::to_string(&binding.origin).map_err(|e| e.to_string())?;
    let js = format!(
        r#"(() => {{
  const expOrigin = {expected_origin};
  if (expOrigin && location.origin !== expOrigin) return {{ ok: false, error: 'Origin drift detected before DOM select' }};
  {FIND_NN_EL_JS}
  const el = findNnEl({dom_id});
  if (!el) return {{ ok: false, error: 'Element D{dom_id} not found in live DOM' }};
  if ((el.tagName || '').toLowerCase() !== 'select') return {{ ok: false, error: 'Element D{dom_id} is not a <select>' }};
  const want = {opt_json}.toLowerCase();
  const opts = Array.from(el.options || []);
  const match = opts.find(o => (o.text || '').trim().toLowerCase() === want || (o.value || '').trim().toLowerCase() === want)
    || opts.find(o => (o.text || '').trim().toLowerCase().includes(want));
  if (!match) return {{ ok: false, error: 'Option ' + {opt_json} + ' not found in select D{dom_id}' }};
  el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
  const r = el.getBoundingClientRect();
  const dpr = Number(window.devicePixelRatio || 1) || 1;
  const chromeTop = Math.max(0, Math.round((window.outerHeight || window.innerHeight) - window.innerHeight));
  const sx = Math.round(((window.screenX || 0) + r.left + r.width / 2) * dpr);
  const sy = Math.round(((window.screenY || 0) + chromeTop + r.top + r.height / 2) * dpr);
  el.value = match.value;
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return {{ ok: true, label: (match.text || match.value || '').trim(), tag: 'select', screen_x: sx, screen_y: sy, value_len: el.value.length, error: null }};
}})()"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": js,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP select_dom_option returned no value".to_string())?;
    let parsed: DomActionResult =
        serde_json::from_value(val).map_err(|e| format!("Failed decoding CDP select result: {e}"))?;
    if parsed.ok {
        Ok(parsed)
    } else {
        Err(parsed
            .error
            .unwrap_or_else(|| format!("Failed selecting option on D{dom_id}")))
    }
}

/// Dispatch a real HTML5 drag-and-drop sequence (`dragstart` -> `dragenter` -> `dragover` -> `drop` -> `dragend`)
/// with a shared `DataTransfer` object between two tagged DOM elements (`from_id` -> `to_id`),
/// atomically verifying `expectedOrigin` inside the tab before dispatching.
pub async fn drag_dom_element(
    binding: &ScopedTabBinding,
    from_id: usize,
    to_id: usize,
) -> Result<DomActionResult, String> {
    let origin_json = serde_json::to_string(&binding.origin).unwrap_or_else(|_| "\"\"".into());
    let expr = format!(
        r#"((fromId, toId, expectedOrigin) => {{
  if (expectedOrigin && location.origin !== expectedOrigin) return {{ ok: false, error: 'Origin drift detected before DOM drag' }};
  {FIND_NN_EL_JS}
  const src = findNnEl(fromId);
  const dst = findNnEl(toId);
  if (!src) return {{ ok: false, error: 'Source DOM element D' + fromId + ' not found' }};
  if (!dst) return {{ ok: false, error: 'Target DOM element D' + toId + ' not found' }};
  if (dst.contains(src)) return {{ ok: false, error: 'D' + fromId + ' is ALREADY inside D' + toId + '. Proceed to the next step (e.g. click D' + fromId + ').' }};
  const dt = new DataTransfer();
  const makeEv = (type) => new DragEvent(type, {{ bubbles: true, cancelable: true, dataTransfer: dt }});
  src.dispatchEvent(makeEv('dragstart'));
  dst.dispatchEvent(makeEv('dragenter'));
  dst.dispatchEvent(makeEv('dragover'));
  dst.dispatchEvent(makeEv('drop'));
  src.dispatchEvent(makeEv('dragend'));
  const r = dst.getBoundingClientRect();
  const dpr = Number(window.devicePixelRatio || 1) || 1;
  const sx = Math.round(((window.screenX || 0) + r.left + r.width / 2) * dpr);
  const sy = Math.round(((window.screenY || 0) + Math.max(0, (window.outerHeight || window.innerHeight) - window.innerHeight) + r.top + r.height / 2) * dpr);
  const sLbl = (src.getAttribute('aria-label') || src.innerText || src.tagName || '').replace(/\s+/g, ' ').trim().slice(0, 40);
  const dLbl = (dst.getAttribute('aria-label') || dst.innerText || dst.tagName || '').replace(/\s+/g, ' ').trim().slice(0, 40);
  return {{ ok: true, label: sLbl + ' -> ' + dLbl, tag: (src.tagName || '').toLowerCase(), screen_x: sx, screen_y: sy, value_len: 0 }};
}})({from_id}, {to_id}, {origin_json})"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": expr,
            "returnByValue": true,
            "userGesture": true,
            "awaitPromise": false
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP drag_dom_element returned no value".to_string())?;
    let parsed: DomActionResult =
        serde_json::from_value(val).map_err(|e| format!("Failed decoding CDP drag result: {e}"))?;
    if parsed.ok {
        Ok(parsed)
    } else {
        Err(parsed
            .error
            .unwrap_or_else(|| format!("Failed dragging D{from_id} to D{to_id}")))
    }
}

/// Smoothly scroll the bound browser viewport (or inner scrollable SPA container for apps like
/// WhatsApp Web, Gmail, LinkedIn, Spotify, ChatGPT) via CDP with atomic origin verification.
pub async fn scroll_dom_viewport(
    binding: &ScopedTabBinding,
    direction: &str,
    amount: i32,
) -> Result<String, String> {
    let origin_json = serde_json::to_string(&binding.origin).unwrap_or_else(|_| "\"\"".into());
    let px = (amount.abs().clamp(1, 20) * 140) as i32;
    let (dx, dy) = match direction.trim().to_lowercase().as_str() {
        "up" => (0, -px),
        "left" => (-px, 0),
        "right" => (px, 0),
        _ => (0, px),
    };
    let expr = format!(
        r#"((dx, dy, expectedOrigin) => {{
  if (expectedOrigin && location.origin !== expectedOrigin) return {{ ok: false, error: 'Origin drift detected before scroll' }};
  const beforeY = Math.round(window.scrollY || document.documentElement.scrollTop || 0);
  window.scrollBy({{ left: dx, top: dy, behavior: 'instant' }});
  const afterY = Math.round(window.scrollY || document.documentElement.scrollTop || 0);
  const maxY = Math.max(0, (document.documentElement.scrollHeight || 0) - window.innerHeight);
  if (afterY !== beforeY || (dy === 0 && dx !== 0)) {{
    return {{ ok: true, target: 'window', beforeY, afterY, maxY }};
  }}
  // SPA inner-scroll fallback (WhatsApp Web, LinkedIn, Gmail, Notion, Spotify, ChatGPT)
  let best = null;
  let bestArea = 0;
  for (const el of document.querySelectorAll('main, [role="main"], section, div, ul')) {{
    const sh = el.scrollHeight || 0, ch = el.clientHeight || 0;
    if (sh <= ch + 24) continue;
    const cs = getComputedStyle(el);
    if (!/(auto|scroll)/.test(cs.overflowY)) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 180 || r.height < 160 || r.bottom < 0 || r.top > window.innerHeight) continue;
    const area = r.width * r.height + (el.contains(document.activeElement) ? 200000 : 0);
    if (area > bestArea) {{ best = el; bestArea = area; }}
  }}
  if (best) {{
    const b2 = Math.round(best.scrollTop || 0);
    best.scrollBy({{ left: dx, top: dy, behavior: 'instant' }});
    const a2 = Math.round(best.scrollTop || 0);
    return {{ ok: true, target: 'container', beforeY: b2, afterY: a2, maxY: Math.max(0, best.scrollHeight - best.clientHeight) }};
  }}
  return {{ ok: true, target: 'window', beforeY, afterY, maxY }};
}})({dx}, {dy}, {origin_json})"#
    );
    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": expr,
            "returnByValue": true,
            "userGesture": true,
            "awaitPromise": false
        }),
    )
    .await?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .ok_or_else(|| "CDP scroll returned no value".to_string())?;
    if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Failed scrolling viewport")
            .to_string());
    }
    let before_y = val.get("beforeY").and_then(|v| v.as_i64()).unwrap_or(0);
    let after_y = val.get("afterY").and_then(|v| v.as_i64()).unwrap_or(0);
    let max_y = val.get("maxY").and_then(|v| v.as_i64()).unwrap_or(0);
    let tgt = val.get("target").and_then(|v| v.as_str()).unwrap_or("window");
    Ok(format!("Scrolled {direction} [{tgt}] (scrollY {before_y} -> {after_y} / {max_y})"))
}

/// Parse a key or modifier+key chord (e.g. `"Shift+n"`, `"Alt+Left"`, `"ArrowUp"`, `"Space"`, `"k"`)
/// into CDP `(modifiers_bitmask, key, code, windows_vk, printable_text)`.
/// Bitmask follows CDP `Input.dispatchKeyEvent`: Alt=1, Ctrl=2, Meta=4, Shift=8.
pub fn parse_cdp_key_spec(raw: &str) -> Result<(u32, String, String, u32, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty CDP key specification".to_string());
    }
    let parts: Vec<&str> = if trimmed == "+" {
        vec!["+"]
    } else {
        trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()).collect()
    };
    if parts.is_empty() {
        return Err(format!("Unsupported CDP key '{raw}'"));
    }
    let mut modifiers: u32 = 0;
    for &m in &parts[..parts.len() - 1] {
        match m.to_lowercase().as_str() {
            "alt" => modifiers |= 1,
            "ctrl" | "control" => modifiers |= 2,
            "meta" | "cmd" | "super" => modifiers |= 4,
            "shift" => modifiers |= 8,
            other => return Err(format!("Unsupported CDP modifier '{other}' in '{raw}'")),
        }
    }
    let base = parts[parts.len() - 1].to_lowercase();
    let shift_on = (modifiers & 8) != 0;
    let non_shift_mod = (modifiers & (1 | 2 | 4)) != 0;

    let (cdp_key, code, vk, text): (String, String, u32, Option<String>) = match base.as_str() {
        "enter" | "return" => ("Enter".into(), "Enter".into(), 13, Some("\r".into())),
        "escape" | "esc" => ("Escape".into(), "Escape".into(), 27, None),
        "tab" => ("Tab".into(), "Tab".into(), 9, None),
        "backspace" => ("Backspace".into(), "Backspace".into(), 8, None),
        "delete" | "del" => ("Delete".into(), "Delete".into(), 46, None),
        "space" | " " => (" ".into(), "Space".into(), 32, Some(" ".into())),
        "down" | "arrowdown" => ("ArrowDown".into(), "ArrowDown".into(), 40, None),
        "up" | "arrowup" => ("ArrowUp".into(), "ArrowUp".into(), 38, None),
        "left" | "arrowleft" => ("ArrowLeft".into(), "ArrowLeft".into(), 37, None),
        "right" | "arrowright" => ("ArrowRight".into(), "ArrowRight".into(), 39, None),
        "pagedown" => ("PageDown".into(), "PageDown".into(), 34, None),
        "pageup" => ("PageUp".into(), "PageUp".into(), 33, None),
        "home" => ("Home".into(), "Home".into(), 36, None),
        "end" => ("End".into(), "End".into(), 35, None),
        "." | "period" => (
            if shift_on { ">" } else { "." }.into(),
            "Period".into(),
            190,
            if non_shift_mod { None } else { Some(if shift_on { ">" } else { "." }.into()) },
        ),
        "," | "comma" => (
            if shift_on { "<" } else { "," }.into(),
            "Comma".into(),
            188,
            if non_shift_mod { None } else { Some(if shift_on { "<" } else { "," }.into()) },
        ),
        ">" => {
            modifiers |= 8;
            (">".into(), "Period".into(), 190, Some(">".into()))
        }
        "<" => {
            modifiers |= 8;
            ("<".into(), "Comma".into(), 188, Some("<".into()))
        }
        "/" | "slash" => ("/".into(), "Slash".into(), 191, if non_shift_mod { None } else { Some("/".into()) }),
        "[" => ("[".into(), "BracketLeft".into(), 219, if non_shift_mod { None } else { Some("[".into()) }),
        "]" => ("]".into(), "BracketRight".into(), 221, if non_shift_mod { None } else { Some("]".into()) }),
        "-" | "minus" => ("-".into(), "Minus".into(), 189, if non_shift_mod { None } else { Some("-".into()) }),
        "=" | "equal" => ("=".into(), "Equal".into(), 187, if non_shift_mod { None } else { Some("=".into()) }),
        "+" | "plus" => {
            modifiers |= 8;
            ("+".into(), "Equal".into(), 187, Some("+".into()))
        }
        other if other.chars().count() == 1 => {
            let ch = other.chars().next().unwrap();
            if ch.is_ascii_alphabetic() {
                let k = if shift_on {
                    ch.to_ascii_uppercase().to_string()
                } else {
                    ch.to_ascii_lowercase().to_string()
                };
                let c = format!("Key{}", ch.to_ascii_uppercase());
                let txt = if non_shift_mod { None } else { Some(k.clone()) };
                (k, c, ch.to_ascii_uppercase() as u32, txt)
            } else if ch.is_ascii_digit() {
                let k = ch.to_string();
                let c = format!("Digit{ch}");
                let txt = if non_shift_mod { None } else { Some(k.clone()) };
                (k, c, ch as u32, txt)
            } else {
                return Err(format!("Unsupported CDP key '{other}'"));
            }
        }
        other => return Err(format!("Unsupported CDP key '{other}'")),
    };
    Ok((modifiers, cdp_key, code, vk, text))
}

/// Navigate browser tab history back or forward via CDP `window.history.back()/forward()`
/// without dropping out of the fast CDP DOM loop into slow vision screenshots.
pub async fn navigate_history_cdp(
    binding: &ScopedTabBinding,
    back: bool,
) -> Result<String, String> {
    let expr = if back {
        "(() => { const before = location.href; history.back(); return { before }; })()"
    } else {
        "(() => { const before = location.href; history.forward(); return { before }; })()"
    };
    let _ = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": expr,
            "returnByValue": true,
            "awaitPromise": false,
            "userGesture": true
        }),
    )
    .await?;
    Ok(if back {
        "Navigated back via CDP history".to_string()
    } else {
        "Navigated forward via CDP history".to_string()
    })
}

/// Dispatch a clean browser-trusted CDP keyboard event (supports single keys AND modifier chords
/// such as `Shift+n`, `Shift+p`, `Alt+Left`, `Ctrl+a`, `Ctrl+f`, `ArrowUp`, `Space`, `k`, `m`, `f`).
pub async fn press_dom_key(binding: &ScopedTabBinding, key: &str) -> Result<String, String> {
    let (modifiers, cdp_key, code, vk, text) = parse_cdp_key_spec(key)?;
    let mut down_params = serde_json::json!({
        "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
        "modifiers": modifiers,
        "key": cdp_key,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "nativeVirtualKeyCode": vk
    });
    if let Some(ref txt) = text {
        if let Some(obj) = down_params.as_object_mut() {
            obj.insert("text".to_string(), serde_json::json!(txt));
            obj.insert("unmodifiedText".to_string(), serde_json::json!(txt));
        }
    }
    let _ = send_cdp_command(&binding.ws_url, "Input.dispatchKeyEvent", down_params).await?;
    let _ = send_cdp_command(
        &binding.ws_url,
        "Input.dispatchKeyEvent",
        serde_json::json!({
            "type": "keyUp",
            "modifiers": modifiers,
            "key": cdp_key,
            "code": code,
            "windowsVirtualKeyCode": vk,
            "nativeVirtualKeyCode": vk
        }),
    )
    .await?;
    let key_label = if cdp_key == " " {
        "Space".to_string()
    } else {
        cdp_key.clone()
    };
    let display_key = if modifiers == 0 {
        key_label
    } else {
        let mut mods = Vec::new();
        if (modifiers & 2) != 0 {
            mods.push("Ctrl");
        }
        if (modifiers & 1) != 0 {
            mods.push("Alt");
        }
        if (modifiers & 8) != 0 {
            mods.push("Shift");
        }
        if (modifiers & 4) != 0 {
            mods.push("Meta");
        }
        format!("{}+{key_label}", mods.join("+"))
    };
    Ok(format!("Pressed {display_key} via CDP"))
}

/// Map normalized `0..=1000` viewport coordinates into CSS logical viewport pixels `(x, y)`.
pub fn viewport_norm_to_css(snap: &BrowserPageSnapshot, nx: i32, ny: i32) -> (f64, f64) {
    let vw = snap.viewport_w.max(320) as f64;
    let vh = snap.viewport_h.max(240) as f64;
    let cx = ((nx.clamp(0, 1000) as f64) * vw / 1000.0).clamp(1.0, vw - 1.0);
    let cy = ((ny.clamp(0, 1000) as f64) * vh / 1000.0).clamp(1.0, vh - 1.0);
    (cx, cy)
}

/// Map CSS logical viewport coordinates `(cx, cy)` to physical Windows desktop pixels for AI cursor display.
pub fn viewport_css_to_physical(snap: &BrowserPageSnapshot, cx: f64, cy: f64) -> (i32, i32) {
    let dpr = snap.device_pixel_ratio.clamp(0.5, 4.0);
    let px = ((snap.screen_x as f64 + cx) * dpr).round() as i32;
    let py = ((snap.screen_y as f64 + snap.chrome_top_offset as f64 + cy) * dpr).round() as i32;
    (px, py)
}

async fn cdp_ws_step(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Result<(), String> {
    let payload = serde_json::json!({ "id": id, "method": method, "params": params }).to_string();
    ws.send(Message::Text(payload.into()))
        .await
        .map_err(|e| format!("CDP send error ({method}): {e}"))?;
    tokio::time::timeout(Duration::from_millis(1200), async {
        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| format!("CDP receive error ({method}): {e}"))?;
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = val.get("error") {
                            return Err(format!("CDP error ({method}): {err}"));
                        }
                        return Ok(());
                    }
                }
            }
        }
        Err(format!("CDP WebSocket closed during {method}"))
    })
    .await
    .map_err(|_| format!("Timed out waiting for CDP {method}"))?
}

/// Dispatch a real Chrome DevTools Protocol left-button pointer click at CSS viewport coordinates `(x, y)`
/// over ONE single loopback WebSocket session with a tight 1.5 s ceiling (fast, zero 3x WS handshake lag,
/// and never stalls 5 s if another Windows app temporarily occludes Chrome's compositor).
pub async fn cdp_pointer_click(
    binding: &ScopedTabBinding,
    x: f64,
    y: f64,
) -> Result<String, String> {
    validate_loopback_cdp_url(&binding.ws_url)?;
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_millis(1200),
        tokio_tungstenite::connect_async(&binding.ws_url),
    )
    .await
    .map_err(|_| "Timed out connecting to CDP WebSocket for pointer click".to_string())?
    .map_err(|e| format!("CDP WebSocket connect error: {e}"))?;

    let _ = cdp_ws_step(&mut ws, 1, "Page.bringToFront", serde_json::json!({})).await;
    cdp_ws_step(
        &mut ws,
        2,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mouseMoved",
            "x": x,
            "y": y,
            "button": "none",
            "buttons": 0
        }),
    )
    .await?;
    cdp_ws_step(
        &mut ws,
        3,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mousePressed",
            "x": x,
            "y": y,
            "button": "left",
            "buttons": 1,
            "clickCount": 1
        }),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    cdp_ws_step(
        &mut ws,
        4,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mouseReleased",
            "x": x,
            "y": y,
            "button": "left",
            "buttons": 0,
            "clickCount": 1
        }),
    )
    .await?;
    let _ = ws.close(None).await;
    Ok(format!("CDP pointer clicked ({:.0}, {:.0})", x, y))
}

/// Dispatch a smooth, interpolated Chrome DevTools Protocol pointer drag/stroke from `(x1, y1)` to `(x2, y2)`
/// over ONE single loopback WebSocket session (zero per-step handshake latency, atomic `Page.bringToFront` +
/// `mousePressed` -> `mouseMoved` -> `mouseReleased` for HTML5 `<canvas>`, whiteboards, diagram tools, and sliders).
pub async fn cdp_pointer_drag(
    binding: &ScopedTabBinding,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    steps: usize,
) -> Result<String, String> {
    validate_loopback_cdp_url(&binding.ws_url)?;
    let steps = steps.clamp(6, 36);
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_millis(1200),
        tokio_tungstenite::connect_async(&binding.ws_url),
    )
    .await
    .map_err(|_| "Timed out connecting to CDP WebSocket for pointer drag".to_string())?
    .map_err(|e| format!("CDP WebSocket connect error: {e}"))?;

    let mut req_id = 1u64;
    let _ = cdp_ws_step(&mut ws, req_id, "Page.bringToFront", serde_json::json!({})).await;
    req_id += 1;
    cdp_ws_step(
        &mut ws,
        req_id,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mouseMoved",
            "x": x1,
            "y": y1,
            "button": "none",
            "buttons": 0
        }),
    )
    .await?;
    req_id += 1;
    cdp_ws_step(
        &mut ws,
        req_id,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mousePressed",
            "x": x1,
            "y": y1,
            "button": "left",
            "buttons": 1,
            "clickCount": 1
        }),
    )
    .await?;
    for i in 1..=steps {
        req_id += 1;
        let t = i as f64 / steps as f64;
        let mx = x1 + (x2 - x1) * t;
        let my = y1 + (y2 - y1) * t;
        cdp_ws_step(
            &mut ws,
            req_id,
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": "mouseMoved",
                "x": mx,
                "y": my,
                "button": "left",
                "buttons": 1
            }),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    req_id += 1;
    cdp_ws_step(
        &mut ws,
        req_id,
        "Input.dispatchMouseEvent",
        serde_json::json!({
            "type": "mouseReleased",
            "x": x2,
            "y": y2,
            "button": "left",
            "buttons": 0,
            "clickCount": 1
        }),
    )
    .await?;
    let _ = ws.close(None).await;
    Ok(format!(
        "CDP pointer dragged ({:.0},{:.0}) -> ({:.0},{:.0}) in {steps} steps",
        x1, y1, x2, y2
    ))
}

/// Score and rank visible DOM interactive controls by relevance to `goal` + interactivity,
/// capping to `limit` so small 2B–7B local models stay fast and within KV memory budget.
pub fn rank_dom_controls(
    controls: &[DomInteractiveControl],
    goal: &str,
    limit: usize,
) -> Vec<DomInteractiveControl> {
    let goal_tokens: Vec<String> = super::memory::extract_keywords(goal);
    let mut scored: Vec<(i32, usize, &DomInteractiveControl)> = controls
        .iter()
        .enumerate()
        .map(|(ord, c)| {
            let lbl = c.label.to_lowercase();
            // Preserve the structural DOM priority already computed by READONLY_INSPECT_JS
            // (inModal, isSearchBox, isContentResultLink, inMain, -isFooterLegal) so generic
            // filter chips or nav links never bury primary videos/products/dismiss buttons!
            let mut score = (140i32 - (ord as i32 * 3)).max(0);
            if lbl.is_empty() {
                score -= 55;
            } else {
                score += 20;
            }
            if (c.tag == "button" || c.role == "button")
                && (lbl == "dismiss" || lbl == "close" || lbl == "not now" || lbl == "accept" || lbl == "reject" || lbl == "skip")
            {
                score += 130;
            }
            for tok in &goal_tokens {
                if lbl == *tok {
                    score += 110;
                } else if lbl.split_whitespace().any(|w| w == tok) {
                    score += 80;
                } else if lbl.contains(tok.as_str()) {
                    score += 45;
                }
            }
            if c.is_editable {
                score += 65;
            }
            // Primary content links (YouTube videos, Amazon products, GitHub issues, LinkedIn jobs)
            // have descriptive multi-word labels — boost them above short nav chips!
            if (c.tag == "a" || c.role == "link") && lbl.len() >= 18 {
                score += 65;
            }
            match c.role.as_str() {
                "textbox" | "searchbox" | "combobox" => score += 45,
                "button" | "tab" | "menuitem" => score += 20,
                "a" | "link" | "listitem" | "option" => score += 16,
                _ => {}
            }
            if c.w >= 16 && c.h >= 16 {
                score += 10;
            }
            if lbl.contains("privacy")
                || lbl.contains("terms")
                || lbl.contains("feedback")
                || lbl.contains("out of 5 stars")
                || lbl.contains("customer review")
            {
                score -= 90;
            }
            (score, ord, c)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(limit.max(1))
        .map(|(_, _, c)| c.clone())
        .collect()
}

/// Format ranked DOM controls into a tight, token-efficient table for small local models.
pub fn format_ranked_dom_table(
    snap: &BrowserPageSnapshot,
    goal: &str,
    limit: usize,
) -> String {
    let ranked = rank_dom_controls(&snap.controls, goal, limit);
    if ranked.is_empty() {
        return String::new();
    }
    let mut lines = Vec::with_capacity(ranked.len() + 1);
    if snap.active_element.is_editable && !snap.active_element.is_password {
        let label = snap.active_element.name.chars().take(64).collect::<String>();
        let value = snap.active_element.value_preview.chars().take(96).collect::<String>();
        lines.push(format!("Focused browser field {label:?}, current text {value:?}"));
    }
    for c in ranked {
        let ed = if c.is_editable {
            if c.is_password {
                " [EDITABLE]".to_string()
            } else {
                format!(" [EDITABLE VAL:{:?}]", c.value_preview)
            }
        } else {
            String::new()
        };
        let pw = if c.is_password { " [PASSWORD]" } else { "" };
        let cm = if c.is_external_commit { " [COMMIT]" } else { "" };
        let chk = match c.checked {
            Some(true) => " [CHECKED]",
            Some(false) => " [UNCHECKED]",
            None => "",
        };
        let drg = if c.draggable { " [DRAGGABLE -> use drag_dom]" } else { "" };
        let dz = if c.is_dropzone { " [DROPZONE]" } else { "" };
        let act = if c.is_active { " [ACTIVE]" } else { "" };
        let sel = if !c.options.is_empty() {
            format!(
                " [SELECTED:{:?} | OPTS:{} -> use select_dom]",
                c.selected_value.as_deref().unwrap_or(""),
                c.options.join("|")
            )
        } else {
            String::new()
        };
        let sld = match c.slider_info.as_deref() {
            Some(info) if !info.is_empty() => format!(" [SLIDER:{info} -> use set_dom_slider]"),
            _ => String::new(),
        };
        let lbl = if c.label.is_empty() {
            c.tag.as_str()
        } else {
            c.label.as_str()
        };
        let bf = if c.below_fold { " [BELOW_FOLD]" } else { "" };
        let fu = if c.is_file_input { " [FILE_UPLOAD -> use upload_approved_file]" } else { "" };
        lines.push(format!("D{}: \"{lbl}\" ({}){ed}{pw}{cm}{chk}{act}{bf}{drg}{dz}{sel}{sld}{fu}", c.index, c.role));
    }
    if snap.off_viewport_goal_matches > 0 {
        lines.push(format!(
            "NOTE: {} additional matching control(s) exist outside the current viewport (of {} total interactive controls) — scroll down/up if your target is not listed above.",
            snap.off_viewport_goal_matches,
            snap.total_interactive_count.max(snap.controls.len())
        ));
    }
    lines.join("\n")
}

/// Playwright-style DOM Actionability Report (S10–S11): verifies that a freshly resolved element
/// is attached, visible, bounding-box stable across animation frames, enabled, not inert,
/// editable (when required), and unobstructed at its hit point (`elementFromPoint`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DomActionabilityReport {
    pub attached: bool,
    pub visible: bool,
    pub stable: bool,
    pub enabled: bool,
    pub editable: bool,
    pub not_inert: bool,
    pub receives_events: bool,
    pub actionable: bool,
    pub tag: String,
    pub label: String,
    pub cx: i32,
    pub cy: i32,
}

/// Perform a single fresh DOM locator resolution + Playwright-style actionability check
/// over loopback CDP using CSS selector or visible accessible text/label.
pub async fn check_dom_actionability(
    binding: &ScopedTabBinding,
    selector_or_label: &str,
    require_editable: bool,
) -> Result<DomActionabilityReport, String> {
    let needle_json = serde_json::to_string(selector_or_label).unwrap_or_else(|_| "\"\"".into());
    let req_ed = if require_editable { "true" } else { "false" };
    let expr = format!(
        r#"(async () => {{
            const needle = {needle_json};
            const reqEd = {req_ed};
            let el = null;
            try {{ if (needle.startsWith('#') || needle.startsWith('.') || needle.includes('[')) el = document.querySelector(needle); }} catch (_) {{}}
            if (!el) {{
                const low = needle.trim().toLowerCase();
                const cands = Array.from(document.querySelectorAll('button,a,input,select,textarea,[role="button"],[role="textbox"],[role="menuitem"]'));
                el = cands.find(e => {{
                    const txt = (e.innerText || e.textContent || e.getAttribute('aria-label') || e.getAttribute('placeholder') || e.id || '').trim().toLowerCase();
                    return txt === low || (low.length >= 3 && txt.includes(low));
                }}) || null;
            }}
            if (!el || !el.isConnected) return JSON.stringify({{ attached: false, actionable: false }});
            const style = window.getComputedStyle(el);
            let r1 = el.getBoundingClientRect();
            const visible = r1.width > 0 && r1.height > 0 && style.visibility !== 'hidden' && style.display !== 'none';
            if (visible && (r1.top < 0 || r1.bottom > window.innerHeight || r1.left < 0 || r1.right > window.innerWidth)) {{
                el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
                r1 = el.getBoundingClientRect();
            }}
            await new Promise(res => requestAnimationFrame(() => requestAnimationFrame(res)));
            const r2 = el.getBoundingClientRect();
            const stable = Math.abs(r1.x - r2.x) < 1.5 && Math.abs(r1.y - r2.y) < 1.5 && Math.abs(r1.width - r2.width) < 1.5 && Math.abs(r1.height - r2.height) < 1.5;
            const notInert = !el.closest('[inert]') && !el.closest('[hidden]');
            const enabled = !el.disabled && el.getAttribute('aria-disabled') !== 'true';
            const editable = enabled && !el.readOnly && (['INPUT','TEXTAREA','SELECT'].includes(el.tagName) || el.isContentEditable);
            const cx = Math.round(r2.left + r2.width / 2);
            const cy = Math.round(r2.top + r2.height / 2);
            const hit = visible ? document.elementFromPoint(cx, cy) : null;
            const receives = !!(hit && (hit === el || el.contains(hit) || hit.contains(el)));
            const actionable = visible && stable && notInert && enabled && receives && (!reqEd || editable);
            return JSON.stringify({{
                attached: true, visible, stable, enabled, editable, not_inert: notInert,
                receives_events: receives, actionable,
                tag: el.tagName.toLowerCase(),
                label: (el.innerText || el.getAttribute('aria-label') || el.id || '').trim().slice(0, 80),
                cx, cy
            }});
        }})()"#
    );

    let res = send_cdp_command(
        &binding.ws_url,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": expr,
            "awaitPromise": true,
            "returnByValue": true
        }),
    )
    .await?;

    let raw = res
        .pointer("/result/value")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "CDP actionability check returned no JSON payload".to_string())?;
    serde_json::from_str::<DomActionabilityReport>(raw)
        .map_err(|e| format!("parse actionability report failed: {e}"))
}

/// Playwright-style auto-waiting actionability loop (replaces fixed `sleep()` calls on SPAs).
pub async fn wait_for_dom_actionable(
    binding: &ScopedTabBinding,
    selector_or_label: &str,
    require_editable: bool,
    timeout: Duration,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<DomActionabilityReport, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cancel.is_cancelled() {
            return Err("Cancelled while waiting for actionable DOM element".to_string());
        }
        match check_dom_actionability(binding, selector_or_label, require_editable).await {
            Ok(rep) if rep.actionable => return Ok(rep),
            Ok(rep) if std::time::Instant::now() >= deadline => {
                return Err(format!(
                    "DOM element '{}' not actionable before timeout (attached={}, visible={}, stable={}, enabled={}, receives_events={})",
                    selector_or_label, rep.attached, rep.visible, rep.stable, rep.enabled, rep.receives_events
                ));
            }
            Err(e) if std::time::Instant::now() >= deadline => return Err(e),
            _ => {}
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("Cancelled while waiting for actionable DOM element".to_string()),
            _ = tokio::time::sleep(Duration::from_millis(40)) => {}
        }
    }
}

async fn cdp_ws_call(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let payload = serde_json::json!({ "id": id, "method": method, "params": params }).to_string();
    ws.send(Message::Text(payload.into()))
        .await
        .map_err(|e| format!("CDP send error ({method}): {e}"))?;
    tokio::time::timeout(Duration::from_millis(1500), async {
        while let Some(msg) = ws.next().await {
            let msg = msg.map_err(|e| format!("CDP recv error ({method}): {e}"))?;
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(err) = val.get("error") {
                            return Err(format!("CDP error ({method}): {err}"));
                        }
                        return Ok(val);
                    }
                }
            }
        }
        Err(format!("CDP WebSocket closed during {method}"))
    })
    .await
    .map_err(|_| format!("Timed out waiting for CDP {method}"))?
}

/// Set an approved local file onto a `<input type="file">` control via loopback CDP `DOM.setFileInputFiles`
/// and dispatch browser `input` + `change` events (zero OS file-picker race!).
pub async fn upload_file_to_dom_input(
    binding: &ScopedTabBinding,
    dom_id: Option<usize>,
    canonical_file_path: &std::path::Path,
) -> Result<String, String> {
    validate_loopback_cdp_url(&binding.ws_url)?;
    if !canonical_file_path.is_file() {
        return Err(format!(
            "Approved upload file '{}' does not exist",
            canonical_file_path.display()
        ));
    }
    let path_str = canonical_file_path.to_string_lossy().to_string();
    let id_js = dom_id
        .map(|id| format!("String({id})"))
        .unwrap_or_else(|| "null".to_string());
    let find_expr = format!(
        r#"(() => {{
            {FIND_NN_EL_JS}
            const wantId = {id_js};
            let target = wantId ? findNnEl(wantId) : null;
            if (target && !((target.tagName || '').toLowerCase() === 'input' && (target.type || '').toLowerCase() === 'file')) {{
                if (target.tagName === 'LABEL' && target.control && (target.control.type || '').toLowerCase() === 'file') {{
                    target = target.control;
                }} else if (target.querySelector) {{
                    const inner = target.querySelector('input[type="file"]');
                    if (inner) target = inner;
                }}
            }}
            if (!target || !((target.tagName || '').toLowerCase() === 'input' && (target.type || '').toLowerCase() === 'file')) {{
                target = Array.from(document.querySelectorAll('input[type="file"]')).find(e => !e.disabled) || null;
            }}
            return target;
        }})()"#
    );

    let (mut ws, _) = tokio::time::timeout(
        Duration::from_millis(1500),
        tokio_tungstenite::connect_async(&binding.ws_url),
    )
    .await
    .map_err(|_| "Timed out connecting to CDP WebSocket for file upload".to_string())?
    .map_err(|e| format!("CDP WebSocket connect error: {e}"))?;

    let _ = cdp_ws_call(&mut ws, 1, "DOM.enable", serde_json::json!({})).await?;
    let eval_res = cdp_ws_call(
        &mut ws,
        2,
        "Runtime.evaluate",
        serde_json::json!({
            "expression": find_expr,
            "returnByValue": false
        }),
    )
    .await?;

    let obj_id = eval_res
        .pointer("/result/result/objectId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "No enabled <input type=\"file\"> element found on the active page".to_string())?
        .to_string();

    let _ = cdp_ws_call(
        &mut ws,
        3,
        "DOM.setFileInputFiles",
        serde_json::json!({
            "objectId": obj_id,
            "files": [path_str]
        }),
    )
    .await?;

    let verify_res = cdp_ws_call(
        &mut ws,
        4,
        "Runtime.callFunctionOn",
        serde_json::json!({
            "objectId": obj_id,
            "functionDeclaration": "function() { this.dispatchEvent(new Event('input', { bubbles: true })); this.dispatchEvent(new Event('change', { bubbles: true })); return this.files && this.files.length > 0 ? this.files[0].name : ''; }",
            "returnByValue": true
        }),
    )
    .await?;
    let _ = ws.close(None).await;

    let selected_name = verify_res
        .pointer("/result/result/value")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if selected_name.is_empty() {
        return Err("DOM.setFileInputFiles dispatched, but input.files remained empty".to_string());
    }
    Ok(format!("Uploaded approved file '{selected_name}' to browser file input"))
}

/// Manage Chrome CDP tabs (`new_tab`, `close_tab`, `next_tab`, `prev_tab`, `switch_tab`) over loopback HTTP.
pub async fn control_cdp_tabs(
    port: u16,
    current: Option<&ScopedTabBinding>,
    op: &str,
    target: Option<&str>,
) -> Result<(String, Option<ScopedTabBinding>), String> {
    if port == 0 {
        return Err("Chrome CDP port cannot be 0".to_string());
    }
    let norm_op = op.trim().to_lowercase();
    match norm_op.as_str() {
        "new_tab" | "new" | "open_tab" => {
            let url = target
                .map(str::trim)
                .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                .unwrap_or("https://www.google.com");
            let binding = open_tab_via_cdp(port, url).await?;
            Ok((format!("Opened new browser tab ({url})"), Some(binding)))
        }
        "close_tab" | "close" => {
            let tabs = list_local_chrome_tabs(port).await?;
            if tabs.is_empty() {
                return Err("No open Chrome CDP tabs to close".to_string());
            }
            let close_id = current
                .map(|b| b.tab_id.clone())
                .filter(|id| tabs.iter().any(|t| &t.id == id))
                .unwrap_or_else(|| tabs[0].id.clone());
            let close_title = tabs
                .iter()
                .find(|t| t.id == close_id)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            let close_url = format!("http://127.0.0.1:{port}/json/close/{close_id}");
            validate_loopback_cdp_url(&close_url)?;
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client
                .get(&close_url)
                .send()
                .await
                .map_err(|e| format!("CDP tab close failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("CDP /json/close returned HTTP {}", resp.status()));
            }
            tokio::time::sleep(Duration::from_millis(65)).await;
            let next_binding = if let Ok(rem) = list_local_chrome_tabs(port).await {
                if let Some(first) = rem.first() {
                    if let Ok(b) = bind_tab(first, 1) {
                        let _ = activate_cdp_tab(port, &b).await;
                        Some(b)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            Ok((format!("Closed browser tab '{}'", close_title), next_binding))
        }
        "next_tab" | "next" | "prev_tab" | "previous_tab" | "prev" => {
            let tabs = list_local_chrome_tabs(port).await?;
            if tabs.is_empty() {
                return Err("No open Chrome CDP tabs".to_string());
            }
            let cur_idx = current
                .and_then(|b| tabs.iter().position(|t| t.id == b.tab_id))
                .unwrap_or(0);
            let next_idx = if norm_op.starts_with("next") {
                (cur_idx + 1) % tabs.len()
            } else if cur_idx == 0 {
                tabs.len() - 1
            } else {
                cur_idx - 1
            };
            let chosen = &tabs[next_idx];
            let binding = bind_tab(chosen, 1)?;
            activate_cdp_tab(port, &binding).await?;
            Ok((
                format!("Switched to browser tab '{}' ({})", chosen.title, chosen.url),
                Some(binding),
            ))
        }
        "switch_tab" | "switch" | "focus_tab" => {
            let tabs = list_local_chrome_tabs(port).await?;
            if tabs.is_empty() {
                return Err("No open Chrome CDP tabs".to_string());
            }
            let needle = target.unwrap_or("").trim().to_lowercase();
            let chosen = if let Ok(idx1) = needle.parse::<usize>() {
                let idx0 = idx1.saturating_sub(1).min(tabs.len() - 1);
                &tabs[idx0]
            } else if !needle.is_empty() {
                tabs.iter()
                    .find(|t| {
                        t.title.to_lowercase().contains(&needle)
                            || t.url.to_lowercase().contains(&needle)
                    })
                    .ok_or_else(|| format!("No open browser tab matched '{needle}'"))?
            } else {
                &tabs[0]
            };
            let binding = bind_tab(chosen, 1)?;
            activate_cdp_tab(port, &binding).await?;
            Ok((
                format!("Switched to browser tab '{}' ({})", chosen.title, chosen.url),
                Some(binding),
            ))
        }
        other => Err(format!("Unsupported CDP tab operation '{other}'")),
    }
}
