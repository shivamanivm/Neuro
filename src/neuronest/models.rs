//! Fully integrated Multimodal Local AI Runtime & GGUF/mmproj Model Management System.
//!
//! Primary local multimodal model:
//! - **Holo2-4B** (`Holo2-4B.Q4_K_S.gguf` + `Holo2-4B.mmproj-Q8_0.gguf`) — fits completely in
//!   4 GiB VRAM (RTX 3050 `-ngl 99` + GPU mmproj) with automatic CPU fallback (`-ngl 0`).
//! - Also auto-discovers extra desktop `.gguf` files and local Ollama models (`/api/tags`).
//!
//! Manages official `llama.cpp` runtime install, dual-file GGUF + mmproj download with SHA-256,
//! automatic Vulkan GPU (`-ngl 99`) → CPU (`-ngl 0`) fallback, `/health` polling, crash recovery,
//! inactivity auto-unload, and Windows Job Object kill-on-close orphan prevention.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::hardware::PerformanceProfile;

pub const MANAGED_LLAMA_PORT: u16 = 11435;
pub const MANAGED_LLAMA_BASE_URL: &str = "http://127.0.0.1:11435";
pub const MANAGED_LLAMA_V1_ENDPOINT: &str = "http://127.0.0.1:11435/v1";
pub const DEFAULT_OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";

/// Tuned generation parameters for small 2B–7B local VLMs (prevents grammar-forced truncation
/// and harsh repetition-penalty degradation while keeping JSON/batch outputs crisp).
pub const VLM_REPEAT_PENALTY: f64 = 1.05;
pub const VLM_FREQUENCY_PENALTY: f64 = 0.0;
pub const VLM_MAX_TOKENS: u32 = 220;
pub const TEXT_TOOL_MAX_TOKENS: u32 = 192;
pub const LONG_FORM_MAX_TOKENS: u32 = 1024;
pub const LLAMA_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Exclusive single local model for all NeuroNest reasoning, planning, and computer control.
/// Selected for full RTX 3050 4 GiB GPU residency (`-ngl 99` + GPU mmproj: ~31 tok/s, ~1.2s text, ~2.0s vision).
pub const HOLO_MODEL_ID: &str = "holo2-4b-q4_k_s";
pub const HOLO_MAIN_FILENAME: &str = "Holo2-4B.Q4_K_S.gguf";
pub const HOLO_MMPROJ_FILENAME: &str = "Holo2-4B.mmproj-Q8_0.gguf";
pub const HOLO_MAIN_URL: &str =
    "https://huggingface.co/mradermacher/Holo2-4B-GGUF/resolve/main/Holo2-4B.Q4_K_S.gguf";
pub const HOLO_MMPROJ_URL: &str =
    "https://huggingface.co/mradermacher/Holo2-4B-GGUF/resolve/main/Holo2-4B.mmproj-Q8_0.gguf";
pub const HOLO_MAIN_SIZE_BYTES: u64 = 2_602_099_136;
pub const HOLO_MMPROJ_SIZE_BYTES: u64 = 453_974_688;
pub const HOLO_MAIN_SHA256: &str =
    "dfe781f21f3285996da1b02a8312298103d33231ea673ae1ae97a2165694dceb";
pub const HOLO_MMPROJ_SHA256: &str =
    "ddcadf125c400c605b56a97038c89dd3de9ef70df59af8c3cee88ea732086933";
pub const HOLO_TOTAL_LAYERS: u32 = 36;

/// Parsed GPU device reported by `llama-server --list-devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VulkanDeviceInfo {
    /// Device identifier accepted by `llama-server --device`, e.g. `"Vulkan1"`.
    pub device_id: String,
    pub adapter_name: String,
    pub total_mib: u64,
    pub free_mib: u64,
    /// True for discrete dedicated-VRAM GPUs (e.g. NVIDIA RTX 3050); false for shared-RAM iGPUs.
    pub is_dedicated: bool,
}

/// CPU/GPU hybrid execution plan computed for local GGUF + mmproj execution (e.g. Holo2-4B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HybridOffloadPlan {
    pub backend_label: String,
    pub vulkan_device: Option<String>,
    pub gpu_layers: u32,
    pub offload_mmproj: bool,
    pub ctx_size: u32,
    pub threads_gen: usize,
    pub threads_batch: usize,
}

pub const LLAMA_CPP_RELEASE_TAG: &str = "b13525";
pub const LLAMA_CPP_WIN_CPU_URL: &str =
    "https://github.com/ggml-org/llama.cpp/releases/download/b13525/llama-b13525-bin-win-cpu-x64.zip";
pub const LLAMA_CPP_WIN_CPU_BYTES: u64 = 27_682_406;
pub const LLAMA_CPP_WIN_VULKAN_URL: &str =
    "https://github.com/ggml-org/llama.cpp/releases/download/b13525/llama-b13525-bin-win-vulkan-x64.zip";
pub const LLAMA_CPP_WIN_VULKAN_BYTES: u64 = 31_142_707;

