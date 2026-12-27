# Neuro V2 — Voice Corpus Plan & Real Local Acoustic Pipeline Diagnostic

## 1. Honest Status of Frozen `VOICE-01..VOICE-08` Human-Speaker Acceptance Cases

- **Status**: **24/24 trials (`VOICE-01..VOICE-08` × 3 reps) = `BLOCKED`** (`0` passed, `0` failed).
- **Reason**: No consented multi-speaker human audio recordings in English, Telugu (`te`), and Kannada (`kn`) (including background fan/keystroke noise, barge-in stop speech, and natural code-switching) exist in this workspace.
- **Anti-Cheating Compliance**:
  - Text-parser unit tests (`voice_intent.rs`, V1 `VOICE-001..006`) are strictly classified as **component-level text parser tests**, NEVER as speech recognition passes.
  - Existing synthetic WAV recordings tested below are classified strictly as **local acoustic pipeline diagnostics**, NEVER counted toward `VOICE-01..08`.

---

## 2. Real Local `whisper-server.exe` Acoustic Pipeline Diagnostic

Executed [`run_whisper_acoustic_diag.py`](run_whisper_acoustic_diag.py) directly against Neuro's installed local `whisper-server.exe` + `ggml-small-q5_1.bin` (`190,085,487` B, CPU OpenBLAS `-t 6`, zero cloud calls, raw JSON: [`whisper_acoustic_diag_v2.json`](whisper_acoustic_diag_v2.json)):

- **Binary**: `%LOCALAPPDATA%\NeuroNest\runtime\whisper-cpp\Release\whisper-server.exe`
- **Binary SHA-256**: `ddee3fe29681a37deb9b707a94798590c40622f2d8ef2f0a8e493189ab7bb255`
- **Server Boot Time**: `534 ms`
- **Orphan `whisper-server.exe` Processes After Exit**: **`0`**

| Audio Fixture | Category | Lang Hint | Latency (`verbose_json`) | `max_no_speech_prob` | Raw Local Transcript | Notes |
| --- | --- | :---: | ---: | ---: | --- | --- |
| `basic_01_calc.wav` | Speech command | `en` | 3,258 ms (`1,591 ms` plain JSON) | 0.000 | `Open the calculator.` | Verbatim match |
| `basic_02_chrome.wav` | Speech command | `en` | 3,134 ms (`1,626 ms` plain JSON) | 0.003 | `Open Google Chrome.` | Verbatim match |
| `basic_03_notepad.wav` | Speech command | `en` | 3,276 ms (`1,657 ms` plain JSON) | 0.011 | `Open Notepad and write hello world.` | Verbatim match |
| `basic_04_battery.wav` | Speech command | `en` | 3,215 ms (`1,642 ms` plain JSON) | 0.017 | `Check battery percentage and available storage.` | Verbatim match |
| `hinglish_01_chrome.wav` | Code-switched synthetic | `auto` | 4,931 ms (`3,295 ms` plain JSON) | 0.010 | `Chrome OpenCaro and YouTube search NASA Artemis` | Phonetic drift (`open karo` → `OpenCaro`) |
| `hinglish_02_settings.wav` | Code-switched synthetic | `auto` | Timed out (>25 s) | N/A | *(empty)* | Exposes CPU `language=auto` latency bottleneck |
| `far_01_silence.wav` | Silence (pre-ASR VAD) | — | — | — | `pcm_rms = 0.000490` | Un-gated raw server stalled at 25 s; confirms necessity of Neuro's pre-ASR RMS/ZCR VAD gate |
| `far_02_fan_hum.wav` | Fan noise (pre-ASR VAD) | — | — | — | `pcm_rms = 0.022104` | Requires ZCR/spectral non-speech rejection before Whisper decode |
| `far_04_white_noise.wav` | White noise (pre-ASR VAD) | — | — | — | `pcm_rms = 0.014944` | Requires ZCR/spectral non-speech rejection before Whisper decode |

### Actionable Voice Engineering Findings

1. **Latency Gap vs Target**: CPU `ggml-small-q5_1.bin` runs `1.59–1.66 s` (`json`) and `3.13–3.28 s` (`verbose_json`) for short English commands — above the proposed `<= 800 ms` final endpoint target. Moving Whisper inference to chunked streaming (`whisper-stream` / Silero VAD + `ggml-base`/`distil` for English + `large-v3-turbo` on GPU/int8 for `te`/`kn`) is required to reach sub-second streaming endpointing.
2. **Pre-ASR VAD Gate Is Mandatory**: Sending raw silence or long unchunked audio directly to `whisper-server.exe` without VAD energy/ZCR gating and chunk splitting (`<= 6.4 s`) stalls the single-threaded HTTP worker.

---

## 3. Consented Human-Speaker Voice Test Corpus Plan (To Unblock `VOICE-01..08`)

To unblock `VOICE-01..VOICE-08` legitimately without synthetic substitution:
1. **Consent & Storage**: Record consented adult speakers (minimum 2 speakers per language: English, Telugu, Kannada, plus EN-TE / EN-KN code-switching) at `16 kHz / 16-bit mono PCM WAV` into an external non-committed corpus folder (`NEURO_VOICE_CORPUS_DIR`) with signed consent metadata and exact ground-truth transcripts.
2. **Acoustic Conditions**: Capture clean desktop mic (~45 cm), laptop fan + typing background noise (~50–60 dB SPL), pure silence/ambient 10 s false-trigger clips, and mid-task verbal barge-in (`"Stop"`, `"Cancel"`) synchronized against OS input timestamps (`last_os_input_ms <= 100 ms`).
3. **Evaluation Metrics**: Report real WER / CER per language (`en`, `te`, `kn`, mixed), stable partial latency p50/p95, final endpoint latency p50/p95, false-accept rate per hour of noise, and end-to-end task completion via the production audio→ASR→`NeuroNestEngine` pipeline.
