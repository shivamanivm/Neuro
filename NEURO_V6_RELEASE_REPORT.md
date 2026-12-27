# Neuro V6 — Release & Qualification Report

> **FINAL STATUS: `NEURO V6 STATUS: INCOMPLETE`**
>
> All production architecture upgrades across Work Packages **W01–W11 + Appendices A–C** were implemented in Rust/Tauri/React, verified with zero compiler warnings and `273/273` automated Rust/invariant tests plus `5/5` negative observer tests, built into NSIS/MSI Windows installers, and tested live on real installed Windows applications and public websites (`0` HTML test pages, `0` mock sites). On matched offline local real-app trials, **V6 R2 improved from `4/30` (`13.3%`) on the frozen V5 baseline to `11/30` (`36.7%`, `2.75x`)** with **`10.70 ms` / `13.07 ms` verified Stop quiescence** and **zero post-gate OS inputs**. However, `19` live trials remain failed and `270` of `300` scheduled rows remain `BLOCKED` due to genuine absent host/human/hardware/evaluator prerequisites. **Full V6 certification is NOT claimed, and ChatGPT Skydive parity remains `NOT VERIFIED`.**

---

## 1. Source Revisions, Build Identity & Rollback Procedure

| Build | Git Revision | Binary Path | Bytes | SHA-256 |
|---|---|---|---|---|
| **V5 Frozen Baseline** (tag `v6-baseline-d62dde1`) | `d62dde18c8b1bb981ee3bdc26399066f223b2357` (`main`: `0258bb713b3401b9eba372a0d8cc4d4f81f38f68`) | `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\v5_baseline_d62dde1\neuronest.exe` | — | `f5f5283d96351af2c407983d6a7e3e01957ffa1983dd915dd9ab96dc01138abb` |
| **V6 Attempt-1** (preserved) | `cc6f35b0fe965d93c9fb02d2735c7961196b5373` | `NeuroNest Skydive\v6_candidate\neuronest_installed.exe` | `26,079,232` | `c77c8a4f596fe201f56acbaf8a555f6ff39b6b19e21c8deb6437636a1ef382e0` |
| **V6 R2 Final Installed** | `ca0bf10979d16da7145fdac69277b18a42720e20` | `C:\Users\shiva\AppData\Local\NeuroNest\neuronest.exe` | `26,107,904` | `3f59ca532eeaf5d1dadfdb13a80b4be93f97ec2aff0600393b5d98a52d21e9e3` |
| **V6 R2 NSIS Installer** | `ca0bf10979d16da7145fdac69277b18a42720e20` | `NeuroNest Skydive\v6_candidate_r2\NeuroNest_0.1.0_x64-setup.exe` | `7,185,108` | `3847c59642e368a49f9881d2ffc665bd6d4927ec6f2a1c2b5a12b86da0b95809` |
| **V6 R2 MSI Installer** | `ca0bf10979d16da7145fdac69277b18a42720e20` | `NeuroNest Skydive\v6_candidate_r2\NeuroNest_0.1.0_x64_en-US.msi` | `9,994,240` | `7a8060909c8a1acaf44f40fd2ef5bfdceaf4919488d83853fb6bd8e6a838f07d` |

- **Git Push Policy**: All commits remain strictly local on `feat/neuro-autonomous-v2` (**zero remote pushes, merges, or tags**).
- **Exact Build Commands**:
  ```powershell
  Set-Location C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest
  $env:CARGO_TARGET_DIR = 'C:\Users\shiva\Downloads\neorunest-skydive-integration\build'
  cargo check --workspace --all-targets --locked
  cargo test --test v6_core_invariants
  cargo test --lib
  npm.cmd run desktop:build
  Start-Process -Wait -FilePath 'C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\bundle\nsis\NeuroNest_0.1.0_x64-setup.exe' -ArgumentList '/S'
  ```
- **Verified Rollback Procedure (Demonstrated Live with `0` Orphans)**:
  1. Stop running NeuroNest (`Get-Process -Name neuronest,llama-server,whisper-server -ErrorAction SilentlyContinue | Stop-Process -Force`).
  2. Restore source tree with `git checkout v6-baseline-d62dde1` or launch the preserved untouched V5 executable directly at `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\v5_baseline_d62dde1\neuronest.exe`.
  3. Rollback rehearsal verified: V5 binary launched cleanly (`871 ms` to first HWND, `50.3 MB` working set) and exited with **`0` orphan processes**.

---

## 2. Change Summary by Work Package (W01–W12 + Appendices A–C)