fn default_provider() -> String {
    "llama_cpp".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCatalogEntry {
    pub id: String,
    pub name: String,
    pub family: String,
    pub quantization: String,
    #[serde(default = "default_provider")]
    pub provider: String,
    pub size_bytes: u64,
    pub mmproj_size_bytes: u64,
    pub min_ram_gb: u64,
    pub supports_vision: bool,
    pub license: String,
    pub download_url: String,
    pub mmproj_url: Option<String>,
    pub sha256: String,
    pub recommended_for: Vec<PerformanceProfile>,
    pub installed: bool,
    pub mmproj_installed: bool,
    pub loaded: bool,
    pub downloading: bool,
    pub download_progress: f32,
    pub local_path: Option<String>,
    pub mmproj_local_path: Option<String>,
    pub gguf_version: Option<u32>,
}

impl ModelCatalogEntry {
    pub fn total_download_bytes(&self) -> u64 {
        self.size_bytes.saturating_add(self.mmproj_size_bytes)
    }

    pub fn is_fully_ready(&self) -> bool {
        if self.supports_vision {
            self.installed && self.mmproj_installed
        } else {
            self.installed
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultimodalReadinessReport {
    pub status: String,
    pub health_ok: bool,
    pub text_probe_ok: bool,
    pub vision_probe_ok: bool,
    pub loaded_model_id: Option<String>,
    pub text_probe_ms: Option<u64>,
    pub vision_probe_ms: Option<u64>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatusInfo {
    pub runtime_installed: bool,
    pub runtime_path: Option<String>,
    pub runtime_running: bool,
    pub runtime_healthy: bool,
    pub runtime_backend: String,
    pub runtime_version: String,
    pub runtime_download_size_bytes: u64,
    pub runtime_downloading: bool,
    pub runtime_download_progress: f32,
    pub loaded_model_id: Option<String>,
    pub loaded_model_vision: bool,
    pub installed_models_count: usize,
    pub installed_vision_models_count: usize,
    pub endpoint: String,
    pub last_error: Option<String>,
    #[serde(default)]
    pub ollama_detected: bool,
    #[serde(default)]
    pub ollama_endpoint: String,
    #[serde(default)]
    pub ollama_models_count: usize,
    #[serde(default)]
    pub active_provider: String,
    #[serde(default)]
    pub last_shift_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalAiError {
    VisionModelRequired(String),
    ModelRequired(String),
    RuntimeRequired(String),
    LoadFailed(String),
    InferenceFailed(String),
    CloudUnavailable(String),
}

impl std::fmt::Display for LocalAiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocalAiError::VisionModelRequired(m)
            | LocalAiError::ModelRequired(m)
            | LocalAiError::RuntimeRequired(m)
            | LocalAiError::LoadFailed(m)
            | LocalAiError::InferenceFailed(m)
            | LocalAiError::CloudUnavailable(m) => write!(f, "{m}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatTurnMessage {
    pub role: String,
    pub text: String,
}

struct ManagedProcess {
    child: std::process::Child,
    model_id: String,
    backend: String,
    supports_vision: bool,
    #[cfg(target_os = "windows")]
    job_handle: Option<isize>,
}

impl ManagedProcess {
    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        #[cfg(target_os = "windows")]
        if let Some(h) = self.job_handle.take() {
            close_win_handle(h);
        }
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[derive(Debug, Clone)]
struct ActiveOllamaModel {
    id: String,
    name: String,
    supports_vision: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamInferenceTelemetry {
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub early_json_stop: bool,
    pub chunks_received: u32,
}

/// Extract the first syntactically complete, balanced top-level JSON action object from a streamed
/// model buffer (`{ ... }`), skipping any `<think>...</think>` section and respecting JSON string
/// quotes/escapes. Returns `None` for partial or malformed JSON (NEVER executes speculative output!).
pub fn extract_first_complete_json_object(buf: &str) -> Option<String> {
    let mut scan = buf;
    // If the model opened a `<think>` tag that hasn't closed yet, wait until `</think>` completes!
    if let Some(t_start) = scan.find("<think>") {
        if let Some(t_end_rel) = scan[t_start..].find("</think>") {
            scan = &scan[t_start + t_end_rel + "</think>".len()..];
        } else {
            return None;
        }
    }
    let bytes = scan.as_bytes();
    let mut start_idx: Option<usize> = None;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => {
                if start_idx.is_some() {
                    in_str = true;
                }
            }
            b'{' => {
                if start_idx.is_none() {
                    start_idx = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                if start_idx.is_some() {
                    depth -= 1;
                    if depth == 0 {
                        let s = start_idx.unwrap();
                        let candidate = &scan[s..=i];
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(candidate) {
                            let is_action_obj = val.get("action").is_some()
                                || val.get("actions").is_some()
                                || val.get("plan").is_some();
                            if is_action_obj {
                                return Some(candidate.to_string());
                            }
                        }
                        // Reset and keep scanning if an earlier `{...}` was non-action metadata
                        start_idx = None;
                    }
                }
            }
            _ => {}
        }
    }
    None
}

pub struct ModelManager {
    models_dir: PathBuf,
    runtime_dir: PathBuf,
    http_client: reqwest::Client,
    catalog: Mutex<Vec<ModelCatalogEntry>>,
    local_gguf_models: Mutex<Vec<ModelCatalogEntry>>,
    ollama_base_url: Mutex<String>,
    ollama_detected: AtomicBool,
    ollama_models: Mutex<Vec<ModelCatalogEntry>>,
    active_ollama: Mutex<Option<ActiveOllamaModel>>,
    last_shift_message: Mutex<Option<String>>,
    managed: Mutex<Option<ManagedProcess>>,
    last_used: Mutex<Option<Instant>>,
    load_lock: tokio::sync::Mutex<()>,
    last_error: Mutex<Option<String>>,
    runtime_downloading: AtomicBool,
    runtime_download_progress: Mutex<f32>,
    runtime_cancel: Arc<AtomicBool>,
    cancel_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    last_stream_telemetry: Mutex<Option<StreamInferenceTelemetry>>,
}

fn estimated_model_ram_mb(entry: &ModelCatalogEntry) -> u64 {
    // Include a modest allowance for the runtime and round weights up to MiB.
    entry.total_download_bytes().div_ceil(1024 * 1024) + 512
}

impl ModelManager {
    pub fn new(models_dir: PathBuf) -> Self {
        let runtime_dir = models_dir
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("runtime")
            .join("llama-cpp");
        Self::with_dirs(models_dir, runtime_dir)
    }

    pub fn with_dirs(models_dir: PathBuf, runtime_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&models_dir);
        let _ = std::fs::create_dir_all(&runtime_dir);
        let http_client = reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(4)
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let mgr = Self {
            models_dir,
            runtime_dir,
            http_client,
            catalog: Mutex::new(default_catalog()),
            local_gguf_models: Mutex::new(Vec::new()),
            ollama_base_url: Mutex::new(DEFAULT_OLLAMA_BASE_URL.to_string()),
            ollama_detected: AtomicBool::new(false),
            ollama_models: Mutex::new(Vec::new()),
            active_ollama: Mutex::new(None),
            last_shift_message: Mutex::new(None),
            managed: Mutex::new(None),
            last_used: Mutex::new(None),
            load_lock: tokio::sync::Mutex::new(()),
            last_error: Mutex::new(None),
            runtime_downloading: AtomicBool::new(false),
            runtime_download_progress: Mutex::new(0.0),
            runtime_cancel: Arc::new(AtomicBool::new(false)),
            cancel_flags: Mutex::new(HashMap::new()),
            last_stream_telemetry: Mutex::new(None),
        };
        mgr.rescan_installed_models();
        mgr
    }

    pub fn last_stream_telemetry(&self) -> Option<StreamInferenceTelemetry> {
        self.last_stream_telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    /// Re-scan `models_dir` for the primary Holo2-4B GGUF + Q8_0 mmproj files.
    /// Preserves any existing legacy `.gguf` files on disk untouched without loading or exposing them.
    pub fn rescan_installed_models(&self) {
        let mut cat = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
        for entry in cat.iter_mut() {
            let candidates = [
                self.models_dir.join(HOLO_MAIN_FILENAME),
                self.models_dir.join(format!("{}.gguf", entry.id)),
            ];
            let found_main = candidates.into_iter().find(|p| p.exists());
            if let Some(p) = found_main {
                if let Some(ver) = inspect_gguf_version(&p) {
                    entry.installed = true;
                    entry.local_path = Some(p.to_string_lossy().to_string());
                    entry.gguf_version = Some(ver);
                    if let Ok(meta) = std::fs::metadata(&p) {
                        if meta.len() > 0 {
                            entry.size_bytes = meta.len();
                        }
                    }
                } else if !entry.downloading {
                    entry.installed = false;
                    entry.local_path = None;
                    entry.gguf_version = None;
                }
            } else if !entry.downloading {
                entry.installed = false;
                entry.local_path = None;
                entry.gguf_version = None;
            }

            if entry.mmproj_url.is_some() {
                let mp_candidates = [
                    self.models_dir.join(HOLO_MMPROJ_FILENAME),
                    self.models_dir.join(format!("{}.mmproj.gguf", entry.id)),
                ];
                let found_mp = mp_candidates
                    .into_iter()
                    .find(|mp| mp.exists() && inspect_gguf_version(mp).is_some());
                if let Some(mp) = found_mp {
                    entry.mmproj_installed = true;
                    entry.mmproj_local_path = Some(mp.to_string_lossy().to_string());
                    if let Ok(meta) = std::fs::metadata(&mp) {
                        if meta.len() > 0 {
                            entry.mmproj_size_bytes = meta.len();
                        }
                    }
                } else if !entry.downloading {
                    entry.mmproj_installed = false;
                    entry.mmproj_local_path = None;
                }
            }
        }
    }

    pub fn list(&self) -> Vec<ModelCatalogEntry> {
        self.rescan_installed_models();
        let loaded = self.loaded_model_id();
        let mut items = self.catalog.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let local_extra = self
            .local_gguf_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let ollama = self
            .ollama_models
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        items.extend(local_extra);
        items.extend(ollama);
        for item in &mut items {
            item.loaded = loaded.as_deref() == Some(item.id.as_str());
        }
        items
    }

    /// Configure a custom loopback Ollama URL (defaults to `http://127.0.0.1:11434`).
    pub fn set_ollama_base_url(&self, base_url: &str) -> Result<(), String> {
        ensure_loopback_url(base_url)?;
        *self.ollama_base_url.lock().unwrap_or_else(|e| e.into_inner()) =
            base_url.trim_end_matches('/').to_string();
        Ok(())
    }

    pub fn ollama_base_url(&self) -> String {
        self.ollama_base_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_ollama_detected(&self) -> bool {
        self.ollama_detected.load(Ordering::SeqCst)
    }

    pub fn last_shift_message(&self) -> Option<String> {
        self.last_shift_message
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Auto-detect a running local Ollama instance on loopback and list every installed model
    /// via `GET /api/tags` (with automatic vision capability detection).
    pub async fn detect_ollama_models(&self) -> Vec<ModelCatalogEntry> {
        let base = self.ollama_base_url();
        if ensure_loopback_url(&base).is_err() {
            self.ollama_detected.store(false, Ordering::SeqCst);
            return Vec::new();
        }
        let tags_url = format!("{base}/api/tags");
        let resp = match self
            .http_client
            .get(&tags_url)
            .timeout(Duration::from_millis(1600))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => {
                self.ollama_detected.store(false, Ordering::SeqCst);
                self.ollama_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                return Vec::new();
            }
        };

        self.ollama_detected.store(true, Ordering::SeqCst);
        let json: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        let loaded = self.loaded_model_id();
        let mut detected = Vec::new();
        if let Some(arr) = json.get("models").and_then(|v| v.as_array()) {
            for m in arr {
                let name = m
                    .get("name")
                    .or_else(|| m.get("model"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let size_bytes = m.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let details = m.get("details");
                let family = details
                    .and_then(|d| d.get("family"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("ollama")
                    .to_string();
                let families: Vec<String> = details
                    .and_then(|d| d.get("families"))
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let quant = details
                    .and_then(|d| d.get("quantization_level"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Ollama")
                    .to_string();
                let param_size = details
                    .and_then(|d| d.get("parameter_size"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let quant_display = if param_size.is_empty() {
                    quant
                } else {
                    format!("{param_size} · {quant}")
                };
                let supports_vision = ollama_model_supports_vision(&name, &family, &families);
                let id = format!("ollama:{name}");
                let min_ram_gb = ((size_bytes / (1024 * 1024 * 1024)) + 2).max(4);
                detected.push(ModelCatalogEntry {
                    id: id.clone(),
                    name: format!("{name} (Ollama)"),
                    family,
                    quantization: quant_display,
                    provider: "ollama".to_string(),
                    size_bytes,
                    mmproj_size_bytes: 0,
                    min_ram_gb,
                    supports_vision,
                    license: "Local Ollama".to_string(),
                    download_url: String::new(),
                    mmproj_url: None,
                    sha256: "ollama-local".to_string(),
                    recommended_for: vec![
                        PerformanceProfile::Balanced,
                        PerformanceProfile::Advanced,
                        PerformanceProfile::Pro,
                    ],
                    installed: true,
                    mmproj_installed: supports_vision,
                    loaded: loaded.as_deref() == Some(id.as_str()),
                    downloading: false,
                    download_progress: 100.0,
                    local_path: Some(format!("{base}/v1")),
                    mmproj_local_path: None,
                    gguf_version: None,
                });
            }
        }
        // Sort vision-capable Ollama models first so they are easiest to pick for desktop control
        detected.sort_by(|a, b| b.supports_vision.cmp(&a.supports_vision).then(a.name.cmp(&b.name)));
        *self.ollama_models.lock().unwrap_or_else(|e| e.into_inner()) = detected.clone();
        detected
    }

    /// Scan `models_dir` for any additional locally downloaded `.gguf` files beyond the built-in Holo2-4B
    /// entry (matching sibling `*mmproj*.gguf` projectors automatically if present).
    pub fn discover_local_gguf_models(&self) -> Vec<ModelCatalogEntry> {
        let mut extras = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.models_dir) else {
            return extras;
        };
        let mut all_files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("gguf"))
                        .unwrap_or(false)
            })
            .collect();
        all_files.sort();
        let loaded = self.loaded_model_id();

        for path in &all_files {
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let low = fname.to_lowercase();
            // Skip primary built-in Holo2-4B files and standalone projector files
            if low == HOLO_MAIN_FILENAME.to_lowercase()
                || low == HOLO_MMPROJ_FILENAME.to_lowercase()
                || low == format!("{HOLO_MODEL_ID}.gguf").to_lowercase()
                || low.contains("mmproj")
            {
                continue;
            }
            let Some(ver) = inspect_gguf_version(path) else {
                continue;
            };
            let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&fname)
                .to_string();
            let stem_low = stem.to_lowercase();
            // Strip quantization suffix (-q4_k_m, .q4_k_s, -q8_0, -iq4_xs, etc.) while keeping
            // dotted version numbers intact (e.g. `qwen2.5-0.5b-instruct` != `qwen2.5-vl-3b-instruct`).
            let stem_base = [
                "-q", ".q", "-iq", ".iq", "-f16", ".f16", "-bf16", ".bf16",
            ]
            .iter()
            .filter_map(|pat| stem_low.find(pat))
            .min()
            .map(|idx| &stem_low[..idx])
            .unwrap_or(&stem_low)
            .trim_end_matches(['-', '_', '.']);
            let sibling_mmproj = all_files.iter().find(|p| {
                let n = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                n.contains("mmproj")
                    && stem_base.len() >= 4
                    && n.contains(stem_base)
                    && inspect_gguf_version(p).is_some()
            });
            let mmproj_size = sibling_mmproj
                .and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()))
                .unwrap_or(0);
            let supports_vision = sibling_mmproj.is_some();
            let id = format!("local:{stem}");
            extras.push(ModelCatalogEntry {
                id: id.clone(),
                name: format!("{stem} (Local GGUF)"),
                family: "Local GGUF".to_string(),
                quantization: format!("GGUF v{ver}"),
                provider: "llama_cpp".to_string(),
                size_bytes,
                mmproj_size_bytes: mmproj_size,
                min_ram_gb: ((size_bytes / (1024 * 1024 * 1024)) + 2).max(4),
                supports_vision,
                license: "Local File".to_string(),
                download_url: String::new(),
                mmproj_url: None,
                sha256: "local-custom".to_string(),
                recommended_for: vec![PerformanceProfile::Balanced, PerformanceProfile::Advanced],
                installed: true,
                mmproj_installed: supports_vision,
                loaded: loaded.as_deref() == Some(id.as_str()),
                downloading: false,
                download_progress: 100.0,
                local_path: Some(path.to_string_lossy().to_string()),
                mmproj_local_path: sibling_mmproj.map(|p| p.to_string_lossy().to_string()),
                gguf_version: Some(ver),
            });
        }
        *self
            .local_gguf_models
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = extras.clone();
        extras
    }

    /// Discover ALL locally available models: built-in Holo2-4B + extra desktop `.gguf` files +
    /// running local Ollama models (`/api/tags`).
    pub async fn discover_all_models(&self) -> Vec<ModelCatalogEntry> {
        self.rescan_installed_models();
        let _ = self.discover_local_gguf_models();
        let _ = self.detect_ollama_models().await;
        self.list()
    }

    pub fn loaded_model_id(&self) -> Option<String> {
        if let Some(ol) = self
            .active_ollama
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return Some(ol.id.clone());
        }
        let mut guard = self.managed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_mut() {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return Some(proc.model_id.clone());
            }
            *guard = None;
        }
        None
    }

    pub fn active_ollama_model(&self) -> Option<(String, String, bool)> {
        self.active_ollama
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|m| (m.id.clone(), m.name.clone(), m.supports_vision))
    }

    pub fn is_loaded_model_vision(&self) -> bool {
        if let Some(ol) = self
            .active_ollama
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return ol.supports_vision;
        }
        let mut guard = self.managed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_mut() {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return proc.supports_vision;
            }
            *guard = None;
        }
        false
    }

    pub fn is_managed_llama_running(&self) -> bool {
        let mut guard = self.managed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_mut() {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return true;
            }
            *guard = None;
        }
        false
    }

    pub fn managed_pid(&self) -> Option<u32> {
        let mut guard = self.managed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_mut() {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return Some(proc.child.id());
            }
            *guard = None;
        }
        None
    }

    /// True if any model is currently loaded OR ready to auto-start (Holo2-4B, local GGUF, or Ollama).
    pub fn has_any_ready_model(&self) -> bool {
        self.loaded_model_id().is_some()
            || self.select_best_installed_model().is_some()
            || !self
                .ollama_models
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
    }
}

/// Validated metadata for a trusted local `llama-server` runtime bundle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeBundleValidation {
    pub binary_path: PathBuf,
    pub binary_bytes: u64,
    pub binary_sha256: String,
    pub pe_valid: bool,
    pub thin_launcher: bool,
    pub dll_count: usize,
    pub has_vulkan_dll: bool,
    pub has_cuda_dll: bool,
}

/// Atomic active-version pointer persisted at `<runtime_dir>/active_version.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActiveRuntimePointer {
    version_dir: String,
    binary_rel: String,
    binary_sha256: String,
    release_tag: String,
    committed_at: String,
}

const MAX_RUNTIME_ARCHIVE_ENTRIES: usize = 512;
const MAX_RUNTIME_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MIN_PE_BYTES: u64 = 4096;

/// Validate a Windows PE executable header (`MZ` + `e_lfanew` + `PE\0\0` + valid machine type)
/// and companion DLL bundle WITHOUT executing the binary. Rejects 0-byte, truncated, and DLL-incomplete installs.
pub fn validate_llama_runtime_static(bin_path: &Path) -> Result<RuntimeBundleValidation, String> {
    let meta = std::fs::metadata(bin_path)
        .map_err(|e| format!("Runtime binary unreadable ({}): {e}", bin_path.display()))?;
    if !meta.is_file() {
        return Err(format!("Runtime path is not a regular file: {}", bin_path.display()));
    }
    let size = meta.len();
    if size == 0 {
        return Err(format!("Corrupt runtime binary (0 bytes): {}", bin_path.display()));
    }
    if size < MIN_PE_BYTES {
        return Err(format!(
            "Truncated runtime binary ({size} bytes < {MIN_PE_BYTES}): {}",
            bin_path.display()
        ));
    }

    #[cfg(target_os = "windows")]
    {
        let mut f = std::fs::File::open(bin_path)
            .map_err(|e| format!("Failed to open runtime binary: {e}"))?;
        let mut dos = [0u8; 64];
        f.read_exact(&mut dos)
            .map_err(|_| "Truncated DOS header in llama-server.exe".to_string())?;
        if &dos[0..2] != b"MZ" {
            return Err("Invalid PE executable: missing MZ header".to_string());
        }
        let pe_off = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
        if pe_off < 64 || pe_off + 6 > size {
            return Err(format!("Invalid/truncated PE header offset ({pe_off} vs size {size})"));
        }
        use std::io::Seek;
        f.seek(std::io::SeekFrom::Start(pe_off))
            .map_err(|e| format!("Failed to seek PE signature: {e}"))?;
        let mut pe_sig = [0u8; 6];
        f.read_exact(&mut pe_sig)
            .map_err(|_| "Truncated PE signature in llama-server.exe".to_string())?;
        if &pe_sig[0..4] != b"PE\0\0" {
            return Err("Invalid PE executable: missing PE\\0\\0 signature".to_string());
        }
        let machine = u16::from_le_bytes([pe_sig[4], pe_sig[5]]);
        if !matches!(machine, 0x8664 | 0xAA64 | 0x014C) {
            return Err(format!("Unsupported PE machine architecture: 0x{machine:04x}"));
        }
    }

    let parent = bin_path
        .parent()
        .ok_or_else(|| "Runtime binary has no parent directory".to_string())?;
    let mut dll_count = 0usize;
    let mut has_ggml = false;
    let mut has_ggml_base = false;
    let mut has_llama = false;
    let mut has_server_impl = false;
    let mut has_vulkan_dll = false;
    let mut has_cuda_dll = false;

    if let Ok(rd) = std::fs::read_dir(parent) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            if name.ends_with(".dll") && len > 1024 {
                dll_count += 1;
                if name == "ggml.dll" {
                    has_ggml = true;
                } else if name == "ggml-base.dll" {
                    has_ggml_base = true;
                } else if name == "llama.dll" {
                    has_llama = true;
                } else if name == "llama-server-impl.dll" && len >= 1024 * 1024 {
                    has_server_impl = true;
                } else if name.contains("vulkan") {
                    has_vulkan_dll = true;
                } else if name.contains("cuda") || name.contains("cublas") {
                    has_cuda_dll = true;
                }
            }
        }
    }

    // Modern llama.cpp splits llama-server into a ~10 KB PE stub + llama-server-impl.dll (~10 MB).
    let thin_launcher = size < 512 * 1024;
    #[cfg(target_os = "windows")]
    {
        if !(has_ggml && has_ggml_base && has_llama) {
            return Err(format!(
                "Incomplete llama.cpp DLL bundle in {} (ggml={has_ggml}, ggml-base={has_ggml_base}, llama={has_llama})",
                parent.display()
            ));
        }
        if thin_launcher && !has_server_impl {
            return Err(format!(
                "Thin llama-server.exe ({size} B) missing required llama-server-impl.dll in {}",
                parent.display()
            ));
        }
    }

    let binary_sha256 = sha256_file(bin_path)
        .map_err(|e| format!("Failed hashing runtime binary: {e}"))?;

    Ok(RuntimeBundleValidation {
        binary_path: bin_path.to_path_buf(),
        binary_bytes: size,
        binary_sha256,
        pe_valid: true,
        thin_launcher,
        dll_count,
        has_vulkan_dll,
        has_cuda_dll,
    })
}

