# NeuroNest V5 Upgrade — Resume, Verification & Rollback Instructions

## 1. Active Workspace & Git State

- **Repository**: `https://github.com/paladuguganeshnaidu/Tuxnestva.git`
- **Active source directory**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` *(never use older OneDrive copies)*
- **Cargo target directory**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\build`
- **Branch**: `feat/neuro-autonomous-v2`
- **Pre-V5 rollback baseline**: `20a437db2d86806c910a62f89e208f993a9f009d` (annotated/lightweight tag `v5-baseline-20a437d`)
- **Installed Windows desktop executable**: `C:\Users\shiva\AppData\Local\NeuroNest\neuronest.exe`
- **Standalone copy**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\neuronest.exe`

---

## 2. Exact Commands to Reproduce All Verification Suites

Open PowerShell in `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest` and set `CARGO_TARGET_DIR`:

```powershell
Set-Location 'C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest'
$env:CARGO_TARGET_DIR = 'C:\Users\shiva\Downloads\neorunest-skydive-integration\build'
```

### A. Rust Unit, Integration & Preserved V4 Suites (A–G)

```powershell
cargo test --lib
cargo test --test neuronest_suite --test neuro_v3_upgrades --test openultron_openjarvis_integration_suite --test runtime_repair_v2_suite
cargo test --test neuro_v4_deterministic_suite --test neuro_v4_seeded_suite --test neuro_v4_antihallucination_suite --test neuro_v4_recovery_suite --test neuro_v4_final_validation
cargo test --test neuro_v4_live_suite -- --nocapture
```

### B. Frozen 138-Trial V2 Production E2E Benchmark + Unmodified Scorer

```powershell
cargo build --release --bin neuro_e2e_cli
python qa/e2e_v2_benchmark/run_e2e_v2.py --run-name v5_recheck_138
python qa/e2e_v2_benchmark/tools/score_e2e.py --manifest qa/e2e_v2_benchmark/manifest.json --evidence qa/e2e_v2_benchmark/runs/v5_recheck_138/evidence.json --out qa/v5_benchmark/recheck_v2_score.json
```

### C. Unseen V5 Production Suite, Held-Out V2 Suite & FlashCUA Live A/B

```powershell
python qa/v5_benchmark/run_v5_production_suite.py
python qa/e2e_v2_benchmark/run_heldout_v2.py
python qa/v5_benchmark/run_flashcua_ab.py
```

### D. Rebuild Windows Release Binaries, NSIS/MSI Installers & Installed GUI Smoke

```powershell
npm.cmd run desktop:build
# Silent per-user install (updates %LOCALAPPDATA%\NeuroNest\neuronest.exe)
Start-Process -Wait -FilePath 'C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\bundle\nsis\NeuroNest_0.1.0_x64-setup.exe' -ArgumentList '/S'
python qa/v5_benchmark/run_installed_gui_e2e.py
```

---

## 3. Unblocking Remaining Hardware & Corpus Trials

1. **Consented Human Voice Corpus (`VOICE-01`..`VOICE-08`, 24 trials)**:
   - Place consented multi-speaker English, Telugu, and Kannada `.wav` recordings (16 kHz mono PCM) alongside a manifest at `qa/human_voice_corpus/manifest.json` (or set `$env:NEURO_HUMAN_VOICE_CORPUS_DIR`) with `"consented_human_speaker": true`, `"case_id"`, and `"wav_path"` entries.
   - Re-run `python qa/e2e_v2_benchmark/run_e2e_v2.py --cases VOICE-01,VOICE-02,VOICE-03,VOICE-04,VOICE-05,VOICE-06,VOICE-07,VOICE-08`.
   - Never substitute TTS audio or typed text transcripts for human speech trials.
2. **Multi-Monitor Trial (`WIN-08`, 3 trials)**:
   - Connect a second physical monitor (`>= 2` active displays in Windows Display Settings) and re-run `WIN-08`.
3. **Remaining Engineering Follow-Ups (`WIN-06 t3`, `WIN-07 t1/t2`, `V4-D-LIVE-8005`)**:
   - Add a hard Rust post-action UIA ordering check in `desktop_agent.rs` when a task requests sorting files in File Explorer so the model cannot claim completion when visible `ListItem` order is unchanged.
   - Isolate new Notepad document windows from Windows 11 Notepad session-restore tabs when creating a fresh destination window.
   - Update `tests/neuro_v4_live_suite.rs` (`V4-D-LIVE-8005`) to check `CARGO_TARGET_DIR` and `%LOCALAPPDATA%\NeuroNest\neuronest.exe` in addition to `NeuroNest/target/release/neuronest.exe`.

---

## 4. Safe Rollback Procedure

To restore the exact pre-V5 repository state without losing local history:

```powershell
Set-Location 'C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest'
git checkout -b rollback/pre-v5-20a437d v5-baseline-20a437d
```

Or to inspect the exact diff between baseline and the V5 upgrade commit:

```powershell
git diff v5-baseline-20a437d..HEAD --stat
```

> **Push Policy**: Remote pushes are intentionally withheld until explicitly requested by the user. When ready to push: `git push origin feat/neuro-autonomous-v2`.
