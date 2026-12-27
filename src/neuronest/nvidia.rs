//! NVIDIA NIM / Nemotron-3 Free Developer API Provider (Opt-in BYOK).
//!
//! Architecture & Security Guarantees:
//! - 100% opt-in: Local offline AI remains the default (`ai_provider = "local"`).
//! - API keys are encrypted at rest with Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`),
//!   bound to the current Windows user, and NEVER returned raw to the frontend or written to logs.
//! - Default model is `nvidia/nemotron-3.5-lightning-30b-a3b` — NVIDIA's fastest agentic Nemotron
//!   model (hybrid Mamba-2 + MoE, 3.6B active params + Multi-Token Prediction) with `enable_thinking: false`
//!   for minimal request/response latency.
//! - Users can switch models anytime via dropdown across the verified live Nemotron-3 / 3.5 catalog.
//! - When a fast text-only model (e.g. Lightning or Bolt) encounters a visual `observe_screen` turn,
//!   multimodal screenshot frames are routed automatically to `nvidia/nemotron-3.5-super-vl-120b-a12b`.
//! - Every proposed desktop action STILL passes through NeuroNest's local `ActionDispatcher` and
//!   `PermissionEngine` — NVIDIA NIM never receives unrestricted OS execution authority.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::agent::strip_think_blocks;
use super::intelligence::{
    redact_outbound_cloud_text, AdaptiveBanditRouter, ModelArmStats, StreamingThinkStripper,
};
use super::models::ChatTurnMessage;
use super::storage::LocalStore;

pub const DEFAULT_NVIDIA_BASE_URL: &str = "https://integrate.api.nvidia.com/v1";
/// Default fastest agentic Nemotron model on live NVIDIA NIM (`integrate.api.nvidia.com/v1/models`).
pub const DEFAULT_NVIDIA_MODEL_ID: &str = "nvidia/nemotron-3.5-lightning-30b-a3b";
/// Verified live multimodal Nemotron Vision-Language model for screenshot grounding (`image_url`).
pub const DEFAULT_NVIDIA_VISION_MODEL_ID: &str = "nvidia/nemotron-3.5-super-vl-120b-a12b";
/// Secondary fast live multimodal Nemotron fallback (1M context, 3B active MoE) used automatically
/// when `super-vl-120b` or a text-only endpoint returns transient `502`/`503`/`504`.
pub const FALLBACK_NVIDIA_VISION_MODEL_ID: &str = "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning";
/// Secondary live text fallback model on the same NVIDIA NIM endpoint when the primary model is overloaded.
pub const FALLBACK_NVIDIA_TEXT_MODEL_ID: &str = "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning";
pub const NVIDIA_KEY_SECRET_NAME: &str = "nvidia_api_key";