/// Bounded `--version` executable probe run strictly AFTER `validate_llama_runtime_static` passes.
pub fn probe_llama_runtime_version(bin_path: &Path) -> Result<String, String> {
    let _ = validate_llama_runtime_static(bin_path)?;
    let mut cmd = std::process::Command::new(bin_path);
    if let Some(parent) = bin_path.parent() {
        cmd.current_dir(parent);
    }
    cmd.arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn runtime --version probe: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = child
                    .wait_with_output()
                    .map_err(|e| format!("Failed collecting --version output: {e}"))?;
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                if !status.success() {
                    return Err(format!(
                        "Runtime --version exited with {status}: {}",
                        combined.trim()
                    ));
                }
                let ver_line = combined
                    .lines()
                    .find(|l| l.to_lowercase().contains("version"))
                    .unwrap_or(combined.trim())
                    .trim()
                    .to_string();
                if ver_line.is_empty() {
                    return Err("Runtime --version returned empty output".to_string());
                }
                return Ok(ver_line);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Timed out waiting 6s for llama-server --version".to_string());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("Runtime --version wait error: {e}"));
            }
        }
    }
}

struct RuntimeInstallLock {
    path: PathBuf,
}

impl RuntimeInstallLock {
    fn acquire(runtime_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(runtime_dir).map_err(|e| e.to_string())?;
        let lock_path = runtime_dir.join(".install.lock");
        // Recover stale lock older than 15 minutes
        if let Ok(meta) = std::fs::metadata(&lock_path) {
            if let Ok(modified) = meta.modified() {
                if modified.elapsed().unwrap_or_default() > Duration::from_secs(900) {
                    let _ = std::fs::remove_file(&lock_path);
                }
            }
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|_| "Another runtime installation/repair is currently active".to_string())?;
        Ok(Self { path: lock_path })
    }
}

impl Drop for RuntimeInstallLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn find_valid_bin_in_dir(dir: &Path, bin_name: &str) -> Option<PathBuf> {
    let direct = dir.join(bin_name);
    if direct.is_file() && validate_llama_runtime_static(&direct).is_ok() {
        return Some(direct);
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let nested = p.join(bin_name);
                if nested.is_file() && validate_llama_runtime_static(&nested).is_ok() {
                    return Some(nested);
                }
            }
        }
    }
    None
}

impl ModelManager {
    pub fn find_llama_server(&self) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let bin_name = "llama-server.exe";
        #[cfg(not(target_os = "windows"))]
        let bin_name = "llama-server";

        // 1. Atomic committed version pointer (`active_version.json`) takes highest priority
        let ptr_path = self.runtime_dir.join("active_version.json");
        if let Ok(raw) = std::fs::read_to_string(&ptr_path) {
            if let Ok(ptr) = serde_json::from_str::<ActiveRuntimePointer>(&raw) {
                let candidate = self
                    .runtime_dir
                    .join("versions")
                    .join(&ptr.version_dir)
                    .join(&ptr.binary_rel);
                if let Ok(val) = validate_llama_runtime_static(&candidate) {
                    if val.binary_sha256.eq_ignore_ascii_case(&ptr.binary_sha256) {
                        return Some(candidate);
                    }
                }
            }
        }

        // 2. Managed root directory (strictly validated — 0-byte or DLL-broken binary is REJECTED!)
        let managed_bin = self.runtime_dir.join(bin_name);
        if managed_bin.is_file() && validate_llama_runtime_static(&managed_bin).is_ok() {
            return Some(managed_bin);
        }

