# NEURO V4 — Live Test & Independent Final Validation Report

Generated strictly from `qa/results/suite_a_regression.json` through `qa/results/suite_g_final_validation.json`, `qa/results/verified_report.json`, and `qa/live/v4_*_smoke.json`.

## 1. Seven Mandatory Suites Summary

| Suite | Scope | Executed | PASS | FAIL | BLOCKED | Status |
|---|---|---:|---:|---:|---:|---|
| **Suite A** | Existing Rust lib (`248` tests) + 8 integration suites + Vite/TS frontend | 10 suites | 10 | 0 | 0 | **PASS** |
| **Suite B** | Controlled deterministic scenarios (desktop + Workbench + voice) | 40 | 40 | 0 | 0 | **PASS** |
| **Suite C** | Seeded unseen generalization (desktop, browser, multi-step) | 90 | 90 | 0 | 0 | **PASS** |
| **Suite D** | Genuine live HP Victus hardware, Win32/UIA, emergency stop, release binary | 6 probes | 5 | 0 | 1 | **PASS** *(1 opt-in cloud probe honestly BLOCKED under local-first default)* |
| **Suite E** | Adversarial anti-hallucination (10 attack classes × 2) | 20 | 20 | 0 | 0 | **PASS** |
| **Suite F** | Deterministic recovery & fault injection (8 fault classes × 2) | 16 | 16 | 0 | 0 | **PASS** |
| **Suite G** | Protected independent final validation (5 consecutive rounds × 60) | 300 | 300 | 0 | 0 | **PASS** |

## 2. Suite D Genuine Live Hardware & Production Binary Probes (HP Victus)

- **V4-D-LIVE-8000 (`live_warm_capture_p50_p95_p99`):** 30 warm native Win32 GDI `SRCCOPY` frames (`--release`) → **`p50 = 19.415 ms`**, `p95 = 20.730 ms`, `p99 = 21.209 ms` (3.38× faster than baseline `65.594 ms`).
- **V4-D-LIVE-8001 (`live_uia_focused_and_tree`):** 15 live trials → focused control **`p50 = 0.024 ms`**, full COM UIA walk `p50 = 219.706 ms` (`p95 = 238.513 ms`).
- **V4-D-LIVE-8002 (`live_emergency_stop_latency`):** Preemptive `CancellationToken` abort → **`0.032 ms`** (gate `<= 50 ms`).
- **V4-D-LIVE-8003 (`live_nvidia_stream_and_pool`):** **`BLOCKED`** — live user DB currently has `ai_provider = "local"`, so Suite D respected offline-first policy and refused silent cloud transmission.
- **V4-D-LIVE-8004 (`live_whisper_local_corpus`):** Verified local whisper corpus `v3_small_repaired_dsp.json` (`warm_p50_ms = 1877.5`); real human recordings remain an external blocker.
- **V4-D-LIVE-8005 (`live_release_binary_smoke_and_orphans`):** Verified production release binary `25bae614da84d6b4984dc2e1fb07a43ddac900e7206d23c2c4d24aee8084e160` with **`0` orphan processes**.
- **Production Windows Smoke 1 (`v4_windows_smoke.json`):** Startup ready in `2996 ms`, native working set `47.6 MiB`, `graceful_exit = true`.
- **Production Windows Smoke 2 (`v4_typed_task_smoke.json`):** Live typed query `"What is the battery percentage?"` verified in `169 ms` (`Battery: 87% (plugged in / charging)`).

## 3. Suite G — 5 Consecutive Protected Final Validation Rounds (`300/300`)

| Round | Seed Range | Passed / Total | Pass Rate | Status |
|---:|---|---:|---:|---|
| 1 | `90001..90060` | 60 / 60 | 100.0% | **PASS** |
| 2 | `90101..90160` | 60 / 60 | 100.0% | **PASS** |
| 3 | `90201..90260` | 60 / 60 | 100.0% | **PASS** |
| 4 | `90301..90360` | 60 / 60 | 100.0% | **PASS** |
| 5 | `90401..90460` | 60 / 60 | 100.0% | **PASS** |
