# NeuroNest Source-Code Reuse Plan

Upstream primary foundation: **DeskDive** (`https://github.com/lymvista/DeskDive`)
- Pinned upstream commit: `7f4f1fe33e49dc732ff5497c41c45519905a0acc` (`v0.4.0`, MIT OR Apache-2.0)

Secondary native automation library: **computer-use** (`https://github.com/lindoelio/computer-use`)
- Pinned upstream commit: `780bb89e9bb7cfc8a43f999a273b312c832a9a3b` (`v0.4.0`, MIT OR Apache-2.0)

## Component Classification

| Subsystem | Source | Action | Rationale |
| --- | --- | --- | --- |
| Core Desktop Abstraction (`src/desktop/`) | DeskDive | **REUSE** | Production Win32/X11/Wayland/macOS screen capture, DPI geometry, focus, low-level hooks, and physical input injection. |
| Single-Owner Control & Safety Gate (`src/control/`) | DeskDive | **ADAPT** | Retain single-owner authority, physical mouse/keyboard takeover, double-Escape emergency stop, and local confirmation cards; integrate NeuroNest deny-by-default permission policy. |
| Native Click-Through Overlay & HUD (`src/overlay/`) | DeskDive | **ADAPT** | Reuse Win32/X11/Wayland/macOS layered HUD windows and HUD-exclusion from screenshots; expose typed highlight/circle/rect/arrow/annotation/cursor controls to NeuroNest Guide & Execute modes. |
| Resident Daemon & Local IPC (`src/daemon/`) | DeskDive | **REUSE / WRAP** | Retain authenticated local IPC and job runner; wrap cleanly behind the Tauri desktop backend. |
| Inference Role Routing (`src/models/`) | DeskDive | **ADAPT** | Keep swappable Brain/Decide/Motor/Verify/Speech interfaces and local OpenAI-compatible/Ollama adapters; add managed `llama.cpp` GGUF runtime integration and model lifecycle management. |
| Audio Capture (`src/audio/`) | DeskDive | **ADAPT** | Reuse `cpal` cross-platform audio capture and resampling; add real-time RMS waveform streaming, `whisper.cpp` offline STT, and native OS / Piper TTS. |
| Native UI Automation & OCR | `computer-use` | **WRAP** | Consume `computer_use` via pinned Rust crate dependency for Windows UI Automation (tree walk, element invoke, text input), native OCR (`Media.Ocr`), window discovery, and Linux AT-SPI / macOS AX parity. |
| Intelligent Task Router (`src/neuronest/router.rs`) | Original | **BUILD** | 4-level resource-aware router (Level 0 model-free native commands -> Level 1 local LLM -> Level 2 native UIA -> Level 3 vision AI). |
| Hardware & Resource Manager (`src/neuronest/hardware.rs`) | Original | **BUILD** | Real CPU/RAM/GPU/disk detection, 4 profiles (`Lite`, `Balanced`, `Advanced`, `Pro`), live telemetry, and memory-pressure guardrails. |
| Local Model Manager (`src/neuronest/models.rs`) | Original | **BUILD** | GGUF catalog (Qwen3.5-0.8B/2B/4B Q4_K_M), resumable download with SHA-256 verification, consent before download, pause/cancel/delete/switch, and managed `llama-server` / local runtime lifecycle. |
| Deny-by-Default Permission Engine (`src/neuronest/security.rs`) | Original | **BUILD** | Independent of AI model; explicit capability grants (screen, mic, control, files, clipboard, network), session-bound confirmation tokens, prompt-injection defense, no unrestricted shell. |
| Safe File Manager & Undo (`src/neuronest/files.rs`) | Original | **BUILD** | Deterministic search/list/create/categorize/rename/copy/move/dedupe/organize within approved folder scopes, canonical path & symlink traversal protection, Recycle Bin / Trash instead of permanent delete, SQLite-backed undo. |
| Result Verifier (`src/neuronest/verification.rs`) | Original | **BUILD** | Post-action verification via process state, window state, UIA state, filesystem state, OCR, and bounded recovery; reports `unverified` instead of guessing success. |
| Local SQLite Storage (`src/neuronest/storage.rs`) | Original | **BUILD** | Local SQLite database with schema migrations for task history, settings, model catalog/installs, permission grants, resource metrics, and undo records. |
| Skydive-Inspired Desktop App (`src-tauri/` + `frontend/`) | Original | **BUILD** | Tauri v2 + React + TypeScript + Tailwind CSS: compact floating pill assistant (all 17 real backend-driven states, live audio waveform, Guide/Execute toggle, Stop/Pause), plus secondary control window (`Home`, `Activity`, `Local Models`, `Permissions`, `Performance`, `Settings`) and first-run onboarding. |
| Terminal TUI (`src/tui/`) | DeskDive | **REUSE** | Keep intact for headless/CLI diagnostics without duplicating logic. |