        // 3. Previously committed managed version directories (automatic rollback to last known good!)
        let versions_dir = self.runtime_dir.join("versions");
        if let Ok(rd) = std::fs::read_dir(&versions_dir) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            dirs.reverse();
            for d in dirs {
                if let Some(valid) = find_valid_bin_in_dir(&d, bin_name) {
                    return Some(valid);
                }
            }
        }

        // 4. Direct nested folder under managed runtime_dir (skip transient staging-* folders!)
        if let Ok(rd) = std::fs::read_dir(&self.runtime_dir) {
            for e in rd.flatten() {
                let p = e.path();
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if p.is_dir() && name != "versions" && !name.starts_with("staging-") {
                    let nested = p.join(bin_name);
                    if nested.is_file() && validate_llama_runtime_static(&nested).is_ok() {
                        return Some(nested);
                    }
                }
            }
        }

        // 5. Trusted sibling next to installed neuronest.exe (NEVER arbitrary untrusted PATH!)
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sibling = dir.join(bin_name);
                if sibling.is_file() && validate_llama_runtime_static(&sibling).is_ok() {
                    return Some(sibling);
                }
            }
        }
        None
    }

    /// Transactionally install or repair the managed `llama-server` runtime from a local ZIP archive:
    /// extracts into an isolated `staging-<uuid>` folder, validates PE + DLL bundle + `--version` probe,
    /// moves into `versions/<tag>-<sha8>`, and atomically commits `active_version.json` while retaining
    /// any prior version as last known good. On failure, cleans ONLY its own staging folder.
    pub fn install_runtime_from_archive(
        &self,
        zip_path: &Path,
        release_tag: &str,
        run_exec_probe: bool,
    ) -> Result<RuntimeBundleValidation, String> {
        #[cfg(target_os = "windows")]
        let bin_name = "llama-server.exe";
        #[cfg(not(target_os = "windows"))]
        let bin_name = "llama-server";

        let _lock = RuntimeInstallLock::acquire(&self.runtime_dir)?;
        let stage_name = format!("staging-{}", uuid::Uuid::new_v4().simple());
        let stage_dir = self.runtime_dir.join(&stage_name);

        let result: Result<RuntimeBundleValidation, String> = (|| {
            extract_zip_safe_bounded(
                zip_path,
                &stage_dir,
                MAX_RUNTIME_ARCHIVE_ENTRIES,
                MAX_RUNTIME_UNCOMPRESSED_BYTES,
            )?;

            let staged_bin = find_valid_bin_in_dir(&stage_dir, bin_name).ok_or_else(|| {
                "Staged archive did not contain a valid PE llama-server executable + required DLL bundle".to_string()
            })?;
            let validation = validate_llama_runtime_static(&staged_bin)?;
            if run_exec_probe {
                let _ver = probe_llama_runtime_version(&staged_bin)?;
            }

            let versions_root = self.runtime_dir.join("versions");
            std::fs::create_dir_all(&versions_root).map_err(|e| e.to_string())?;
            let short_sha: String = validation.binary_sha256.chars().take(10).collect();
            let ver_folder_name = format!("{release_tag}-{short_sha}");
            let final_ver_dir = versions_root.join(&ver_folder_name);
            let rel_bin = staged_bin
                .strip_prefix(&stage_dir)
                .map_err(|e| e.to_string())?
                .to_path_buf();

            if final_ver_dir.exists() {
                // Identical hash already committed; clean staging and refresh pointer
                let _ = std::fs::remove_dir_all(&stage_dir);
            } else {
                std::fs::rename(&stage_dir, &final_ver_dir)
                    .map_err(|e| format!("Failed committing staged runtime version: {e}"))?;
            }

            let committed_bin = final_ver_dir.join(&rel_bin);
            let committed_val = validate_llama_runtime_static(&committed_bin)?;
            let pointer = ActiveRuntimePointer {
                version_dir: ver_folder_name,
                binary_rel: rel_bin.to_string_lossy().to_string(),
                binary_sha256: committed_val.binary_sha256.clone(),
                release_tag: release_tag.to_string(),
                committed_at: chrono::Utc::now().to_rfc3339(),
            };
            let ptr_tmp = self.runtime_dir.join("active_version.json.tmp");
            let ptr_final = self.runtime_dir.join("active_version.json");
            let raw = serde_json::to_string_pretty(&pointer).map_err(|e| e.to_string())?;
            std::fs::write(&ptr_tmp, raw).map_err(|e| e.to_string())?;
            if ptr_final.exists() {
                let _ = std::fs::remove_file(&ptr_final);
            }
            std::fs::rename(&ptr_tmp, &ptr_final)
                .map_err(|e| format!("Failed atomically updating active_version.json: {e}"))?;

            Ok(committed_val)
        })();

        if result.is_err() && stage_dir.exists() {
            let _ = std::fs::remove_dir_all(&stage_dir);
        }
        result
    }

    /// Return the best installed vision-capable model (preferring Holo2-4B, then local GGUF with
    /// mmproj, then any vision-capable Ollama model).
    pub fn select_best_installed_vision_model(&self) -> Option<ModelCatalogEntry> {
        let all = self.list();
        if let Some(holo) = all
            .iter()
            .find(|m| m.id == HOLO_MODEL_ID && m.supports_vision && m.is_fully_ready())
        {
            return Some(holo.clone());
        }
        all.into_iter()
            .find(|m| m.supports_vision && m.is_fully_ready())
    }

    /// Select the best installed model for reasoning & desktop control (preferring vision-capable
    /// Holo2-4B / Ollama vision models first, falling back cleanly to any installed Ollama or local GGUF model).
    pub fn select_model_within_budget(
        &self,
        budget_mb: u64,
        prefer_vision: bool,
    ) -> Option<ModelCatalogEntry> {
        let mut models = self.list();
        models.retain(|entry| {
            entry.is_fully_ready()
                && (budget_mb == 0 || estimated_model_ram_mb(entry) <= budget_mb)
        });
        // Prefer text-only models for text calls. A vision call may fall back
        // to a text model when native accessibility provides the grounding.
        models.sort_by_key(|entry| (
            entry.supports_vision != prefer_vision,
            entry.id != HOLO_MODEL_ID,
        ));
        models.into_iter().next()
    }

    pub fn select_best_installed_model(&self) -> Option<ModelCatalogEntry> {
        if let Some(v) = self.select_best_installed_vision_model() {
            return Some(v);
        }
        self.list().into_iter().find(|m| m.installed)
    }

    pub async fn check_managed_health(&self) -> bool {
        if let Some((_, _, _)) = self.active_ollama_model() {
            let base = self.ollama_base_url();
            let url = format!("{base}/api/tags");
            return matches!(
                self.http_client
                    .get(&url)
                    .timeout(Duration::from_millis(1200))
                    .send()
                    .await,
                Ok(r) if r.status().is_success()
            );
        }
        if !self.is_managed_llama_running() {
            return false;
        }
        probe_health_endpoint(MANAGED_LLAMA_BASE_URL).await == HealthState::Ok
    }

    /// Inspect managed runtime paths when `find_llama_server()` fails so callers get an
    /// explicit, actionable diagnostic instead of a silent "not installed" message.
    pub fn diagnose_runtime_issue(&self) -> Option<String> {
        #[cfg(target_os = "windows")]
        let bin_name = "llama-server.exe";
        #[cfg(not(target_os = "windows"))]
        let bin_name = "llama-server";

        let direct = self.runtime_dir.join(bin_name);
        if direct.exists() {
            if let Err(err) = validate_llama_runtime_static(&direct) {
                return Some(format!(
                    "{err}. Run Local Runtime Repair in Settings/Models to stage a clean verified runtime."
                ));
            }
        }
        let ptr_path = self.runtime_dir.join("active_version.json");
        if let Ok(raw) = std::fs::read_to_string(&ptr_path) {
            if let Ok(ptr) = serde_json::from_str::<ActiveRuntimePointer>(&raw) {
                let candidate = self
                    .runtime_dir
                    .join("versions")
                    .join(&ptr.version_dir)
                    .join(&ptr.binary_rel);
                if let Err(err) = validate_llama_runtime_static(&candidate) {
                    return Some(format!(
                        "Active runtime pointer '{}' failed validation: {err}. Run Local Runtime Repair.",
                        ptr.version_dir
                    ));
                }
            }
        }
        None
    }

    /// Query `/v1/models` on the active managed loopback runtime to confirm the model
    /// is actually registered (beyond `/health` process readiness).
    pub async fn probe_loaded_model_id(&self) -> Result<String, String> {
        let url = format!("{}/models", MANAGED_LLAMA_V1_ENDPOINT.trim_end_matches('/'));
        let resp = self
            .http_client
            .get(&url)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .map_err(|e| format!("Failed querying /v1/models: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("/v1/models returned HTTP {}", resp.status()));
        }
        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid /v1/models JSON: {e}"))?;
        let id = json["data"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|item| item["id"].as_str())
            .or_else(|| json["models"].as_array().and_then(|a| a.first()).and_then(|m| m["name"].as_str()))
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            return Err("/v1/models returned empty model list".to_string());
        }
        Ok(id)
    }

    pub async fn runtime_status(&self, prefer_gpu: bool) -> RuntimeStatusInfo {
        let models = self.list();
        let installed_models_count = models.iter().filter(|m| m.installed).count();
        let installed_vision_models_count = models
            .iter()
            .filter(|m| m.supports_vision && m.is_fully_ready())
            .count();
        let ollama_models_count = models.iter().filter(|m| m.provider == "ollama").count();
        let bin = self.find_llama_server();
        let active_ol = self.active_ollama_model();
        let running = active_ol.is_some() || self.is_managed_llama_running();
        let healthy = if running {
            self.check_managed_health().await
        } else {
            false
        };
        let (backend, loaded_vision, active_provider, active_endpoint) =
            if let Some((_, _, ol_vis)) = active_ol {
                (
                    "ollama".to_string(),
                    ol_vis,
                    "ollama".to_string(),
                    format!("{}/v1", self.ollama_base_url()),
                )
            } else {
                let guard = self.managed.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(p) = guard.as_ref() {
                    (
                        p.backend.clone(),
                        p.supports_vision,
                        "llama_cpp".to_string(),
                        MANAGED_LLAMA_V1_ENDPOINT.to_string(),
                    )
                } else if prefer_gpu {
                    (
                        "vulkan".to_string(),
                        false,
                        "none".to_string(),
                        MANAGED_LLAMA_V1_ENDPOINT.to_string(),
                    )
                } else {
                    (
                        "cpu".to_string(),
                        false,
                        "none".to_string(),
                        MANAGED_LLAMA_V1_ENDPOINT.to_string(),
                    )
                }
            };
        RuntimeStatusInfo {
            runtime_installed: bin.is_some() || self.is_ollama_detected(),
            runtime_path: bin.as_ref().map(|p| p.to_string_lossy().to_string()),
            runtime_running: running,
            runtime_healthy: healthy,
            runtime_backend: backend,
            runtime_version: LLAMA_CPP_RELEASE_TAG.to_string(),
            runtime_download_size_bytes: if prefer_gpu {
                LLAMA_CPP_WIN_VULKAN_BYTES
            } else {
                LLAMA_CPP_WIN_CPU_BYTES
            },
            runtime_downloading: self.runtime_downloading.load(Ordering::SeqCst),
            runtime_download_progress: *self
                .runtime_download_progress
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            loaded_model_id: self.loaded_model_id(),
            loaded_model_vision: loaded_vision,
            installed_models_count,
            installed_vision_models_count,
            endpoint: active_endpoint,
            last_error: self
                .last_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .or_else(|| {
                    if bin.is_none() {
                        self.diagnose_runtime_issue()
                    } else {
                        None
                    }
                }),
            ollama_detected: self.is_ollama_detected(),
            ollama_endpoint: self.ollama_base_url(),
            ollama_models_count,
            active_provider,
            last_shift_message: self.last_shift_message(),
        }
    }

    pub fn cancel_runtime_install(&self) {
        self.runtime_cancel.store(true, Ordering::SeqCst);
    }

    pub async fn install_runtime<F>(
        &self,
        prefer_gpu: bool,
        mut on_progress: F,
    ) -> Result<PathBuf, String>
    where
        F: FnMut(f32) + Send,
    {
        if let Some(existing) = self.find_llama_server() {
            if probe_llama_runtime_version(&existing).is_ok() {
                return Ok(existing);
            }
        }
        if self.runtime_downloading.swap(true, Ordering::SeqCst) {
            return Err("Runtime download is already in progress".to_string());
        }
        self.runtime_cancel.store(false, Ordering::SeqCst);
        *self
            .runtime_download_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = 0.0;

        let (url, est_bytes) = if prefer_gpu {
            (LLAMA_CPP_WIN_VULKAN_URL, LLAMA_CPP_WIN_VULKAN_BYTES)
        } else {
            (LLAMA_CPP_WIN_CPU_URL, LLAMA_CPP_WIN_CPU_BYTES)
        };

        let _ = std::fs::create_dir_all(&self.runtime_dir);
        let zip_tmp = self.runtime_dir.join("llama-runtime.zip.part");

        let res: Result<PathBuf, String> = async {
            let client = reqwest::Client::builder()
                .user_agent("NeuroNest/0.1.0")
                .timeout(Duration::from_secs(300))
                .build()
                .map_err(|e| e.to_string())?;

            let resp = client
                .get(url)
                .send()
                .await
                .map_err(|e| format!("Failed to download llama.cpp runtime: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "llama.cpp release server returned HTTP {}",
                    resp.status()
                ));
            }

            let total = resp.content_length().unwrap_or(est_bytes).max(1);
            let mut file = tokio::fs::File::create(&zip_tmp)
                .await
                .map_err(|e| e.to_string())?;
            let mut downloaded: u64 = 0;
            let mut stream = resp.bytes_stream();

            while let Some(chunk) = stream.next().await {
                if self.runtime_cancel.load(Ordering::SeqCst) {
                    drop(file);
                    let _ = tokio::fs::remove_file(&zip_tmp).await;
                    return Err("Runtime download cancelled by user".to_string());
                }
                let bytes = chunk.map_err(|e| format!("Runtime download stream error: {e}"))?;
                file.write_all(&bytes).await.map_err(|e| e.to_string())?;
                downloaded += bytes.len() as u64;
                let pct = ((downloaded as f64 / total as f64) * 90.0).min(90.0) as f32;
                *self
                    .runtime_download_progress
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = pct;
                on_progress(pct);
            }
            file.flush().await.map_err(|e| e.to_string())?;
            drop(file);

            let zip_path = zip_tmp.clone();
            let runtime_dir = self.runtime_dir.clone();
            let models_dir = self.models_dir.clone();
            let validation = tokio::task::spawn_blocking(move || {
                let helper = ModelManager::with_dirs(models_dir, runtime_dir);
                helper.install_runtime_from_archive(&zip_path, LLAMA_CPP_RELEASE_TAG, true)
            })
            .await
            .map_err(|e| format!("Transactional runtime staging task failed: {e}"))??;
            let _ = tokio::fs::remove_file(&zip_tmp).await;

            *self
                .runtime_download_progress
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = 100.0;
            on_progress(100.0);

            Ok(validation.binary_path)
        }
        .await;

        self.runtime_downloading.store(false, Ordering::SeqCst);
        if let Err(ref e) = res {
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
        } else {
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        res
    }

    pub fn cancel_download(&self, model_id: &str) {
        if let Some(flag) = self
            .cancel_flags
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(model_id)
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Download model `.gguf` AND (for Vision models) its companion `mmproj` `.gguf`, verifying
    /// GGUF v2/v3 headers and computing SHA-256 across the combined download.
    pub async fn download_model<F>(
        &self,
        model_id: &str,
        mut on_progress: F,
    ) -> Result<(PathBuf, String, u64), String>
    where
        F: FnMut(f32) + Send,
    {
        let entry = {
            let mut cat = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
            let found = cat
                .iter_mut()
                .find(|m| m.id == model_id)
                .ok_or_else(|| format!("Unknown model id: {model_id}"))?;
            if found.download_url.is_empty() {
                return Err("Custom local model has no download URL".to_string());
            }
            found.downloading = true;
            found.download_progress = 0.0;
            found.clone()
        };

        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.cancel_flags
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_string(), cancel_flag.clone());

        let total_expected = entry.total_download_bytes().max(1);
        let main_dest = self.models_dir.join(HOLO_MAIN_FILENAME);
        let mp_dest = self.models_dir.join(HOLO_MMPROJ_FILENAME);

        let mut overall_downloaded = 0u64;

        // 1. Download main weights (skip if already valid on disk)
        let (main_sha, main_bytes) = if main_dest.exists() && inspect_gguf_version(&main_dest).is_some()
        {
            let b = std::fs::metadata(&main_dest).map(|m| m.len()).unwrap_or(entry.size_bytes);
            overall_downloaded += b;
            let sha = sha256_file(&main_dest).unwrap_or_else(|_| "computed-on-download".to_string());
            (sha, b)
        } else {
            let res = stream_download_gguf(
                &entry.download_url,
                &main_dest,
                cancel_flag.clone(),
                |delta| {
                    overall_downloaded += delta;
                    let pct = ((overall_downloaded as f64 / total_expected as f64) * 100.0)
                        .min(99.5) as f32;
                    let mut cat = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(m) = cat.iter_mut().find(|m| m.id == model_id) {
                        m.download_progress = pct;
                    }
                    drop(cat);
                    on_progress(pct);
                },
            )
            .await;
            match res {
                Ok(v) => v,
                Err(e) => {
                    self.finish_download_state(model_id, false, None, None, None);
                    return Err(e);
                }
            }
        };

        // 2. Download vision mmproj projector if this is a multimodal Vision model
        let mut mp_bytes = 0u64;
        let mut mp_final_path: Option<String> = None;
        if let Some(ref mp_url) = entry.mmproj_url {
            if mp_dest.exists() && inspect_gguf_version(&mp_dest).is_some() {
                mp_bytes = std::fs::metadata(&mp_dest)
                    .map(|m| m.len())
                    .unwrap_or(entry.mmproj_size_bytes);
                mp_final_path = Some(mp_dest.to_string_lossy().to_string());
            } else {
                let res = stream_download_gguf(mp_url, &mp_dest, cancel_flag.clone(), |delta| {
                    overall_downloaded += delta;
                    let pct = ((overall_downloaded as f64 / total_expected as f64) * 100.0)
                        .min(99.9) as f32;
                    let mut cat = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(m) = cat.iter_mut().find(|m| m.id == model_id) {
                        m.download_progress = pct;
                    }
                    drop(cat);
                    on_progress(pct);
                })
                .await;
                match res {
                    Ok((_mp_sha, b)) => {
                        mp_bytes = b;
                        mp_final_path = Some(mp_dest.to_string_lossy().to_string());
                    }
                    Err(e) => {
                        self.finish_download_state(model_id, false, None, None, None);
                        return Err(e);
                    }
                }
            }
        }

        on_progress(100.0);
        self.finish_download_state(
            model_id,
            true,
            Some(main_dest.to_string_lossy().to_string()),
            mp_final_path,
            Some(main_sha.clone()),
        );
        Ok((main_dest, main_sha, main_bytes + mp_bytes))
    }

    fn finish_download_state(
        &self,
        model_id: &str,
        installed: bool,
        path: Option<String>,
        mp_path: Option<String>,
        sha: Option<String>,
    ) {
        self.cancel_flags
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        let mut cat = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = cat.iter_mut().find(|m| m.id == model_id) {
            m.downloading = false;
            if installed {
                m.installed = true;
                m.download_progress = 100.0;
                m.local_path = path;
                if mp_path.is_some() {
                    m.mmproj_installed = true;
                    m.mmproj_local_path = mp_path;
                }
                if let Some(s) = sha {
                    m.sha256 = s;
                }
            } else {
                m.download_progress = 0.0;
            }
        }
    }

    pub fn delete_model(&self, model_id: &str) -> Result<(), String> {
        if self.loaded_model_id().as_deref() == Some(model_id) {
            self.unload_model();
        }
        for path in [
            self.models_dir.join(HOLO_MAIN_FILENAME),
            self.models_dir.join(format!("{model_id}.gguf")),
        ] {
            if path.exists() {
                std::fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
        }
        for mp in [
            self.models_dir.join(HOLO_MMPROJ_FILENAME),
            self.models_dir.join(format!("{model_id}.mmproj.gguf")),
        ] {
            if mp.exists() {
                let _ = std::fs::remove_file(&mp);
            }
        }
        let mut cat = self.catalog.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = cat.iter_mut().find(|m| m.id == model_id) {
            m.installed = false;
            m.mmproj_installed = false;
            m.local_path = None;
            m.mmproj_local_path = None;
            m.download_progress = 0.0;
            m.gguf_version = None;
        }
        Ok(())
    }

    /// Synchronous validation helper used by unit tests and pre-flight checks.
    pub fn validate_model_for_load(
        &self,
        model_id: &str,
        max_ram_budget_mb: u64,
        expected_sha: Option<&str>,
    ) -> Result<(PathBuf, Option<PathBuf>, bool, u64), LocalAiError> {
        self.rescan_installed_models();
        let (model_path, mmproj_path, supports_vision, est_ram_mb) = {
            let mut combined = self.catalog.lock().unwrap_or_else(|e| e.into_inner()).clone();
            combined.extend(
                self.local_gguf_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            );
            let entry = combined.iter().find(|m| m.id == model_id).ok_or_else(|| {
                LocalAiError::ModelRequired(format!("Model {model_id} not in catalog"))
            })?;
            if !entry.installed {
                return Err(LocalAiError::ModelRequired(format!(
                    "Model {model_id} is not downloaded yet"
                )));
            }
            if entry.supports_vision && !entry.mmproj_installed {
                return Err(LocalAiError::VisionModelRequired(format!(
                    "Vision projector (mmproj) missing for {model_id}. Re-download in Local Models."
                )));
            }
            let est_mb = estimated_model_ram_mb(entry);
            (
                PathBuf::from(entry.local_path.clone().unwrap_or_default()),
                entry.mmproj_local_path.clone().map(PathBuf::from),
                entry.supports_vision,
                est_mb,
            )
        };

        if max_ram_budget_mb > 0 && est_ram_mb > max_ram_budget_mb {
            return Err(LocalAiError::LoadFailed(format!(
                "Model requires ~{est_ram_mb} MB RAM, exceeding configured budget ({max_ram_budget_mb} MB). Increase RAM budget in Settings or choose a smaller model."
            )));
        }

        if inspect_gguf_version(&model_path).is_none() {
            return Err(LocalAiError::LoadFailed(format!(
                "Corrupted or incompatible GGUF file at {} (expected llama.cpp GGUF v2/v3)",
                model_path.display()
            )));
        }
        if let Some(ref mp) = mmproj_path {
            if inspect_gguf_version(mp).is_none() {
                return Err(LocalAiError::LoadFailed(format!(
                    "Corrupted or incompatible mmproj GGUF file at {}",
                    mp.display()
                )));
            }
        }

        if let Some(exp) = expected_sha {
            if !exp.is_empty() && exp != "computed-on-download" && exp != "local-custom" {
                let actual = sha256_file(&model_path)
                    .map_err(|e| LocalAiError::LoadFailed(e.to_string()))?;
                if actual != exp {
                    return Err(LocalAiError::LoadFailed(format!(
                        "Model integrity check failed on load (SHA-256 mismatch for {model_id})"
                    )));
                }
            }
        }
        Ok((model_path, mmproj_path, supports_vision, est_ram_mb))
    }

    /// Start or switch to ANY local model — either a local Ollama model (`ollama:<name>`) or a
    /// managed `llama-server` GGUF (`holo2-4b-q4_k_s` / `local:<file>`), cleanly unloading the
    /// previously active model first so VRAM/RAM is never double-allocated.
    pub async fn start_and_wait_healthy<F>(
        &self,
        model_id: &str,
        max_ram_budget_mb: u64,
        expected_sha: Option<&str>,
        prefer_gpu: bool,
        mut on_progress: F,
    ) -> Result<String, LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        let _load_guard = self.load_lock.lock().await;
        let prev_model = self.loaded_model_id();

        if prev_model.as_deref() == Some(model_id) && self.check_managed_health().await {
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            on_progress(100.0, "Local AI ready");
            return Ok(format!(
                "Local AI model {model_id} is already active and healthy"
            ));
        }

        // Branch A: Auto-detected local Ollama model (`ollama:<name>`)
        if let Some(ollama_name) = model_id.strip_prefix("ollama:") {
            let base = self.ollama_base_url();
            ensure_loopback_url(&base).map_err(LocalAiError::LoadFailed)?;

            on_progress(
                15.0,
                &format!("Shifting active AI model → {ollama_name} (Ollama)…"),
            );
            // Free VRAM from any previous managed llama-server OR previous Ollama model first!
            self.unload_model_async().await;

            // Detect vision capability from cached Ollama catalog (refreshing if empty)
            let supports_vision = {
                let mut list = self
                    .ollama_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if list.is_empty() {
                    list = self.detect_ollama_models().await;
                }
                list.iter()
                    .find(|m| m.id == model_id)
                    .map(|m| m.supports_vision)
                    .unwrap_or_else(|| ollama_model_supports_vision(ollama_name, "", &[]))
            };

            on_progress(45.0, &format!("Loading {ollama_name} into Ollama…"));
            let gen_url = format!("{base}/api/generate");
            let load_body = serde_json::json!({
                "model": ollama_name,
                "prompt": "",
                "stream": false,
                "keep_alive": "15m",
                "options": { "num_ctx": 4096 }
            });
            let resp = self
                .http_client
                .post(&gen_url)
                .json(&load_body)
                .timeout(Duration::from_secs(90))
                .send()
                .await
                .map_err(|e| {
                    let msg = format!("Could not reach local Ollama at {base}: {e}");
                    *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                    LocalAiError::LoadFailed(msg)
                })?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body_txt = resp.text().await.unwrap_or_default();
                let msg = format!("Ollama failed to load '{ollama_name}' (HTTP {status}): {body_txt}");
                *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
                return Err(LocalAiError::LoadFailed(msg));
            }

            self.ollama_detected.store(true, Ordering::SeqCst);
            *self.active_ollama.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(ActiveOllamaModel {
                    id: model_id.to_string(),
                    name: ollama_name.to_string(),
                    supports_vision,
                });
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;

            let shift_msg = match prev_model {
                Some(prev) if prev != model_id => {
                    let prev_lbl = prev
                        .strip_prefix("ollama:")
                        .or_else(|| prev.strip_prefix("local:"))
                        .unwrap_or(&prev);
                    format!(
                        "Model shifted: {prev_lbl} → {ollama_name} (Ollama{}) ✓",
                        if supports_vision { " · Vision" } else { " · UIA/Text" }
                    )
                }
                _ => format!(
                    "Loaded {ollama_name} (Ollama{}) ✓",
                    if supports_vision { " · Vision" } else { " · UIA/Text" }
                ),
            };
            *self
                .last_shift_message
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(shift_msg.clone());
            on_progress(100.0, &shift_msg);
            return Ok(shift_msg);
        }

        // Branch B: Managed local `llama.cpp` GGUF (`holo2-4b-q4_k_s` or any discovered `local:<file>`)
        let (model_path, mmproj_path, supports_vision, estimated_mb) =
            self.validate_model_for_load(model_id, max_ram_budget_mb, expected_sha)?;

        let server_bin = self.find_llama_server().ok_or_else(|| {
            let msg = self.diagnose_runtime_issue().unwrap_or_else(|| {
                "Local llama.cpp runtime is not installed yet. Install it in Local Models (one click)."
                    .to_string()
            });
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
            LocalAiError::RuntimeRequired(msg)
        })?;

        // Free any previously loaded Ollama model or managed llama-server cleanly first!
        self.unload_model_async().await;

        // Dynamically enumerate Vulkan devices so we ALWAYS select dedicated VRAM (e.g. Vulkan1 RTX 3050 4 GiB)
        // and NEVER accidentally offload onto shared-RAM integrated graphics (e.g. Vulkan0 AMD Radeon Graphics)!
        let detected_devices = enumerate_llama_vulkan_devices(&server_bin);
        let avail_ram_mb = current_available_ram_mb();
        let plans = build_holo_hybrid_plans(&detected_devices, avail_ram_mb, prefer_gpu);

        // Pre-flight memory check to prevent heavy OS paging on 15 GiB laptops with Chrome + speech active
        let dedicated_free = detected_devices
            .iter()
            .find(|d| d.is_dedicated)
            .map(|d| d.free_mib)
            .unwrap_or(0);
        let usable_gpu_ram = if prefer_gpu { dedicated_free } else { 0 };
        if avail_ram_mb > 0 && avail_ram_mb + usable_gpu_ram < estimated_mb {
            let msg = format!(
                "Model {model_id} needs approximately {estimated_mb} MiB. Available RAM is {avail_ram_mb} MiB with {usable_gpu_ram} MiB GPU memory eligible for offload."
            );
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
            return Err(LocalAiError::LoadFailed(msg));
        }

        let mut last_err = String::new();
        for plan in plans {
            if plan.gpu_layers == 0 && avail_ram_mb > 0 && avail_ram_mb < estimated_mb {
                last_err = format!(
                    "CPU fallback needs approximately {estimated_mb} MiB of RAM, with {avail_ram_mb} MiB available."
                );
                continue;
            }
            let backend = plan.backend_label.as_str();
            on_progress(
                15.0,
                &format!(
                    "Starting {model_id} ({backend}, ngl={}, ctx={})…",
                    plan.gpu_layers, plan.ctx_size
                ),
            );
            match self.spawn_llama_server(
                &server_bin,
                &model_path,
                mmproj_path.as_deref(),
                model_id,
                supports_vision,
                &plan,
            ) {
                Ok(()) => {}
                Err(e) => {
                    last_err = e;
                    continue;
                }
            }

            let deadline = Instant::now() + Duration::from_secs(120);
            let mut pct = 25.0f32;
            let mut healthy = false;
            while Instant::now() < deadline {
                if !self.is_managed_llama_running() {
                    let tail = self.read_llama_log_tail(6);
                    last_err = if tail.is_empty() {
                        format!(
                            "llama-server ({backend}) exited during model load — trying fallback if available"
                        )
                    } else {
                        format!(
                            "llama-server ({backend}) exited during model load ({tail}) — trying fallback if available"
                        )
                    };
                    break;
                }
                match probe_health_endpoint(MANAGED_LLAMA_BASE_URL).await {
                    HealthState::Ok => {
                        healthy = true;
                        break;
                    }
                    HealthState::Loading => {
                        pct = (pct + 5.0).min(94.0);
                        on_progress(
                            pct,
                            &format!(
                                "Loading {model_id}{} weights…",
                                if supports_vision { " + vision projector" } else { "" }
                            ),
                        );
                    }
                    HealthState::Unreachable => {
                        pct = (pct + 3.0).min(80.0);
                        on_progress(pct, "Waiting for local llama-server to listen…");
                    }
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }

            if healthy {
                let verified_api_model = self.probe_loaded_model_id().await;
                if let Err(e) = verified_api_model {
                    last_err = format!(
                        "llama-server ({backend}) passed /health but failed /v1/models verification: {e}"
                    );
                    self.unload_model();
                    continue;
                }
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let target_lbl = model_id.strip_prefix("local:").unwrap_or(model_id);
                let shift_msg = match prev_model {
                    Some(ref prev) if prev != model_id => {
                        let prev_lbl = prev
                            .strip_prefix("ollama:")
                            .or_else(|| prev.strip_prefix("local:"))
                            .unwrap_or(prev);
                        format!(
                            "Model shifted: {prev_lbl} → {target_lbl} ({backend}{}) ✓",
                            if supports_vision { ", vision" } else { "" }
                        )
                    }
                    _ => format!(
                        "Loaded {target_lbl} ({backend}{}) on {MANAGED_LLAMA_V1_ENDPOINT} ✓",
                        if supports_vision { ", vision" } else { "" }
                    ),
                };
                *self
                    .last_shift_message
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(shift_msg.clone());
                on_progress(100.0, &shift_msg);
                return Ok(shift_msg);
            }
            self.unload_model();
        }

        let err_msg = if last_err.is_empty() {
            format!("Timed out waiting for llama-server to become healthy for {model_id}")
        } else {
            last_err
        };
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(err_msg.clone());
        Err(LocalAiError::LoadFailed(err_msg))
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_llama_server(
        &self,
        server_bin: &Path,
        model_path: &Path,
        mmproj_path: Option<&Path>,
        model_id: &str,
        supports_vision: bool,
        plan: &HybridOffloadPlan,
    ) -> Result<(), String> {
        let mut cmd = std::process::Command::new(server_bin);
        if let Some(parent) = server_bin.parent() {
            cmd.current_dir(parent);
        }
        cmd.args([
            "--host",
            "127.0.0.1",
            "--port",
            &MANAGED_LLAMA_PORT.to_string(),
            "-m",
            &model_path.to_string_lossy(),
            "-c",
            &plan.ctx_size.to_string(),
            "-np",
            "1",
            "-t",
            &plan.threads_gen.to_string(),
            "-tb",
            &plan.threads_batch.to_string(),
            "-ngl",
            &plan.gpu_layers.to_string(),
            "--flash-attn",
            "on",
            "-b",
            "1024",
            "-ub",
            "512",
            "-ctk",
            "q8_0",
            "-ctv",
            "q8_0",
            "--cache-reuse",
            "256",
            "--reasoning-budget",
            "0",
        ]);
        if let Some(ref dev) = plan.vulkan_device {
            cmd.args(["--device", dev]);
        } else {
            cmd.args(["--device", "none"]);
        }

        if let Some(mp) = mmproj_path {
            cmd.args([
                "--mmproj",
                &mp.to_string_lossy(),
                "--image-min-tokens",
                "512",
                "--image-max-tokens",
                "1024",
            ]);
            if !plan.offload_mmproj {
                cmd.arg("--no-mmproj-offload");
            }
        }

        // Capture llama-server stdout + stderr into a bounded rolling diagnostic log file
        // under `<app_local_data>/logs/llama-server.log` (never OneDrive, capped at 2 MiB x 3).
        let log_path = self.llama_log_path();
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        rotate_rolling_log(&log_path, LLAMA_LOG_MAX_BYTES);
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            Ok(mut log_file) => {
                use std::io::Write;
                let _ = writeln!(
                    log_file,
                    "\n--- [{}] launch llama-server model={} backend={} ngl={} ctx={} ---",
                    chrono::Utc::now().to_rfc3339(),
                    model_id,
                    plan.backend_label,
                    plan.gpu_layers,
                    plan.ctx_size
                );
                if let Ok(err_file) = log_file.try_clone() {
                    cmd.stdout(std::process::Stdio::from(log_file))
                        .stderr(std::process::Stdio::from(err_file));
                } else {
                    cmd.stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::from(log_file));
                }
            }
            Err(_) => {
                cmd.stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
        }

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch {}: {e}", server_bin.display()))?;

        #[cfg(target_os = "windows")]
        let job_handle = attach_kill_on_close_job(&child);

        let mut guard = self.managed.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ManagedProcess {
            child,
            model_id: model_id.to_string(),
            backend: plan.backend_label.clone(),
            supports_vision,
            #[cfg(target_os = "windows")]
            job_handle,
        });
        Ok(())
    }

    /// Rolling diagnostic log path for managed `llama-server` stdout/stderr (strictly local data dir).
    pub fn llama_log_path(&self) -> PathBuf {
        self.models_dir
            .parent()
            .unwrap_or(&self.models_dir)
            .join("logs")
            .join("llama-server.log")
    }

    /// Read the last `max_lines` non-empty lines from the rolling `llama-server.log` for diagnostics.
    pub fn read_llama_log_tail(&self, max_lines: usize) -> String {
        let path = self.llama_log_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return String::new();
        };
        let lines: Vec<&str> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let start = lines.len().saturating_sub(max_lines.max(1));
        lines[start..].join(" | ")
    }

    pub fn unload_model(&self) {
        let prev = self.loaded_model_id();
        *self.active_ollama.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(mut proc) = self
            .managed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            proc.terminate();
        }
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(p) = prev {
            *self
                .last_shift_message
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(format!("Unloaded {p} — VRAM/RAM freed ✓"));
        }
    }

    /// Async unload: actively evicts any loaded Ollama model from VRAM (`keep_alive: 0`) AND
    /// terminates any managed `llama-server` process cleanly.
    pub async fn unload_model_async(&self) -> String {
        let prev = self.loaded_model_id();
        let ol = self
            .active_ollama
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(active) = ol {
            let base = self.ollama_base_url();
            if ensure_loopback_url(&base).is_ok() {
                let url = format!("{base}/api/generate");
                let body = serde_json::json!({
                    "model": active.name,
                    "prompt": "",
                    "stream": false,
                    "keep_alive": 0
                });
                let _ = self
                    .http_client
                    .post(&url)
                    .json(&body)
                    .timeout(Duration::from_secs(6))
                    .send()
                    .await;
            }
        }
        if let Some(mut proc) = self
            .managed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            proc.terminate();
        }
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let msg = match prev {
            Some(p) => format!("Unloaded {p} — VRAM/RAM freed ✓"),
            None => "No active model to unload".to_string(),
        };
        *self
            .last_shift_message
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(msg.clone());
        msg
    }

    pub fn unload_if_idle(&self, max_idle: Duration) -> bool {
        if !self.is_managed_llama_running() {
            return false;
        }
        let expired = {
            let guard = self.last_used.lock().unwrap_or_else(|e| e.into_inner());
            guard.map(|t| t.elapsed() >= max_idle).unwrap_or(false)
        };
        if expired {
            self.unload_model();
            return true;
        }
        false
    }

    pub fn load_model(
        &self,
        model_id: &str,
        max_ram_budget_mb: u64,
        expected_sha: Option<&str>,
    ) -> Result<String, String> {
        let (path, _, _, _) = self
            .validate_model_for_load(model_id, max_ram_budget_mb, expected_sha)
            .map_err(|e| e.to_string())?;
        Ok(format!("Validated {model_id} at {}", path.display()))
    }

    /// Report the exact active local AI provider, model identifier, and vision capability.
    /// When no model is currently loaded, inspects the highest-priority installed local model
    /// that fits the default budget so callers accurately distinguish text-only vs vision models.
    pub fn active_model_capability(&self) -> (String, String, bool) {
        if let Some((_, ol_name, ol_vis)) = self.active_ollama_model() {
            return ("ollama".to_string(), ol_name, ol_vis);
        }
        if let Ok(guard) = self.managed.lock() {
            if let Some(ref m) = *guard {
                return (
                    format!("llama_cpp:{}", m.backend),
                    m.model_id.clone(),
                    m.supports_vision,
                );
            }
        }
        if let Some(best) = self.select_model_within_budget(16_384, true) {
            return (best.provider, best.id, best.supports_vision);
        }
        ("local".to_string(), "none".to_string(), false)
    }

    /// Multimodal Vision (or UIA-grounded text fallback for text-only Ollama models) query:
    /// Routes through whichever model is currently active (Ollama OR managed llama.cpp GGUF),
    /// auto-detecting local Ollama models if no managed GGUF is installed yet!
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_vision_ready_and_query<F>(
        &self,
        configured_endpoint: &str,
        max_ram_budget_mb: u64,
        prefer_gpu: bool,
        system_prompt: &str,
        history: &[ChatTurnMessage],
        user_text: &str,
        screenshot_jpeg_b64: &str,
        mut on_loading: F,
    ) -> Result<(String, u64), LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        ensure_loopback_url(configured_endpoint).map_err(LocalAiError::InferenceFailed)?;

        let prefer_installed_vision = self
            .select_model_within_budget(max_ram_budget_mb, true)
            .is_some_and(|entry| entry.supports_vision);
        // Honor a user-selected Ollama model. Text-only models use native UI grounding.
        if let Some((_, ol_name, ol_vision)) = self.active_ollama_model() {
            let img = if ol_vision {
                Some(screenshot_jpeg_b64)
            } else {
                None
            };
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, history, user_text, img, 200, true)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        // 1. Fast path: if a managed model is running & recently healthy (< 15 s), skip
        //    redundant `/health` GET round-trip; otherwise probe `/health` before querying.
        //    Supports both Vision GGUFs (multimodal) and shifted text-only local GGUFs (UIA-grounded).
        let recently_used = self
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed() < Duration::from_secs(15))
            .unwrap_or(false);
        if self.is_managed_llama_running()
            && (self.is_loaded_model_vision() || !prefer_installed_vision)
            && (recently_used || self.check_managed_health().await)
        {
            let call_res = if self.is_loaded_model_vision() {
                self.query_multimodal_llm(
                    MANAGED_LLAMA_V1_ENDPOINT,
                    system_prompt,
                    history,
                    user_text,
                    screenshot_jpeg_b64,
                )
                .await
            } else {
                self.query_text_tool_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_text)
                    .await
            };
            if let Ok(res) = call_res {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                return Ok(res);
            }
        }

        // 2. Pick best installed model (preferring Holo2-4B / vision GGUF; auto-detecting Ollama if needed!)
        let mut best_opt = self.select_model_within_budget(max_ram_budget_mb, true);
        if best_opt.is_none() {
            let _ = self.detect_ollama_models().await;
            best_opt = self.select_model_within_budget(max_ram_budget_mb, true);
        }
        let best = best_opt.ok_or_else(|| {
            LocalAiError::VisionModelRequired(
                "No installed local model fits the configured RAM budget.".into(),
            )
        })?;
        let effective_budget = max_ram_budget_mb;
        self.start_and_wait_healthy(
            &best.id,
            effective_budget,
            None,
            prefer_gpu,
            &mut on_loading,
        )
        .await?;

        if let Some((_, ol_name, ol_vision)) = self.active_ollama_model() {
            let img = if ol_vision {
                Some(screenshot_jpeg_b64)
            } else {
                None
            };
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, history, user_text, img, 200, true)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        // 4. Execute managed llama.cpp multimodal inference with 1 bounded CPU crash recovery attempt
        match self
            .query_multimodal_llm(
                MANAGED_LLAMA_V1_ENDPOINT,
                system_prompt,
                history,
                user_text,
                screenshot_jpeg_b64,
            )
            .await
        {
            Ok(res) => {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                Ok(res)
            }
            Err(first_err) => {
                if !self.is_managed_llama_running() {
                    on_loading(20.0, "Recovering local vision runtime (CPU fallback)…");
                    self.start_and_wait_healthy(
                        &best.id,
                        effective_budget,
                        None,
                        false,
                        &mut on_loading,
                    )
                    .await?;
                    let res = self
                        .query_multimodal_llm(
                            MANAGED_LLAMA_V1_ENDPOINT,
                            system_prompt,
                            history,
                            user_text,
                            screenshot_jpeg_b64,
                        )
                        .await
                        .map_err(LocalAiError::InferenceFailed)?;
                    *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                    return Ok(res);
                }
                Err(LocalAiError::InferenceFailed(first_err))
            }
        }
    }

    /// Fast Phase-1 Intent & Tool Brain query (0 image tokens, strict JSON tool selection).
    /// Routes through whichever model is currently loaded (active Ollama model OR managed llama-server),
    /// auto-detecting local Ollama models automatically if no managed GGUF is installed yet!
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_text_tool_query<F>(
        &self,
        configured_endpoint: &str,
        max_ram_budget_mb: u64,
        prefer_gpu: bool,
        system_prompt: &str,
        user_text: &str,
        mut on_loading: F,
    ) -> Result<(String, u64), LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        ensure_loopback_url(configured_endpoint).map_err(LocalAiError::InferenceFailed)?;

        if let Some((_, ol_name, _)) = self.active_ollama_model() {
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, &[], user_text, None, 180, true)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        let recently_used = self
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed() < Duration::from_secs(15))
            .unwrap_or(false);
        if self.is_managed_llama_running() && (recently_used || self.check_managed_health().await) {
            if let Ok(res) = self
                .query_text_tool_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_text)
                .await
            {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                return Ok(res);
            }
        }

        // Prefer a unified Vision+Text model (e.g. Holo2-4B on GPU) when it fits the RAM budget
        // so Turn 1 (text) and Turn 2 (vision) share ONE warm llama-server process + KV cache
        // with zero mid-task reload stalls, falling back to text-only models on tight RAM budgets.
        let mut best_opt = self.select_model_within_budget(max_ram_budget_mb, true);
        if best_opt.is_none() {
            let _ = self.detect_ollama_models().await;
            best_opt = self.select_model_within_budget(max_ram_budget_mb, true);
        }
        let best = best_opt.ok_or_else(|| {
            LocalAiError::ModelRequired(
                "No installed local model fits the configured RAM budget.".into(),
            )
        })?;
        let effective_budget = max_ram_budget_mb;
        self.start_and_wait_healthy(
            &best.id,
            effective_budget,
            None,
            prefer_gpu,
            &mut on_loading,
        )
        .await?;

        if let Some((_, ol_name, _)) = self.active_ollama_model() {
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, &[], user_text, None, 180, true)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        match self
            .query_text_tool_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_text)
            .await
        {
            Ok(res) => {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                Ok(res)
            }
            Err(first_err) => {
                if !self.is_managed_llama_running() {
                    on_loading(20.0, "Recovering local AI runtime (CPU fallback)…");
                    self.start_and_wait_healthy(
                        &best.id,
                        effective_budget,
                        None,
                        false,
                        &mut on_loading,
                    )
                    .await?;
                    let res = self
                        .query_text_tool_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_text)
                        .await
                        .map_err(LocalAiError::InferenceFailed)?;
                    *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                    return Ok(res);
                }
                Err(LocalAiError::InferenceFailed(first_err))
            }
        }
    }

    /// OpenAI-compatible loopback chat completion call against a local Ollama server (`127.0.0.1`).
    #[allow(clippy::too_many_arguments)]
    async fn query_ollama_chat(
        &self,
        model_name: &str,
        system_prompt: &str,
        history: &[ChatTurnMessage],
        user_text: &str,
        screenshot_jpeg_b64: Option<&str>,
        max_tokens: u32,
        json_mode: bool,
    ) -> Result<(String, u64), String> {
        let base = self.ollama_base_url();
        ensure_loopback_url(&base)?;
        let started = Instant::now();
        let url = format!("{base}/v1/chat/completions");

        let mut messages = vec![serde_json::json!({
            "role": "system",
            "content": system_prompt
        })];
        for h in history {
            messages.push(serde_json::json!({
                "role": h.role,
                "content": h.text
            }));
        }
        if let Some(b64) = screenshot_jpeg_b64 {
            messages.push(serde_json::json!({
                "role": "user",
                "content": [
                    {
                        "type": "image_url",
                        "image_url": { "url": format!("data:image/jpeg;base64,{b64}") }
                    },
                    {
                        "type": "text",
                        "text": user_text
                    }
                ]
            }));
        } else {
            messages.push(serde_json::json!({
                "role": "user",
                "content": user_text
            }));
        }

        let temp = if user_text.contains("PREV_NOTE:") || user_text.contains("RETRY WARNING:") {
            0.25
        } else if json_mode {
            0.05
        } else {
            0.2
        };
        // Avoid strict `response_format: json_object` grammar forcing — small 2B-7B VLMs frequently
        // truncate mid-JSON under forced JSON grammar, and `parse_vlm_step` extracts JSON cleanly.
        // Pass explicit `num_ctx: 4096` + `keep_alive: "15m"` so Ollama never silently falls back to
        // a 2048-token window that truncates multi-step TaskContract + UIA/DOM prompts!
        let body = serde_json::json!({
            "model": model_name,
            "messages": messages,
            "temperature": temp,
            "keep_alive": "15m",
            "options": { "num_ctx": 4096 },
            "max_tokens": max_tokens.max(if json_mode { VLM_MAX_TOKENS } else { max_tokens })
        });

        let resp = self
            .http_client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Local Ollama unreachable at {url}: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let detail = resp.text().await.unwrap_or_default();
            return Err(format!("Local Ollama returned HTTP {status}: {detail}"));
        }

        let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = json["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let elapsed = started.elapsed().as_millis() as u64;
        Ok((text, elapsed))
    }

    /// V6 W11 (`SETUP-01`): Genuine multimodal readiness probe — NEVER declares Ready from HTTP
    /// `/health` 200 alone! Executes a minimal local text probe AND a minimal 16x16 vision probe
    /// against the resident loopback `llama-server` to prove actual text + image capability.
    pub async fn verify_multimodal_readiness(&self) -> MultimodalReadinessReport {
        let health_ok = self.check_managed_health().await;
        let loaded_id = self.loaded_model_id();
        if !health_ok {
            return MultimodalReadinessReport {
                status: "unhealthy".to_string(),
                health_ok: false,
                text_probe_ok: false,
                vision_probe_ok: false,
                loaded_model_id: loaded_id,
                text_probe_ms: None,
                vision_probe_ms: None,
                detail: "Managed llama-server health endpoint is unreachable or still loading.".to_string(),
            };
        }

        let t0 = Instant::now();
        let text_ok = self
            .query_text_tool_llm(
                MANAGED_LLAMA_V1_ENDPOINT,
                "Reply with OK only.",
                "Ping",
            )
            .await
            .map(|(txt, _)| !txt.trim().is_empty())
            .unwrap_or(false);
        let text_ms = t0.elapsed().as_millis() as u64;

        // Minimal valid 1x1 JPEG base64 probe for multimodal mmproj verification
        const TINY_1X1_JPEG_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=";
        let t1 = Instant::now();
        let vis_url = format!("{}/chat/completions", MANAGED_LLAMA_V1_ENDPOINT.trim_end_matches('/'));
        let vis_body = serde_json::json!({
            "model": loaded_id.as_deref().unwrap_or("local-model"),
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{TINY_1X1_JPEG_B64}") } },
                    { "type": "text", "text": "Reply OK." }
                ]
            }],
            "temperature": 0.0,
            "max_tokens": 8
        });
        let vision_ok = match self.http_client.post(&vis_url).json(&vis_body).send().await {
            Ok(resp) if resp.status().is_success() => resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|j| j["choices"][0]["message"]["content"].as_str().map(|s| !s.trim().is_empty()))
                .unwrap_or(false),
            _ => false,
        };
        let vision_ms = t1.elapsed().as_millis() as u64;

        let status = if text_ok && vision_ok {
            "multimodal_ready"
        } else if text_ok {
            "text_only"
        } else {
            "broken_runtime"
        };
        MultimodalReadinessReport {
            status: status.to_string(),
            health_ok,
            text_probe_ok: text_ok,
            vision_probe_ok: vision_ok,
            loaded_model_id: loaded_id,
            text_probe_ms: Some(text_ms),
            vision_probe_ms: Some(vision_ms),
            detail: format!(
                "health={health_ok}, text_probe={text_ok} ({text_ms}ms), vision_probe={vision_ok} ({vision_ms}ms)"
            ),
        }
    }

    /// Send a chat completion request using safe SSE streaming (`"stream": true`):
    /// - Measures real TTFT (Time to First Token) on the first non-empty delta.
    /// - Stops consuming tail commentary the instant a syntactically complete, balanced JSON
    ///   action object arrives (`extract_first_complete_json_object`) — NEVER executing partial JSON.
    /// - Falls back cleanly if a loopback mock endpoint returns standard `application/json`.
    async fn post_stream_action_completion(
        &self,
        url: &str,
        mut body: serde_json::Value,
    ) -> Result<(String, u64), String> {
        let started = Instant::now();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("stream".to_string(), serde_json::Value::Bool(true));
        }
        let mut resp = self
            .http_client
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Local AI runtime unreachable at {url}: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let detail = resp.text().await.unwrap_or_default();
            return Err(format!("Local AI runtime returned HTTP {status}: {detail}"));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();

        if content_type.contains("application/json") {
            let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
            let text = json["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let elapsed = started.elapsed().as_millis() as u64;
            *self
                .last_stream_telemetry
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(StreamInferenceTelemetry {
                ttft_ms: elapsed,
                total_ms: elapsed,
                early_json_stop: false,
                chunks_received: 1,
            });
            return Ok((text, elapsed));
        }

        let mut raw_buf = String::new();
        let mut accumulated = String::new();
        let mut ttft_ms: Option<u64> = None;
        let mut chunks_received: u32 = 0;
        let mut early_json_stop = false;

        'outer: while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
            raw_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(nl) = raw_buf.find('\n') {
                let line = raw_buf[..nl].trim().to_string();
                raw_buf.drain(..=nl);
                if line.is_empty() || !line.starts_with("data:") {
                    continue;
                }
                let payload = line[5..].trim();
                if payload == "[DONE]" {
                    break 'outer;
                }
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(payload) {
                    if let Some(delta) = val["choices"][0]["delta"]["content"].as_str() {
                        if !delta.is_empty() {
                            if ttft_ms.is_none() {
                                ttft_ms = Some(started.elapsed().as_millis() as u64);
                            }
                            chunks_received += 1;
                            accumulated.push_str(delta);
                            if let Some(complete_json) =
                                extract_first_complete_json_object(&accumulated)
                            {
                                accumulated = complete_json;
                                early_json_stop = true;
                                break 'outer;
                            }
                        }
                    }
                }
            }
        }

        let elapsed = started.elapsed().as_millis() as u64;
        *self
            .last_stream_telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(StreamInferenceTelemetry {
            ttft_ms: ttft_ms.unwrap_or(elapsed),
            total_ms: elapsed,
            early_json_stop,
            chunks_received,
        });
        Ok((accumulated.trim().to_string(), elapsed))
    }

    async fn query_text_tool_llm(
        &self,
        endpoint: &str,
        system_prompt: &str,
        user_text: &str,
    ) -> Result<(String, u64), String> {
        ensure_loopback_url(endpoint)?;

        let model_name = self
            .loaded_model_id()
            .unwrap_or_else(|| HOLO_MODEL_ID.to_string());

        let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
        let body = serde_json::json!({
            "model": model_name,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_text }
            ],
            "cache_prompt": true,
            "temperature": 0.0,
            "repeat_penalty": VLM_REPEAT_PENALTY,
            "frequency_penalty": VLM_FREQUENCY_PENALTY,
            "max_tokens": TEXT_TOOL_MAX_TOKENS,
            "chat_template_kwargs": { "enable_thinking": false }
        });

        self.post_stream_action_completion(&url, body).await
    }

    /// Dedicated long-form prose generation query (higher token budget `max_tokens` + `repeat_penalty: 1.12`
    /// to prevent repetitive filler while respecting local 4096-token context budgets).
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_long_form_query<F>(
        &self,
        configured_endpoint: &str,
        max_ram_budget_mb: u64,
        prefer_gpu: bool,
        system_prompt: &str,
        user_text: &str,
        max_tokens: u32,
        mut on_loading: F,
    ) -> Result<(String, u64), LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        ensure_loopback_url(configured_endpoint).map_err(LocalAiError::InferenceFailed)?;
        let cap_tokens = max_tokens.clamp(256, 2048);

        if let Some((_, ol_name, _)) = self.active_ollama_model() {
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, &[], user_text, None, cap_tokens, false)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        let recently_used = self
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed() < Duration::from_secs(15))
            .unwrap_or(false);
        if self.is_managed_llama_running() && (recently_used || self.check_managed_health().await) {
            if let Ok(res) = self
                .query_long_form_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_text, cap_tokens)
                .await
            {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                return Ok(res);
            }
        }

        let mut best_opt = self.select_model_within_budget(max_ram_budget_mb, true);
        if best_opt.is_none() {
            let _ = self.detect_ollama_models().await;
            best_opt = self.select_model_within_budget(max_ram_budget_mb, true);
        }
        let best = best_opt.ok_or_else(|| {
            LocalAiError::ModelRequired(
                "No installed local model fits the configured RAM budget.".into(),
            )
        })?;
        self.start_and_wait_healthy(&best.id, max_ram_budget_mb, None, prefer_gpu, &mut on_loading)
            .await?;

        if let Some((_, ol_name, _)) = self.active_ollama_model() {
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, &[], user_text, None, cap_tokens, false)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        let res = self
            .query_long_form_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_text, cap_tokens)
            .await
            .map_err(LocalAiError::InferenceFailed)?;
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        Ok(res)
    }

    async fn query_long_form_llm(
        &self,
        endpoint: &str,
        system_prompt: &str,
        user_text: &str,
        max_tokens: u32,
    ) -> Result<(String, u64), String> {
        ensure_loopback_url(endpoint)?;
        let started = Instant::now();
        let model_name = self
            .loaded_model_id()
            .unwrap_or_else(|| HOLO_MODEL_ID.to_string());
        let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
        let body = serde_json::json!({
            "model": model_name,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_text }
            ],
            "temperature": 0.45,
            "repeat_penalty": 1.12,
            "frequency_penalty": 0.15,
            "max_tokens": max_tokens,
            "chat_template_kwargs": { "enable_thinking": false }
        });
        let resp = self
            .http_client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Local AI runtime unreachable at {url}: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let detail = resp.text().await.unwrap_or_default();
            return Err(format!("Local AI runtime returned HTTP {status}: {detail}"));
        }
        let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = json["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        Ok((text, started.elapsed().as_millis() as u64))
    }

    /// Text-only query entry retained for pure text requests and tests.
    pub async fn ensure_ready_and_query<F>(
        &self,
        configured_endpoint: &str,
        max_ram_budget_mb: u64,
        prefer_gpu: bool,
        system_prompt: &str,
        user_prompt: &str,
        mut on_loading: F,
    ) -> Result<(String, u64), LocalAiError>
    where
        F: FnMut(f32, &str) + Send,
    {
        ensure_loopback_url(configured_endpoint).map_err(LocalAiError::InferenceFailed)?;

        if let Some((_, ol_name, _)) = self.active_ollama_model() {
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, &[], user_prompt, None, 384, false)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        if self.check_managed_health().await {
            if let Ok(res) = self
                .query_local_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_prompt)
                .await
            {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                return Ok(res);
            }
        }

        if configured_endpoint != MANAGED_LLAMA_V1_ENDPOINT
            && probe_external_loopback_ready(configured_endpoint).await
        {
            if let Ok(res) = self
                .query_local_llm(configured_endpoint, system_prompt, user_prompt)
                .await
            {
                return Ok(res);
            }
        }

        let mut best_opt = self.select_best_installed_model();
        if best_opt.is_none() {
            let _ = self.detect_ollama_models().await;
            best_opt = self.select_best_installed_model();
        }
        let best = best_opt.ok_or_else(|| {
            LocalAiError::ModelRequired(
                "No local AI model installed yet. Start Ollama or download Holo2-4B in Local AI."
                    .to_string(),
            )
        })?;

        self.start_and_wait_healthy(
            &best.id,
            max_ram_budget_mb,
            None,
            prefer_gpu,
            &mut on_loading,
        )
        .await?;

        if let Some((_, ol_name, _)) = self.active_ollama_model() {
            let res = self
                .query_ollama_chat(&ol_name, system_prompt, &[], user_prompt, None, 384, false)
                .await
                .map_err(LocalAiError::InferenceFailed)?;
            *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return Ok(res);
        }

        match self
            .query_local_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_prompt)
            .await
        {
            Ok(res) => {
                *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                Ok(res)
            }
            Err(first_err) => {
                if !self.is_managed_llama_running() {
                    on_loading(20.0, "Recovering local AI runtime…");
                    self.start_and_wait_healthy(
                        &best.id,
                        max_ram_budget_mb,
                        None,
                        false,
                        &mut on_loading,
                    )
                    .await?;
                    let res = self
                        .query_local_llm(MANAGED_LLAMA_V1_ENDPOINT, system_prompt, user_prompt)
                        .await
                        .map_err(LocalAiError::InferenceFailed)?;
                    *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                    return Ok(res);
                }
                Err(LocalAiError::InferenceFailed(first_err))
            }
        }
    }

    /// Send an OpenAI-compatible multimodal `/v1/chat/completions` request containing a base64 JPEG screenshot.
    pub async fn query_multimodal_llm(
        &self,
        endpoint: &str,
        system_prompt: &str,
        history: &[ChatTurnMessage],
        user_text: &str,
        screenshot_jpeg_b64: &str,
    ) -> Result<(String, u64), String> {
        ensure_loopback_url(endpoint)?;

        let model_name = self
            .loaded_model_id()
            .unwrap_or_else(|| HOLO_MODEL_ID.to_string());

        let mut messages = vec![serde_json::json!({
            "role": "system",
            "content": system_prompt
        })];
        // Maintain strict ChatML role alternation (`user` -> `assistant` -> `user` -> ... -> final `user[image+text]`).
        // Caller passes balanced pairs `[user, assistant, user, assistant, ...]` ending with `assistant`.
        for h in history {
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
                    "text": user_text
                }
            ]
        }));

        let temp = if user_text.contains("PREV_NOTE:") || user_text.contains("RETRY WARNING:") {
            0.25
        } else {
            0.05
        };
        let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
        // No forced `response_format: json_object` and relaxed penalties to eliminate 2B–7B VLM
        // mid-JSON truncation while using safe SSE streaming with early balanced-JSON termination.
        let body = serde_json::json!({
            "model": model_name,
            "messages": messages,
            "cache_prompt": true,
            "temperature": temp,
            "repeat_penalty": VLM_REPEAT_PENALTY,
            "frequency_penalty": VLM_FREQUENCY_PENALTY,
            "max_tokens": VLM_MAX_TOKENS,
            "chat_template_kwargs": { "enable_thinking": false }
        });

        self.post_stream_action_completion(&url, body).await
    }

    pub async fn query_local_llm(
        &self,
        configured_endpoint: &str,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<(String, u64), String> {
        let endpoint = if self.is_managed_llama_running() {
            MANAGED_LLAMA_V1_ENDPOINT
        } else {
            configured_endpoint
        };

        ensure_loopback_url(endpoint)?;

        let started = Instant::now();
        let model_name = self
            .loaded_model_id()
            .unwrap_or_else(|| HOLO_MODEL_ID.to_string());

        let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
        let body = serde_json::json!({
            "model": model_name,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ],
            "cache_prompt": true,
            "temperature": 0.2,
            "max_tokens": 384,
            "chat_template_kwargs": { "enable_thinking": false }
        });

        let resp = self
            .http_client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Local AI runtime unreachable at {url}: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("Local AI runtime returned HTTP {}", resp.status()));
        }

        let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = json["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let elapsed = started.elapsed().as_millis() as u64;
        Ok((text, elapsed))
    }
}

