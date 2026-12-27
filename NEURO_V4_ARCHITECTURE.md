# NEURO V4 — Real-Time Architecture Report

Generated strictly from verified repository source and `qa/results/verified_report.json` on `2026-12-25`.

## 1. Architectural Reconstruction Summary

Neuro V4 replaces informal sequential loop bookkeeping with six pure-Rust, zero-warning architectural engines integrated into `NeuroNestEngine` (`src/neuronest/mod.rs`) and `desktop_agent.rs`, while preserving `ActionDispatcher`, `PermissionEngine`, DPAPI BYOK security, and offline-first local defaults:

1. **Continuous Vision & Live World Model (`src/neuronest/world_model.rs` + `src/desktop/win32/gdi.rs`)**
   - `LiveWorldModel` maintains a single authoritative `WorldSnapshot` with strictly monotonic `observation_id`, epoch timestamps, source provenance, foreground HWND/PID/title, open windows, UI elements, modal/password flags, frame hash, and 12×9 (108-tile) changed-region tracking.
   - `SessionPerceptionGuard` (RAII) activates observation strictly during an authorized task session and automatically returns to idle-suspended mode on drop (`is_idle_suspended() == true`).
   - Added zero-RGB `SRCCOPY` direct 96×54 luma awareness capture (`fast_bgra_to_luma_thumb` + `blit_reuse_fast` in `src/desktop/win32/gdi.rs`) for continuous monitoring without allocating 1.5 MB RGB VLM frames on every tick, reducing warm frame capture p50 on HP Victus from `65.594 ms` (debug full-RGB) to **`19.415 ms`** (`p95 = 20.730 ms`, `p99 = 21.209 ms`).
   - `wait_for_change()` provides event-driven readiness over a bounded `tokio::sync::broadcast` channel with preemptive `CancellationToken` abort (`0.032 ms` emergency stop).

2. **Architectural Anti-Hallucination & Grounded Action Boundary (`src/neuronest/grounding.rs`)**
   - Separates `EpistemicStatus` (`Observed`, `Inferred`, `Unknown`, `Verified`). `Unknown` facts can never be promoted silently into grounded prerequisites.
   - Enforces all 11 mandatory `GroundedActionProposal` fields (`task_id`, `task_revision`, `observation_id`, `observation_timestamp_ms`, `target_app`, `target_element_identity`, `action_type`, `preconditions`, `confidence`, `expected_result`, `expires_at_ms`).
   - `validate_grounded_proposal()` rejects stale observations, expired proposals, revision mismatches, wrong/substituted apps, nonexistent/non-editable elements, background clicks under active modals, password fields, webpage prompt injection, malformed schemas, and consequential actions below `0.65` confidence.

3. **Persistent Deterministic Task Graph (`src/neuronest/task_graph.rs` + `src/neuronest/storage.rs`)**
   - Compiles a multi-node DAG directly from `TaskContract` preserving original objective, `explicit_app_locked`, and user exclusions.
   - Persists checkpoints in SQLite (`task_graph_checkpoints`, schema migration v5).
   - `begin_node()` strictly blocks duplicate execution of any `irreversible` node across retries and checkpoint resumes (`0` duplicate irreversible actions).
   - `can_declare_complete()` blocks completion unless every required node holds `NodeStatus::Verified` with non-empty evidence.
   - Fixed `extract_explicit_service_hint()` in `src/neuronest/task_contract.rs` to extract generic lowercase explicit service nouns (`in/on/via/using <service>`, e.g. `"in whatsapp"`, `"in workbench"`) while preserving `None` for genuinely ambiguous `"open chrome and send hi to ganesh"`.

4. **Deterministic Recovery Controller (`src/neuronest/recovery_v4.rs`)**
   - Enforces Section 16's exact five failure policies (`StaleObservation`, `WrongApplication`, `ModelInvalidOutput`, `NoProgress`, `ProviderUnavailable`), bounded retry budgets, period-2 oscillation detection (`A -> B -> A -> B`), and per-provider circuit breakers without silent cloud fallback.

5. **4-Level Hybrid Intelligence Router (`src/neuronest/hybrid_router.rs`)**
   - Routes across `Level0Deterministic` (0 LLM calls), `Level1Semantic` (grounded UIA/DOM at `>= 0.85` confidence, 0 API calls per click), `Level2LocalAi` (offline-first local models), and `Level3AuthorizedCloud` (opt-in NVIDIA Nemotron only when explicitly enabled, non-sensitive screen, and circuit closed) with dynamic token budgets (`192` / `512` / `1024`).

6. **Independent Verification Engine (`src/neuronest/verifier_v4.rs` + `qa/verification/verify_results.py`)**
   - Independently checks task-graph evidence, active process/title ownership, playback/file/DOM proofs, and catches model-fabricated `"done"` (`false_completion_caught = true`).
   - `scripts/neuro_dev.py` (`scripts/neuro-dev.cmd`) enforces the 14-state machine strictly from machine-readable suite results and frozen SHA-256 manifest verification.

## 2. Preserved Security Boundaries

- Single policy boundary (`ActionDispatcher` + `PermissionEngine`) preserved intact.
- Two-phase `BoundConfirmation` enforced for external commits; self-authorized action envelopes rejected (`PermissionDenied`).
- Offline-first default preserved (`ai_provider = "local"` in live DB caused zero silent cloud calls during Suite D).
- Zero raw API keys logged, stored in plaintext, or committed.
