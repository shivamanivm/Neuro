# AGENTS.md — Neuro / NeuroNest Engineering Guide (V3)

## Authoritative Context (Read First Before Making Changes)
Every coding or QA agent working on this repository MUST read these authoritative documents first:
1. `NEURO_VISION.md` — Product vision, accessibility mission, and non-negotiable engineering constraints.
2. `NEURO_ARCHITECTURE_V3.md` — V3 system architecture, 4-level adaptive routing, and language evaluation.
3. `NEURO_FINAL_UPGRADE_LIST.md` — Complete list of V3 upgrades implemented atop `v2-rollback-f0ef4b8`.
4. `NEURO_MASTER_ISSUE_REGISTER.md` — P0–P4 issue register with root causes, fixes, and verification statuses.
5. `NEURO_TECHNOLOGY_INVENTORY.md` — Verified runtime dependencies, local models, and prohibited dependencies.
6. `NEURO_VOICE_TEST_RESULTS.md` — Offline STT benchmarks, live Rust E2E voice checks, and human-mic validation status.
7. `NEURO_PERFORMANCE_BENCHMARKS.md` — Baseline vs V2 vs V3 perception, startup, process-tree RAM, and inference benchmarks.
8. `NEURO_VS_SKYDIVE_GAP_REPORT.md` — Evidence-backed capability/performance comparison (`NOT VERIFIED` where SkyDive is inaccessible).
9. `NEURO_TEST_HISTORY.md` — Chronological record of automated, live desktop, live complex, and live real-website test runs.
10. `NEURO_PENDING_TASKS.md` — Honest open limitations and recommended next-phase enhancements.
11. `NEURO_HANDOFF.md` — Active workspace paths, rollback checkpoint, release binary SHA-256 hashes, and exact build/test commands.

## Repository & Workspace Rules
- **Active Repository Root**: `C:\Users\shiva\Downloads\neorunest-skydive-integration` (`NeuroNest\` source directory, `build\` Cargo target directory). **NEVER** modify legacy OneDrive copies.
- **Primary Foundation**: **DeskDive** (`v0.4.0`, commit `7f4f1fe33e49dc732ff5497c41c45519905a0acc`, `MIT OR Apache-2.0`).
- **Secondary Automation Crate**: **computer-use** (`v0.4.0`, commit `780bb89e9bb7cfc8a43f999a273b312c832a9a3b`, `MIT OR Apache-2.0`).
- **Core Modules**: `src/neuronest/` (exported from root `deskdive` crate), Tauri v2 host in `src-tauri/`, React + TypeScript + Tailwind UI in `frontend/`.

## Non-Negotiable Engineering Conventions
- **Zero Hardcoded Site/App Scripting**: Never add `KNOWN_SITES`, hardcoded website/app workflows, or benchmark shortcuts (`strict_no_scripting_router_and_engine_have_zero_hardcoded_sites_or_apps` enforces this).
- **Single Policy Boundary**: Every desktop side effect, browser DOM action, hardware control, file operation, and held commit MUST pass through `ActionDispatcher` and `PermissionEngine`. Never expose unrestricted shell execution.
- **Screen-First & Non-Intrusion**: Always verify foreground target ownership before injecting keyboard/mouse input; cleanly yield unrelated user windows instead of interrupting user work.
- **Loopback-Only & Offline-First**: Keep `llama-server`, `whisper-server`, and Chrome CDP strictly loopback (`127.0.0.1`). Cloud BYOK (NVIDIA NIM) must remain strictly opt-in, DPAPI-encrypted, and gated by `NetworkAccess`.
- **Honest Verification & Clean Lifecycle**: Never claim completion without reproducible evidence, never mask errors, and always verify `0` orphan background processes (`llama-server.exe`, `whisper-server.exe`) on exit.
- **Keep Docs Current**: Update `NEURO_TEST_HISTORY.md`, `NEURO_MASTER_ISSUE_REGISTER.md`, `NEURO_HANDOFF.md`, `STATUS.md`, and `TEST_REPORT.md` whenever capabilities or test results change.
