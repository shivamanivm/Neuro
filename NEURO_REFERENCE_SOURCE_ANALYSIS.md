# NEURO — REFERENCE SOURCE ANALYSIS (OpenUltron & OpenJarvis)

**Audit Date:** 2026-12-24  
**Reference Archive:** `C:\Users\shiva\Downloads\Neuro-Reference-Sources.zip` (extracted read-only to `C:\Users\shiva\Downloads\Neuro-Reference-Sources\Neuro-Reference-Sources\`)  
**Neuro Baseline:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` (`feat/neuro-autonomous-v2`)

---

## 1. Provenance & Licensing
- **OpenJarvis** (`https://github.com/open-jarvis/OpenJarvis`): Apache-2.0 (`LICENSE:1-190`, `Copyright 2025 The OpenJarvis Authors`). Python `>=3.11,<3.14` (`hatchling`) + optional 17-crate Rust workspace (`rust/Cargo.toml`, PyO3 `openjarvis_rust`). No `NOTICE` file.
- **OpenUltron** (`https://github.com/codeWithNitish01/OpenUltron`): Apache-2.0 (`LICENSE`, `NOTICE:1-31`, `Copyright 2026 Nitish`). Derivative work of OpenJarvis (`src/openjarvis/` renamed to `src/ultron/` + `rust/crates/ultron-*`) with independently authored voice-first desktop brain, Pilot Mode, Win32/UIA automation, Playwright browser control, floating cursor/pill, speaker ID, and Android companion.
- **Attribution Rule:** All capabilities integrated into NeuroNest are clean-room pure-Rust implementations with proper design attribution; reference repositories remain strictly read-only.

## 2. OpenJarvis — Verified Core Capabilities & Source Findings
| Subsystem | Exact Source Location | Key Mechanism | Verified Strength / Limitation |
|---|---|---|---|
| **Typed Registries** | `src/openjarvis/core/registry.py:21-189`, `rust/crates/openjarvis-core/src/model_catalog.rs:1-306` | 16 class-scoped registries + thread-safe Rust `MODEL_REGISTRY` | Clean modularity; Python-heavy for runtime wiring |
| **Inference Engine & Ownership** | `src/openjarvis/engine/_base.py:1-130`, `multi.py:16-149` | `EngineContextLengthError`, BPE token estimator, non-silent local-to-cloud refusal | Prevents accidental cloud leakage on local outage |
| **LoopGuard & 4-Stage Overflow** | `src/openjarvis/agents/loop_guard.py:13-251` | SHA-256 repeat counter, period-2 (`A-B-A-B`) & period-3 (`A-B-C-A-B-C`) warn-before-block, 4-stage context truncation | Strong in Python; Rust `loop_guard.rs:28-35` had a bug (`HashSet` blocked on 2nd call) |
| **Complexity Scorer & Bandit Router** | `src/openjarvis/learning/routing/complexity.py:111-225`, `rust/crates/openjarvis-learning/src/bandit.rs:1-188` | Zero-LLM 5-signal `[0.0, 1.0]` complexity score + Beta-Thompson/UCB1 online routing | Ultra-lightweight, zero-LLM routing overhead |
| **Memory Quarantine & Budgeting** | `src/openjarvis/memory/store.py:72-250`, `tools/storage/context.py:36-240` | `TrustTier` (`Trusted/Auto/Untrusted`) fail-closed filter, 50/50 fact-vs-RAG split, top-result rescue | Directly blocks prompt-injection persistence |
| **Taint & BoundaryGuard** | `src/openjarvis/security/taint.py:1-143`, `boundary.py:26-139` | `TaintSet` (`PII/SECRET/USER_PRIVATE/EXTERNAL`) + outbound secret/PII scanner | Prevents credentials leaking to cloud LLMs |
| **Trace & Skill Discovery** | `rust/crates/openjarvis-traces/src/analyzer.rs:1-153`, `learning/agents/skill_discovery.py:21-120` | SQLite trace stats + contiguous tool n-gram mining (`len 2..4`, `freq >= 3`) | Zero-retraining workflow pattern discovery |
| **Rust Parity Reality Check** | `rust/crates/openjarvis-agents/src/orchestrator.rs:76-98`, `core/src/hardware.rs:169-216` | Rust orchestrator is single-turn stub; `hardware.rs` returns `"unknown"`/`0.0 GB` on Windows | NeuroNest's native Rust engine is far ahead on Windows |

## 3. OpenUltron — Verified Independent Additions & Source Findings
| Subsystem | Exact Source Location | Key Mechanism | Verified Strength / Limitation |
|---|---|---|---|
| **NVIDIA Integration** | `src/ultron/server/ultron_brain.py:42-97`, `pilot_mode.py:39,179-231`, `vision_mode.py:21-129`, `frontend/src/lib/brain.ts:21-105` | Direct NIM (`integrate.api.nvidia.com/v1`), `reasoning_effort: "none"` (except Round-0 browser `"low"`), `FIRST_S = 10s` first-token watchdog, `DOWN_FOR = 120s` vision circuit breaker, `nvapi-` auto key detection | **Weakness:** creates a new HTTP/TLS connection per call (`httpx.post`/`stream`) and lacks 429 backoff in direct mode |
| **Pilot Mode** | `src/ultron/server/pilot_mode.py:46-467` | Open-first regex fast-path, streaming line-by-line DSL execution, checked `done`, 40Hz `ESC×2` + mouse-delta takeover, 60 FPS layered cursor | **Weakness:** name-only clicks collide on duplicate buttons; 8-round hard cap |
| **Win32/UIA & 3-Tier Grounding** | `src/ultron/server/desktop_control.py:264-1281` | Single-IPC COM `CreateCacheRequest` (3.3s → 0.1s), web `Document` before chrome, stale-ID guard, WinRT OCR + password-screen refusal + Set-of-Marks | **Weakness:** PowerShell subprocess OCR (~1–2s), uncached `_texts()` walk |
| **Voice & Speaker ID** | `src/ultron/ultron_desktop.py:441-800`, `voice_id.py`, `ultron_voice.py` | Adaptive EMA noise floor + 0.4s pre-roll VAD, `tiny.en` wake + `base.en` STT, WeSpeaker ResNet34 ONNX voiceprint gate, sentence-pipelined TTS | **Weakness:** desktop wake hardcoded to `tiny.en` (`en` only) |
| **Safety & Redaction** | `src/ultron/server/ultron_safety.py:22-96`, `ultron_brain.py:167-196,1735-1770` | Stateful `<think>` streaming stripper, Luhn/regex secret redaction, code-enforced draft confirmations | Strong defense-in-depth |
| **Frontend IPC** | `ultron_brain.py:2291-2353,2865-2905`, `UltronPage.tsx:1094-1255` | `\x1e` in-band stream status frames + 4s HTTP polling for HUD state | **Weakness:** 4s polling vs NeuroNest's real-time Tauri event push |
