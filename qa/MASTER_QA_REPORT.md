# NeuroNest Master QA Report

- **Application**: NeuroNest `v0.1.0` (QA Branch: `qa/audit-repair-v0.1`, upstream DeskDive `7f4f1fe3`, `computer-use` `780bb89e`)
- **Audit & Verification Date**: 2026-12-20
- **Host Environment**: Windows 11 x86_64, 12 logical cores, 15.6 GB RAM (`Advanced` profile), AMD Radeon Graphics (8 GB) + NVIDIA RTX 3050 Laptop GPU (4 GB), Rust 1.100.1, MSVC 14.44, Node v26.15.1

## Executive Summary
NeuroNest `v0.1.0` was audited, repaired, and redesigned into an **Accessibility-First, Hands-Free Complete Desktop Control Engine** built on an **Intent-First + On-Demand Vision** architecture:
- **Zero Hardcoded Scripts**: Deleted all website tables (`KNOWN_SITES`), web-search phrase parsers, app allowlists, and shortcut tables across `router.rs`, `apps.rs`, and `desktop_agent.rs` (enforced by automated source-audit regression test). Installed Windows Win32 + UWP apps are discovered dynamically at startup via `Get-StartApps` (113 apps on test host).
- **Intent-First (< 3 s, 0 Screenshots) + On-Demand Vision**: Phase 1 resolves app launches, new-tab URL navigation, window focus/control, and text typing in ~0.7–1.2 s with zero screenshots; Phase 2 captures `896×504` HUD-excluded screenshots strictly when visual interaction is required (Guide Mode, screen questions, or clicking inside loaded webpages).
- **Complete Hands-Free Desktop Ownership**: Automatic focus yield, `340×56` bottom-right compact execution status chip above the taskbar clock, `24 px` Pill Click Shield, atomic clipboard-preserving UTF-16 typing (fixing WinUI3 Notepad `RichEditD2DPT` / `VK_PACKET` character corruption), native Win32 media/volume keys, TTS spoken confirmation, physical mouse takeover pause, and `0 ms` emergency stop.

## Verified Metrics
- **Automated Tests Passing**: **19/19** offline NeuroNest tests PASSING (`5/5` lib unit tests for dynamic `AppCatalog`, URL validation, complete-control tool parser, `computer-use` schema & UIA parser + `5/5` benchmark/stress/regression tests + `2/2` GGUF+`mmproj` vision runtime checks + `7/7` no-scripting/security/SQLite/file-undo suite) + **100/100** routing benchmark cases + **120/120** stress cycles + **207/209** upstream DeskDive lib tests + Frontend TypeScript & Vite build (**PASS**, 6.61 s).
- **Live Accessibility Workflows Verified on Windows 11 (`Qwen2.5-VL-3B-Instruct`, Vulkan `-ngl 99`)**:
  - `"open microsoft store"`: **1.72 – 1.88 s**, **0 screenshots**, real Microsoft Store UWP foreground verified (`qa/screenshots/live_w1_microsoft_store.jpg`).
  - `"open youtube"`: **1.52 – 2.29 s**, **0 screenshots**, brand-new Edge tab verified (`qa/screenshots/live_w2_youtube.jpg`).
  - `"open youtube and play a relaxing music video"`: Turn 1 opens YouTube in a new tab (0 screenshots), On-Demand Vision locates & clicks a video thumbnail cleanly (`12 Hours of Relaxing Sleep Music... - YouTube` playing live in `qa/screenshots/live_w3_youtube_video.jpg`; stalls trip the 3-repeat circuit breaker honestly instead of false completion).
  - `"open notepad and write a short welcome message"`: **6.84 s**, **0 screenshots**, **100% verbatim** text verified via Windows UI Automation `TextPattern` (`'Welcome to our new application!'`, `qa/screenshots/live_w4_notepad.jpg`).
  - Guide Mode (`0` actions), deny-by-default `ComputerControl` block (`actions=0`), high-risk Confirmation gate, `0 ms` emergency stop, physical mouse takeover (`paused=true`), and `0` orphan `llama-server.exe` cleanup all verified live.
- **Production Binary, Shortcut & Installers Verified**:
  - `target/release/neuronest.exe` launched natively via Desktop shortcut `NeuroNest.lnk` (**19.2 MB** idle working set, single-instance guard verified `count=1`, `WDA_EXCLUDEFROMCAPTURE` active on floating pill, `0` orphan `llama-server.exe`).
  - `NeuroNest_0.1.0_x64-setup.exe` (**4.85 MiB**) and `NeuroNest_0.1.0_x64_en-US.msi` (**6.75 MiB**) freshly generated with zero compiler warnings.
- **Honest Release Classification**: **BETA / RELEASE CANDIDATE (Windows x64)**. Held below Public Release due to unsigned Windows installer status, pending Linux/macOS native verification, and inherent spatial-click variance of local 3B quantized VLMs on complex dynamic webpages (documented honestly in `qa/AI_BENCHMARK_REPORT.md`).
