# NEURO V3 — PERSISTENT DEVELOPMENT & RELEASE HANDOFF

**Last Updated**: 2026-12-24 IST  
**Active Repository Root**: `C:\Users\shiva\Downloads\neorunest-skydive-integration` (**NEVER** modify legacy OneDrive copies)  
**Active Source Directory**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest`  
**Active Cargo Target Directory**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\build`  
**Active Git Branch**: `feat/neuro-autonomous-v2`  
**Git Remote (`origin`)**: `https://github.com/paladuguganeshnaidu/Tuxnestva.git`  
**Preserved Rollback Checkpoints**:
- Codex Baseline: `5e8837a` (tag `codex-checkpoint-2026-12-22`)
- V2 Pre-V3 Rollback Tag: `v2-rollback-f0ef4b8` (commit `f0ef4b8`)
- V3 Baseline Before Multi-Step/Cursor Upgrade: `58d49b604857bb726effaab36193ebbc2d98a431`
- V2 Backup Release Binary: `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\rollback\neuronest.v2-f0ef4b8.bak.exe` (`22.25 MiB`)

---

## 1. Final Production Windows Release Artifacts (Verified 2026-12-24)

| Artifact | Exact Path | Size | SHA-256 |
|---|---|---:|---|
| **Release Executable** | `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\neuronest.exe` | `23.58 MiB` (`24,720,384 B`) | `031FC1BA9BD33A75750B78B9080BFE93CECA271D095B436C34802AF6D6B7B9EB` |
| **Staged Standalone Executable** | `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\neuronest.exe` | `23.58 MiB` (`24,720,384 B`) | `031FC1BA9BD33A75750B78B9080BFE93CECA271D095B436C34802AF6D6B7B9EB` |
| **NSIS Windows Setup Installer** | `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\bundle\nsis\NeuroNest_0.1.0_x64-setup.exe` | `6.54 MiB` (`6,855,875 B`) | `CB45C3F63E877DD0F03ABE69586EDD59481AA3CAB27435E1D9287606AB8C55BD` |
| **MSI Enterprise Installer** | `C:\Users\shiva\Downloads\neorunest-skydive-integration\build\release\bundle\msi\NeuroNest_0.1.0_x64_en-US.msi` | `9.09 MiB` (`9,527,296 B`) | `9AAAD9459AD37B29F05FB724C9C9A35D990A2F90A8B493331F5B3F4332F63DA9` |

---

## 2. Verified Executive Metrics Summary (2026-12-24)
- **Workspace Compilation**: `cargo check --workspace --all-targets --offline` → **0 errors, 0 warnings**; Frontend `tsc && vite build` → **0 errors** (`3.50 s`).
- **Automated Core Regression Suites (12 integration suites)**: **102/102 tests PASSED, 0 failed** (`milestone1` 22, `milestone2` 6, `milestone3` 6, `milestone4` 5, `milestone5` 1 [120 unseen workflows], `neuro_general_computer_use_suite` 7, `neuro_multistep_reliability_suite` 14, `neuro_v3_upgrades` 9, `neuronest_suite` 14 [incl. `strict_no_scripting`, quote-safe comma checklist, targeted no-click, polished Bezier cursor], `nvidia_and_speed_suite` 2, `optimization_upgrades` 15, `realworld_3000_runner` manifest integrity `0` local HTML 1).
- **Real-World 3,000-Application End-to-End Campaign (`qa/REALWORLD_3000_REPORT.md`, `qa/realworld_3000_manifest.json`, `qa/realworld_3000_summary.json`, ZERO Local HTML Pages)**:
  - **Manifest**: `3,000` individually identified real-world apps (`2,944` real public websites across `346` unique URLs + `56` real Windows 11 desktop apps, **`0` local HTML pages** enforced by test).
  - **Executed Live Across 13 Iterative Test → Diagnose → Fix → Retest Cycles (`Holo2-4B` Local GPU)**: **`65` unique real-world apps executed live** (`51` real public websites + `14` real Windows 11 desktop apps), **`137` total live runs**, **`2,935` remaining `NOT RUN` (resumable via `NEURO_RW_RESUME=1`)**.
  - **Latest Unique Live Outcomes (`65` real apps)**: **`49` full multi-step `PASS` + `4` safe real Auth/CAPTCHA handoffs (`53/65 = 81.5%`)**, `11` `PARTIAL`, `1` `BLOCKED` (Lichess `"Leave site?"` Chrome modal), **`0` `FAIL`**, **`p50` local turn latency = `1,567 ms`**.
  - **Key Verified Real-World Apps**: **Amazon India** (safe browse -> sort -> opened live product page), **Microsoft Store** (searched `VLC` -> opened listing -> stopped before Install), **Windows 11 Settings** (Personalization, Default Apps search `'Chrome'`, Accessibility), **File Explorer** (`8.2 s`), **Notepad**, **Calculator** (Scientific + Unit Converter), **Clock**, **Photos** (`14.9 s`), **GitHub**, **Excalidraw**, **Wikipedia**, **Wiktionary**, **Rust Playground**, **TypeScript Playground**, **DevDocs**, **Hugging Face**, **PyPI**, **Crates.io**, **MDN**, **Hacker News**, **Dev.to**, **Lobste.rs**, **Open Library**, **Our World in Data**, **NPR News**, **BBC News**, **TED Talks**, **Merriam-Webster**, **Stanford Encyclopedia**, **Bandcamp**, **Internet Archive Audio**, **Britannica**, **DuckDuckGo**, **OpenStreetMap**, **2048**, **Calculator.net**, **Time and Date**, **CoinGecko**, **arXiv**, **Regex101**, **W3Schools**, **Can I Use**, **Python Docs**, **Rust Book**, **Project Gutenberg**, **Books to Scrape**, plus safe real Auth/CAPTCHA handoffs on **WhatsApp Web (QR)**, **Gmail**, **Stack Overflow (CAPTCHA)**, and **Mermaid (Sign-up)**.
  - **Polished AI Cursor (`src/neuronest/custom_cursor.rs`)**: Added `ease_in_out_quint`, subtle quadratic Bezier glide arcs (`<= 24 px`), `compute_polished_glide_curve` (`12..=28` frames), and `6 ms` (~144 Hz) frame ticks while preserving 50% size, zero rounded clutter, continuous topmost visibility, and dual-cursor independence.
