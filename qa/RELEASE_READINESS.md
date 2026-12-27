# Release Readiness Assessment

- **Classification**: **RELEASE CANDIDATE / BETA (Windows x64)** | **Cross-Platform Architecture Ready (Pending Native Linux/macOS Tests)**
- **Date**: 2026-12-20

## Gate Evaluation
- [x] **Zero hardcoded website/app/search scripts** (`src/neuronest/router.rs`, `apps.rs`, `desktop_agent.rs` audited via automated regression test; 113 installed Windows apps discovered dynamically via `Get-StartApps`)
- [x] **Zero unresolved P0 or P1 defects** (including WinUI3 Notepad `RichEditD2DPT` / `VK_PACKET` fix, pill focus/click-shield fix, and exact launched-browser foreground verification)
- [x] **Intent-First (< 3 s, 0 screenshots) + On-Demand Vision verified live on Windows 11** (`open microsoft store` 1.88 s / 0 shots, `open youtube` 1.52–2.29 s / 0 shots, `open youtube and play a relaxing music video` live playback via on-demand Vision, `open notepad and write a short welcome message` verbatim UIA TextPattern match, `0` orphan `llama-server.exe`)
- [x] **Independent Deny-by-Default Permission Gate & Safety Controls verified** (`ScreenCapture` + `ComputerControl` enforced, strict `http(s)://` + anti-placeholder URL validation, shell/regedit refusal, password-field refusal, single-use confirmation tokens, prompt-injection guard)
- [x] **Guide Mode, Bottom-Right Execution Chip & Pill Click Shield verified** (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WDA_EXCLUDEFROMCAPTURE`, `340×56` non-obstructive corner chip, `24 px` click shield, `0` clicks injected in Guide Mode)
- [x] **Emergency stop & takeover reliable** (visible Stop button, global Win32 double-Escape monitor, `0 ms` stop transition, > 35 px physical mouse takeover detection, 3-repeat / 5-stall circuit breaker)
- [x] **Zero known data-loss risks** (approved folder scoping, ancestor symlink guard, Recycle Bin deletion, transactional batch undo)
- [x] **Native Windows production release, Desktop shortcut & installers verified** (`neuronest.exe` **19.2 MB** idle RAM, single-instance guard verified, Desktop `NeuroNest.lnk` verified, `NeuroNest_0.1.0_x64-setup.exe` **4.85 MiB**, `NeuroNest_0.1.0_x64_en-US.msi` **6.75 MiB**)
- [x] **Automated test suites passing** (**19/19** offline NeuroNest Rust tests + 100/100 routing benchmark + 120/120 stress cycles + frontend TS/Vite production build with 0 compiler warnings)
- [ ] **Code signing**: Local Windows installers are unsigned (SmartScreen prompt expected until Authenticode credentials are configured)
- [ ] **Linux & macOS native runtime verification**: Pending native Linux/macOS test hosts
- [ ] **Local 3B/7B VLM multi-step ceiling**: Complex dynamic webpage clicks can occasionally vary at 3B parameter scale; circuit breakers prevent false completion and `UI-TARS-1.5-7B` remains selectable in Local Models (documented honestly in `qa/AI_BENCHMARK_REPORT.md`)
