# Voice Streaming & Local ASR Report

**Classification Notice (Strict Honesty Policy)**:
- **Human Multi-Speaker Voice Benchmark (`VOICE-01`..`VOICE-08`, 24 frozen V2 trials)**: **`BLOCKED`** — consented multi-speaker English, Telugu, and Kannada human recordings are not present on this machine. Synthetic TTS audio and typed transcripts are **never** substituted for human voice pass counts.
- **Local Acoustic Pipeline Diagnostic (`qa/e2e_v2_benchmark/whisper_acoustic_diag_v2.json`)**: Executed separately on real `whisper-server.exe` + `ggml-small-q5_1.bin` purely to verify binary health, thread tuning, latency, VAD boundary behavior, and zero-orphan shutdown.

---

## 1. Local Voice Architecture & V5 Upgrades

1. **Physical-Core Thread Tuning (`src/neuronest/voice.rs`)**:
   - Tuned `whisper-server.exe` thread count to physical CPU cores (`clamp(4, 6)` on the 6-core / 12-thread Ryzen 5 5600H) instead of oversubscribing logical SMT threads, and disabled fallback temperature inflation (`temperature_inc=0.0`) to curb silence hallucination loops.
2. **Streaming Clause Stability & Multilingual Negation Veto (`src/neuronest/duplex.rs`)**:
   - Implemented `LocalAgreementTracker` for streaming partial-transcript stabilization.
   - Implemented `StreamingClauseGate` (`140 ms` stability hold) with explicit EN/HI/TE/KN negation & stop vetoes (*"don't"*, *"stop"*, *"wait"*, *"cancel"*, *"nahi"*, *"mat"*, *"vaddu"*, *"aagu"*, *"beda"*, *"nillisu"*), preventing mid-sentence self-corrections from prematurely dispatching side effects.
3. **Consented Human-Corpus Discovery Hook (`qa/e2e_v2_benchmark/run_e2e_v2.py`)**:
   - Added automated discovery of consented human `.wav` fixtures via `NEURO_HUMAN_VOICE_CORPUS_DIR` or `qa/human_voice_corpus/manifest.json` requiring explicit `"consented_human_speaker": true`. When absent, all 24 trials cleanly record `BLOCKED`.

---

## 2. Measured Local Acoustic Pipeline Diagnostic (`whisper_acoustic_diag_v2.json`)

- **Binary**: `%LOCALAPPDATA%\NeuroNest\runtime\whisper-cpp\Release\whisper-server.exe`  
  SHA-256: `ddee3fe29681a37deb9b707a94798590c40622f2d8ef2f0a8e493189ab7bb255`
- **Model**: `%LOCALAPPDATA%\NeuroNest\models\ggml-small-q5_1.bin` (`190,085,487` bytes)
- **Server Cold Boot Time**: **`589 ms`**
- **Warm Local Benchmark Reference (`suite_d_live.json` / `V4-D-LIVE-8004`)**: `stable_partial_speech_recognition_ms = 1,877.5 ms`
- **Orphan `whisper-server.exe` Processes After Exit**: **`0`**

| Sample File | Category | Language Hint | Latency | Observed Transcript / Diagnostic Outcome | `max_no_speech_prob` |
|---|---|---|---:|---|---:|
| `basic_01_calc.wav` | Synthetic EN command | `en` | `3,043 ms` | `"Open the calculator."` | `0.000` |
| `basic_02_chrome.wav` | Synthetic EN command | `en` | `3,086 ms` | `"Open Google Chrome."` | `0.003` |
| `basic_03_notepad.wav` | Synthetic EN command | `en` | `3,095 ms` | `"Open Notepad and write hello world."` | `0.011` |
| `basic_04_battery.wav` | Synthetic EN command | `en` | `3,050 ms` | `"Check battery percentage and available storage."` | `0.017` |
| `hinglish_01_chrome.wav` | Synthetic code-switched | `auto` | `4,613 ms` | `"Chrome OpenCaro and YouTube search NASA Artemis"` | `0.010` |
| `hinglish_02_settings.wav` | Synthetic code-switched | `auto` | Timeout | `error: "timed out"` (honest failure under `auto` language detect) | N/A |
| `far_01_silence.wav` | Non-speech (`rms=0.00049`) | — | N/A | Flagged: requires pre-ASR energy/Silero VAD (raw server timed out at 25 s) | N/A |
| `far_02_fan_hum.wav` | Non-speech (`rms=0.02210`) | — | N/A | Flagged: requires pre-ASR energy/Silero VAD (raw server timed out at 25 s) | N/A |
| `far_04_white_noise.wav` | Non-speech (`rms=0.01494`) | — | N/A | Flagged: requires pre-ASR VAD (raw server timed out at 25 s) | N/A |

---

## 3. Identified Voice Engineering Priorities

1. **Mandatory Pre-ASR VAD Gate**: Raw `whisper-server.exe` stalls on pure silence/fan-hum buffers (`far_01`, `far_02`, `far_04`). Neuro's frontend/Rust microphone capture must enforce an energy + Silero/WebRTC VAD gate before posting audio chunks to `whisper-server.exe`.
2. **Code-Switched Latency & Accuracy**: `auto` language detection on Hinglish took `4,613 ms` and timed out on `hinglish_02_settings.wav`. Benchmarking `ggml-medium-q5_0` or Whisper-large-v3-turbo (Q4/Q5) or faster-whisper with explicit multilingual prompting is recommended once consented human EN/TE/KN audio is supplied.
3. **Unblocking `VOICE-01`..`VOICE-08`**: Add consented human recordings to `qa/human_voice_corpus/manifest.json` and run `python qa/e2e_v2_benchmark/run_e2e_v2.py`.
