# NEURO — NVIDIA NIM INTEGRATION & REAL-TIME DIAGNOSTIC REPORT

**Provider Endpoint:** `https://integrate.api.nvidia.com/v1` (strict host allowlist; loopback allowed for isolated tests)  
**Key Storage:** Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`, encrypted per-user in `neuronest.sqlite`, masked as `nvapi-••••XXXX` in UI, never logged)  
**Privacy Boundary:** 100% opt-in (`ai_provider = "local"` default); zero silent local-to-cloud fallback; outbound `BoundaryGuard` redacts API keys, Bearer tokens, PEM keys, Luhn cards, and SSNs before transmission.

---

## 1. Real-Time Live NIM Probe Findings (2026-12-24 18:24 IST)
Probing live `integrate.api.nvidia.com/v1/chat/completions` against the user's configured key revealed:

| Model ID | Mode | Live Result | Latency | Diagnosis |
|---|---|---|---|---|
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | Text | `200 OK` | **453 ms** | Fastest verified live text model |
| `nvidia/nemotron-3.5-lightning-30b-a3b` | Text (1-turn) | `200 OK` | **512–565 ms** | Fast default agentic text model |
| `nvidia/nemotron-3.5-lightning-30b-a3b` | Text (multi-turn) | `200 OK` | **703 ms** | Persistent multi-turn session verified |
| `nvidia/nemotron-3.5-super-vl-120b-a12b` | Text | `200 OK` | **851 ms** | Reliable live text fallback |
| `nvidia/nemotron-3.5-bolt-e4b` | Text | `TimeoutError` | 29,995 ms | Removed from fast text fallback chain |
| `nvidia/nemotron-3.5-super-vl-120b-a12b` | Vision (`image_url`, JPEG/PNG/stream) | `HTTP 503` | 203–387 ms | NVIDIA server-side outage: `"content safety screening is temporarily unavailable"` |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` | Vision (`image_url`) | `TimeoutError` | 30,004 ms | Hung on image inputs; capped at `5 s` fallback timeout |

## 2. Upgrades Implemented in `src/neuronest/nvidia.rs`
1. **Persistent Keep-Alive Pool + Pre-Warm:** `pool_max_idle_per_host(8)`, `pool_idle_timeout(120s)`, `tcp_keepalive(30s)`, `tcp_nodelay(true)`, `Connection: keep-alive`, and non-blocking `warm_connection()` (`157 ms` live).
2. **1M-Context Multi-Turn Session (`query_text_with_history` + `query_multimodal`):** Raised `MAX_PROMPT_BYTES` from `256 KiB` → `2 MiB` with `1.5 MiB` rolling history (`MAX_NVIDIA_HISTORY_TURNS = 160`), strict `user`/`assistant` alternation (`compact_and_alternate_history`), and sliding-window compaction so growing context never causes a hard refusal.
3. **SSE Streaming + First-Token Watchdog (`query_text_streaming`):** Streams `text/event-stream` chunks, strips `<think>...</think>` live via `StreamingThinkStripper`, records `last_ttft_ms`, and aborts stalled keepalive streams after `first_token_timeout`.
4. **Vision Outage Circuit-Breaker + Zero-Crash Recovery:** `10 s` primary / `5 s` fallback vision timeouts, immediate bail-out on `"content safety screening"` `503`, `90 s` vision cooldown, and automatic recovery via `~500 ms` fast text Nemotron + live UIA/DOM controls (or local offline `Holo2-4B` for 0-UIA canvases).
5. **Outbound `BoundaryGuard` & Online `AdaptiveBanditRouter`:** Every outbound prompt/history message is sanitized for secrets/cards/SSNs; every model call updates per-model UCB1 reward & latency EMA.
6. **Honest Error Status (`cloud_ai_unavailable`):** Cloud outages now display `"NVIDIA Offline"` with NVIDIA's sanitized error detail instead of misleading `"local_ai_unavailable"`.

## 3. Live End-to-End Verification (`live_realtime_nvidia_nemotron_e2e_test`)
- **Keep-alive warm-up:** `157 ms`
- **Chrome search without CDP (exercising live NIM vision `503` recovery):** **`7,196 ms`** (`completed / verified`, `3` actions — down from `94,900 ms` `HTTP 503` crash!)
- **Windows Calculator multi-step task:** `completed / verified` (`8` actions)
- **Cross-task persistent 1M-context recall:** **`864 ms`** (accurately recalled both prior tasks)