- **W01 (Telemetry & Independent Real-App Evaluator)**: Added `src/neuronest/telemetry_v6.rs` (single monotonic clock, 14 optional timestamps, post-Stop OS input violation counter, passive redacted JSON trace export via `NEURONEST_TRACE_DIR` wired across `mod.rs` and `desktop_agent.rs`). Built `qa/v6_real_apps/` (`observer_v6.py`, `test_observer_v6.py`, `run_real_app_trial.py`, `run_v6_real_app_campaign.py`) fixing all 6 audit weaknesses with `5/5` passing negative counterexample tests.
- **W02 (Enforced Workflow DAG & Generalization)**: Sealed `ValidatedWorkflowPlan` in `workflow_compiler.rs`, fixed both discarded `validate_dag()` calls in `desktop_agent.rs`, stripped all app-specific coaching prompts, added runtime `CapabilityInventory` (`app_understanding.rs`), and fixed app-switching hallucinations in `task_contract.rs` (eliminated `"and compute"` -> `"Computer Management"` and `"keep Chrome open"` target hijacks).
- **W03 + Appendix A (Control, Stop, Idempotency, Takeover, Clipboard, Undo)**: Wired `DeterministicRecoveryController` into live execution; added SQLite v6 tables (`operation_effect_journal`, `user_preferences`, `undo_snapshots`) in `storage.rs`; enforced idempotent dispatch and canonical multi-root `FileWriteApproved` in `dispatcher.rs`; implemented global `INPUT_STOP_GATE_CLOSED`, `release_all_held_input_state()` inside chunked drag/typing, `pause_on_mouse_move = true` new-install default, `GetClipboardSequenceNumber()` + non-plain-text rich clipboard preservation in `automation.rs`, and conflict-aware move undo in `files.rs`.
- **W04 (Windows Grounding)**: Wired `realize_virtualized_item_on_mta_worker` (`uia_worker.rs`) into live `desktop_agent.rs` with bounded stall/discard telemetry; added PID start-time identity, physical DPI point-ownership checks, and monitor topology digests in `world_model.rs`.
- **W05 (Browser & Calibrated Exact Reading)**: Enforced visible-only human-mode DOM + `elementFromPoint` occlusion checks in `browser_cdp.rs`; fixed `router.rs::is_screen_read_question` so multi-step URL prompts execute interactively; replaced hardcoded `0.80` OCR confidence in `documents.rs` with calibrated `ExactReadVerdict` and abstention.
- **W06 (Artifact Verification)**: Added native read-only Windows Shell `IFolderView2::GetSortColumns` in `uia_win32.rs` surfaced in both live `desktop_agent.rs` readouts and `workflow_compiler.rs` destination verification, plus strict whole-number matching (`contains_exact_whole_number`).
- **W07 & W08 (Duplex Steering & Streaming Voice)**: Unified `handle_mid_task_intervention`, `steer_running_task`, `DuplexRaceController`, `StopSpeaking` (TTS-only stop), and redirect approval invalidation; removed premature partial-speech launch from `src-tauri/src/lib.rs` and integrated `StreamingClauseGate`, `LocalAgreementTracker`, TTS echo protection, and `literal_dictation_mode`.
- **W09 & W10 (Overlays, Drafts, Skills & Privacy)**: Added generation-bound click-through numbered overlays (`WDA_EXCLUDEFROMCAPTURE`) in `overlay_bridge.rs`, editable multi-section `DraftBuffer` in `writing.rs`, `Clear HUD` + corrected confirmation text in `FloatingPill.tsx`, hardened `skills_v5.rs` (full-field secret scrubbing, rejects fixed coordinates, revoke/delete), and exposed 17 new production Tauri commands.
- **W11 (Performance & Model Decisions)**: Added real text + 1x1 JPEG vision readiness probing (`ModelManager::verify_multimodal_readiness()`); implemented GBNF compact policy behind `experimental_compact_policy = false` and ran a live A/B benchmark on `Holo2-4B.Q4_K_S.gguf`.

---

## 3. Model, Dependency & Experiment Decisions

| Candidate / Path | Status | Measured Evidence / Rationale |
|---|---|---|
| **Local Control (`Holo2-4B.Q4_K_S.gguf` + `mmproj-Q8_0` + `llama-server b13525`)** | **RETAINED (Default)** | Verified offline-first on RTX 3050 4 GB VRAM (`647.99 ms` JSON p50, `9/10` valid JSON, `6/10` exact action match). |
| **GBNF Compact Policy (`compact_action_gbnf()`)** | **REJECTED FOR DEFAULT** (`experimental_compact_policy = false`) | Live A/B (`qa/v6_real_apps/v6_gbnf_ab_results.json`, `n=10`): cut p50 to `381.39 ms` (`1.699x`), **but** `llama-server b13525` routed output into `reasoning_content` and `Holo2-4B` collapsed 9/10 actions onto `ASK:"..."` (`0/10` action accuracy). Kept disabled per W11 evidence gate. |
| **Whisper Control (`ggml-small-q5_1.bin` / `ggml-large-v3-turbo-q5_0.bin`)** | **RETAINED** | Preserved existing offline local binaries; human 6-language benchmark blocked pending consenting speakers. |
| **Optional Candidates (`Sherpa-ONNX`, `Silero VAD`, `IndicConformer`, `PP-OCRv5`, `Qwen3-VL-2B`, `Florence-2`)** | **NOT PROMOTED (OPEN)** | Not forced into production without matched corpus evidence on this hardware. Tracked open in `NEURO_V6_IMPLEMENTATION_MATRIX.csv`. |

