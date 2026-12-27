# NeuroNest Architecture

**Your computer. Your AI. Your control.**

NeuroNest implements a **Resource-Aware Hybrid Intelligence Architecture** built directly on **DeskDive** (`7f4f1fe3`) and **computer-use** (`780bb89e`), packaged as a native **Tauri v2 + React + TypeScript + Tailwind CSS** desktop application with **SQLite** local storage.

## High-Level Layers

1. **Desktop UI (`frontend/` + `src-tauri/`)**
   - **Floating Assistant Pill (`#assistant`)**: Compact, translucent, always-on-top, draggable pill with top-left/center/right docking, real-time audio-level reactive waveform, 17 backend-driven states, Guide/Execute mode toggle, Pause/Resume/Stop controls, and session-bound Confirmation cards.
   - **Secondary Control Window (`#main`)**: `Home`, `Activity`, `Local Models`, `Permissions`, `Performance`, `Settings`, plus first-launch onboarding.
   - Strict CSP and least-privilege Tauri v2 capabilities (no unrestricted shell or filesystem plugins exposed to the WebView).

2. **Intelligent 4-Level Task Router (`src/neuronest/router.rs`)**
   - **Level 0 — Model-Free Execution**: Deterministic allowlisted native commands (launch Calculator/Notepad/Chrome/Edge/Settings, check battery, check disk space, system info, volume control, scoped file listing/creation/organize preview) without loading any AI model.
   - **Level 1 — Local Language Model**: Small local GGUF models (`Qwen3.5-0.8B / 2B / 4B Q4_K_M`) via `llama.cpp` / strictly loopback (`127.0.0.1`) OpenAI-compatible runtime.
   - **Level 2 — Native UI Automation**: Structured accessibility tree inspection and control invocation via `computer-use` (Windows UI Automation, Linux AT-SPI, macOS AX).
   - **Level 3 — Visual Intelligence**: Local OS OCR (`Windows.Media.Ocr` / macOS Vision) and vision inference only when accessibility data is insufficient or explicitly requested.

3. **Hardware & Resource Manager (`src/neuronest/hardware.rs`)**
   - Detects CPU brand/cores/arch, RAM, GPU, free disk space, OS, and supported inference backends (`cpu`, `cuda`, `vulkan`, `metal`).
   - Classifies host into `Lite`, `Balanced`, `Advanced`, or `Pro` profiles and monitors live CPU, process RAM, and memory pressure.

4. **Independent Security & Permission Engine (`src/neuronest/security.rs`)**
   - Enforced independently of any AI model.
   - Deny-by-default capabilities (`screen_capture`, `microphone`, `computer_control`, `clipboard`, `file_access`, `network_access`, `system_changes`).
   - Single-use, session-bound, 5-minute TTL confirmation tokens for high/critical risk actions.
   - Prompt-injection and shell-escape detector.

5. **Safe Local File Manager & Result Verifier (`src/neuronest/files.rs`, `src/neuronest/verification.rs`)**
   - Canonical path validation, approved folder scoping, `..` traversal and symlink rejection, Recycle Bin / Trash via `trash`, SHA-256 duplicate detection, and SQLite-backed undo.
   - Post-action verification via process state and filesystem checks; reports `unverified` rather than assuming success.

6. **DeskDive Runtime Core (`src/desktop/`, `src/control/`, `src/overlay/`, `src/audio/`)**
   - Reused single-owner desktop control, physical mouse/keyboard takeover, double-Escape emergency stop, native click-through HUD exclusion, and `cpal` audio capture.
