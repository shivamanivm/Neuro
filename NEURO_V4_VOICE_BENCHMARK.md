# NEURO V4 — Voice Recognition Benchmark & Blocker Report

Generated strictly from `build/voice-benchmark/v3_small_repaired_dsp.json`, `qa/results/suite_b_deterministic.json`, `qa/results/suite_d_live.json`, and `qa/results/verified_report.json`.

## 1. Verified Local Whisper Corpus Evidence

- **Local Engine:** `whisper.cpp` (`small-q5_1` repaired DSP pipeline audited via `scripts/voice_benchmark.py`)
- **Recorded Local Warm Latency p50 (`v3_small_repaired_dsp.json`):** `1877.5 ms` (aspirational streaming partial target: `<= 350 ms`)
- **Suite B Deterministic Voice Safeguards (`10/10 PASS`, Seeds `5000..5009`):**
  - Covers `en`, `en-IN`, `hi`, `hinglish`, `te`, `kn` deterministic scenarios with SNR noise schedule (`None`, `15 dB`, `10 dB`, `5 dB`).
  - Verified offline routing (never silently escalates to cloud) and zero irreversible action execution on incomplete/partial speech fragments (reinforced in Suite E `incomplete_voice_command`).

## 2. Genuine External Blocker — Real Human-Speaker Voice Validation

- **Gate Status:** **`BLOCKED` (`human_voice_validation_completed = false`)**
- **Reason:** Existing `build/voice-benchmark/audio/` clips are synthetic Windows SAPI + acoustic-perturbation fixtures. Per Sections 14 and 23, synthetic samples do NOT satisfy real human-speaker validation across English, Indian English, Hindi, Hinglish, Telugu, and Kannada.
- **How to Clear This Blocker:**
  1. Place consented human-speaker 16 kHz mono WAV recordings and verified ground-truth transcripts for English, Indian English, Hindi, Hinglish, Telugu, and Kannada into `qa/fixtures/human_voice/`.
  2. Run the local Whisper / streaming STT benchmark harness against those recordings to measure real human WER, command interpretation accuracy, false activation rate, and partial-transcript latency.
  3. Re-run `python scripts/neuro_dev.py run-until-accepted`.