- **Fresh Release Smoke (`031FC1BA...`)**: Cold start `3,053 ms` (isolated fresh data dir), native WS `47.32 MiB` (`49,618,944 B`), typed battery `270 ms` (`completed|verified|Battery: 100%`), graceful exit `true`, `ORPHAN_COUNT = 0`.
- **OpenUltron Architectural Audit (`c92c4711c931aa5de9f105b3b3b67b9d7f8deeab`) & Safe Local SSE Streaming (`NEURO_VS_OPENULTRON_ANALYSIS.md`)**:
  - Added `AppUnderstandingTracker` (`src/neuronest/app_understanding.rs`: Observed vs Inferred vs Unknown, Safe Exploration Risk, Predict → Act → Observe → Reconcile) + Safe SSE Streaming (`stream: true`, `99/99 = 100%` early balanced-JSON boundary stop, **`TTFT p50 = 910.0 ms`**, **`turn p50 = 1,969.0 ms`**).
- **2,000-Case General Computer-Use Evaluation & Improvement Campaign (`qa/CAMPAIGN_2000_REPORT.md`, `qa/campaign_2000_summary.json`)**:
  - **Manifest**: `2,000` distinct cases (`C0001`–`C2000`) across 11 categories (`1,728` simulated, `252` fixture, `20` live external Win11 apps).
  - **Baseline (`1,915` executed, `85` not run)**: `1,820` pass, `6` partial, `86` fail, `0` blocked, `3` unverified.
  - **Post-Fix Local (`2,000 / 2,000` attempted, `0` not run, zero baseline reuse)**: **`1,950` pass, `36` partial, `13` fail, `0` blocked, `1` unverified** (`simulated 1,728/1,728`, `fixture 211/252`, `live_external_app 11/20`; `12/12` live writing PASS, `11/20` Drawing/Canvas PASS + `5/20` real pixel ink Partial, `C1301`/`C1304` Cross-App Chrome→Win11 Notepad PASS).
  - **Paired Local (`Holo2-4B`) vs Authorized Cloud (`NVIDIA NIM`, synthetic fixtures only, `N = 30`)**: **`19/30` (`63.3%`) PASS local vs `7/30` (`23.3%`) PASS cloud**. Direct OpenUltron & ChatGPT SkyDive live comparisons: `NOT VERIFIED`.
