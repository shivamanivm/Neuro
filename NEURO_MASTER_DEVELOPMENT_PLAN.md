# NEURO — MASTER AUTONOMOUS DEVELOPMENT PLAN

**Repository:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` (`feat/neuro-autonomous-v2`)  
**Target Hardware:** HP Victus (AMD Ryzen 5 5600H, NVIDIA RTX 3050 4 GB VRAM, 16 GB RAM, Windows 11, 1920×1080 144 Hz) + ordinary CPU-only laptops.

---

## Prioritized Execution Backlog (Evidence-Driven)

### P0 — Critical Reliability & NVIDIA Gateway (Completed & Verified)
1. **Persistent Keep-Alive Pooling + Pre-Warm (`nvidia.rs`, `lib.rs`):** `tcp_keepalive(30s)`, `tcp_nodelay(true)`, `pool_idle_timeout(120s)`, `pool_max_idle_per_host(8)`, startup/settings opt-in warm-up.
2. **1M-Context Multi-Turn Session (`nvidia.rs`, `desktop_agent.rs`, `mod.rs`):** `2 MiB` prompt budget, `1.5 MiB` rolling session history, strict `user`/`assistant` alternation, sliding compaction (never refuses growing context).
3. **Resilient `503` Retry, Vision Outage Circuit-Breaker & Zero-Crash Recovery (`nvidia.rs`, `desktop_agent.rs`):** Live real-time probe caught NVIDIA NIM's hosted image safety microservice outage (`HTTP 503: content safety screening is temporarily unavailable`). Implemented `10s/5s` vision timeouts, `90s` vision cooldown, instant `~500 ms` text+UIA/DOM recovery, and local offline `Holo2-4B` pixel fallback, plus accurate `cloud_ai_unavailable` UI state.
4. **SSE Streaming + First-Token Keepalive Watchdog (`nvidia.rs`, `intelligence.rs`):** `query_text_streaming` with `10s` first-token watchdog, `StreamingThinkStripper`, and true `last_ttft_ms` telemetry.
5. **Outbound `BoundaryGuard` Redaction (`intelligence.rs`, `nvidia.rs`):** Automatic redaction of API keys, Bearer tokens, PEM private keys, Luhn payment cards, and SSNs before any prompt leaves the PC to NVIDIA NIM.

### P1 — OpenJarvis + OpenUltron Intelligence & Grounding Integration (Completed & Verified)
6. **Warn-Before-Block `LoopGuard` (`intelligence.rs`, `desktop_agent.rs`):** SHA-256 `(action, target)` repeat counter + period-2 (`A-B-A-B`) and period-3 (`A-B-C-A-B-C`) ping-pong detection.
7. **Zero-LLM 5-Signal `QueryComplexity` + `AdaptiveBanditRouter` (`intelligence.rs`, `nvidia.rs`):** Structural `[0.0, 1.0]` complexity scoring and online UCB1 model outcome/latency tracking.
8. **Proactive Exact-Match UI Control Highlighting (`intelligence.rs`, `desktop_agent.rs`):** Highlights verbatim goal-matching UIA/DOM controls above the ranked table.
9. **Fail-Closed `MemoryTrustTier` Quarantine + 50/50 Budget + Top-Result Rescue + N-Gram Skill Mining (`intelligence.rs`):** Prevents prompt-injection memory poisoning and mines recurring action sequences (`len 2..4`, `freq >= 3`).
10. **Browser `web_fetch` Guard & `chrome_cdp_enabled` Migration Default (`agent.rs`, `desktop_agent.rs`, `storage.rs`):** Prevents interactive browser tasks from stalling on background HTTP scrapes.

### P2 — Next Autonomous Phases (Tracked in `NEURO_REMAINING_ISSUES.md`)
11. **Live Streaming DSL / Incremental UI Token Display:** Pipe `query_text_streaming` deltas directly into the Tauri floating pill status bar for real-time thought/answer streaming.
12. **Optional Local ONNX Speaker Verification (WeSpeaker ResNet34):** Voiceprint-bind spoken confirmations (`"yes"` / `"send"`) like OpenUltron `voice_id.py` without requiring Python.
13. **Expand Live Real-World Campaign Coverage:** Continue resumable 3,000-app real-world campaign (`qa/realworld_3000_manifest.json`, currently 65 unique live apps / 137 runs verified) and live side-by-side OpenUltron vs Neuro benchmark on identical tasks.
