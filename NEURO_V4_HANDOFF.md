# NEURO V4 — Deterministic Development & Verification Handoff

## 1. Current State

- **Active Repository:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` (never OneDrive)
- **Branch:** `feat/neuro-autonomous-v2` (rollback checkpoint tag: `v4-baseline-a38ee8f`)
- **Controller State (`development/development_state.json`):** `BLOCKED` (`overall_verdict = BLOCKED_EXTERNAL`)
  - **Executable Engineering Gates:** **16 / 16 PASS** (`engineering_gates_passed = true`, `code_gate_failures = []`, `qa/failure_registry.json` = `0` failures)
  - **Genuine External Blockers Remaining:**
    1. `human_voice_validation_completed`: Awaiting real human-speaker multilingual WAV recordings & transcripts (English, Indian English, Hindi, Hinglish, Telugu, Kannada).
    2. `skydive_parity_status = NOT VERIFIED`: Direct ChatGPT Skydive runtime is unavailable for side-by-side execution.
    3. `live_nvidia_stream_and_pool`: Live DB is configured to offline-first `ai_provider = "local"`, so cloud calls were intentionally not triggered silently (switch to opt-in NVIDIA mode in UI Settings to include live cloud TTFT in Suite D).

## 2. Installed Production Artifacts

- **Installed App:** `C:\Users\shiva\AppData\Local\NeuroNest\neuronest.exe` (`24,968,704` bytes, SHA-256 `3FDBFC90F8EE028445EFD15D808513A249B5CD6166711D4BC8D05D4E6B1BCDE4`)
- **Release Binary:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\neuronest.exe` (SHA-256 `25bae614da84d6b4984dc2e1fb07a43ddac900e7206d23c2c4d24aee8084e160`)
- **Windows Installers:**
  - `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\bundle\nsis\NeuroNest_0.1.0_x64-setup.exe` (`6.60 MiB`)
  - `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\bundle\msi\NeuroNest_0.1.0_x64_en-US.msi` (`9.16 MiB`)
- **Portable Copy:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\neuronest.exe`

## 3. Resumable `neuro-dev` Controller Commands

From `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest`:

```powershell
scripts\neuro-dev.cmd status
scripts\neuro-dev.cmd baseline
scripts\neuro-dev.cmd test --suite all
scripts\neuro-dev.cmd verify
scripts\neuro-dev.cmd compare
scripts\neuro-dev.cmd replay --test-id V4-C-SEED-2100 --seed 2100
scripts\neuro-dev.cmd resume
scripts\neuro-dev.cmd run-until-accepted
```

## 4. Next Engineering Steps to Clear Remaining Aspirational Targets & External Blockers

1. **Real Human Voice Corpus:** Collect consented human-speaker audio in English, Indian English, Hindi, Hinglish, Telugu, and Kannada, run the voice benchmark, and explore streaming chunked STT (e.g., Sherpa-ONNX / faster-whisper streaming endpoint) to drive partial speech latency from `1877.5 ms` toward `<= 350 ms`.
2. **DXGI Desktop Duplication GPU Path:** Adding DXGI `IDXGIOutputDuplication` alongside the Win32 `SRCCOPY` fast luma path (`19.415 ms` p50) can push warm frame capture below the `16 ms` (60 FPS) aspirational target on HP Victus.
3. **Live Cloud Streaming Probe:** When opting into NVIDIA mode in Settings, re-run `scripts\neuro-dev.cmd test --suite D` to record live warm Nemotron streaming TTFT (`<= 800 ms` aspirational target).
4. **Git Push:** All V4 code, frozen benchmark manifests, suites, and verified reports are committed locally on `feat/neuro-autonomous-v2` (ready to push when requested).
