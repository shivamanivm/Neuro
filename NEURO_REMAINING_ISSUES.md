# NEURO — REMAINING ISSUES & HONEST BLOCKERS

## 1. External Provider Blockers (Verified Live 2026-12-24)
- **NVIDIA NIM Hosted Vision Outage:** `nvidia/nemotron-3.5-super-vl-120b-a12b` returns `HTTP 503 {"error":{"message":"content safety screening is temporarily unavailable"}}` on all `image_url` requests, and `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning` times out on `image_url` inputs.
  - **Mitigation Implemented:** `90 s` cloud vision cooldown + instant `~500 ms` text+UIA/DOM recovery + automatic local offline `Holo2-4B` vision fallback for pixel-only canvases. Automatically resumes cloud vision once NVIDIA restores its screening gateway.
- **NVIDIA NIM `bolt-e4b` Timeout:** `nvidia/nemotron-3.5-bolt-e4b` timed out at `30 s` in live probing; removed from the default text fallback chain in favor of `nano-omni` (`453 ms`) and `super-vl` text (`851 ms`).

## 2. Open Future Engineering Items (Non-Blocking)
1. **Live Token Streaming into Floating Pill UI:** `NvidiaClient::query_text_streaming` + `StreamingThinkStripper` are implemented and verified; next step is piping live SSE deltas to `neuronest://status` for real-time answer streaming in `FloatingPill.tsx`.
2. **Optional Local ONNX Speaker Verification:** Porting OpenUltron's WeSpeaker ResNet34 ONNX voiceprint verification to pure Rust (`ort` crate) for voiceprint-bound spoken confirmations without Python.
3. **Side-by-Side Live OpenUltron Benchmark:** Executing identical tasks on a live OpenUltron Python installation vs NeuroNest on the same HP Victus laptop to replace `NOT VERIFIED` comparison cells with paired live measurements.
4. **Resumable 3,000-App Campaign:** `2,935` real-world apps remain `NOT RUN` in `qa/realworld_3000_manifest.json` (resumable anytime).
5. **User Live DB Setting:** The user's existing `C:\Users\shiva\AppData\Local\NeuroNest\neuronest.sqlite` still has `"chrome_cdp_enabled": false` from an older schema; toggling Chrome CDP ON in Settings enables direct live DOM control in Chrome.
