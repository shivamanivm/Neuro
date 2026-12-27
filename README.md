# NeuroNest

**Your computer. Your AI. Your control.**

NeuroNest is a free, open-source, offline-first AI desktop assistant built in Rust + Tauri v2 + React + TypeScript + Tailwind CSS, founded on [DeskDive](https://github.com/lymvista/DeskDive) and [computer-use](https://github.com/lindoelio/computer-use).

## Core Principles

- **Zero mandatory cloud infrastructure**: No required API keys, accounts, or subscriptions.
- **Resource-Aware 4-Level Task Router**:
  - **Level 0 (Model-Free)**: Instant allowlisted native commands (open apps, check battery/storage, system info, volume, scoped file management) without loading any AI model.
  - **Level 1 (Local LLM)**: Quantized GGUF models (`Qwen3.5-0.8B / 2B / 4B Q4_K_M`) via `llama.cpp` / loopback `127.0.0.1` inference.
  - **Level 2 (Native UI Automation)**: Structured Windows UI Automation / Linux AT-SPI / macOS AX via `computer-use`.
  - **Level 3 (Visual Intelligence)**: Local OS OCR (`Windows.Media.Ocr`) and vision inference only when needed.
- **Skydive-Inspired Floating Assistant**: Compact, translucent, always-on-top pill with live audio waveform, Guide & Execute modes, Pause/Stop controls, and session-bound Confirmation cards — plus a secondary control window (`Home`, `Activity`, `Local Models`, `Permissions`, `Performance`, `Settings`).
- **Independent Deny-by-Default Security**: All capabilities start denied in SQLite; high-risk actions require single-use local confirmation tokens; file operations are scoped to approved folders with traversal/symlink guards, Recycle Bin deletion, and SQLite undo.

## Quick Start (Development)

```powershell
npm run desktop:dev
```

## Production Build & Windows Installer

```powershell
npm run desktop:build
```

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md)
- [REUSE_PLAN.md](REUSE_PLAN.md)
- [SECURITY.md](SECURITY.md)
- [BUILD.md](BUILD.md)
- [STATUS.md](STATUS.md)
- [TEST_REPORT.md](TEST_REPORT.md)
- [PERFORMANCE_REPORT.md](PERFORMANCE_REPORT.md)
- [CHANGELOG.md](CHANGELOG.md)
- [NOTICE](NOTICE)
