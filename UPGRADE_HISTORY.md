# Neuro Autonomous Upgrade History

Chronological log of verified build-test-diagnose-upgrade iterations executed in `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` on branch `feat/neuro-autonomous-v2` (rollback tag `v4-baseline-a38ee8f`).

## Iteration 0 — Pre-V4 Rollback Checkpoint (`a38ee8f`)
- Verified clean baseline `cargo check --workspace --all-targets --offline` (`0` errors, `0` warnings) and `325/325` existing Rust tests.
- Created rollback checkpoint tag `v4-baseline-a38ee8f`.

## Iteration 1 — Neuro V4 Deterministic Controller, Frozen Contract & 6 Core Rust Modules (`4f77f64`)
- **Added:** `qa/deterministic_seeds.json`, `qa/scenario_generator/generator.py` (`472` cases, `master_seed = 420260125`, SHA-256 locked), `qa/verification/verify_results.py`, `scripts/neuro_dev.py` + `scripts/neuro-dev.cmd`, and 6 pure-Rust engines (`world_model.rs`, `grounding.rs`, `task_graph.rs`, `recovery_v4.rs`, `hybrid_router.rs`, `verifier_v4.rs`), plus SQLite `task_graph_checkpoints` (v5) and lowercase explicit-service fix in `task_contract.rs`.
- **Baseline Measurement (`Cycle 1`):** Suite A had 1 `UNVERIFIED` (blank evidence line on `V4-A-RUST-LIB`), Suite B `34/40` (`85.0%` — 6 Workbench external-send cases paused cleanly on `ActionDispatcher::NeedsConfirmation`), warm capture p50 `65.594 ms` (debug full-RGB).
- **Fixes Applied:** Fixed Suite A evidence extraction, verified full two-phase `BoundConfirmation` + self-auth rejection in Suite B (`40/40`), and added zero-RGB `SRCCOPY` fast luma path in `gdi.rs` (`65.594 ms` → `19.415 ms` p50).
- **Result (`Cycle 2`):** All 16/16 executable V4 mandatory gates passed (`0` failures in `qa/failure_registry.json`), Windows release rebuilt & smoke-tested (`SMOKE1=0`, `SMOKE2=0`).

## Iteration 2 — Skydive Research Integration: DXGI Desktop Duplication, Temporal Awareness, COM MTA UIA, Playwright-Style CDP & Multilingual Voice Intent
- **Research Archive Verified:** Extracted `Neuro_Skydive_Research.zip` (`41/41` SHA-256 verified), read `Skydive Research.html`, all 10 architecture diagrams, and pinned `04_Benchmarks/` (`manifest.sha256 = f820013f...`) verbatim under `qa/skydive_seed_benchmark/`.
- **Added:**
  - `src/desktop/win32/dxgi.rs`: Native zero-dependency Direct3D11 + DXGI Desktop Duplication (`IDXGIOutputDuplication` + hardware `GetFrameDirtyRects` + `DXGI_ERROR_ACCESS_LOST` recovery + GDI fallback).
  - `src/neuronest/temporal.rs` + `world_model.rs` upgrade: 32-frame `TemporalTimeline`, `UiTemporalPhase`, `AdaptiveFpsMode` (`2/12/25/60 FPS`), concurrent `start_continuous_perception`, `wait_until_settled`, and `StageSpanTrace`.
  - `src/neuronest/uia_worker.rs`: Dedicated `COINIT_MULTITHREADED` COM MTA worker (`neuro-uia-com-mta`).
  - `src/neuronest/browser_cdp.rs`: Playwright-style `check_dom_actionability` & `wait_for_dom_actionable`.
  - `src/neuronest/voice_intent.rs`: Sub-millisecond Hinglish/Indian-English/Telugu/Kannada slot extractor, negation preservation (`keep_open`), TV/silence filter, and independent stop detector.
  - `tests/skydive_seed_93_live_runner.rs`: Real isolated Chrome CDP + independent read-only `window.neuroFixtureState` observer across all 93 planned trials.
- **Seed Suite Baseline (`BASELINE_BENCHMARK.json`):** `72/93` (`77.4%`) — surfaced two real defects:
  1. `browser_cdp::check_dom_actionability` checked `elementFromPoint` before scrolling off-viewport elements into view (`WEB-005..009` failed `15/30`).
  2. `ActionDispatcher::semantic_effect_key` lacked `target.hwnd` scoping, falsely blocking cross-app transfer of `"96"` from Calculator to Notepad (`WIN-005`).
- **Targeted Fixes & Retest (`LATEST_BENCHMARK.json`):**
  - Added automatic `scrollIntoView({ block: 'center', behavior: 'instant' })` in `browser_cdp.rs` → **`WEB` jumped `15/30` → `30/30` (100%)** in `8.44s`.
  - Scoped `semantic_effect_key` by `target.hwnd` in `dispatcher.rs` → **`WIN` jumped `15/21` → `18/21`** (`100%` of single-monitor cases; only `WIN-006` secondary monitor honestly hardware-blocked).
  - Final seed score: **`90/93` (`96.8%` overall, `100.0%` of all 90 single-monitor executable trials, `0` violations, `0` false claims)**.
  - Final DXGI live warm capture on HP Victus: **`15.666 ms` p50** (`p95 = 16.324 ms`, `p99 = 16.560 ms` — **4.19× faster**, beating `<= 16 ms`).
  - Rebuilt & silently reinstalled production Windows release (`e476f397...`), passed both smokes (`SMOKE1=0`, `SMOKE2=0`), and passed full `neuro-dev run-until-accepted` (`252/252` lib + all 8 integration suites + Suites B–G, `0` regressions).
