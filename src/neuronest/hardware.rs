//! Hardware detection, performance profiles, and live full process-tree resource monitoring.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceProfile {
    Lite,
    Balanced,
    Advanced,
    Pro,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfileInfo {
    pub cpu_brand: String,
    pub cpu_arch: String,
    pub cpu_cores: usize,
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub gpu_name: Option<String>,
    pub gpu_vram_mb: Option<u64>,
    pub available_disk_gb: u64,
    pub os_name: String,
    pub os_version: String,
    pub supported_backends: Vec<String>,
    pub recommended_profile: PerformanceProfile,
    pub recommended_model_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveResourceMetrics {
    pub cpu_usage_pct: f32,
    pub process_ram_mb: f64,
    #[serde(default)]
    pub webview_ram_mb: f64,
    #[serde(default)]
    pub ai_runtime_ram_mb: f64,
    #[serde(default)]
    pub voice_runtime_ram_mb: f64,
    #[serde(default)]
    pub total_tree_ram_mb: f64,
    #[serde(default)]
    pub active_routing_tier: String,
    pub system_ram_used_mb: u64,
    pub system_ram_total_mb: u64,
    pub memory_pressure: String,
    pub last_inference_ms: Option<u64>,
    pub last_task_ms: Option<u64>,
    #[serde(default)]
    pub last_perception: Option<super::vision::PerceptionTimings>,
    pub runtime_status: String,
}

pub struct HardwareManager {
    sys: Mutex<System>,
    profile: HardwareProfileInfo,
}

impl HardwareManager {
    /// Fast cold-boot hardware detection (< 15 ms, zero PowerShell/WMI child spawns!):
    /// Reads CPU/memory selectively via `sysinfo` and enumerates GPUs natively from the
    /// Windows Display Class Registry (`HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968...}`).
    pub fn detect() -> Self {
        let sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::everything())
                .with_memory(MemoryRefreshKind::everything()),
        );

        let cpu_brand = sys
            .cpus()
            .first()
            .map(|c| c.brand().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Unknown CPU".to_string());
        let cpu_cores = sys.cpus().len().max(1);
        let total_ram_mb = sys.total_memory() / (1024 * 1024);
        let available_ram_mb = sys.available_memory() / (1024 * 1024);

        let disks = Disks::new_with_refreshed_list();
        let available_disk_gb = disks
            .list()
            .iter()
            .map(|d| d.available_space() / (1024 * 1024 * 1024))
            .max()
            .unwrap_or(0);

        let (gpu_name, gpu_vram_mb) = detect_gpu_native();
        let mut supported_backends = vec!["cpu".to_string()];
        if let Some(ref g) = gpu_name {
            let low = g.to_lowercase();
            if low.contains("nvidia") {
                supported_backends.push("cuda".to_string());
                supported_backends.push("vulkan".to_string());
            } else if low.contains("amd") || low.contains("radeon") || low.contains("intel") {
                supported_backends.push("vulkan".to_string());
            } else if low.contains("apple") {
                supported_backends.push("metal".to_string());
            }
        }

        let (recommended_profile, recommended_model_id) =
            recommend_profile(total_ram_mb, gpu_vram_mb);

        let profile = HardwareProfileInfo {
            cpu_brand,
            cpu_arch: std::env::consts::ARCH.to_string(),
            cpu_cores,
            total_ram_mb,
            available_ram_mb,
            gpu_name,
            gpu_vram_mb,
            available_disk_gb,
            os_name: System::name().unwrap_or_else(|| std::env::consts::OS.to_string()),
            os_version: System::os_version().unwrap_or_default(),
            supported_backends,
            recommended_profile,
            recommended_model_id,
        };

        Self {
            sys: Mutex::new(sys),
            profile,
        }
    }

    pub fn profile(&self) -> HardwareProfileInfo {
        self.profile.clone()
    }

    pub fn sample_metrics(
        &self,
        last_inference_ms: Option<u64>,
        last_task_ms: Option<u64>,
        runtime_status: String,
    ) -> LiveResourceMetrics {
        self.sample_metrics_with_tree(
            last_inference_ms,
            last_task_ms,
            runtime_status,
            None,
            None,
            "Level 0 · Deterministic".to_string(),
        )
    }

    /// Sample honest full process-tree memory accounting: main NeuroNest host process +
    /// descendant WebView2 renderer/GPU processes + managed `llama-server.exe` + managed
    /// `whisper-server.exe`, plus system memory pressure and active 4-level routing tier.
    pub fn sample_metrics_with_tree(
        &self,
        last_inference_ms: Option<u64>,
        last_task_ms: Option<u64>,
        runtime_status: String,
        ai_runtime_pid: Option<u32>,
        voice_runtime_pid: Option<u32>,
        active_routing_tier: String,
    ) -> LiveResourceMetrics {
        let mut sys = self.sys.lock().unwrap_or_else(|e| e.into_inner());
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );

        let self_pid = Pid::from_u32(std::process::id());
        let ai_pid_val = ai_runtime_pid.map(Pid::from_u32);
        let voice_pid_val = voice_runtime_pid.map(Pid::from_u32);

        let cpu_usage_pct = sys.global_cpu_usage();
        let bytes_to_mb = |b: u64| b as f64 / (1024.0 * 1024.0);

        let process_ram_mb = sys
            .process(self_pid)
            .map(|p| bytes_to_mb(p.memory()))
            .unwrap_or(0.0);

        // Build parent -> children map to capture all recursive WebView2 child renderers cleanly
        let mut children_map: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (&pid, proc_info) in sys.processes() {
            if let Some(ppid) = proc_info.parent() {
                children_map.entry(ppid).or_default().push(pid);
            }
        }
        let mut descendants: HashSet<Pid> = HashSet::new();
        let mut stack = vec![self_pid];
        while let Some(cur) = stack.pop() {
            if let Some(kids) = children_map.get(&cur) {
                for &kid in kids {
                    if descendants.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }

        let mut webview_ram_mb = 0.0f64;
        let mut ai_ram_mb = 0.0f64;
        let mut voice_ram_mb = 0.0f64;

        for &desc_pid in &descendants {
            if Some(desc_pid) == ai_pid_val || Some(desc_pid) == voice_pid_val {
                continue;
            }
            if let Some(p) = sys.process(desc_pid) {
                let name_low = p.name().to_string_lossy().to_lowercase();
                if name_low.contains("llama-server") {
                    ai_ram_mb += bytes_to_mb(p.memory());
                } else if name_low.contains("whisper-server") {
                    voice_ram_mb += bytes_to_mb(p.memory());
                } else {
                    webview_ram_mb += bytes_to_mb(p.memory());
                }
            }
        }
        if let Some(ap) = ai_pid_val {
            if let Some(p) = sys.process(ap) {
                ai_ram_mb += bytes_to_mb(p.memory());
            }
        }
        if let Some(vp) = voice_pid_val {
            if let Some(p) = sys.process(vp) {
                voice_ram_mb += bytes_to_mb(p.memory());
            }
        }

        let total_tree_ram_mb = process_ram_mb + webview_ram_mb + ai_ram_mb + voice_ram_mb;
        let system_ram_total_mb = sys.total_memory() / (1024 * 1024);
        let system_ram_used_mb = sys.used_memory() / (1024 * 1024);

        let used_ratio = if system_ram_total_mb > 0 {
            system_ram_used_mb as f64 / system_ram_total_mb as f64
        } else {
            0.0
        };
        let memory_pressure = if used_ratio >= 0.90 {
            "critical"
        } else if used_ratio >= 0.78 {
            "elevated"
        } else {
            "normal"
        }
        .to_string();

        LiveResourceMetrics {
            cpu_usage_pct,
            process_ram_mb,
            webview_ram_mb,
            ai_runtime_ram_mb: ai_ram_mb,
            voice_runtime_ram_mb: voice_ram_mb,
            total_tree_ram_mb,
            active_routing_tier,
            system_ram_used_mb,
            system_ram_total_mb,
            memory_pressure,
            last_inference_ms,
            last_task_ms,
            last_perception: None,
            runtime_status,
        }
    }
}

pub fn recommend_profile(
    total_ram_mb: u64,
    gpu_vram_mb: Option<u64>,
) -> (PerformanceProfile, Option<String>) {
    let has_strong_gpu = gpu_vram_mb.unwrap_or(0) >= 8192;
    let holo_id = super::models::HOLO_MODEL_ID.to_string();
    if total_ram_mb >= 28_000 || has_strong_gpu {
        (PerformanceProfile::Pro, Some(holo_id))
    } else if total_ram_mb >= 14_000 {
        (PerformanceProfile::Advanced, Some(holo_id))
    } else if total_ram_mb >= 7_000 {
        let model = if total_ram_mb >= 10_000 || gpu_vram_mb.unwrap_or(0) >= 3500 {
            Some(holo_id)
        } else {
            None
        };
        (PerformanceProfile::Balanced, model)
    } else {
        (PerformanceProfile::Lite, None)
    }
}

/// Classify whether a GPU adapter name is a dedicated discrete GPU vs integrated/shared-RAM graphics.
pub fn is_dedicated_gpu_name(name: &str) -> bool {
    let low = name.to_lowercase();
    if low.contains("microsoft basic") || low.contains("remote desktop") || low.contains("virtual") {
        return false;
    }
    if low.contains("nvidia")
        || low.contains("geforce")
        || low.contains("rtx")
        || low.contains("gtx")
        || low.contains("quadro")
        || low.contains("radeon rx")
        || low.contains("radeon pro")
        || low.contains("arc a")
        || low.contains("arc b")
    {
        return true;
    }
    false
}

/// Ultra-fast (< 2 ms) native Windows Registry GPU adapter enumeration (zero PowerShell/WMI
/// subprocess overhead at cold boot!). Reads 64-bit `HardwareInformation.qwMemorySize` (falling
/// back to 32-bit `HardwareInformation.MemorySize`) and strictly prefers discrete dGPUs (e.g.
/// NVIDIA RTX 3050 4096 MiB) over shared-RAM integrated graphics.
fn detect_gpu_native() -> (Option<String>, Option<u64>) {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn RegOpenKeyExW(
                hkey: isize,
                sub_key: *const u16,
                options: u32,
                sam_desired: u32,
                phk_result: *mut isize,
            ) -> i32;
            fn RegQueryValueExW(
                hkey: isize,
                value_name: *const u16,
                reserved: *const u32,
                lp_type: *mut u32,
                lp_data: *mut u8,
                lpcb_data: *mut u32,
            ) -> i32;
            fn RegCloseKey(hkey: isize) -> i32;
        }
        const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as isize;
        const KEY_READ: u32 = 0x20019;
        const REG_SZ: u32 = 1;
        const REG_BINARY: u32 = 3;
        const REG_DWORD: u32 = 4;
        const REG_QWORD: u32 = 11;

        let to_wide = |s: &str| -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        };

        let read_reg_string = |hkey: isize, name: &str| -> Option<String> {
            let wname = to_wide(name);
            let mut ty: u32 = 0;
            let mut len: u32 = 0;
            let rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    wname.as_ptr(),
                    std::ptr::null(),
                    &mut ty,
                    std::ptr::null_mut(),
                    &mut len,
                )
            };
            if rc != 0 || ty != REG_SZ || len < 2 || len > 4096 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            let rc2 = unsafe {
                RegQueryValueExW(
                    hkey,
                    wname.as_ptr(),
                    std::ptr::null(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut len,
                )
            };
            if rc2 != 0 {
                return None;
            }
            let u16s: Vec<u16> = buf
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&w| w != 0)
                .collect();
            let s = String::from_utf16_lossy(&u16s).trim().to_string();
            (!s.is_empty()).then_some(s)
        };

        let read_reg_u64 = |hkey: isize, name: &str| -> Option<u64> {
            let wname = to_wide(name);
            let mut ty: u32 = 0;
            let mut buf = [0u8; 8];
            let mut len: u32 = 8;
            let rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    wname.as_ptr(),
                    std::ptr::null(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut len,
                )
            };
            if rc != 0 {
                return None;
            }
            match (ty, len) {
                (REG_QWORD, 8) | (REG_BINARY, 8) => Some(u64::from_le_bytes(buf)),
                (REG_DWORD, 4) | (REG_BINARY, 4) => {
                    Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64)
                }
                _ => None,
            }
        };

        let mut parsed: Vec<(String, Option<u64>, bool)> = Vec::new();
        for idx in 0..16u32 {
            let sub = format!(
                "SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{idx:04}"
            );
            let wsub = to_wide(&sub);
            let mut hkey: isize = 0;
            let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wsub.as_ptr(), 0, KEY_READ, &mut hkey) };
            if rc != 0 || hkey == 0 {
                continue;
            }
            let name = read_reg_string(hkey, "DriverDesc")
                .or_else(|| read_reg_string(hkey, "HardwareInformation.AdapterString"));
            let vram_bytes = read_reg_u64(hkey, "HardwareInformation.qwMemorySize")
                .or_else(|| read_reg_u64(hkey, "HardwareInformation.MemorySize"));
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            if let Some(gpu) = name {
                let vram_mb = vram_bytes.map(|b| b / (1024 * 1024)).filter(|&mb| mb > 0);
                let dedicated = is_dedicated_gpu_name(&gpu);
                parsed.push((gpu, vram_mb, dedicated));
            }
        }
        parsed.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.unwrap_or(0).cmp(&a.1.unwrap_or(0))));
        if let Some((name, vram, _)) = parsed.into_iter().next() {
            return (Some(name), vram);
        }
    }
    (None, None)
}
