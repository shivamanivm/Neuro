# Neuro V2 — Windows Release Build, Installer Verification & Rollback Report

## 1. Freshly Built Release Artifacts (`npm.cmd run desktop:build`)

- **Frontend Build**: `tsc && vite build` → **PASS** (`1.99 s`, `dist/assets/index-Cnz1kUdo.js` `354.27 kB`)
- **Rust Tauri Release Build**: `Finished release profile [optimized] target(s) in 7m 22s` (target dir `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\`)

| Artifact | Size | SHA-256 | Provenance Note |
| --- | ---: | --- | --- |
| `build/release/bundle/nsis/NeuroNest_0.1.0_x64-setup.exe` | 6.66 MiB | `E1951505BBAF89CDC769A46863C46F4C7F63CED6291EEC153323C9C1CFB5D036` | NSIS installer produced first by `makensis` from NSIS-patched `neuronest.exe` |
| `build/release/bundle/msi/NeuroNest_0.1.0_x64_en-US.msi` | 9.26 MiB | `2A5F26DB7E948F2B1448F0A5CF2D89F04E66AD45DAF8BAB43358AB1B365E4AF2` | WiX MSI produced second from MSI-patched `neuronest.exe` |
| `build/release/neuronest.exe` | 25,311,232 B | `7B45452B9E70A7FAC9A2788A59638967827AB2398BB05198BFE55C26DAECE6A2` | Final on-disk release exe after Tauri's second-stage MSI bundle-type resource patch |
| `%LOCALAPPDATA%\NeuroNest\neuronest.exe` (Installed) | 25,311,232 B | `916F76B581786D96051BE8F5602DFE0BA9BFFED8D07A2395EB2C20E3D5A376C9` | Installed via `NeuroNest_0.1.0_x64-setup.exe /S` (`NSIS_EXIT=0`); differs from `build/release/neuronest.exe` strictly due to Tauri's embedded `nsis` vs `msi` bundle-type metadata patch |
| `NeuroNest Skydive/neuronest.exe` (Desktop Copy) | 25,311,232 B | `916F76B581786D96051BE8F5602DFE0BA9BFFED8D07A2395EB2C20E3D5A376C9` | Synchronized identically with the freshly installed NSIS binary |

---

## 2. Live Installed-Application Smoke Verification

All three smoke tests ran directly against the freshly installed `%LOCALAPPDATA%\NeuroNest\neuronest.exe` (`SHA-256 916F76B5...`) in isolated `NEURONEST_DATA_DIR` / `WEBVIEW2_USER_DATA_FOLDER` profiles:

1. **Isolated Windows Startup & Graceful Exit** (`scripts/skydive-windows-smoke.ps1` → [`windows_startup_smoke_v2.json`](windows_startup_smoke_v2.json)):
   - `window_ready: true`, **`window_ready_ms: 2860`**
   - `native_working_set_bytes: 50,147,328` (`47.8 MiB`)
   - `close_requested: true`, **`graceful_exit: true`**
2. **Real GUI Typed Native Command** (`scripts/skydive-typed-task-smoke.ps1` → [`windows_typed_task_smoke_v2.json`](windows_typed_task_smoke_v2.json)):
   - Prompt typed via Windows UI Automation into `NeuroNest Assistant`: `"What is the battery percentage?"`
   - Result: `completed|verified|Battery: 44% (plugged in / charging)` in **`225 ms`**
3. **Real GUI Typed Local-AI Inference & Permission Enforcement** (`scripts/skydive-typed-task-smoke.ps1` → [`windows_local_ai_gui_smoke_v2.json`](windows_local_ai_gui_smoke_v2.json)):
   - Network-needing prompt on ungranted profile (`"What is the capital of France?"`): **properly blocked** by `PermissionEngine` (`Assistant Network Access` denied).
   - Pure offline local-reasoning prompt (`"Explain in one sentence what a prime number is."`) with local `llama-server.exe` + `qwen2.5-0.5b-instruct-q4_k_m.gguf`: **`completed|verified`** in **`14,418 ms`** (cold runtime boot + local inference): `"A prime number is a natural number greater than 1 that has no positive divisors other than 1 and itself."`
4. **Orphan Process Verification**:
   - `Get-Process neuronest,llama-server,whisper-server` after exit → **`0` running processes** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` verified reaping child `llama-server.exe` cleanly).

---

## 3. Verified Rollback Procedure

- **Source Rollback**:
  - Prior V2 starting baseline commit on `feat/neuro-autonomous-v2`: `eeac2550723e1357906d7c3b8e242ded6fb4d881`
  - Prior V4 tag: `v4-baseline-a38ee8f`
  - Roll back source cleanly with: `git checkout eeac2550723e1357906d7c3b8e242ded6fb4d881` (or `git revert HEAD` after local commit).
- **Local Model Runtime Rollback (`%LOCALAPPDATA%\NeuroNest\runtime\llama-cpp\`)**:
  - Transactional runtime installs keep prior valid versions under `versions/<version>/` and atomically switch `active_version.json`. If a new runtime bundle fails static PE/DLL or `--version` validation, `ModelManager::install_runtime_from_archive` automatically preserves/rolls back to the last known-good version (verified by `runtime_repair_v2_suite`).
- **Windows App Uninstall / Reinstall**:
  - Uninstall cleanly via `%LOCALAPPDATA%\NeuroNest\uninstall.exe /S` (leaves user SQLite DB and downloaded GGUF models intact under `%LOCALAPPDATA%\NeuroNest\`), then run the previous or current NSIS installer `NeuroNest_0.1.0_x64-setup.exe /S`.
