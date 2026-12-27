# NEURO — ARCHITECTURE UPGRADE SUMMARY

## 1. New Pure-Rust Intelligence Module (`src/neuronest/intelligence.rs`)
Integrates verified, zero-dependency mechanisms from OpenJarvis and OpenUltron directly into NeuroNest's native Rust core (zero Python/PyO3 overhead):
- **`score_complexity()` (`QueryComplexity`):** 5-signal structural scorer (`length`, `domain`, `reasoning`, `multi_part`, `creative`) returning `[0.0, 1.0]`, `ComplexityTier`, dynamic `recommended_max_tokens`, and `prefer_thinking_round0`.
- **`LoopGuard` (`LoopVerdict::Allow | Warn | Block`):** SHA-256 `(action_kind, target)` repeat counter (`HashMap<[u8; 32], usize>`) + sliding window period-2 (`A-B-A-B`) and period-3 (`A-B-C-A-B-C`) ping-pong cycle detector with warn-before-block recovery directives.
- **`redact_outbound_cloud_text()` (`BoundaryGuard` & `TaintSet`):** Redacts API keys (`nvapi-`, `sk-`, `ghp_`, `glpat-`, `AKIA`, `AIzaSy`), Bearer tokens, PEM private keys, Luhn-validated payment card numbers, and US SSNs before cloud egress.
- **`MemoryTrustTier` & `budget_context_items()`:** Fail-closed provenance quarantine (`Trusted | Auto | Untrusted`), 50/50 durable-fact vs RAG budget split, and top-result rescue.
- **`AdaptiveBanditRouter`:** Thread-safe online UCB1 model router with latency EMA tie-breaking.
- **`exact_ui_matches_for_goal()`:** Highlights visible UIA/DOM controls matching user goal phrases verbatim on Turn 1.
- **`mine_workflow_ngrams()`:** Contiguous action n-gram miner (`len 2..4`, `freq >= 3`) over execution traces.
- **`StreamingThinkStripper`:** Stateful chunk-boundary-safe `<think>...</think>` stripper for SSE streams.

## 2. Updated Execution & Provider Pipeline
- **`src/neuronest/nvidia.rs`:** Persistent keep-alive pool, 1M-context multi-turn session buffer, SSE streaming with first-token watchdog, outbound `BoundaryGuard` redaction, live-verified fast text fallback order, `90 s` vision outage cooldown, and `AdaptiveBanditRouter` telemetry.
- **`src/neuronest/desktop_agent.rs`:** Wired persistent multi-turn `nvidia_turn_history` (while preserving compact single-turn prompts for local 4K `Holo2-4B`), instant vision-outage recovery (`~500 ms` text+UIA/DOM or local offline `Holo2-4B` pixel fallback), `LoopGuard` period-2/3 oscillation protection, proactive exact-match UI highlighting, and `web_fetch` loop prevention.
- **`src/neuronest/mod.rs`, `models.rs`, `src-tauri/src/lib.rs`, `frontend/src/{types.ts,App.tsx,assistant/FloatingPill.tsx}`:** Added `LocalAiError::CloudUnavailable` → `AssistantState::CloudAiUnavailable` (`"NVIDIA Offline"`), startup/settings NVIDIA connection pre-warm, and automatic session history clearing when switching back to Local Offline AI.
- **`src/neuronest/storage.rs`:** Fixed `#[serde(default = "default_true")]` on `chrome_cdp_enabled` so migrated configs match `Default::default()`.
