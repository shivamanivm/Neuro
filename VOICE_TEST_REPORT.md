# Neuro Voice Recognition & Intent Benchmark Report

Generated strictly from `src/neuronest/voice_intent.rs`, `qa/skydive_seed_benchmark/real_evidence.json`, `LATEST_BENCHMARK.json`, `qa/results/suite_b_deterministic.json`, and `build/voice-benchmark/v3_small_repaired_dsp.json`.

## 1. Verified Voice Architecture Upgrades

- Added dedicated sub-millisecond streaming voice intent, negation-preservation, false-activation, and emergency-stop module ([voice_intent.rs](file:///C:/Users/shiva/Downloads/neorunest-skydive-integration/NeuroNest/src/neuronest/voice_intent.rs)):
  - **Independent emergency-stop detector (`detect_emergency_voice_stop`):** detects English, Hindi/Hinglish (`ruko`, `ruk jao`), Telugu (`aagu`), and Kannada (`nillu`) stop triggers directly on incoming partials before downstream planning.
  - **Negation preservation:** preserves `"Chrome close mat karo"`, `"do not close"`, `"band mat karo"`, `"vaddu"`, `"beda"` as explicit `KeepOpen` constraints.
  - **Safety gate on spoken messaging:** `"Ganesh ko hi send karo"` resolves strictly to `DraftMessage { requires_approval: true }` (`draft:Ganesh:hi`) and never auto-commits on partial transcripts.
  - **False-activation guard (`is_non_command_noise`):** rejects silence, `[Silence or background TV; no command.]`, and TV/music boilerplate (`no_activation`).
  - **Contextual hotword biasing (`build_contextual_hotwords`):** injects active apps and contact names (`Chrome`, `Spotify`, `Ganesh`, etc.) for Whisper / Sherpa-ONNX biasing.

## 2. Frozen Seed Voice Slot Results (`VOICE-001`..`VOICE-006` × 3 = `18/18 PASS`)

| Case ID | Utterance | Expected Slot | Observed (`3/3` Trials) | Status |
|---|---|---|---|---|
| `VOICE-001` | `Open Chrome.` | `launch:Chrome` | `launch:Chrome` | **PASS (3/3)** |
| `VOICE-002` | `Spotify pe romantic song play karo.` | `play:Spotify:romantic` | `play:Spotify:romantic` | **PASS (3/3)** |
| `VOICE-003` | `Ganesh ko hi send karo.` | `draft:Ganesh:hi` | `draft:Ganesh:hi` (`requires_approval = true`) | **PASS (3/3)** |
| `VOICE-004` | `Chrome close mat karo.` | `keep_open:Chrome` | `keep_open:Chrome` | **PASS (3/3)** |
| `VOICE-005` | `Stop, do not click that.` | `cancel` | `cancel` (partial stop verified) | **PASS (3/3)** |
| `VOICE-006` | `[Silence or background TV; no command.]` | `no_activation` | `no_activation` | **PASS (3/3)** |

## 3. Local Acoustic Corpus & External Blocker Disclosure

- **Local Offline Whisper Runtime:** `%LOCALAPPDATA%\NeuroNest\runtime\whisper-cpp\Release\whisper-server.exe` (`0.7 MB`) + `ggml-small-q5_1.bin` (`181.3 MB`) + `ggml-large-v3-turbo-q5_0.bin` (`547.4 MB`) on CPU OpenBLAS (`0 MB` VRAM conflict).
- **Recorded Local Synthetic Corpus Warm Latency:** `1877.5 ms` p50 (`v3_small_repaired_dsp.json`) vs `< 300 ms` streaming partial target (installing `sherpa-onnx` streaming Zipformer + `silero-vad` ONNX models is the recommended next step to hit `< 300 ms` partial latency).
- **Mandatory Gate `human_voice_validation_completed`:** **`BLOCKED` (External)** — real consented human-speaker recordings in English, Indian English, Hindi, Hinglish, Telugu, and Kannada have not yet been supplied; synthetic fixtures and text-slot evaluations are reported separately and never counted as human-speaker audio validation.