impl Drop for ModelManager {
    fn drop(&mut self) {
        self.unload_model();
    }
}

async fn stream_download_gguf<F>(
    url: &str,
    dest: &Path,
    cancel_flag: Arc<AtomicBool>,
    mut on_chunk: F,
) -> Result<(String, u64), String>
where
    F: FnMut(u64) + Send,
{
    let tmp = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    let client = reqwest::Client::builder()
        .user_agent("NeuroNest/0.1.0")
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Download request failed for {url}: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Model server returned HTTP {} for {url}", resp.status()));
    }

    let mut file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        if cancel_flag.load(Ordering::SeqCst) {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err("Download cancelled by user".to_string());
        }
        let bytes = chunk.map_err(|e| format!("Download stream error: {e}"))?;
        file.write_all(&bytes).await.map_err(|e| e.to_string())?;
        hasher.update(&bytes);
        let len = bytes.len() as u64;
        downloaded += len;
        on_chunk(len);
    }

    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);

    if inspect_gguf_version(&tmp).is_none() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err("Downloaded file failed GGUF v2/v3 compatibility header check".to_string());
    }

    let sha = format!("{:x}", hasher.finalize());
    tokio::fs::rename(&tmp, dest)
        .await
        .map_err(|e| e.to_string())?;
    Ok((sha, downloaded))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HealthState {
    Ok,
    Loading,
    Unreachable,
}

