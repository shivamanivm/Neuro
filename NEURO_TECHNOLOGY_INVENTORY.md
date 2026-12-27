# NEURO V3 — TECHNOLOGY & DEPENDENCY INVENTORY

**Last Updated**: 2026-12-23 IST  
**Active Directory**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest`

---

## 1. Core Application Stack

| Layer | Technology / Crate | Role in Neuro V3 | License / Notes |
|---|---|---|---|
| **Backend Core** | Rust (`edition = 2024`, Cargo workspace `deskdive` v0.4.0 + `neuronest` v0.1.0) | Native orchestration, perception, voice DSP, safety dispatcher, CDP, UIA, SQLite | Apache-2.0 / MIT (DeskDive attribution preserved) |
| **Async Runtime** | `tokio` + `tokio-util` (`CancellationToken`) | Preemptive task cancellation, mid-task steering, async HTTP/WebSocket I/O | MIT |
| **Desktop Shell** | Tauri v2 (`tauri`, `tauri-plugin-global-shortcut`, `tauri-plugin-autostart`) | Native Windows desktop window, floating Skydive pill, tray/quit lifecycle, NSIS/MSI bundling | Apache-2.0 / MIT |
| **Frontend UI** | React 18 + TypeScript + Vite 6.4.6 + Tailwind CSS + Lucide Icons | Dashboard, Floating Pill HUD, Mic Calibration, Learned Memory UI, Process-Tree Telemetry | MIT |
| **Native Automation** | `computer-use` + `windows-sys` + `uiautomation` (COM UIA) + Win32 FFI (`user32`, `gdi32`, `advapi32`, `crypt32`, `kernel32`) | Bounded COM UIA, UWP `CoreWindow` inspection, DPI-exact `SendInput`, clipboard UTF-16 bulk paste, Registry GPU detection, DPAPI encryption, Job Objects | Open-source / Windows OS APIs |
| **Browser Automation** | `tokio-tungstenite` + `reqwest` + `url` | Loopback-only Chrome DevTools Protocol (`127.0.0.1:<port>`), Shadow DOM + iframe inspection, `Page.bringToFront`, tab/origin scoping | MIT / Apache-2.0 |
| **Local Multimodal AI** | `llama.cpp` (`llama-server.exe`, Vulkan1 + CPU) + `Holo2-4B.Q4_K_S.gguf` + `Holo2-4B.mmproj-Q8_0.gguf` | Local offline reasoning, planning, visual screen grounding (`--image-min-tokens 512 --image-max-tokens 1024`), Ollama auto-detect | MIT / Open weights |
| **Optional Cloud AI (BYOK)** | NVIDIA NIM OpenAI-compatible REST API (`src/neuronest/nvidia.rs`) | Strictly opt-in cloud reasoning/vision; DPAPI-encrypted key; gated by `NetworkAccess` | Optional BYOK |
| **Local Offline Voice STT** | `cpal` + custom Rust DSP (`voice.rs`) + `whisper.cpp` (`whisper-server.exe`) + `ggml-small-q5_1.bin` (`190 MB`) & `ggml-large-v3-turbo-q5_0.bin` (`574 MB`) | Single-pass raw PCM16 capture, adaptive VAD, smart chunking, `verbose_json` calibrated STT for EN/HI/TE/KN | MIT |
| **Local TTS** | Native Windows SAPI / System TTS (toggleable) | Hands-free spoken task feedback | Windows OS API |
| **Persistence** | `rusqlite` (bundled SQLite) | Settings, task history, permissions, file undo journal, working scratchpad, TTL-pruned & Jaccard-deduplicated long-term memory | MIT / Public Domain |
| **Vision Processing** | `image` + `xxhash-rust` + `base64` | Fused bilinear downscale (`960×544`), `xxh3` frame deduplication, tile-aware diffing, JPEG q=72 | MIT / Apache-2.0 |
| **System Telemetry** | `sysinfo` (targeted PID & process refresh) + Win32 Registry FFI | Recursive process-tree RAM accounting (Native + WebView2 + AI + Voice), CPU%, GPU VRAM | MIT |
| **Benchmark / QA Tooling** | Python 3.12 (`scripts/voice_benchmark.py`), PowerShell (`scripts/skydive-*.ps1`), Cargo integration tests | Reproducible offline voice WER/CER/FAR evaluation, release smoke & perception benchmarks (NOT required at runtime by end users) | Dev-only |

---

## 2. Installed Local Runtime Assets (Verified on HP Victus)
- `%LOCALAPPDATA%\NeuroNest\runtime\llama-server.exe` (Vulkan1 + CPU)
- `%LOCALAPPDATA%\NeuroNest\runtime\whisper-server.exe` (CPU, 0 MiB GPU VRAM)
- `%LOCALAPPDATA%\NeuroNest\models\Holo2-4B.Q4_K_S.gguf` + `Holo2-4B.mmproj-Q8_0.gguf`
- `%LOCALAPPDATA%\NeuroNest\models\ggml-small-q5_1.bin` (`190 MB`, default `auto`/`en`/`hi`)
- `%LOCALAPPDATA%\NeuroNest\models\ggml-large-v3-turbo-q5_0.bin` (`574 MB`, `te`/`kn` precision lane)

---

## 3. Prohibited Runtime Dependencies (Verified Absent in Production App)
- Zero Electron runtime
- Zero mandatory Python runtime for end users
- Zero Docker containers
- Zero hosted databases or mandatory cloud accounts/subscriptions
- Zero hardcoded credentials or telemetry endpoints