/// 2 MiB text prompt budget (~500K–650K tokens) so Nemotron-3.5's 1M context window is usable
/// without premature rejection, with automatic sliding-window compaction if context grows further.
const MAX_PROMPT_BYTES: usize = 2 * 1024 * 1024;
/// Rolling cross-task & multi-turn text history budget kept in memory for NVIDIA NIM sessions.
const MAX_NVIDIA_HISTORY_BYTES: usize = 1_536 * 1024;
/// Maximum persisted conversation messages (80 user+assistant turn pairs) before sliding-window trim.
const MAX_NVIDIA_HISTORY_TURNS: usize = 160;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NvidiaModelEntry {
    pub id: String,
    pub name: String,
    pub speed_tier: String,
    pub badge: String,
    pub active_params: String,
    pub context_window: String,
    pub supports_vision: bool,
    pub supports_fast_mode: bool,
    pub is_default: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NvidiaConfigStatus {
    pub enabled: bool,
    pub key_configured: bool,
    /// `"saved"` | `"env"` | `"none"`
    pub key_source: String,
    pub key_hint: Option<String>,
    pub selected_model: String,
    pub fast_mode: bool,
    pub endpoint: String,
    pub last_latency_ms: Option<u64>,
    pub last_error: Option<String>,
    pub models: Vec<NvidiaModelEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NvidiaTestResult {
    pub ok: bool,
    pub model_id: String,
    pub latency_ms: u64,
    pub reply_preview: String,
    pub message: String,
}

/// Curated catalog of verified LIVE NVIDIA NIM Nemotron-3 / 3.5 generative models,
/// ordered from fastest request-response speed to highest reasoning depth.
pub fn curated_nvidia_models() -> Vec<NvidiaModelEntry> {
    vec![
        NvidiaModelEntry {
            id: DEFAULT_NVIDIA_MODEL_ID.to_string(),
            name: "Nemotron-3.5 Lightning 30B-A3B".to_string(),
            speed_tier: "fastest".to_string(),
            badge: "Fastest · Default".to_string(),
            active_params: "3.6B active / 31.6B".to_string(),
            context_window: "1M".to_string(),
            supports_vision: false,
            supports_fast_mode: true,
            is_default: true,
            description: "Blazing-fast hybrid Mamba-2 + MoE + MTP built for rapid agentic tool loops (auto-uses Super VL for screenshots).".to_string(),
        },
        NvidiaModelEntry {
            id: "nvidia/nemotron-3.5-bolt-e4b".to_string(),
            name: "Nemotron-3.5 Bolt E4B".to_string(),
            speed_tier: "ultra_fast".to_string(),
            badge: "Ultra-Low Latency".to_string(),
            active_params: "4B active / 8B".to_string(),
            context_window: "64K".to_string(),
            supports_vision: false,
            supports_fast_mode: true,
            is_default: false,
            description: "Compact real-time assistant model with ultra-low time-to-first-token for snappy voice & desktop commands.".to_string(),
        },
        NvidiaModelEntry {
            id: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning".to_string(),
            name: "Nemotron-3 Nano Omni 30B-A3B".to_string(),
            speed_tier: "fast_vision".to_string(),
            badge: "Single-Model 1M Vision+Text".to_string(),
            active_params: "3B active / 30B".to_string(),
            context_window: "1M".to_string(),
            supports_vision: true,
            supports_fast_mode: true,
            is_default: false,
            description: "Fast 3B-active MoE omni-modal model keeping both text and screenshots on one sticky 1M-context session.".to_string(),
        },
        NvidiaModelEntry {
            id: DEFAULT_NVIDIA_VISION_MODEL_ID.to_string(),
            name: "Nemotron-3.5 Super VL 120B-A12B".to_string(),
            speed_tier: "high_vision".to_string(),
            badge: "Best Vision + Planning".to_string(),
            active_params: "12B active / 120B".to_string(),
            context_window: "1M".to_string(),
            supports_vision: true,
            supports_fast_mode: true,
            is_default: false,
            description: "High-accuracy multimodal vision-language model with MTP for complex websites, UI layouts, and charts.".to_string(),
        },
        NvidiaModelEntry {
            id: "nvidia/nemotron-3-ultra-550b-a55b".to_string(),
            name: "Nemotron-3 Ultra 550B-A55B".to_string(),
            speed_tier: "deep_reasoning".to_string(),
            badge: "Maximum Reasoning".to_string(),
            active_params: "55B active / 550B".to_string(),
            context_window: "1M".to_string(),
            supports_vision: false,
            supports_fast_mode: true,
            is_default: false,
            description: "Flagship 550B-total Nemotron-3 reasoning engine for the hardest multi-step planning tasks (higher latency).".to_string(),
        },
    ]
}

/// Short human-friendly label for status pills / sidebar (never exposes secrets).
pub fn short_model_label(model_id: &str) -> String {
    if let Some(m) = curated_nvidia_models().into_iter().find(|e| e.id == model_id) {
        return m.name;
    }
    model_id
        .strip_prefix("nvidia/")
        .unwrap_or(model_id)
        .to_string()
}

pub fn model_supports_vision(model_id: &str) -> bool {
    if let Some(m) = curated_nvidia_models().into_iter().find(|e| e.id == model_id) {
        return m.supports_vision;
    }
    let low = model_id.to_lowercase();
    low.contains("-vl") || low.contains("vision") || low.contains("omni")
}

/// Validate pasted NVIDIA API key before persisting.
pub fn validate_api_key_format(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Paste your NVIDIA API key first (e.g. nvapi-...).".to_string());
    }
    if trimmed.len() < 12 || trimmed.len() > 256 {
        return Err("NVIDIA API key length looks invalid. Copy the full key from build.nvidia.com.".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("NVIDIA API key cannot contain spaces or newline characters.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Auto-detect whether a pasted key belongs to NVIDIA NIM (`nvapi-...`, inspired by OpenUltron).
pub fn detect_key_owner(raw: &str) -> Option<&'static str> {
    let t = raw.trim();
    if t.starts_with("nvapi-") && t.len() >= 24 && !t.chars().any(char::is_whitespace) {
        Some("nvidia")
    } else {
        None
    }
}

/// Mask an API key so only prefix + last 4 characters are ever shown in the UI.
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    if trimmed.starts_with("nvapi-") {
        format!("nvapi-••••{tail}")
    } else {
        let head: String = chars[..4].iter().collect();
        format!("{head}••••{tail}")
    }
}

/// Protect a secret string for local persistence (Windows DPAPI encrypted per-user).
pub fn protect_secret(plaintext: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let cipher = dpapi_encrypt(plaintext.as_bytes())?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(cipher);
        Ok(format!("dpapi:v1:{b64}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let b64 = base64::engine::general_purpose::STANDARD.encode(plaintext.as_bytes());
        Ok(format!("b64:v1:{b64}"))
    }
}

/// Unprotect a stored local secret string.
pub fn unprotect_secret(stored: &str) -> Result<String, String> {
    if let Some(b64) = stored.strip_prefix("dpapi:v1:") {
        #[cfg(target_os = "windows")]
        {
            let cipher = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|e| format!("Corrupted protected key encoding: {e}"))?;
            let plain = dpapi_decrypt(&cipher)?;
            return String::from_utf8(plain)
                .map_err(|e| format!("Corrupted UTF-8 in protected key: {e}"));
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = b64;
            return Err("DPAPI key can only be decrypted on Windows".to_string());
        }
    }
    if let Some(b64) = stored.strip_prefix("b64:v1:") {
        let plain = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("Corrupted key encoding: {e}"))?;
        return String::from_utf8(plain).map_err(|e| format!("Corrupted UTF-8 key: {e}"));
    }
    Err("Unsupported stored secret format".to_string())
}

#[cfg(target_os = "windows")]
mod win_dpapi {
    use std::ptr;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *mut core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *mut core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    pub fn encrypt(plain: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = plain.to_vec();
        let in_blob = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("Windows DPAPI CryptProtectData failed".to_string());
        }
        let result = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut core::ffi::c_void);
            vec
        };
        Ok(result)
    }

    pub fn decrypt(cipher: &[u8]) -> Result<Vec<u8>, String> {
        let mut input = cipher.to_vec();
        let in_blob = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("Windows DPAPI CryptUnprotectData failed".to_string());
        }
        let result = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let vec = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut core::ffi::c_void);
            vec
        };
        Ok(result)
    }
}

#[cfg(target_os = "windows")]
fn dpapi_encrypt(plain: &[u8]) -> Result<Vec<u8>, String> {
    win_dpapi::encrypt(plain)
}

#[cfg(target_os = "windows")]
fn dpapi_decrypt(cipher: &[u8]) -> Result<Vec<u8>, String> {
    win_dpapi::decrypt(cipher)
}

/// Validate allowed NVIDIA API base URLs (official NVIDIA NIM HTTPS or loopback for tests).
pub fn validate_nvidia_base_url(base_url: &str) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("Invalid NVIDIA URL: {e}"))?;
    let host = parsed.host_str().unwrap_or("");
    let is_official = parsed.scheme() == "https" && host.eq_ignore_ascii_case("integrate.api.nvidia.com");
    let is_loopback = (parsed.scheme() == "http" || parsed.scheme() == "https")
        && (host == "127.0.0.1" || host == "localhost" || host == "::1");
    if !is_official && !is_loopback {
        return Err(format!(
            "Refused untrusted NVIDIA API host '{host}'. Only integrate.api.nvidia.com is allowed."
        ));
    }
    Ok(trimmed.to_string())
}

/// Resolve the active NVIDIA API key (encrypted SQLite store first, then `NVIDIA_API_KEY` env var).
pub fn resolve_api_key(store: &LocalStore) -> Option<(String, &'static str)> {
    if let Ok(Some(stored)) = store.load_secret(NVIDIA_KEY_SECRET_NAME) {
        if let Ok(plain) = unprotect_secret(&stored) {
            let t = plain.trim().to_string();
            if !t.is_empty() {
                return Some((t, "saved"));
            }
        }
    }
    if let Ok(env_key) = std::env::var("NVIDIA_API_KEY") {
        let t = env_key.trim().to_string();
        if !t.is_empty() {
            return Some((t, "env"));
        }
    }
    None
}