async fn probe_health_endpoint(base_url: &str) -> HealthState {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(1200))
        .build()
    else {
        return HealthState::Unreachable;
    };
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => HealthState::Ok,
        Ok(r) if r.status().as_u16() == 503 => HealthState::Loading,
        _ => HealthState::Unreachable,
    }
}

async fn probe_external_loopback_ready(v1_endpoint: &str) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(600))
        .build()
    else {
        return false;
    };
    let url = format!("{}/models", v1_endpoint.trim_end_matches('/'));
    matches!(client.get(&url).send().await, Ok(r) if r.status().is_success())
}

fn ensure_loopback_url(endpoint: &str) -> Result<(), String> {
    let parsed = url::Url::parse(endpoint).map_err(|e| format!("Invalid endpoint: {e}"))?;
    let host = parsed.host_str().unwrap_or("");
    if host != "127.0.0.1" && host != "localhost" && host != "::1" {
        return Err("Refused non-loopback local LLM endpoint".to_string());
    }
    Ok(())
}

fn extract_zip_safe_bounded(
    zip_path: &Path,
    dest_dir: &Path,
    max_entries: usize,
    max_uncompressed_bytes: u64,
) -> Result<(), String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid zip archive: {e}"))?;
    if archive.len() > max_entries {
        return Err(format!(
            "Archive entry count {} exceeds safety limit {max_entries}",
            archive.len()
        ));
    }
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let canon_dest = std::fs::canonicalize(dest_dir).map_err(|e| e.to_string())?;
    let mut total_written: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        // Reject Unix symlink entries (S_IFLNK = 0o120000) to prevent symlink traversal
        if let Some(mode) = entry.unix_mode() {
            if (mode & 0o170000) == 0o120000 {
                return Err(format!("Refused symlink entry in runtime archive: {}", entry.name()));
            }
        }
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!("Refused unsafe path in runtime archive: {}", entry.name()));
        };
        let out_path = canon_dest.join(rel);
        if !out_path.starts_with(&canon_dest) {
            return Err(format!("Path escaped staging root: {}", out_path.display()));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out_file = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
            let mut limited = entry.take(max_uncompressed_bytes.saturating_sub(total_written) + 1);
            let n = std::io::copy(&mut limited, &mut out_file).map_err(|e| e.to_string())?;
            total_written = total_written.saturating_add(n);
            if total_written > max_uncompressed_bytes {
                return Err(format!(
                    "Archive uncompressed payload exceeded safety limit ({max_uncompressed_bytes} B)"
                ));
            }
        }
    }
    Ok(())
}

