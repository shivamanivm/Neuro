# NEURO V3 — PRODUCT VISION & NON-NEGOTIABLE PRINCIPLES

**Application**: Neuro / NeuroNest (V3 Production Candidate)  
**Tagline**: *Your computer. Your AI. Your control.*  
**Primary Foundation**: DeskDive (`src/` native Rust core) + `computer-use` (Windows UI Automation) + Tauri v2 + React/TypeScript  
**Active Repository**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest`  
**Active Branch**: `feat/neuro-autonomous-v2` (rollback tag `v2-rollback-f0ef4b8`)  
**Last Updated**: 2026-12-23 IST

---

## 1. Mission Statement

Neuro is a free, open-source, offline-first, accessibility-first desktop AI assistant inspired by the real-time responsiveness and interaction quality of ChatGPT SkyDive. It is engineered around the needs of ordinary laptop owners — and specifically disabled users who may depend entirely on hands-free voice or single-input operation to use Windows independently.

Neuro must behave like an attentive, genuinely general-purpose desktop partner rather than a brittle set of scripted macros:

- **Screen-First Situational Awareness**: Understands the active foreground window, visible UI Automation tree, live Chrome DOM/Shadow DOM/iframe state, and visual pixels *before* acting.
- **Non-Intrusion & User Work Protection**: Never types or clicks into an unrelated active user window (such as ChatGPT, an IDE, or a document editor). When switching to a different target app/browser, cleanly yields/minimizes unrelated foreground windows and verifies target window ownership before sending keyboard or pointer input.
- **Zero Scripting**: Zero hardcoded website lookup tables (`KNOWN_SITES`), zero hardcoded application workflows, and zero benchmark answer shortcuts. Every app is dynamically discovered via Windows StartApps / Win32 window enumeration; every webpage and native UI is operated dynamically via universal primitives.
- **Hands-Free Multilingual Voice**: Understands natural English, Indian English, Hindi/Hinglish, Telugu (`తెలుగు`), Kannada (`ಕನ್ನಡ`), and mixed-language/self-corrected commands in milliseconds without corrupting dictated text.
- **Independent Safety & Human Authority**: Every mutating desktop action, browser DOM write, hardware control, file operation, and held external commit passes through a single local `ActionDispatcher` policy boundary that enforces explicit permissions, read-only `Answer`/`Guide`/`Draft` modes, prompt-injection defenses, CAPTCHA/login/QR human handoff, instant physical-mouse takeover pause, and `< 1 ms` out-of-band Emergency Stop.

---

## 2. Non-Negotiable Core Principles

| # | Principle | Enforced Invariant |
|---|---|---|
| 1 | **Offline-First & Zero Mandatory Paid APIs** | Default provider is 100% local `Holo2-4B` (`llama.cpp` Vulkan/CPU) + local `whisper.cpp`. Optional NVIDIA NIM BYOK requires explicit user opt-in, DPAPI-encrypted key storage, and `NetworkAccess` permission; never falls back silently to cloud APIs. |
| 2 | **Ordinary Laptop Hardware Budget** | Tuned for HP Victus (`Ryzen 5 5600H`, `RTX 3050 4 GB VRAM`, `15.7 GB RAM`, `1920×1080 144 Hz` at 125% DPI) with automatic CPU-only and low-RAM fallbacks (`-ngl 0`). |
| 3 | **True Universal Automation** | Enforced by automated test `strict_no_scripting_router_and_engine_have_zero_hardcoded_sites_or_apps`. |
| 4 | **Non-Intrusive Execution** | Target Ownership Guard + `yield_unrelated_foreground_window()` prevents cross-window leaks (e.g. typing URLs into ChatGPT/IDE). |
| 5 | **Honest Verification & Accurate UI State** | Separates execution receipts from independent post-action evidence; never self-certifies `Done` after 0 verified actions or 1-action compound launches; exposes explicit `WaitingAnswer`, `WaitingConfirmation`, `VisionModelRequired`, `Blocked`, `Partial`, `Unverified` states. |
| 6 | **Strict Privacy & Security** | Loopback-only IPC (`127.0.0.1`), DPAPI secret protection, no telemetry/cloud logging, password/auth/CAPTCHA/QR handoff, prompt-injection filtering, shell tool refusal, scoped file operations with undo journal. |
| 7 | **Zero Orphan Background Processes** | Windows Kill-on-Close Job Objects terminate managed `llama-server.exe` and `whisper-server.exe` cleanly on app exit or crash. |
| 8 | **Honest Engineering Reporting** | Every claim is backed by reproducible test evidence; unverified targets (Linux/macOS live runs, direct SkyDive side-by-side, real human microphone room recordings) are explicitly marked `NOT VERIFIED` or `HUMAN VALIDATION REQUIRED`. |