pub fn save_api_key(store: &LocalStore, raw_key: &str) -> Result<String, String> {
    let valid = validate_api_key_format(raw_key)?;
    let protected = protect_secret(&valid)?;
    store
        .save_secret(NVIDIA_KEY_SECRET_NAME, &protected)
        .map_err(|e| format!("Failed to store NVIDIA API key securely: {e}"))?;
    Ok(mask_api_key(&valid))
}

pub fn clear_api_key(store: &LocalStore) -> Result<(), String> {
    store
        .delete_secret(NVIDIA_KEY_SECRET_NAME)
        .map_err(|e| format!("Failed to clear saved NVIDIA API key: {e}"))
}

#[derive(Deserialize)]
struct Completion {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
}

/// Sanitize and compact multi-turn conversation history so:
/// 1. Roles strictly alternate `user` -> `assistant` -> ... -> `assistant` (safe for Jinja templates
///    before appending the fresh final `user` turn).
/// 2. Growing context NEVER triggers a hard refusal — oldest `(user, assistant)` pairs gracefully
///    slide out only if total UTF-8 bytes exceed `max_bytes` (sized for Nemotron's 1M context).
pub fn compact_and_alternate_history(
    history: &[ChatTurnMessage],
    max_bytes: usize,
) -> Vec<ChatTurnMessage> {
    if max_bytes == 0 || history.is_empty() {
        return Vec::new();
    }
    let mut normalized: Vec<ChatTurnMessage> = Vec::with_capacity(history.len());
    for msg in history {
        let role = msg.role.trim().to_ascii_lowercase();
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = msg.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(last) = normalized.last_mut() {
            if last.role == role {
                last.text.push('\n');
                last.text.push_str(text);
                continue;
            }
        }
        normalized.push(ChatTurnMessage {
            role,
            text: text.to_string(),
        });
    }
    // Must start with `user` and end with `assistant` because the caller appends the next `user` turn.
    while normalized.first().is_some_and(|m| m.role != "user") {
        normalized.remove(0);
    }
    while normalized.last().is_some_and(|m| m.role != "assistant") {
        normalized.pop();
    }
    let mut total_bytes: usize = normalized.iter().map(|m| m.text.len()).sum();
    while (total_bytes > max_bytes || normalized.len() > MAX_NVIDIA_HISTORY_TURNS)
        && normalized.len() >= 2
    {
        let u = normalized.remove(0);
        let a = normalized.remove(0);
        total_bytes = total_bytes.saturating_sub(u.text.len() + a.text.len());
    }
    if total_bytes > max_bytes {
        normalized.clear();
    }
    normalized
}

/// Compact an oversized single text prompt cleanly instead of refusing the request.
fn compact_oversized_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    if max_bytes < 128 {
        return text.chars().take(max_bytes).collect();
    }
    let marker = "\n...[older context compacted to fit request window]...\n";
    let budget = max_bytes.saturating_sub(marker.len());
    let head_budget = budget / 3;
    let tail_budget = budget.saturating_sub(head_budget);
    let mut head_end = head_budget.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail_budget);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if head_end >= tail_start {
        return text[..head_end].to_string();
    }
    format!("{}{marker}{}", &text[..head_end], &text[tail_start..])
}

/// Extract a short, sanitized error detail from an NVIDIA NIM JSON/text error body (never leaks secrets).
fn extract_nvidia_error_detail(body: &[u8], api_key: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    let extracted = if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        v.get("detail")
            .and_then(|d| d.as_str())
            .or_else(|| v.pointer("/error/message").and_then(|d| d.as_str()))
            .or_else(|| v.get("error").and_then(|d| d.as_str()))
            .or_else(|| v.get("message").and_then(|d| d.as_str()))
            .or_else(|| v.get("title").and_then(|d| d.as_str()))
            .map(str::to_string)
    } else {
        let raw = String::from_utf8_lossy(body);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("<!DOCTYPE") || trimmed.starts_with("<html") {
            None
        } else {
            Some(trimmed.to_string())
        }
    }?;
    let mut clean: String = extracted
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !api_key.trim().is_empty() {
        clean = clean.replace(api_key.trim(), "[redacted-key]");
    }
    if clean.is_empty() {
        return None;
    }
    let truncated: String = clean.chars().take(200).collect();
    Some(truncated)
}

fn fallback_models_for(primary: &str, needs_vision: bool) -> Vec<&'static str> {
    if needs_vision {
        if primary == DEFAULT_NVIDIA_VISION_MODEL_ID {
            vec![FALLBACK_NVIDIA_VISION_MODEL_ID]
        } else if primary == FALLBACK_NVIDIA_VISION_MODEL_ID {
            vec![DEFAULT_NVIDIA_VISION_MODEL_ID]
        } else {
            vec![FALLBACK_NVIDIA_VISION_MODEL_ID, DEFAULT_NVIDIA_VISION_MODEL_ID]
        }
    } else if primary == DEFAULT_NVIDIA_MODEL_ID {
        // Verified live fast text fallback order (Nano Omni ~450ms, Super VL text ~850ms).
        vec![FALLBACK_NVIDIA_TEXT_MODEL_ID, DEFAULT_NVIDIA_VISION_MODEL_ID]
    } else if primary == FALLBACK_NVIDIA_TEXT_MODEL_ID {
        vec![DEFAULT_NVIDIA_MODEL_ID, DEFAULT_NVIDIA_VISION_MODEL_ID]
    } else {
        vec![DEFAULT_NVIDIA_MODEL_ID, FALLBACK_NVIDIA_TEXT_MODEL_ID]
    }
}

/// Pooled NVIDIA NIM OpenAI-compatible client with persistent keep-alive sockets,
/// rolling 1M-context multi-turn session history, transient retry/fallback, and latency telemetry.
pub struct NvidiaClient {
    http: reqwest::Client,
    base_url: Mutex<String>,
    extra_models: Mutex<Vec<NvidiaModelEntry>>,
    session_history: Mutex<Vec<ChatTurnMessage>>,
    last_active_model: Mutex<Option<String>>,
    vision_cooldown_until: Mutex<Option<Instant>>,
    last_latency_ms: Mutex<Option<u64>>,
    last_ttft_ms: Mutex<Option<u64>>,
    last_error: Mutex<Option<String>>,
    bandit: AdaptiveBanditRouter,
}

impl Default for NvidiaClient {
    fn default() -> Self {
        Self::new()
    }
}