pub fn inspect_gguf_version(path: &Path) -> Option<u32> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..4] != b"GGUF" {
        return None;
    }
    let version = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if version == 2 || version == 3 {
        Some(version)
    } else {
        None
    }
}

pub fn is_valid_gguf_header(path: &Path) -> bool {
    inspect_gguf_version(path).is_some()
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(target_os = "windows")]
fn attach_kill_on_close_job(child: &std::process::Child) -> Option<isize> {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }
    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *const core::ffi::c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(
            job: isize,
            class: u32,
            info: *const core::ffi::c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
    }

    const JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    unsafe {
        let job = CreateJobObjectW(core::ptr::null(), core::ptr::null());
        if job == 0 {
            return None;
        }
        let mut info: JobObjectExtendedLimitInformation = core::mem::zeroed();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFO_CLASS,
            &info as *const _ as *const core::ffi::c_void,
            core::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
        );
        if ok == 0 {
            close_win_handle(job);
            return None;
        }
        let proc_handle = child.as_raw_handle() as isize;
        let _ = AssignProcessToJobObject(job, proc_handle);
        Some(job)
    }
}

#[cfg(target_os = "windows")]
fn close_win_handle(handle: isize) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CloseHandle(handle: isize) -> i32;
    }
    unsafe {
        let _ = CloseHandle(handle);
    }
}

