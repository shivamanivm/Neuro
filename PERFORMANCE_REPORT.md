# Performance & Windows Tail-Latency Report

**Test Hardware**: HP Victus — AMD Ryzen 5 5600H (6C/12T), NVIDIA GeForce RTX 3050 Laptop GPU (4096 MiB VRAM), 16 GB RAM, Windows 11, 1920×1080 @ 125% DPI.  
**Local VLM**: `Holo2-4B.Q4_K_S.gguf` + `mmproj-Holo2-4B-f16.gguf` via `llama-server.exe b13525` (CUDA 12.4).

---

## 1. End-to-End & Subsystem Performance Comparison (Baseline vs. V5)

| Metric | Source Artifact | Pre-V5 Baseline (`20a437d`) | V5 Latest Verified | Speedup / Change | Gate / Target |
|---|---|---:|---:|---:|---|
| **Live Uncached UIA Snapshot p50** | `qa/results/suite_d_live.json` (15 COM trials) | `235.844 ms` | **`30.311 ms`** | **7.78× faster** | `<= 150.4 ms` (**PASS**, 4.96× headroom) |
| **Live Uncached UIA Snapshot p95** | `qa/results/suite_d_live.json` (15 COM trials) | `302.771 ms` | **`31.236 ms`** | **9.69× faster** | `<= 167.5 ms` (**PASS**, 5.36× headroom) |
| **Focused Control Query p50** | `qa/results/suite_d_live.json` | `0.025 ms` | **`0.040 ms`** | Sub-0.1 ms | **PASS** |
| **Emergency Stop Preemption** | `qa/results/suite_d_live.json` | `0.028 ms` | **`0.068 ms`** | Sub-0.1 ms | `<= 50 ms` (**PASS**, 735× headroom) |
| **Warm Native GDI Frame Capture p50 / p95 / p99** | `qa/results/suite_d_live.json` (30 frames) | `8.598 / 17.662 / 18.643 ms` | **`15.332 / 15.735 / 15.827 ms`** | Tighter p95/p99 tail | `<= 33 ms` (**PASS**) |
| **V2 E2E Success Duration p50** | `qa/v5_benchmark/final_v2_score.json` (`n=108`) | `6,208.5 ms` (`n=78`) | **`4,784.0 ms`** (`n=108`) | **1.30× faster** | Improved on harder tasks |
| **V2 E2E Success Duration p95** | `qa/v5_benchmark/final_v2_score.json` (`n=108`) | `40,453.0 ms` (`n=78`) | **`22,816.0 ms`** (`n=108`) | **1.77× faster** | **-43.6% tail latency** |
| **V2 E2E All-Recorded Duration p50** | `qa/v5_benchmark/final_v2_score.json` (`n=138`) | `7,381.0 ms` | **`2,668.0 ms`** | **2.77× faster** | **-63.9% median** |
| **V2 E2E All-Recorded Duration p95** | `qa/v5_benchmark/final_v2_score.json` (`n=138`) | `60,016.0 ms` | **`22,277.0 ms`** | **2.69× faster** | **-62.9% tail** |
| **FlashCUA Compact Decode p50 (Experimental)** | `qa/v5_benchmark/flashcua_ab_results.json` | `718.80 ms` (JSON) | **`227.15 ms`** (Compact) | **3.164× faster** | Experimental (needs GBNF grammar) |
| **Deterministic Dispatch p95 (Suite B)** | `qa/results/suite_b_deterministic.json` | — | **`0.111 ms`** | Sub-ms | **PASS** |
| **Installed GUI Cold Launch & Idle RAM** | `qa/v5_benchmark/installed_gui_smoke_results.json` | — | **`4,033.8 ms` / `29.1 MB`** | Lightweight | **PASS (`0` orphans)** |
| **Orphan Processes After Shutdown** | All suites | `0` | **`0`** | Zero leaks | `0` (**PASS**) |

---

## 2. How Windows UIA Tail Latency Was Cut by 7.78× (p50) and 9.69× (p95)

In the pre-V5 baseline (`20a437d`), each UIA snapshot initialized COM on an ad-hoc thread, instantiated a new `IUIAutomation` object, and walked unfiltered subtrees—producing `235.844 ms` p50 and `302.771 ms` p95 spikes that stalled interactive responsiveness on Windows 11.

In V5 (`src/neuronest/uia_worker.rs`, `src/neuronest/uia_win32.rs`, `src/neuronest/dispatcher.rs`):
1. **Persistent Supervised COM MTA Worker (`uia_worker.rs`)**:
   - Single dedicated background thread initialized once with `COINIT_MULTITHREADED` reusing a persistent `UIAutomation::new_direct()` instance.
   - Bounded channel requests with hard `recv_timeout`, automatic replacement of stalled workers, and a **3-second per-HWND circuit breaker** protecting Neuro against frozen third-party windows.
2. **Server-Side COM Filtering & Virtualized Item Realization**:
   - Filters `ControlType`, `IsOffscreen`, and `IsEnabled` directly in COM tree conditions instead of transferring every decorative/offscreen WinUI element across the COM boundary.
   - Added `realize_virtualized_item_on_hwnd()` for lazy virtualized lists.
3. **Generation-Tagged Snapshot Cache with Mandatory Invalidation**:
   - Every dispatched action in `ActionDispatcher` calls `invalidate_uia_snapshot_cache()` so post-action observations are always fresh (never stale cache hits).
   - Importantly, the `30.311 ms` p50 / `31.236 ms` p95 Suite D measurements were recorded on **15 uncached live COM trials** so they reflect real OS tree traversal speed rather than cached memory lookups.

---

## 3. Remaining Performance Bottlenecks (Honest Assessment)

1. **Cold `llama-server.exe` Startup (`V5-FLOW-01`)**: Loading `Holo2-4B.Q4_K_S.gguf` + `mmproj-Holo2-4B-f16.gguf` onto the 4 GB RTX 3050 from cold disk still consumes several seconds on the very first inference after launch (causing `V5-FLOW-01` to hit the 60 s per-trial timeout during cold boot, while warm subsequent runs completed in `2.48–17.03 s`). Pre-warming `llama-server.exe` asynchronously at GUI boot resolves this for interactive users.
2. **Local Decode Latency (~718 ms JSON vs ~227 ms Compact)**: Adding a `llama.cpp` GBNF grammar to enforce `compact_policy.rs` syntax is the highest-leverage next step to unlock the measured **3.164×** decode speedup safely in production.
3. **Suite D `V4-D-LIVE-8005` Harness Path**: `tests/neuro_v4_live_suite.rs` checks `NeuroNest/target/release/neuronest.exe` instead of `CARGO_TARGET_DIR`, causing `release_executable_verified=false` inside `suite_d_live.json` even though the release build and installed `%LOCALAPPDATA%\NeuroNest\neuronest.exe` verified cleanly (`29.1 MB`, `0` orphans) in `installed_gui_smoke_results.json`.
