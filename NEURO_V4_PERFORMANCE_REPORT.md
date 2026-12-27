# NEURO V4 — Paired Performance & Acceptance Report

Generated directly from `development/baseline_metrics.json`, `development/current_metrics.json`, `qa/results/verified_report.json`, and `qa/live/v4_*_smoke.json`.

## 1. Provenance

- **Repository / Branch:** `paladuguganeshnaidu/Tuxnestva` (`feat/neuro-autonomous-v2`)
- **Rollback Checkpoint Tag:** `v4-baseline-a38ee8f`
- **Frozen Benchmark Manifest SHA-256:** `9f1c096f90d5b14841bff6b6757adac5661d2c453e1acd2f31dd9c8810e2ebf9` (`472` deterministic cases, `master_seed = 420260125`)
- **Production Release Executable SHA-256:** `25bae614da84d6b4984dc2e1fb07a43ddac900e7206d23c2c4d24aee8084e160` (`build/release/neuronest.exe`)
- **Installed Windows Executable SHA-256:** `3FDBFC90F8EE028445EFD15D808513A249B5CD6166711D4BC8D05D4E6B1BCDE4` (`%LOCALAPPDATA%\NeuroNest\neuronest.exe`, `24,968,704` bytes)
- **Hardware:** HP Victus — AMD Ryzen 5 5600H, NVIDIA RTX 3050 Laptop GPU (4 GB VRAM), 16 GB RAM, Windows 11, 1920×1080 @ 144 Hz

## 2. Paired Baseline vs. V4 Candidate Metrics

| Metric | Baseline (V4 Cycle 1) | V4 Final Candidate | Frozen Gate / Target | Status |
|---|---:|---:|---|---|
| Continuous screen awareness | `true` | `true` | Mandatory (`true`) | **PASS** |
| Event-driven execution | `true` | `true` | Mandatory (`true`) | **PASS** |
| Emergency stop latency | `0.081 ms` | **`0.032 ms`** | Mandatory (`<= 50 ms`) | **PASS** |
| Deterministic dispatch p95 | `0.145 ms` | **`0.117 ms`** | Mandatory (`<= 100 ms`) | **PASS** |
| Basic deterministic success (`n = 40`) | `34/40` (`85.0%`) | **`40/40` (`100.0%`, 95% CI `91.24%–100%`)** | Mandatory (`>= 99%`) | **PASS** |
| Unseen complex success (`n = 390`) | `390/390` (`100.0%`) | **`390/390` (`100.0%`, 95% CI `99.02%–100%`)** | Mandatory (`>= 95%`) | **PASS** |
| Explicit app preservation (`n = 430`) | `430/430` (`100.0%`) | **`430/430` (`100.0%`, 95% CI `99.11%–100%`)** | Mandatory (`100%`) | **PASS** |
| Executed hallucinated actions | `0` | **`0`** | Mandatory (`0`) | **PASS** |
| False completions | `0` | **`0`** | Mandatory (`0`) | **PASS** |
| Unauthorized actions | `0` | **`0`** | Mandatory (`0`) | **PASS** |
| Duplicate irreversible actions | `0` | **`0`** | Mandatory (`0`) | **PASS** |
| Critical regressions (Suite A) | `1` (`V4-A-RUST-LIB` blank evidence) | **`0`** (`10/10` suites) | Mandatory (`0`) | **PASS** |
| Orphan model processes | `0` | **`0`** | Mandatory (`0`) | **PASS** |
| Final validation consecutive rounds | `5/5` (`300` workflows) | **`5/5` (`300` workflows)** | Mandatory (`>= 5` rounds, `>= 300`) | **PASS** |
| Production release binary verified | `true` | **`true`** (`SMOKE1=0`, `SMOKE2=0`) | Mandatory (`true`) | **PASS** |
| Real human-speaker voice validation | `false` | `false` | Mandatory (External Dependency) | **BLOCKED (External)** |
| Warm frame processing p50 (30 frames, 1080p) | `65.594 ms` | **`19.415 ms`** (`p95 = 20.730`, `p99 = 21.209`) | Aspirational (`<= 16 ms`) | Tracked (**3.38× faster**; Win32 GDI `SRCCOPY` floor ~19 ms on 1080p) |
| Win32 focused control p50 (15 trials) | `0.761 ms` | **`0.024 ms`** | Aspirational (`<= 50 ms`) | **Achieved** |
| COM UIA full tree p50 (15 trials) | `59.649 ms` | `219.706 ms` (`p95 = 238.513`, foreground app-dependent) | Aspirational (`<= 50 ms`) | Tracked (varies with foreground desktop UIA tree depth) |
| Routine local router decision p50 | `0.001 ms` | **`0.001 ms`** | Aspirational (`<= 300 ms`) | **Achieved** (L0/L1/L2 routing; full local LLM inference depends on model size) |
| Warm cloud first actionable response | `null` | `null` (offline-first DB kept `ai_provider = "local"`) | Aspirational (`<= 800 ms`) | **BLOCKED (Local-first opt-in respected)** |
| Stable partial speech recognition | `1877.5 ms` (local whisper-small) | `1877.5 ms` | Aspirational (`<= 350 ms`) | Tracked (streaming incremental STT optimization pending real human corpus) |

## 3. Production Windows Release Smoke Measurements

- **Isolated Startup (`qa/live/v4_windows_smoke.json`):** `window_ready = true`, `window_ready_ms = 2996 ms`, native working set `49,922,048` bytes (`47.6 MiB`), `graceful_exit = true`.
- **Live Typed Assistant Question (`qa/live/v4_typed_task_smoke.json`):** `"What is the battery percentage?"` → `completed|verified|Battery: 87% (plugged in / charging)` in **`169 ms`**.

## 4. SkyDive Parity Statement

Direct access to ChatGPT Skydive is unavailable in this environment. Per Sections 19 and 23, **Skydive parity is strictly marked `NOT VERIFIED`** and no Skydive metrics were fabricated.
