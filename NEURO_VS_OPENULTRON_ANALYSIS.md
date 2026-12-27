# Neuro vs OpenUltron — Verified Architecture & Responsiveness Analysis

**Date**: 2026-12-24 IST  
**Neuro Repository**: `paladuguganeshnaidu/Tuxnestva`, branch `feat/neuro-autonomous-v2` (baseline `c3337150461f36b4aef995fbbb34d3349de05421` → upgraded head)  
**OpenUltron Reference Inspected**: `codeWithNitish01/OpenUltron` at exact commit **`c92c4711c931aa5de9f105b3b3b67b9d7f8deeab`** (`fix: say how to install a missing offline model (#217)`)  
**OpenUltron Parser Self-Check**: Executed `python src/ultron/server/pilot_mode.py` → **`pilot parser ok`** (exit code `0`).  
**OpenUltron Live Windows Head-to-Head**: **`NOT VERIFIED`** (`httpx` and `pywinauto` are not installed in the host Python environment, OmniRoute is not running, and local Ollama daemon is not active on `127.0.0.1:11434`; zero OpenUltron timings invented).  
**ChatGPT SkyDive Direct Comparison**: **`NOT VERIFIED`** (no direct interactive access; zero timings invented).

---

## 1. Side-by-Side Architecture Comparison (Verified Directly from Source)

| Dimension | OpenUltron (`c92c471`) | Neuro / NeuroNest (`feat/neuro-autonomous-v2`) |
|---|---|---|
| **Model-free initial open & continuation** | Regex `_OPEN_FIRST` in `pilot_mode.py` opens app/URL without AI, polls up to `20 × 150 ms`, hands remainder to model | `AppCatalog` + `TaskContract` Skydive Simultaneous Fast-Path pre-opens app (preserving URL-first cross-app ordering so Stage-2 apps never lock Stage-1 URLs) |
| **Screen & control discovery** | Windows UIA via `pywinauto` (`desktop_elements`), simplified to `"Clear (Button)"` text; vision (`desktop_point`) only as last resort | Parallel native Win32 COM UIA (`< 23 ms` p50 release) + Opt-In Loopback Chrome CDP (`160` controls across Shadow DOM/iframes, `[ACTIVE]`, `<canvas>` rects & pixel digest) + selective `960×544` vision escalation |
| **Application understanding** | Flat list of control names in prompt; no epistemic separation or prediction reconciliation | `AppUnderstandingTracker` (`src/neuronest/app_understanding.rs`): explicitly separates **Observed**, **Inferred**, and **Unknown** controls, tracks **Predict → Act → Observe → Reconcile**, and flags **Safe Exploration Risk** |
| **Streaming & action parsing** | SSE `stream: true` line-by-line commands executed as each line completes (`_lines` → `_do`); stops stream on `open` | Safe SSE `stream: true` (`models.rs::post_stream_action_completion`) with real **TTFT telemetry** + **early balanced-JSON boundary stop** (`extract_first_complete_json_object`, **`20/20 = 100%` hit rate** live) — zero partial/speculative execution |
| **Policy & safety boundary** | Regex `_RISKY` + `_RISKY_KEYS` + in-memory `_DRAFTS` + Voice ID | Single mandatory `ActionDispatcher` + `PermissionEngine`, 4 enforced modes (`Answer`/`Guide`/`Draft`/`Execute`), monotonic `goal_revision`, multi-slot bound confirmations, label-verified CDP commits, no silent cloud fallback |
| **Turn budget & completion checks** | Fixed `ROUNDS = 8` cap; `_seen()` number-only shortcut for `done` | Bounded 20-turn loop + `TaskContract` outcome verification (strict `MediaPlaybackVerdict`, pixel/RGB `<canvas>` digest, compose-clear + thread-update messaging evidence, anti-filler long-form writing) |
| **Default Pilot model & local path** | Cloud-hosted `nvidia/qwen/qwen4-35b-a3b` via OmniRoute; silent fallback across OmniRoute models; Ollama supported locally | First-class local `llama-server` (`Holo2-4B.Q4_K_S` + `mmproj-Q8_0` on RTX 3050 Vulkan1) + local Ollama + strictly opt-in DPAPI-protected NVIDIA NIM BYOK (zero silent cloud failover) |
| **Cursor & takeover** | Python layered window (`pilot_cursor.py`) following physical mouse; Esc×2 or `> 40 px` mouse move stops run | Native Win32 independent AI Cursor (`custom_cursor.rs`) with DPI-exact virtual-screen mapping, physical user takeover detection, and `< 1 ms` atomic `CancellationToken` emergency stop |

---

## 2. OpenUltron Ideas Adopted, Adapted, or Rejected

| Idea from OpenUltron | Decision | Rationale |
|---|---|---|
| **SSE streaming inference (`stream: true`) with early stop** | **ADAPTED SAFELY** | Implemented in `src/neuronest/models.rs` with balanced-JSON validation (`extract_first_complete_json_object`) so tail commentary is dropped immediately (`20/20` live hits) while NEVER executing partial or malformed actions. |
| **Compact text-first UIA/DOM before vision escalation** | **ADAPTED & EXTENDED** | Neuro already led with fast CDP/UIA text turns; extended with `AppUnderstandingTracker` (`Observed`/`Inferred`/`Unknown` + `[ACTIVE]` state + `<canvas>` normalized viewport boxes) and departing-page scratchpad archival. |
| **Model-free fast initial open + continuation** | **ALREADY PRESENT, HARDENED** | Preserved Neuro's `AppCatalog` + `TaskContract` fast-path and fixed URL-first cross-app ordering (`C1304` Chrome→Notepad PASS). |
| **`ROUNDS = 8` cap & `_seen()` number-only `done` shortcut** | **REJECTED** | Too shallow for complex multi-step forms, canvas drawing, mazes, and cross-app transfers; number-only matching risks false completion. |
| **Silent cloud failover across OmniRoute** | **REJECTED** | Violates Neuro's strict offline-first privacy boundary; cloud inference remains explicit user opt-in only. |
| **Direct regex tool dispatch without typed `ActionDispatcher`** | **REJECTED** | Weakens revision/origin/target-identity freshness and bound confirmation guarantees. |

---

## 3. Measured Local AI Streaming Responsiveness (`Holo2-4B.Q4_K_S` + `mmproj-Q8_0`, RTX 3050 4 GiB Vulkan1)

Measured directly across **`N = 99` live local end-to-end tasks** (`build/campaign_2000_postfix.jsonl`):
- **Early Balanced-JSON Boundary Stop Hit Rate**: **`99 / 99` (`100.0%`)**
- **TTFT (Time to First Token) p50**: **`910.0 ms`** (sub-second median TTFT!)
- **Total Streamed Action Turn Latency p50**: **`1,969.0 ms`**
- **Release Visual Perception (`observe_screen`)**: `p50 = 22.71 ms` (`v3-perception-release.json`)
- **Release Cold Startup**: `2,824–4,112 ms` (`33.5 MiB` native Working Set); typed deterministic query `183–239 ms`; `0` orphan processes.