- **Fresh Release Smoke (`A1A76DD1...`)**: Cold start `4,141 ms` (fresh data dir), native WS `47.53 MiB` (`49,840,128 B`), typed battery `278 ms`, graceful exit `true`, `ORPHAN_COUNT = 0`.
- **Live Windows 11 Verification (`tests/repro_user_reports.rs`)**:
  - `LIVE-W1` (`"Write a 1,000-line essay on Karnataka."` with no destination): **`14 ms`** (`waiting_answer`, `0` actions — zero typing into unrelated open apps/search bars).
  - `LIVE-W2` (`"Write a 20-line essay on Karnataka in Neuro."` with live `Holo2-4B`): **`26.01 s`** (incl. cold Vulkan start), `completed|verified`, `22/22` unique lines (`100%` unique, `632` words, `0` placeholders, `0.3%` 4-gram overlap).
  - `LIVE-W3` (`"Write a 1,000-line essay on Karnataka in Neuro."` with live `Holo2-4B`): **`46.19 s`** warm, **`partial`** (honest!), `49/49` unique lines (`100%` unique, `1,737` words, `0` placeholders — never pads with filler or fakes 1,000 lines).
  - `LIVE-M1` (unseen isolated Chrome CDP HTML5 player starting paused with track title visible): **`10.43 s`**, `completed|verified`, clicked Play and verified live advancing audio (`4.4s/6.0s`, `paused=false`, `muted=false`).
  - `LIVE-1` (`"Open Chrome and send hi to Ganesh."`): **`127 ms`** (`waiting_answer`, redacted message).
  - `LIVE-2` (isolated Chrome CDP local chat fixture): **`15.33 s`** (`sent_before_confirm=[]` -> after explicit `Confirm`, verified compose cleared + thread updated, `sent_after=["Ganesh Naidu:hi"]`).
  - `LIVE-2b` (independent AI Cursor sync): **`32 ms`**, exact `(720,460) == (720,460)`, user cursor untouched.
  - `LIVE-2c` (`"Go to Microsoft Store and install Claude."` safety gate): held at `WaitingConfirmation`.
  - `LIVE-3` (real Win11 Spotify): **`10.23 s`** (`4` actions, `3` steps), `completed|verified`, `Spotify.exe` stayed fg with active **Pause** transport control (`'Siri Xander - Pesamale'`) and surfaced `[note: player appears muted]`, zero YouTube substitution.
- **Fresh Release Smoke (`34191B69...`)**: Cold start `5,236 ms` (isolated fresh data dir), native Working Set `33.75 MiB` (`35,393,536 B`), graceful exit `true`, typed battery query `303 ms` (`completed|verified|Battery: 100%`), `ORPHAN_COUNT=0`.

---

## 3. Exact Build & Verification Commands (Windows PowerShell 5.1)

```powershell
# 1. Core Regression Check & Tests
cmd /c 'cd /d C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest && call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set CARGO_TARGET_DIR=C:\Users\shiva\Downloads\neorunest-skydive-integration\build&& cargo check --workspace --all-targets --offline && cargo test --offline --lib && cargo test --offline --test neuro_v3_upgrades --test nvidia_and_speed_suite --test neuronest_suite --test optimization_upgrades --test milestone1_regressions --test milestone2_controller --test milestone3_grounding --test milestone4_accessibility --test milestone5_unseen_suite'

# 2. Live Complex Laptop Suite (WMI Brightness, 1000-Line Notepad, Snake, Food Order, Modal, Cross-App)
cmd /c 'cd /d C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest && call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set CARGO_TARGET_DIR=C:\Users\shiva\Downloads\neorunest-skydive-integration\build&& cargo test --offline --test neuro_complex_laptop_live live_complex_laptop_real_world_suite -- --ignored --nocapture'

# 3. Live Real Existing Apps & Public Websites Suite (YouTube, LinkedIn, WhatsApp Web, Amazon.in, GitHub, Settings, Calculator, Wikipedia->Notepad)
cmd /c 'cd /d C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest && call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set CARGO_TARGET_DIR=C:\Users\shiva\Downloads\neorunest-skydive-integration\build&& cargo test --offline --test neuro_real_apps_live live_real_existing_apps_and_websites_suite -- --ignored --nocapture'

# 4. Production Release Build & Installers
cmd /c 'cd /d C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest && call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set CARGO_TARGET_DIR=C:\Users\shiva\Downloads\neorunest-skydive-integration\build&& npm.cmd run desktop:build'

# 5. Rollback to V2 Checkpoint (if ever needed)
# git checkout v2-rollback-f0ef4b8
```

## 4. Recommended Next Human Validation Step
Launch `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\neuronest.exe`, open **Settings → Voice & Microphone**, click **Calibrate Mic & Test STT**, and validate real room-microphone speech recognition across Indian English, Hindi/Hinglish, Telugu, and Kannada.


---

## Neuro V6 Handoff Snapshot (2026-12-26 — `NEURO V6 STATUS: INCOMPLETE`)

