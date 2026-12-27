# NEURO — HANDOFF STATE

**Updated:** 2026-12-24  
**Active Repository:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` (NEVER edit legacy OneDrive copies)  
**Branch:** `feat/neuro-autonomous-v2`  
**Cargo Target Dir:** `C:\Users\shiva\Downloads\neorunest-skydive-integration\build`  
**Installed Windows Binary:** `C:\Users\shiva\AppData\Local\NeuroNest\neuronest.exe`  
**Reference Sources (Read-Only):** `C:\Users\shiva\Downloads\Neuro-Reference-Sources\Neuro-Reference-Sources\{OpenUltron,OpenJarvis}`

## Resume Commands (Windows PowerShell 5.1)
```powershell
# 1. Offline full workspace check + core test suites
$env:CARGO_TARGET_DIR = "C:\Users\shiva\Downloads\neorunest-skydive-integration\build"
Set-Location "C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest"
cargo check --workspace --all-targets --offline
cargo test --offline --test openultron_openjarvis_integration_suite --test nvidia_and_speed_suite --test neuro_multistep_reliability_suite --test neuronest_suite --test milestone1_regressions --test optimization_upgrades --test neuro_v3_upgrades --test neuro_general_computer_use_suite

# 2. Live real-time NVIDIA NIM + Windows desktop E2E test
cargo test --offline --test nvidia_and_speed_suite live_realtime_nvidia_nemotron_e2e_test -- --ignored --nocapture

# 3. Production release build & Windows installers
cmd /c 'cd /d C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest && call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set CARGO_TARGET_DIR=C:\Users\shiva\Downloads\neorunest-skydive-integration\build&& npm.cmd run desktop:build'
```

## Next Recommended Step
1. Pipe `NvidiaClient::query_text_streaming` token deltas into `FloatingPill.tsx` for real-time streamed smart answers.
2. Run paired side-by-side live benchmarks against OpenUltron on identical desktop/browser tasks and record results in `NEURO_PERFORMANCE_BENCHMARKS.md`.