/// Parse `llama-server --list-devices` output, distinguishing dedicated discrete VRAM GPUs
/// (e.g. `Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)`) from shared-RAM
/// integrated graphics (`Vulkan0: AMD Radeon(TM) Graphics (8111 MiB, 7705 MiB free)`).
pub fn parse_llama_device_list(raw: &str) -> Vec<VulkanDeviceInfo> {
    let mut devices = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("Vulkan") && !trimmed.starts_with("CUDA") && !trimmed.starts_with("ROCm") {
            continue;
        }
        let Some((dev_id, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let rest = rest.trim();
        let (adapter_name, mem_part) = if let Some(paren) = rest.rfind('(') {
            (rest[..paren].trim().to_string(), &rest[paren + 1..])
        } else {
            (rest.to_string(), "")
        };
        let mem_clean = mem_part.trim_end_matches(')');
        let mut total_mib = 0u64;
        let mut free_mib = 0u64;
        for seg in mem_clean.split(',') {
            let s = seg.trim();
            let num: u64 = s
                .split_whitespace()
                .next()
                .and_then(|t| t.parse::<u64>().ok())
                .unwrap_or(0);
            if s.to_lowercase().contains("free") {
                free_mib = num;
            } else if total_mib == 0 {
                total_mib = num;
            }
        }
        if free_mib == 0 && total_mib > 0 {
            free_mib = total_mib.saturating_mul(80) / 100;
        }
        let is_dedicated = super::hardware::is_dedicated_gpu_name(&adapter_name);
        devices.push(VulkanDeviceInfo {
            device_id: dev_id.trim().to_string(),
            adapter_name,
            total_mib,
            free_mib,
            is_dedicated,
        });
    }
    devices
}

/// Live query `llama-server --list-devices` to enumerate GPU devices cleanly.
pub fn enumerate_llama_vulkan_devices(server_bin: &Path) -> Vec<VulkanDeviceInfo> {
    let mut cmd = std::process::Command::new(server_bin);
    if let Some(parent) = server_bin.parent() {
        cmd.current_dir(parent);
    }
    cmd.arg("--list-devices");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    parse_llama_device_list(&combined)
}

fn current_available_ram_mb() -> u64 {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.available_memory() / (1024 * 1024)
}

/// Compute ordered GPU/CPU offload plans specifically calibrated for Hcompany Holo2-4B Q4_K_S
/// (36 layers, 2.42 GiB weights + 433 MiB Q8_0 vision projector, `-np 1`, `-c 4096`, Q8_0 KV cache)
/// on Ryzen 5 5600H + RTX 3050 4 GiB dedicated VRAM + 15 GiB RAM.
///
/// Empirically measured on RTX 3050 Laptop 4 GiB (`Vulkan1`, 3367 MiB free):
/// - Plan 1 (`vulkan-full-gpu`, `-ngl 99`, GPU mmproj ON): 3285 MiB VRAM (677 MiB free),
///   2672 MB RAM, 30.6-32.6 tok/s, ~1.2s text turns, ~2.0s 896x512 vision turns!
/// - Plan 2 (`vulkan-gpu-llm`, `-ngl 99`, `--no-mmproj-offload`): 2721 MiB VRAM (1242 MiB free),
///   automatic fallback if external apps consume extra VRAM.
/// - Plan 3 (`vulkan-hybrid`): partial GPU layer offload for 2-3 GiB GPUs.
/// - Plan 4 (`cpu`): clean CPU-only fallback.
pub fn build_holo_hybrid_plans(
    devices: &[VulkanDeviceInfo],
    _avail_ram_mb: u64,
    prefer_gpu: bool,
) -> Vec<HybridOffloadPlan> {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    let threads_gen = (logical / 2).clamp(2, 8);
    let threads_batch = logical.saturating_sub(2).max(threads_gen).clamp(4, 12);

    let mut plans = Vec::new();
    if prefer_gpu {
        if let Some(dgpu) = devices
            .iter()
            .filter(|d| d.is_dedicated && d.free_mib >= 1400)
            .max_by_key(|d| d.free_mib)
        {
            // Full GPU residency (all 36 LLM layers + Q8_0 vision projector on RTX 3050 4 GiB!)
            if dgpu.free_mib >= 3100 {
                plans.push(HybridOffloadPlan {
                    backend_label: format!("vulkan-full-gpu ({})", dgpu.device_id),
                    vulkan_device: Some(dgpu.device_id.clone()),
                    gpu_layers: 99,
                    offload_mmproj: true,
                    ctx_size: 4096,
                    threads_gen,
                    threads_batch,
                });
            }
            // Full LLM on GPU + CPU mmproj fallback (leaves >1.2 GiB VRAM free)
            if dgpu.free_mib >= 2500 {
                plans.push(HybridOffloadPlan {
                    backend_label: format!("vulkan-gpu-llm ({})", dgpu.device_id),
                    vulkan_device: Some(dgpu.device_id.clone()),
                    gpu_layers: 99,
                    offload_mmproj: false,
                    ctx_size: 4096,
                    threads_gen,
                    threads_batch,
                });
            }
            // Conservative partial GPU offload (~78 MiB/layer for Q4_K_S)
            let usable_mib = dgpu.free_mib.saturating_sub(800);
            let partial_ngl = ((usable_mib / 82) as u32).clamp(6, HOLO_TOTAL_LAYERS);
            plans.push(HybridOffloadPlan {
                backend_label: format!("vulkan-hybrid ({})", dgpu.device_id),
                vulkan_device: Some(dgpu.device_id.clone()),
                gpu_layers: if partial_ngl >= HOLO_TOTAL_LAYERS { 24 } else { partial_ngl },
                offload_mmproj: false,
                ctx_size: 4096,
                threads_gen,
                threads_batch,
            });
        }
    }

    plans.push(HybridOffloadPlan {
        backend_label: "cpu".to_string(),
        vulkan_device: None,
        gpu_layers: 0,
        offload_mmproj: false,
        ctx_size: 4096,
        threads_gen,
        threads_batch,
    });
    plans
}

/// Heuristic vision-capability detector for auto-detected Ollama models (`name`, `family`, `families`).
pub fn ollama_model_supports_vision(name: &str, family: &str, families: &[String]) -> bool {
    let mut combined = format!("{name} {family}").to_lowercase();
    for f in families {
        combined.push(' ');
        combined.push_str(&f.to_lowercase());
    }
    [
        "vision",
        "vl",
        "llava",
        "bakllava",
        "moondream",
        "minicpm-v",
        "minicpmv",
        "pixtral",
        "mllama",
        "clip",
        "holo",
        "gemma3",
        "gemma-3",
        "qwen2.5vl",
        "qwen3-vl",
        "llama3.2-vision",
    ]
    .iter()
    .any(|kw| combined.contains(kw))
}

fn default_catalog() -> Vec<ModelCatalogEntry> {
    vec![ModelCatalogEntry {
        id: HOLO_MODEL_ID.to_string(),
        name: "Hcompany Holo2-4B (Q4_K_S + Q8_0 Vision Projector)".to_string(),
        family: "Holo2 (Qwen3-VL)".to_string(),
        quantization: "Q4_K_S + mmproj-Q8_0".to_string(),
        provider: "llama_cpp".to_string(),
        size_bytes: HOLO_MAIN_SIZE_BYTES,
        mmproj_size_bytes: HOLO_MMPROJ_SIZE_BYTES,
        min_ram_gb: 8,
        supports_vision: true,
        license: "Apache-2.0".to_string(),
        download_url: HOLO_MAIN_URL.to_string(),
        mmproj_url: Some(HOLO_MMPROJ_URL.to_string()),
        sha256: HOLO_MAIN_SHA256.to_string(),
        recommended_for: vec![
            PerformanceProfile::Balanced,
            PerformanceProfile::Advanced,
            PerformanceProfile::Pro,
        ],
        installed: false,
        mmproj_installed: false,
        loaded: false,
        downloading: false,
        download_progress: 0.0,
        local_path: None,
        mmproj_local_path: None,
        gguf_version: None,
    }]
}

/// Rotate a rolling diagnostic log file (`foo.log` -> `foo.log.1` -> `foo.log.2`) whenever its
/// size exceeds `max_bytes`, keeping total diagnostic disk usage strictly bounded.
pub fn rotate_rolling_log(path: &Path, max_bytes: u64) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() < max_bytes {
        return;
    }
    let rot1 = PathBuf::from(format!("{}.1", path.to_string_lossy()));
    let rot2 = PathBuf::from(format!("{}.2", path.to_string_lossy()));
    let _ = std::fs::remove_file(&rot2);
    if rot1.exists() {
        let _ = std::fs::rename(&rot1, &rot2);
    }
    let _ = std::fs::rename(path, &rot1);
}
