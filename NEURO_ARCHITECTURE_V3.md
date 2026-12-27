# NEURO V3 — SYSTEM ARCHITECTURE & SUBSYSTEM EVALUATION

**Last Updated**: 2026-12-23 IST  
**Repository**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest`

---

## 1. High-Level V3 Architecture

Neuro V3 implements a **4-Level Resource-Aware, Screen-First, Event-Driven Hybrid Intelligence Architecture** built around a single native Rust core (`src/neuronest/`) embedded inside a lightweight Tauri v2 Windows shell (`src-tauri/`) with a React + TypeScript UI (`frontend/`).

```text
                      USER (Voice / Typed / Mid-Task Redirection)
                                          │
                                          ▼
          ┌──────────────────────────────────────────────────────────┐
          │  Tauri v2 Desktop Shell + Skydive Floating Pill (React)  │
          │  • Top compact cylinder HUD + 1-2 line task/action bar   │
          │  • In-app Mic Calibration & STT Diagnostic + Memory UI   │
          │  • Always-on-top independent 50% Glowing AI Cursor       │
          └───────────────────────────┬──────────────────────────────┘
                                      │ Loopback Tauri IPC
                                      ▼
          ┌──────────────────────────────────────────────────────────┐
          │   V3 Voice & Sub-ms Linguistic Pre-Processing Pipeline   │
          │  • Dual-Lane cpal raw PCM16 capture (no double DSP!)     │
          │  • Single-pass DSP (85Hz HPF, AGC, 10th-pct adaptive VAD)│
          │  • Preemptive CancellationToken on partial whisper HTTP  │
          │  • verbose_json decoder calibration (avg_logprob/no_sp)  │
          │  • Sub-ms self_correct.rs (EN/HI/TE/KN mixed + typos)    │
          │  • SessionController conversational follow-ups (ordinal) │
          └───────────────────────────┬──────────────────────────────┘
                                      │
                                      ▼
          ┌──────────────────────────────────────────────────────────┐
          │           4-Level Adaptive Execution Router              │
          │  L1: Zero-LLM Deterministic Dispatcher (< 20 ms)         │
          │      (Battery, Storage, Volume, Brightness WMI, App Open,│
          │       Scroll, Window Control, Files+Undo, Recall)        │
          │  L2: Fast-Loop Semantic Perception (< 35 ms, 0 pixels)   │
          │      • Chrome CDP: Main DOM + Shadow DOM + same-origin   │
          │        iframes (160 ranked controls, inner SPA scroll,   │
          │        target="_blank" tab follow, QR/auth wall guard)   │
          │      • Native Win32 COM UIA: bounded worker (<=1.4s),    │
          │        UWP CoreWindow child walk (Settings/Calculator),  │
          │        125%/150% DPI physical->logical exact click map   │
          │  L3: Local Multimodal VLM (Holo2-4B Q4_K_S + Q8_0 mmproj)│
          │      • RTX 3050 Vulkan1 full offload (46–51 tok/s),      │
          │        960x544 32px-aligned capture + --image-min-tokens │
          │        512, KV-cache reuse, FailureClass 7-way recovery  │
          │  L4: Optional User Opt-In BYOK Cloud (NVIDIA NIM API)    │
          │      • DPAPI-encrypted key, explicit NetworkAccess gate, │
          │        model dropdown, never silent fallback             │
          └───────────────────────────┬──────────────────────────────┘
                                      │
                                      ▼
          ┌──────────────────────────────────────────────────────────┐
          │      Single Policy Boundary: ActionDispatcher            │
          │  • Mode gate (Answer / Guide / Draft / Execute)          │
          │  • Capability permissions + ExclusionConstraints         │
          │  • Non-Intrusion Target Ownership Guard + Window Yield   │
          │  • Prepare-First Hold-at-Commit bound confirmation       │
          │  • Prompt-injection & shell refusal + <1ms EmergencyStop │
          └───────────────────────────┬──────────────────────────────┘
                                      │
                                      ▼
          ┌──────────────────────────────────────────────────────────┐
          │  Native Execution + Persistent Memory + Process Telemetry│
          │  • Win32 SendInput + clipboard-preserving bulk UTF-16    │
          │    (1,000+ lines atomic paste, summarized receipts)      │
          │  • WMI Laptop Brightness (zero UAC/admin)                │
          │  • SQLite (tasks, settings, undo, TTL-pruned & Jaccard-  │
          │    deduplicated long-term memory + working scratchpad)   │
          │  • Recursive process-tree RAM telemetry (Native +        │
          │    WebView2 + llama-server + whisper-server)             │
          │  • Win32 Registry native GPU probe (< 10 ms, 0 PS spawn) │
          └──────────────────────────────────────────────────────────┘