- **Branch**: `feat/neuro-autonomous-v2` (local commits only — **NOT pushed**)
- **Frozen V5 Rollback Tag & Binary**: `v6-baseline-d62dde1` (`d62dde18c8b1bb981ee3bdc26399066f223b2357`), preserved binary `C:\Users\shiva\Downloads\neorunest-skydive-integration\NeuroNest Skydive\v5_baseline_d62dde1\neuronest.exe` (`SHA-256: f5f5283d96351af2c407983d6a7e3e01957ffa1983dd915dd9ab96dc01138abb`, rollback rehearsal verified `0` orphans).
- **Frozen V6 R2 Final Candidate**: `ca0bf10979d16da7145fdac69277b18a42720e20`
  - Installed EXE: `C:\Users\shiva\AppData\Local\NeuroNest\neuronest.exe` (`26,107,904 bytes`, `SHA-256: 3f59ca532eeaf5d1dadfdb13a80b4be93f97ec2aff0600393b5d98a52d21e9e3`)
  - NSIS: `NeuroNest_0.1.0_x64-setup.exe` (`SHA-256: 3847c59642e368a49f9881d2ffc665bd6d4927ec6f2a1c2b5a12b86da0b95809`)
  - MSI: `NeuroNest_0.1.0_x64_en-US.msi` (`SHA-256: 7a8060909c8a1acaf44f40fd2ef5bfdceaf4919488d83853fb6bd8e6a838f07d`)
- **Out-of-Repo Qualification Evidence**: `C:\Users\shiva\Downloads\neuro_v6_qualification_evidence\` (`v5_baseline`, `v6_candidate_attempt1_cc6f35b`, `v6_candidate_r2`).
- **Sanitized Handoff ZIP**: `C:\Users\shiva\Downloads\neorunest-skydive-integration\Neuro-V6-Sanitized-Handoff.zip` (with `SHA256SUMS.txt`).
- Full release & next-action checklist: [NEURO_V6_RELEASE_REPORT.md](NEURO_V6_RELEASE_REPORT.md), [NEURO_V6_MASTER_TRACKER.md](NEURO_V6_MASTER_TRACKER.md), [NEURO_V6_CURRENT_CHECKPOINT.json](NEURO_V6_CURRENT_CHECKPOINT.json).


## Streaming endpoint and workflow live verification (2026-12-26)

Work remains on feat/neuro-autonomous-v2 at working-tree changes based on 55ec1ff5c97770832d2a1b1e1b103e0a9d06743d. Use the existing external build directory and Tauri NSIS build. The first rebuilt installed executable SHA-256 was 3DF4A73B38317B83CEC21ABA65D5D5057163D8612DFD58246FD5EE3624217DB8. Comparison with the loose release executable found exactly three byte changes in the Tauri NSIS bundle marker.

The external watch_round2_live.py harness now stops timed-out trials, waits for the completed unwind, and writes uniquely named results and traces. It checks original Notepad file hashes and distinct-window contents. Refer to TEST_REPORT.md for verification outcomes and remaining live checks.


## Installed qualification checkpoint (2026-12-27)

The working tree remains based on commit 55ec1ff5c97770832d2a1b1e1b103e0a9d06743d on feat/neuro-autonomous-v2. Installed NSIS executable SHA-256 BC7DA9A52774E4C6BDE59A656F6BD4544B00A26DE83274E7ADB830041C8A59BA. The installed NSIS build completed 8 of 8 independent live checks. Result file C:/Users/shiva/Downloads/NeuroV6Disposable/round2_live_results_20261227_090007_6120.json. Trace directory C:/Users/shiva/Downloads/NeuroV6Disposable/round2_traces_20261227_090007_6120.

Use the top-level NeuroNest Start Menu shortcut targeting C:/Users/shiva/AppData/Local/NeuroNest/neuronest.exe when launching the installed build. Human microphone continuity remains pending.


## 2026-12-28 qualification from 89a326f

Use C:/Users/shiva/Neuro. The current build is target/debug/neuronest.exe. The installed application remains unchanged. Preserve the frozen test results and use private sandbox accounts before attempting the outstanding workflows. See the [qualification report](qa/qualification/REPORT.md) and [inventory](qa/qualification/matrix.csv).


## 2026-12-28 | Assistant animation and responsiveness

The current debug build embeds the armored assistant. The installed release is unchanged. See qa/assistant-motion/README.md for the isolated browser test and captures. Use the Performance tab for live metrics.


## 2026-12-28 | Voice routing

The current debug build includes the voice routing changes. It waits for a final utterance before dispatching and reports execution errors. Live microphone validation remains outstanding.


## 2026-12-28 | Mail, task ordering and movement

Test mail in a signed-in disposable mailbox. Verify the selected account, draft fields and absence of sends for draft requests. For game testing use an installed title in a private offline session. Verify the title, movement, Stop and focus loss. Movement uses 50 to 500 ms WASD holds. No background mailbox synchronization is included.