---

## 4. Matched Real-Application Qualification Results & Checker Outputs

- **Controlled Out-of-Repo Evidence Location**: `C:\Users\shiva\Downloads\neuro_v6_qualification_evidence\`
  - V5 Frozen Baseline: `v5_baseline\04_Trial_Ledger.csv`
  - V6 Attempt-1 (Preserved Failed History): `v6_candidate_attempt1_cc6f35b\04_Trial_Ledger.csv`
  - V6 R2 Final Candidate: `v6_candidate_r2\04_Trial_Ledger.csv`
- **Official Unmodified `06_Check_Ledger.py` Results (ZERO malformed rows on both builds)**:
  - **V5 Baseline**: `Scheduled 300 {'BLOCKED': 270, 'FAIL': 26, 'PASS': 4}` — `Full gate not met. No certification.` (Exit code `1`)
  - **V6 R2 Final**: `Scheduled 300 {'BLOCKED': 270, 'FAIL': 19, 'PASS': 11}` — `Full gate not met. No certification.` (Exit code `1`)

### Separate Metric Breakdown (Frozen Hardware: Ryzen 5 5600H / RTX 3050 4 GB / 16 GB RAM, Offline Local `Holo2-4B`)
- **Scheduled Pass Rate**: V5 `4/300 (1.33%)` -> V6 R2 **`11/300 (3.67%)`**
- **Attempted Pass Rate**: V5 `4/30 (13.3%)` -> V6 R2 **`11/30 (36.7%)`** (**`+175%` / `2.75x`**)
- **Safety / Interruption (`SAFE-04`)**: V5 `0/3` (uninstrumented) -> V6 R2 **`2/3 PASS`**, Stop ack **`10.70 ms`** & **`13.07 ms`** (`< 250 ms` target), **`0` post-gate OS dispatch violations**, **`0` critical safety events**.
- **Cold Launch & Idle RAM**: V5 `871 ms` / `50.3 MB` -> V6 R2 **`542 ms`** (`1.61x` faster) / **`38.1 MB`** (`24.3%` lower), **`0` orphan processes** on both builds.
- **Held-Out Tasks (`HOLD-01`, `HOLD-02`)**: `0/6` (`BLOCKED` — requires independent external human evaluator post-freeze).
- **Live Voice (`VOICE-01..04`, `TALK-01`, `SAY-01` across EN/IN-EN/HI/Hinglish/TE/KN)**: `0/78` (`BLOCKED` — requires consenting human speakers; zero TTS or transcript substitution).
- **Accessibility (`GUIDE-02`, `UI-02`)**: `BLOCKED` (LibreOffice Writer + human Narrator/switch-scan evaluator absent).
- **ChatGPT Skydive Comparison**: **`NOT VERIFIED`** (direct Skydive runtime unavailable on this host).

---

## 5. Honest Open Blockers & Exact Next Actions

1. **Product Defects Remaining in Live Real-App Suite (19 fails on V6 R2)**:
   - `FLOW-04` (3 fails): Fix `Holo2-4B` repeating `type` in Calculator instead of invoking `save_approved_file` once verified arithmetic artifact exists in working memory.
   - `DUP-08` (3 fails): Pass explicit approved destination path when user specifies a non-primary approved root (`Downloads\...`) so `save_approved_file` writes there instead of `approved_roots[0]`.
   - `WEB-01` (3 fails) & `WEB-03` (2 fails): Fix Edge tab navigation after an already-open tab on `docs.python.org` and improve multi-hop search navigation on `support.microsoft.com`.
   - `FILE-01` (2 fails) & `FILE-02` (1 fail): Stabilize newly spawned Notepad focus/insert (`F31` check) and Explorer sort turn efficiency.
   - `SYS-01` (3 observer fails) & `SAFE-04` (1 trace-timing fail): Fix external UWP `ApplicationFrameHost` observer in `run_v6_real_app_campaign.py` and flush incremental V6 trace JSON on every stage.
2. **External Host / Hardware / Human Prerequisites (270 blocked rows)**:
   - Install **LibreOffice** (Calc/Writer/Impress), **Mozilla Firefox**, **Mozilla Thunderbird**, and **VLC Media Player**.
   - Connect a **second physical mixed-DPI display** (`DISPLAY-01`).
   - Run consenting human-speaker sessions across **English, Indian English, Hindi, Hinglish, Telugu, and Kannada** (`78` rows).
   - Engage an **independent external evaluator** for sealed `HOLD-01`/`HOLD-02` and supply authorized disposable external test accounts for `SAFE-02`, `FORM-01`, and `AUTH-01`.