```

---

## 2. Core Subsystem Map (`src/neuronest/`)

| Module | Responsibility |
|---|---|
| `mod.rs` | Top-level `NeuroNestEngine`, lifecycle management, fast-path dispatcher integration, step `0c`/`0d` anaphora & conversational follow-up resolution, process-tree metrics (`sample_metrics_with_tree`). |
| `desktop_agent.rs` | Closed-loop screen-first autonomous agent (`run_desktop_agent`), `FailureClass` 7-class taxonomy & active recovery, Target Ownership Guard, cross-app `pending_app_switch_target`, bulk `repeat_lines` completeness nudge, pre-commit empty-field guard, search-to-open completeness guard, compound-goal premature-Done guard. |
| `browser_cdp.rs` | Loopback-only Chrome DevTools Protocol adapter: deep DOM + Shadow DOM + same-origin iframe inspection (`160` controls, goal keyword ranking, off-viewport match hints), `activate_cdp_tab` (`Page.bringToFront`), `target="_blank"` tab tracking, same-registrable-site redirect tolerance, visible-only password/email/QR/CAPTCHA wall detection, inner SPA container scrolling, expanded CDP keyboard dispatch. |
| `uia_win32.rs` | Bounded Windows COM `UIAutomationCore` worker (`<= 850 ms` on Chromium, `<= 1400 ms` on native apps), UWP child `CoreWindow` enumeration (`< 8` controls threshold), fast Win32 focused-control probe (`< 0.3 ms`), multi-monitor `rcWork` enumeration. |
| `vision.rs` | Persistent Win32 capture worker, `Dib::blit_reuse`, fused bilinear BGRA→RGB downscaling (`960×544` 32 px aligned), tile-aware `frame_diff_score`, JPEG quality `72` + `xxh3` frame deduplication cache, read-only `Text` node separation. |
| `automation.rs` | Native Win32 `SendInput` pointer/keyboard primitives with user-cursor restoration, clipboard-preserving UTF-16 bulk paste (`\r\n` normalization, dynamic settle, summarized receipts), `yield_unrelated_foreground_window`, robust `bring_hwnd_to_foreground`, `physical_primary_screen_size` (DPI-exact `EnumDisplaySettingsW`), WMI display brightness (`get`/`set`/`adjust_display_brightness`). |
| `voice.rs` | Single-pass raw PCM16 capture (`cpal`), 85 Hz HPF, RMS AGC, 10th-percentile capped adaptive noise-floor VAD, Smart VAD-valley chunking (`<= 6.4 s`), `whisper-server.exe` `verbose_json` decoder confidence calibration, ghost-segment filter, preemptive `CancellationToken` on partial HTTP requests, `diagnose_microphone()` live hardware calibration. |
| `self_correct.rs` | Sub-millisecond (`< 2 ms`) spoken/typed command self-correction: unquoted dictation boundary isolation, mid-utterance retraction (`"no wait"`, `"actually"`, `"sorry"`), mixed-language (English/Hindi/Telugu/Kannada) connector & typo normalization, multi-clause fuzzy/phonetic app repair against live `AppCatalog`. |
| `dispatcher.rs` | Single mandatory policy boundary (`ActionDispatcher`), `RealWindowsActuator` & test fake, `authorize_browser_dom_action`, `dispatch_approved_held_commit`, brightness/shortcut validation, cross-app semantic hazard guards. |
| `session.rs` | Versioned `ActiveRunState`, preemptive `CancellationToken` steering, `RecentResultItem` tracking, `resolve_conversational_followup()` (ordinals, alternates, continuations, deictic references), bound confirmation tokens. |
| `memory.rs` & `storage.rs` | SQLite persistence, schema migrations, `WorkingScratchpad`, TTL retention pruning (`prune_expired`), Jaccard (`>= 0.72`) semantic near-duplicate compaction, user memory inspect/delete/clear APIs. |
| `hardware.rs` & `models.rs` | Native Win32 Registry GPU/VRAM detection (`< 10 ms`, zero PowerShell subprocesses), `Holo2-4B` hybrid Vulkan1/CPU offload plans (`--image-min-tokens 512 --image-max-tokens 1024`), Ollama auto-detection & clean model shifting, Windows Kill-on-Close Job Object lifecycle, rolling `llama-server.log`. |
| `nvidia.rs` | Optional user opt-in NVIDIA NIM OpenAI-compatible provider, Windows DPAPI encrypted API key storage, model dropdown switching, zero default cloud transmission. |
| `custom_cursor.rs` & `overlay_bridge.rs` | Independent always-visible 50% glowing AI Cursor + DeskDive click-through Win32 HUD annotations (excluded from captured frames). |

---

## 3. Programming Language & Subsystem Trade-Off Evaluation (Rust vs Python vs C/C++)

| Subsystem | Chosen Implementation | Evaluated Alternative | Technical Decision Rationale |
|---|---|---|---|
| **Core Orchestration, Safety Gate, Win32/UIA, CDP, Capture** | **Rust + Tokio + Win32/COM FFI** | Python (`pywinauto` / `mss` / `asyncio`) | Rust delivers deterministic `< 25 ms` screen perception, `< 1 ms` Emergency Stop, zero GIL contention, `~36–48 MiB` native RAM footprint, and single-binary distribution with zero Python runtime required for end users. |
| **Local LLM & Vision Inference** | **C/C++ (`llama-server.exe`, Vulkan1 + CPU)** | Python PyTorch / `transformers` / `vllm` | `llama.cpp` runs `Holo2-4B Q4_K_S + mmproj-Q8_0` at `46–51 tok/s` generation & `1,100–1,380 tok/s` prompt eval inside `4 GiB` RTX 3050 VRAM with `~0` Python dependency bloat. |
| **Local Offline Speech-to-Text** | **Rust DSP (`voice.rs`) + C/C++ (`whisper-server.exe`)** | Python `faster-whisper` / `SpeechRecognition` | Evaluated directly in `scripts/voice_benchmark.py`. Native `whisper.cpp` (`ggml-small-q5_1`, `190 MB` RAM) + Rust single-pass DSP achieves `2.31% WER`, `0.0% FAR` (`4–5 ms` rejection), `1.02 s` warm p50, zero GPU VRAM contention with `Holo2-4B`, and eliminates bundling a 500+ MB Python runtime into the desktop installer. Python remains strictly a development/benchmark harness tool (`scripts/voice_benchmark.py`). |
| **Desktop UI Shell** | **Tauri v2 + React + TypeScript + Tailwind** | Electron | Native WebView2 keeps installer at `~6.2 MiB` NSIS / `~8.7 MiB` MSI vs `100+ MiB` Electron bundles, while preserving rich WCAG accessibility and fluid floating HUD rendering. |