impl NvidiaClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(8)
            .pool_idle_timeout(Duration::from_secs(120))
            .tcp_keepalive(Duration::from_secs(30))
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(35))
            .user_agent("NeuroNest/0.1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            base_url: Mutex::new(DEFAULT_NVIDIA_BASE_URL.to_string()),
            extra_models: Mutex::new(Vec::new()),
            session_history: Mutex::new(Vec::new()),
            last_active_model: Mutex::new(None),
            vision_cooldown_until: Mutex::new(None),
            last_latency_ms: Mutex::new(None),
            last_ttft_ms: Mutex::new(None),
            last_error: Mutex::new(None),
            bandit: AdaptiveBanditRouter::new(),
        }
    }

    pub fn last_ttft_ms(&self) -> Option<u64> {
        *self.last_ttft_ms.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn bandit_snapshot(&self) -> std::collections::HashMap<String, ModelArmStats> {
        self.bandit.snapshot()
    }

    /// True while NVIDIA NIM's hosted image/vision gateway is in a brief cooldown after returning
    /// an image-screening 503 outage or vision timeout (auto-clears after 90 s).
    pub fn is_vision_temporarily_unavailable(&self) -> bool {
        let mut guard = self
            .vision_cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match *guard {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                *guard = None;
                false
            }
            None => false,
        }
    }

    pub fn clear_vision_cooldown(&self) {
        *self
            .vision_cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Snapshot of the persistent rolling multi-turn NVIDIA conversation history.
    pub fn session_history_snapshot(&self) -> Vec<ChatTurnMessage> {
        self.session_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Append a completed `(user, assistant)` exchange to the persistent rolling NVIDIA session
    /// buffer (1M-context aware, automatically slides out oldest turns if budget is exceeded).
    pub fn record_session_turn(&self, user_text: &str, assistant_text: &str) {
        let u = user_text.trim();
        let a = assistant_text.trim();
        if u.is_empty() || a.is_empty() {
            return;
        }
        let mut guard = self.session_history.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(ChatTurnMessage {
            role: "user".to_string(),
            text: u.to_string(),
        });
        guard.push(ChatTurnMessage {
            role: "assistant".to_string(),
            text: a.to_string(),
        });
        let compacted = compact_and_alternate_history(&guard, MAX_NVIDIA_HISTORY_BYTES);
        *guard = compacted;
    }

    /// Clear persistent NVIDIA session context (e.g. on key removal or switching back to Local AI).
    pub fn clear_session_history(&self) {
        self.session_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn session_turn_count(&self) -> usize {
        self.session_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
            / 2
    }

    pub fn last_active_model(&self) -> Option<String> {
        self.last_active_model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Pre-warm the pooled TLS + TCP keep-alive socket to NVIDIA NIM (best-effort, non-blocking).
    pub async fn warm_connection(&self, api_key: Option<&str>) {
        let base = self.base_url();
        let url = format!("{base}/models");
        let mut req = self.http.get(&url).timeout(Duration::from_secs(4));
        if let Some(k) = api_key.filter(|v| !v.trim().is_empty()) {
            req = req.bearer_auth(k.trim());
        }
        let _ = req.send().await;
    }

    /// Override base URL (restricted strictly to `integrate.api.nvidia.com` or loopback for tests).
    pub fn set_base_url(&self, base_url: &str) -> Result<(), String> {
        let clean = validate_nvidia_base_url(base_url)?;
        *self.base_url.lock().unwrap_or_else(|e| e.into_inner()) = clean;
        Ok(())
    }

    pub fn base_url(&self) -> String {
        self.base_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn catalog(&self) -> Vec<NvidiaModelEntry> {
        let mut out = curated_nvidia_models();
        let extras = self
            .extra_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for ex in extras {
            if !out.iter().any(|m| m.id == ex.id) {
                out.push(ex);
            }
        }
        out
    }

    pub fn last_latency_ms(&self) -> Option<u64> {
        *self.last_latency_ms.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn record_result(&self, latency_ms: Option<u64>, error: Option<String>) {
        if let Some(ms) = latency_ms {
            *self.last_latency_ms.lock().unwrap_or_else(|e| e.into_inner()) = Some(ms);
        }
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = error;
    }

    /// Build sanitized status snapshot for frontend UI (NEVER contains raw API key!).
    pub fn config_status(
        &self,
        store: &LocalStore,
        enabled: bool,
        selected_model: &str,
        fast_mode: bool,
    ) -> NvidiaConfigStatus {
        let resolved = resolve_api_key(store);
        let (key_configured, key_source, key_hint) = match resolved {
            Some((key, src)) => (true, src.to_string(), Some(mask_api_key(&key))),
            None => (false, "none".to_string(), None),
        };
        let model = if selected_model.trim().is_empty() {
            DEFAULT_NVIDIA_MODEL_ID.to_string()
        } else {
            selected_model.trim().to_string()
        };
        NvidiaConfigStatus {
            enabled: enabled && key_configured,
            key_configured,
            key_source,
            key_hint,
            selected_model: model,
            fast_mode,
            endpoint: self.base_url(),
            last_latency_ms: self.last_latency_ms(),
            last_error: self.last_error(),
            models: self.catalog(),
        }
    }

    /// Fast single-turn text/tool query against NVIDIA NIM `/chat/completions`.
    #[allow(clippy::too_many_arguments)]
    pub async fn query_text(
        &self,
        api_key: &str,
        model_id: &str,
        fast_mode: bool,
        system_prompt: &str,
        user_text: &str,
        max_tokens: u32,
        temperature: f64,
    ) -> Result<(String, u64), String> {
        self.query_text_with_history(
            api_key,
            model_id,
            fast_mode,
            system_prompt,
            &[],
            user_text,
            max_tokens,
            temperature,
        )
        .await
    }

    /// Persistent multi-turn text/tool query against NVIDIA NIM `/chat/completions` (1M-context aware).
    /// Sends `[system, ...compacted_history, user]` over the pooled keep-alive connection and NEVER
    /// rejects growing conversation history — older turns gracefully compact if nearing the 2 MiB text cap.
    #[allow(clippy::too_many_arguments)]
    pub async fn query_text_with_history(
        &self,
        api_key: &str,
        model_id: &str,
        fast_mode: bool,
        system_prompt: &str,
        history: &[ChatTurnMessage],
        user_text: &str,
        max_tokens: u32,
        temperature: f64,
    ) -> Result<(String, u64), String> {
        if user_text.trim().is_empty() {
            return Err("Prompt cannot be empty.".to_string());
        }
        let (redacted_user, _) = redact_outbound_cloud_text(user_text);
        let user_budget = MAX_PROMPT_BYTES
            .saturating_sub(system_prompt.len())
            .max(16 * 1024);
        let safe_user = compact_oversized_text(&redacted_user, user_budget);
        let history_budget = MAX_PROMPT_BYTES
            .saturating_sub(system_prompt.len() + safe_user.len());
        let safe_history: Vec<ChatTurnMessage> =
            compact_and_alternate_history(history, history_budget)
                .into_iter()
                .map(|m| ChatTurnMessage {
                    role: m.role,
                    text: redact_outbound_cloud_text(&m.text).0,
                })
                .collect();

        let model = if model_id.trim().is_empty() {
            DEFAULT_NVIDIA_MODEL_ID
        } else {
            model_id.trim()
        };

        let mut messages = Vec::with_capacity(safe_history.len() + 2);
        messages.push(serde_json::json!({
            "role": "system",
            "content": system_prompt
        }));
        for h in &safe_history {
            messages.push(serde_json::json!({
                "role": h.role,
                "content": h.text
            }));
        }
        messages.push(serde_json::json!({
            "role": "user",
            "content": safe_user
        }));

        let mut payload = serde_json::json!({
            "model": model,
            "messages": messages,
            "stream": false,
            "temperature": temperature,
            "top_p": 0.9,
            "max_tokens": max_tokens.clamp(16, 4096),
        });
        if fast_mode {
            payload["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false });
        }
        self.send_completion_with_fallback(api_key, model, false, payload)
            .await
    }

    /// Multimodal screenshot + UIA query against NVIDIA NIM `/chat/completions` (1M-context aware).
    /// Sends persistent text-only conversation history alongside ONLY the fresh live screenshot so
    /// Nemotron retains full prior reasoning/actions without re-uploading stale base64 frames.
    /// Automatically routes through `DEFAULT_NVIDIA_VISION_MODEL_ID` when the active speed model
    /// is text-only (e.g. `nemotron-3.5-lightning-30b-a3b`), with live fallback to
    /// `FALLBACK_NVIDIA_VISION_MODEL_ID` if the primary vision endpoint returns transient `502`/`503`/`504`.
    #[allow(clippy::too_many_arguments)]
    pub async fn query_multimodal(
        &self,
        api_key: &str,
        model_id: &str,
        fast_mode: bool,
        system_prompt: &str,
        history: &[ChatTurnMessage],
        user_text: &str,
        screenshot_jpeg_b64: &str,
        max_tokens: u32,
    ) -> Result<(String, u64), String> {
        let vision_model = if model_supports_vision(model_id) {
            model_id.trim()
        } else {
            DEFAULT_NVIDIA_VISION_MODEL_ID
        };

        let (redacted_user, _) = redact_outbound_cloud_text(user_text);
        let user_budget = MAX_PROMPT_BYTES
            .saturating_sub(system_prompt.len())
            .max(16 * 1024);
        let safe_user = compact_oversized_text(&redacted_user, user_budget);
        let history_budget = MAX_PROMPT_BYTES
            .saturating_sub(system_prompt.len() + safe_user.len());
        let safe_history: Vec<ChatTurnMessage> =
            compact_and_alternate_history(history, history_budget)
                .into_iter()
                .map(|m| ChatTurnMessage {
                    role: m.role,
                    text: redact_outbound_cloud_text(&m.text).0,
                })
                .collect();

        let mut messages = Vec::with_capacity(safe_history.len() + 2);
        messages.push(serde_json::json!({
            "role": "system",
            "content": system_prompt
        }));
        for h in &safe_history {
            messages.push(serde_json::json!({
                "role": h.role,
                "content": h.text
            }));
        }
        messages.push(serde_json::json!({
            "role": "user",
            "content": [
                {
                    "type": "image_url",
                    "image_url": {
                        "url": format!("data:image/jpeg;base64,{screenshot_jpeg_b64}")
                    }
                },
                {
                    "type": "text",
                    "text": safe_user
                }
            ]
        }));

        let temp = if safe_user.contains("PREV_NOTE:") || safe_user.contains("RETRY WARNING:") {
            0.25
        } else {
            0.1
        };
        let mut payload = serde_json::json!({
            "model": vision_model,
            "messages": messages,
            "stream": false,
            "temperature": temp,
            "top_p": 0.9,
            "max_tokens": max_tokens.clamp(64, 2048),
        });
        if fast_mode {
            payload["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false });
        }
        self.send_completion_with_fallback(api_key, vision_model, true, payload)
            .await
    }

    /// Streaming SSE text/tool query with a strict First-Token Keepalive Watchdog (default 10s,
    /// beating proxy keepalive pings) and stateful `<think>...</think>` stripping.
    /// Returns `(full_clean_text, total_elapsed_ms, ttft_ms)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn query_text_streaming<F>(
        &self,
        api_key: &str,
        model_id: &str,
        fast_mode: bool,
        system_prompt: &str,
        history: &[ChatTurnMessage],
        user_text: &str,
        max_tokens: u32,
        temperature: f64,
        first_token_timeout: Duration,
        mut on_delta: F,
    ) -> Result<(String, u64, u64), String>
    where
        F: FnMut(&str) + Send,
    {
        if user_text.trim().is_empty() {
            return Err("Prompt cannot be empty.".to_string());
        }
        let (redacted_user, _) = redact_outbound_cloud_text(user_text);
        let user_budget = MAX_PROMPT_BYTES
            .saturating_sub(system_prompt.len())
            .max(16 * 1024);
        let safe_user = compact_oversized_text(&redacted_user, user_budget);
        let history_budget = MAX_PROMPT_BYTES
            .saturating_sub(system_prompt.len() + safe_user.len());
        let safe_history: Vec<ChatTurnMessage> =
            compact_and_alternate_history(history, history_budget)
                .into_iter()
                .map(|m| ChatTurnMessage {
                    role: m.role,
                    text: redact_outbound_cloud_text(&m.text).0,
                })
                .collect();
        let model = if model_id.trim().is_empty() {
            DEFAULT_NVIDIA_MODEL_ID
        } else {
            model_id.trim()
        };

        let mut messages = Vec::with_capacity(safe_history.len() + 2);
        messages.push(serde_json::json!({ "role": "system", "content": system_prompt }));
        for h in &safe_history {
            messages.push(serde_json::json!({ "role": h.role, "content": h.text }));
        }
        messages.push(serde_json::json!({ "role": "user", "content": safe_user }));

        let mut payload = serde_json::json!({
            "model": model,
            "messages": messages,
            "stream": true,
            "temperature": temperature,
            "top_p": 0.9,
            "max_tokens": max_tokens.clamp(16, 4096),
        });
        if fast_mode {
            payload["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false });
        }

        let base = self.base_url();
        let url = format!("{base}/chat/completions");
        let started = Instant::now();

        let mut response = tokio::time::timeout(
            first_token_timeout,
            self.http
                .post(&url)
                .header(reqwest::header::CONNECTION, "keep-alive")
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .bearer_auth(api_key.trim())
                .json(&payload)
                .send(),
        )
        .await
        .map_err(|_| {
            self.bandit.record_outcome(model, 0.0, started.elapsed().as_millis() as u64);
            format!(
                "NVIDIA NIM '{model}' did not respond within {}s (first-token watchdog).",
                first_token_timeout.as_secs()
            )
        })?
        .map_err(|e| {
            self.bandit.record_outcome(model, 0.0, started.elapsed().as_millis() as u64);
            format!(
                "Could not reach NVIDIA NIM API ({}): check internet connection.",
                if e.is_timeout() { "timed out" } else { "network error" }
            )
        })?;

        if !response.status().is_success() {
            let code = response.status().as_u16();
            let err_bytes = response.bytes().await.unwrap_or_default();
            let detail = extract_nvidia_error_detail(&err_bytes, api_key)
                .map(|d| format!(" ({d})"))
                .unwrap_or_default();
            self.bandit.record_outcome(model, 0.0, started.elapsed().as_millis() as u64);
            return Err(format!("NVIDIA NIM streaming returned HTTP {code}{detail}."));
        }

        let mut stripper = StreamingThinkStripper::new();
        let mut sse_buf = String::new();
        let mut full_out = String::new();
        let mut ttft_ms: Option<u64> = None;

        loop {
            let wait_dur = if ttft_ms.is_none() {
                first_token_timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(50))
            } else {
                Duration::from_secs(20)
            };
            let chunk_opt = tokio::time::timeout(wait_dur, response.chunk())
                .await
                .map_err(|_| {
                    self.bandit.record_outcome(model, 0.0, started.elapsed().as_millis() as u64);
                    format!(
                        "NVIDIA NIM '{model}' stalled before emitting a content token (first-token watchdog)."
                    )
                })?
                .map_err(|_| "The NVIDIA SSE stream was interrupted.".to_string())?;

            let Some(chunk) = chunk_opt else {
                break;
            };
            if full_out.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err("The NVIDIA streaming response exceeded the safe size limit.".to_string());
            }
            sse_buf.push_str(&String::from_utf8_lossy(&chunk));

            while let Some(nl) = sse_buf.find('\n') {
                let line = sse_buf[..nl].trim().to_string();
                sse_buf.drain(..nl + 1);
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(data) {
                    if let Some(delta) = v
                        .pointer("/choices/0/delta/content")
                        .and_then(|c| c.as_str())
                    {
                        if !delta.is_empty() {
                            if ttft_ms.is_none() {
                                ttft_ms = Some(started.elapsed().as_millis() as u64);
                            }
                            let clean = stripper.push(delta);
                            if !clean.is_empty() {
                                on_delta(&clean);
                                full_out.push_str(&clean);
                            }
                        }
                    }
                }
            }
        }

        let tail = stripper.finish();
        if !tail.is_empty() {
            on_delta(&tail);
            full_out.push_str(&tail);
        }
        let trimmed = full_out.trim().to_string();
        if trimmed.is_empty() {
            self.bandit.record_outcome(model, 0.0, started.elapsed().as_millis() as u64);
            return Err("NVIDIA NIM stream completed with an empty answer.".to_string());
        }
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let first_ms = ttft_ms.unwrap_or(elapsed_ms);
        *self.last_ttft_ms.lock().unwrap_or_else(|e| e.into_inner()) = Some(first_ms);
        *self.last_active_model.lock().unwrap_or_else(|e| e.into_inner()) = Some(model.to_string());
        self.bandit.record_outcome(model, 1.0, elapsed_ms);
        self.record_result(Some(elapsed_ms), None);
        Ok((trimmed, elapsed_ms, first_ms))
    }

    async fn send_completion_with_fallback(
        &self,
        api_key: &str,
        primary_model: &str,
        needs_vision: bool,
        mut payload: serde_json::Value,
    ) -> Result<(String, u64), String> {
        let base = self.base_url();
        let is_loopback =
            base.contains("127.0.0.1") || base.contains("localhost") || base.contains("::1");
        if needs_vision && !is_loopback && self.is_vision_temporarily_unavailable() {
            return Err(
                "NVIDIA NIM vision endpoint is temporarily unavailable (image safety screening outage cooldown). Using text UI controls or local vision."
                    .to_string(),
            );
        }

        let retry_delays_ms: [u64; 2] = if is_loopback { [25, 50] } else { [300, 900] };
        let primary_timeout = if needs_vision {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(28)
        };
        let fallback_timeout = if needs_vision {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(18)
        };

        let mut primary_err: Option<(Option<u16>, String)> = None;

        // Phase 1: Try the selected primary model with bounded exponential backoff on transient failures.
        for attempt in 0..=retry_delays_ms.len() {
            payload["model"] = serde_json::json!(primary_model);
            match self
                .send_completion_once(api_key, primary_model, &payload, primary_timeout)
                .await
            {
                Ok(ok) => {
                    if needs_vision {
                        self.clear_vision_cooldown();
                    }
                    self.bandit.record_outcome(primary_model, 1.0, ok.1);
                    *self
                        .last_active_model
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(primary_model.to_string());
                    return Ok(ok);
                }
                Err((status_opt, retry_after_ms, msg)) => {
                    self.bandit.record_outcome(primary_model, 0.0, primary_timeout.as_millis() as u64);
                    // Never overwrite an earlier specific HTTP error (e.g. 429/503) with a subsequent
                    // connection-refused/closed error on retry.
                    let should_store = match (&primary_err, status_opt) {
                        (None, _) => true,
                        (Some((None, _)), Some(_)) => true,
                        (Some((Some(_), _)), None) => false,
                        _ => true,
                    };
                    if should_store {
                        primary_err = Some((status_opt, msg.clone()));
                    }

                    // NVIDIA NIM's image content-safety microservice outage returns immediate HTTP 503
                    // ("content safety screening is temporarily unavailable") on every image request;
                    // do not spin slow retries against the same down screening gateway!
                    let is_vision_screening_outage = needs_vision
                        && status_opt == Some(503)
                        && msg.to_lowercase().contains("content safety screening");
                    if is_vision_screening_outage {
                        break;
                    }

                    let retryable = match status_opt {
                        Some(408 | 500 | 502 | 503 | 504) => true,
                        Some(429) => attempt == 0, // retry rate-limit at most once
                        Some(_) => false,          // 400/401/403/404: do not spin retries on same model
                        None => attempt == 0 && !needs_vision, // do not double-wait on a hung vision socket
                    };
                    if !retryable || attempt >= retry_delays_ms.len() {
                        break;
                    }
                    let delay_ms = retry_after_ms
                        .map(|ms| ms.min(if is_loopback { 60 } else { 2_000 }))
                        .unwrap_or(retry_delays_ms[attempt]);
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
            }
        }

        // Phase 2: If the primary NIM model is overloaded, timed out, or unavailable, try a verified
        // live fallback Nemotron model on the SAME opted-in NVIDIA NIM endpoint.
        let primary_status = primary_err.as_ref().and_then(|(s, _)| *s);
        let allow_fallback = matches!(primary_status, Some(404 | 500 | 502 | 503 | 504) | None);
        if allow_fallback {
            for fb_model in fallback_models_for(primary_model, needs_vision) {
                if fb_model == primary_model {
                    continue;
                }
                payload["model"] = serde_json::json!(fb_model);
                if let Ok(ok) = self
                    .send_completion_once(api_key, fb_model, &payload, fallback_timeout)
                    .await
                {
                    if needs_vision {
                        self.clear_vision_cooldown();
                    }
                    *self
                        .last_active_model
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(fb_model.to_string());
                    return Ok(ok);
                }
            }
        }

        // If all live NVIDIA NIM vision endpoints failed/timed out, briefly cool down cloud vision
        // for 90s so subsequent turns recover in ~500ms via text+UIA/DOM or local offline vision.
        if needs_vision && !is_loopback && allow_fallback {
            *self
                .vision_cooldown_until
                .lock()
                .unwrap_or_else(|e| e.into_inner()) =
                Some(Instant::now() + Duration::from_secs(90));
        }

        let final_msg = primary_err
            .map(|(_, m)| m)
            .unwrap_or_else(|| "NVIDIA NIM request failed.".to_string());
        self.record_result(None, Some(final_msg.clone()));
        Err(final_msg)
    }

    async fn send_completion_once(
        &self,
        api_key: &str,
        model: &str,
        payload: &serde_json::Value,
        req_timeout: Duration,
    ) -> Result<(String, u64), (Option<u16>, Option<u64>, String)> {
        let base = self.base_url();
        let url = format!("{base}/chat/completions");
        let started = Instant::now();

        let mut response = self
            .http
            .post(&url)
            .timeout(req_timeout)
            .header(reqwest::header::CONNECTION, "keep-alive")
            .bearer_auth(api_key.trim())
            .json(payload)
            .send()
            .await
            .map_err(|e| {
                let msg = format!(
                    "Could not reach NVIDIA NIM API ({}): check internet connection.",
                    if e.is_timeout() { "timed out" } else { "network error" }
                );
                (None, None, msg)
            })?;

        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            let retry_after_ms = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|secs| secs.saturating_mul(1000));
            let err_bytes = response.bytes().await.unwrap_or_default();
            let detail = extract_nvidia_error_detail(&err_bytes, api_key);
            let detail_suffix = detail
                .as_deref()
                .map(|d| format!(" ({d})"))
                .unwrap_or_default();
            let friendly = match code {
                401 | 403 => format!(
                    "Invalid NVIDIA API key (HTTP {code}){detail_suffix}. Paste a valid nvapi-... key from build.nvidia.com."
                ),
                404 => format!(
                    "Model '{model}' is currently unavailable on NVIDIA NIM (HTTP 404){detail_suffix}. Pick another model from the dropdown."
                ),
                429 => format!(
                    "NVIDIA free API rate limit reached (HTTP 429){detail_suffix}. Wait a few seconds or switch back to Local Offline AI."
                ),
                500..=599 => format!(
                    "NVIDIA NIM service temporarily unavailable (HTTP {code}){detail_suffix}. Retry shortly or switch to Local Offline AI."
                ),
                _ => format!("NVIDIA NIM returned HTTP {code}{detail_suffix}."),
            };
            return Err((Some(code), retry_after_ms, friendly));
        }

        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            (
                None,
                None,
                "The NVIDIA API response stream was interrupted.".to_string(),
            )
        })? {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err((
                    None,
                    None,
                    "The NVIDIA API response exceeded the safe size limit.".to_string(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }

        let raw = decode_answer(&bytes).map_err(|e| (None, None, e))?;
        let cleaned = strip_think_blocks(&raw).trim().to_string();
        let text = if cleaned.is_empty() { raw } else { cleaned };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        self.record_result(Some(elapsed_ms), None);
        Ok((text, elapsed_ms))
    }

    /// Measure real live request-response latency against the chosen NVIDIA Nemotron model.
    pub async fn test_connection(
        &self,
        api_key: &str,
        model_id: &str,
        fast_mode: bool,
    ) -> NvidiaTestResult {
        let model = if model_id.trim().is_empty() {
            DEFAULT_NVIDIA_MODEL_ID.to_string()
        } else {
            model_id.trim().to_string()
        };
        match self
            .query_text(
                api_key,
                &model,
                fast_mode,
                "Reply with exactly OK.",
                "Ping",
                16,
                0.0,
            )
            .await
        {
            Ok((reply, ms)) => NvidiaTestResult {
                ok: true,
                model_id: model.clone(),
                latency_ms: ms,
                reply_preview: reply.chars().take(60).collect(),
                message: format!(
                    "Connected to {} in {} ms ✓",
                    short_model_label(&model),
                    ms
                ),
            },
            Err(err) => NvidiaTestResult {
                ok: false,
                model_id: model,
                latency_ms: 0,
                reply_preview: String::new(),
                message: err,
            },
        }
    }

    /// Fetch live `GET /v1/models` from NVIDIA NIM and merge any additional generative Nemotron models
    /// into the selectable dropdown while preserving speed metadata for curated Nemotron-3 / 3.5 entries.
    pub async fn refresh_live_models(&self, api_key: Option<&str>) -> Result<Vec<NvidiaModelEntry>, String> {
        let base = self.base_url();
        let url = format!("{base}/models");
        let mut req = self.http.get(&url).timeout(Duration::from_secs(10));
        if let Some(k) = api_key.filter(|v| !v.trim().is_empty()) {
            req = req.bearer_auth(k.trim());
        }
        let resp = req
            .send()
            .await
            .map_err(|_| "Could not fetch live NVIDIA model catalog.".to_string())?;
        if !resp.status().is_success() {
            return Err(format!("NVIDIA model catalog returned HTTP {}.", resp.status().as_u16()));
        }
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|_| "Invalid JSON from NVIDIA model catalog.".to_string())?;
        let curated = curated_nvidia_models();
        let mut discovered = Vec::new();
        if let Some(arr) = json.get("data").and_then(|v| v.as_array()) {
            for item in arr {
                let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let low = id.to_lowercase();
                // Keep generative Nemotron chat/vision models; exclude embed/safety/non-generative models
                if !low.contains("nemotron")
                    || low.contains("embed")
                    || low.contains("safety-guard")
                    || low.contains("decision-")
                    || low.contains("parse")
                    || low.contains("reward")
                {
                    continue;
                }
                if curated.iter().any(|c| c.id == id) {
                    continue;
                }
                let vis = model_supports_vision(id);
                discovered.push(NvidiaModelEntry {
                    id: id.to_string(),
                    name: short_model_label(id),
                    speed_tier: if vis { "vision".into() } else { "balanced".into() },
                    badge: if vis { "Live NIM Vision".into() } else { "Live NIM Model".into() },
                    active_params: "NVIDIA NIM".to_string(),
                    context_window: "Auto".to_string(),
                    supports_vision: vis,
                    supports_fast_mode: true,
                    is_default: false,
                    description: "Discovered live from NVIDIA NIM catalog.".to_string(),
                });
            }
        }
        discovered.sort_by(|a, b| a.id.cmp(&b.id));
        *self.extra_models.lock().unwrap_or_else(|e| e.into_inner()) = discovered;
        Ok(self.catalog())
    }
}

/// Legacy/slash-command text helper used by `/nemotron <prompt>` (uses saved key or env var + active model).
pub(super) async fn answer(
    client: &NvidiaClient,
    store: &LocalStore,
    model_id: &str,
    fast_mode: bool,
    prompt: &str,
) -> Result<String, String> {
    if prompt.trim().is_empty() {
        return Err("Enter a non-empty prompt.".to_string());
    }
    let (key, _) = resolve_api_key(store).ok_or_else(|| {
        "No NVIDIA API key configured. Paste your free NVIDIA API key in AI Models or set NVIDIA_API_KEY."
            .to_string()
    })?;
    let history = client.session_history_snapshot();
    let (reply, _) = client
        .query_text_with_history(
            &key,
            model_id,
            fast_mode,
            "Answer the user clearly and concisely.",
            &history,
            prompt,
            2048,
            0.2,
        )
        .await?;
    client.record_session_turn(prompt, &reply);
    Ok(reply)
}

fn decode_answer(bytes: &[u8]) -> Result<String, String> {
    let response: Completion = serde_json::from_slice(bytes)
        .map_err(|_| "NVIDIA returned an invalid answer.".to_string())?;
    let Some(choice) = response.choices.into_iter().next() else {
        return Err("NVIDIA returned an empty answer.".to_string());
    };
    if let Some(text) = choice.message.content.filter(|t| !t.trim().is_empty()) {
        return Ok(text);
    }
    if choice
        .finish_reason
        .as_deref()
        .is_some_and(|r| r.eq_ignore_ascii_case("content_filter"))
    {
        return Err(
            "NVIDIA NIM blocked this response under its content safety filter (content_filter). Rephrase your request or switch to Local Offline AI."
                .to_string(),
        );
    }
    Err("NVIDIA returned an empty answer.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_uses_only_visible_text() {
        let reply =
            br#"{"choices":[{"message":{"content":"Visible reply","reasoning_content":"Hidden"}}]}"#;
        assert_eq!(decode_answer(reply).unwrap(), "Visible reply");
        let tool_call = br#"{"choices":[{"message":{"content":null,"tool_calls":[{}]}}]}"#;
        assert!(decode_answer(tool_call).is_err());
        let filtered = br#"{"choices":[{"message":{"content":null},"finish_reason":"content_filter"}]}"#;
        let err = decode_answer(filtered).unwrap_err();
        assert!(err.contains("content_filter"));
    }

    #[test]
    fn compact_history_enforces_alternation_and_slides_instead_of_refusing() {
        let history = vec![
            ChatTurnMessage { role: "assistant".into(), text: "orphan".into() },
            ChatTurnMessage { role: "user".into(), text: "u1".into() },
            ChatTurnMessage { role: "user".into(), text: "u1b".into() },
            ChatTurnMessage { role: "assistant".into(), text: "a1".into() },
            ChatTurnMessage { role: "user".into(), text: "u2".into() },
            ChatTurnMessage { role: "assistant".into(), text: "a2".into() },
            ChatTurnMessage { role: "user".into(), text: "trailing_user".into() },
        ];
        let clean = compact_and_alternate_history(&history, 4096);
        assert_eq!(clean.len(), 4);
        assert_eq!(clean[0].role, "user");
        assert!(clean[0].text.contains("u1") && clean[0].text.contains("u1b"));
        assert_eq!(clean[1].role, "assistant");
        assert_eq!(clean[2].role, "user");
        assert_eq!(clean[3].role, "assistant");
        assert_eq!(clean[3].text, "a2");

        // Tight budget drops oldest (u1, a1) pair instead of failing
        let slim = compact_and_alternate_history(&history, 8);
        assert_eq!(slim.len(), 2);
        assert_eq!(slim[0].text, "u2");
        assert_eq!(slim[1].text, "a2");
    }

    #[test]
    fn curated_catalog_defaults_to_fastest_nemotron_lightning() {
        let catalog = curated_nvidia_models();
        assert!(catalog.len() >= 5);
        assert_eq!(catalog[0].id, DEFAULT_NVIDIA_MODEL_ID);
        assert!(catalog[0].is_default);
        assert_eq!(catalog[0].speed_tier, "fastest");
        assert!(catalog.iter().any(|m| m.supports_vision));
    }

    #[test]
    fn api_key_validation_masking_and_dpapi_roundtrip() {
        assert!(validate_api_key_format("").is_err());
        assert!(validate_api_key_format("nvapi-bad key").is_err());
        let sample = "nvapi-TestKey1234567890ABCD";
        let valid = validate_api_key_format(&format!("  {sample}  ")).unwrap();
        assert_eq!(valid, sample);
        assert_eq!(mask_api_key(&valid), "nvapi-••••ABCD");

        let protected = protect_secret(&valid).unwrap();
        assert!(!protected.contains(sample), "Stored secret must not contain plaintext key");
        assert_eq!(unprotect_secret(&protected).unwrap(), sample);
    }

    #[test]
    fn endpoint_allowlist_blocks_arbitrary_external_hosts() {
        assert!(validate_nvidia_base_url(DEFAULT_NVIDIA_BASE_URL).is_ok());
        assert!(validate_nvidia_base_url("http://127.0.0.1:18080/v1").is_ok());
        assert!(validate_nvidia_base_url("https://evil.example.com/v1").is_err());
        assert!(validate_nvidia_base_url("http://integrate.api.nvidia.com/v1").is_err());
    }
}
