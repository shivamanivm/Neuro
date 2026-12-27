# NEURO — PERFORMANCE BENCHMARKS

**Hardware:** HP Victus (AMD Ryzen 5 5600H, NVIDIA RTX 3050 Laptop GPU 4 GB VRAM, 16 GB RAM, Windows 11, 1920×1080 144 Hz).  
**Honesty Rule:** Only directly measured values are reported. External systems not executed side-by-side in this session (e.g., proprietary ChatGPT Skydive, live OpenUltron runtime) are marked `NOT VERIFIED`.

## 1. Measured NeuroNest Metrics (Windows 11 Release Binary)
| Metric | Before Upgrade (`8e4e09f`) | After Upgrade (`HEAD`) | Notes / Source |
|---|---:|---:|---|
| **Cold Startup (isolated DB)** | `3,053 ms` | `3,086 ms` | `skydive-windows-smoke.ps1` (`window_ready: true`) |
| **Native Working Set (RAM)** | `47.32 MiB` | `47.56 MiB` (smoke) / `15.9 MiB` (idle) | Single native Rust binary (`0` Python/PyO3 overhead) |
| **Deterministic Local Query** | `270 ms` | **`204 ms`** | `skydive-typed-task-smoke.ps1` (`Battery: 100%`) |
| **Focused Control Win32 Query** | `< 0.5 ms` | `< 0.5 ms` | Pure Win32 `GetGUIThreadInfo` (`uia_win32.rs`) |
| **Single-IPC COM UIA Snapshot** | `35–120 ms` | `35–120 ms` | Native Rust UIAutomationCore (matches/beats OpenUltron ~100 ms) |
| **NVIDIA Keep-Alive Warm-Up** | N/A (cold first call) | **`157 ms`** | `warm_connection()` on startup/opt-in |
| **NVIDIA Live Text Inference** | `512–851 ms` | **`453–703 ms`** | `nano-omni` (`453 ms`), `lightning` (`512–565 ms`), multi-turn (`703 ms`) |
| **NVIDIA Chrome Search (No CDP, Live NIM Vision 503 Outage)** | `94,900 ms` (**FAILED `HTTP 503`**) | **`7,196 ms`** (**`completed / verified`**) | **13.2× faster** & zero-crash recovery |
| **NVIDIA Persistent Multi-Turn Recall** | Disconnected (0 prior turns) | **`864 ms`** | Full 1M-context rolling session |
| **Local `Holo2-4B` Turn Latency (`p50`)** | `1,567 ms` | `1,567 ms` | Preserved compact 4K single-turn path |
| **Orphan Background Processes on Exit** | `0` | `0` | Windows Job Object + graceful Tauri exit |

## 2. Comparative Reference Status
- **OpenUltron:** Source-audited in full; live side-by-side Windows benchmark execution `NOT VERIFIED` in this session (documented in `NEURO_REMAINING_ISSUES.md`). Source analysis confirmed OpenUltron creates a new `httpx` TCP+TLS socket per request and polls HUD state every 4 s, whereas NeuroNest uses pooled TCP keep-alive sockets and real-time Tauri push events.
- **OpenJarvis:** Source-audited in full; Rust `orchestrator.rs` is a single-turn stub and `hardware.rs` lacks Windows CPU/RAM detection.
- **ChatGPT Skydive:** Proprietary external reference (`NOT VERIFIED`).


---

## Neuro V6 Measured Performance & W11 Ablation Addendum (2026-12-26)

Hardware: AMD Ryzen 5 5600H (6C/12T), NVIDIA RTX 3050 Laptop 4 GB VRAM, 16 GB RAM, Windows 11, 1 display (`1920x1080 @ 125%`).

| Metric | V5 Frozen Baseline (`d62dde18`) | V6 R2 Installed (`ca0bf109`) | Delta / Note |
|---|---:|---:|---|
| Cold first-HWND launch | `871 ms` | **`542 ms`** | `1.61x` faster |
| Live-trial cold startup p50 (`n=27`) | — | **`641.0 ms`** (`max 3875.0 ms`) | Measured across live runs |
| Idle `neuronest.exe` working set | `50.3 MB` | **`38.1 MB`** | `-24.3%` RAM |
| Orphan workers after exit | `0` | **`0`** | Clean shutdown verified |
| Monotonic Stop ack (`SAFE-04`) | `UNKNOWN` (uninstrumented) | **`10.70 ms` / `13.07 ms`** | `< 250 ms` target; `0` post-gate OS inputs |
| `Holo2-4B` JSON Control p50 (`n=10`) | `647.99 ms` (`28.1` tok, `9/10` valid, `6/10` acc) | **Retained default** | Control |
| `Holo2-4B` Compact GBNF (`enable_thinking=false`, `n=10`) | — | `381.39 ms` (`16.1` tok, `0/10` valid/acc) | **Rejected** (`experimental_compact_policy = false`) |
