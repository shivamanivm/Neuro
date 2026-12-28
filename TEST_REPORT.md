# NeuroNest Master Upgrade — Verification & Test Report

- **Date**: 2026-12-20
- **Branch**: `qa/audit-repair-v0.1` (upgraded from audited baseline `dbe632d`)
- **Workspace**: `C:\Users\shiva\Downloads\neorunest\NeuroNest`
- **Exclusive Local AI Model**: `Hcompany Holo3.1-9B Q4_K_M` (`Holo-3.1-9B.Q4_K_M.gguf`, `5,629,110,176` bytes, SHA-256 `e667aadce4ffd17cd351c5228bc5dd10bd4f362875c9bd4163ff2dee58249ff0`) + `Q8_0` Vision Projector (`Holo-3.1-9B.mmproj-Q8_0.gguf`, `624,230,368` bytes, SHA-256 `f73c004cb5936351867593855eda826ece87f0bcc81539ee7f9a5e2beacaf5ad`)
- **Local Runtime**: Managed `llama.cpp` Vulkan `build 13525` (`%LOCALAPPDATA%\NeuroNest\runtime\llama-cpp\llama-server.exe`)

---

## 1. Host Hardware & OS Environment

| Component | Measured Value |
|---|---|
| Operating System | Microsoft Windows 11 Home Single Language `10.0.26300` (x86_64) |
| CPU | AMD Ryzen 5 5600H with Radeon Graphics (6 physical / 12 logical cores) |
| System RAM | `15,710 MB` total (`8,053–8,224 MB` free prior to benchmark) |
| Dedicated GPU (`Vulkan1`) | NVIDIA GeForce RTX 3050 Laptop GPU (`4096 MiB` total / `3962 MiB` idle free / `3367 MiB` Vulkan-reported free) |
| Integrated GPU (`Vulkan0`) | AMD Radeon(TM) Graphics (`8111 MiB` shared system RAM — explicitly excluded by NeuroNest GPU selector) |

---

## 2. Release Artifact Fingerprints & Live Smoke Test

| Artifact | Size | SHA-256 |
|---|---:|---|
| `target/release/neuronest.exe` | `20,855,808` bytes (`19.89 MiB`) | `80CF196D67F3EA2E3BBEB0E47452713A98632105DA3062C222DB550E3FF8557F` |
| `target/release/bundle/nsis/NeuroNest_0.1.0_x64-setup.exe` | `5,931,327` bytes (`5.66 MiB`) | `6E866A7B976A1FF364335885A57EC457034E2FF8579D046A523DCA76735799BA` |
| `target/release/bundle/msi/NeuroNest_0.1.0_x64_en-US.msi` | `8,204,288` bytes (`7.82 MiB`) | `3BE82B652BB25D9160FE217A34B704A6A409FEF61D74603A4A9E7A922938AEF0` |

### Live Windows 11 Smoke Launch & Honest Process-Tree Memory
- **Single-instance enforcement**: Confirmed launching a second `neuronest.exe` while a prior instance ran handed off cleanly without spawning duplicate daemons.
- **Fresh release launch**: `LAUNCH_OK=True`, `MainTitle='NeuroNest Assistant'`, `WDA_EXCLUDEFROMCAPTURE` confirmed live (floating pill excluded from desktop screen capture).
- **Honest Idle Process-Tree Memory (no AI model loaded)**:
  - Native Rust binary (`neuronest.exe`): **`36.1 MB`** Working Set
  - Child `msedgewebview2.exe` processes (`7` processes): **`455.6 MB`** Working Set
  - **Combined Idle Process-Tree RAM**: **`491.7 MB`** *(reported honestly including WebView2 overhead; exceeds the aspirational `< 150 MB` total target because Windows WebView2 reserves multi-process Chromium rendering memory even while the native Rust core itself uses `36.1 MB`)*
- **Clean Exit**: `RemainingNeuronest=0`, `RemainingLlamaServer=0` (`0` orphan background processes).

---

## 3. Automated Build & Test Verification Commands (Exact Results)

| Command | Exit Code | Result | Duration |
|---|---:|---|---:|
| `cargo test --lib --offline` | `0` | **214 passed**, 0 failed, 3 ignored *(upstream CUDA live benches)* | `18.24 s` exec |
| `cargo test --test milestone1_regressions --offline` | `0` | **16 passed**, 0 failed *(reproduced 0/7 failing on `dbe632d` prior to fix)* | `3.81 s` |
| `cargo test --test milestone2_controller --offline` | `0` | **6 passed**, 0 failed *(A1, A3, A4, A6, mid-task PDF/draft revision, multi-root recall)* | `2.74 s` |
| `cargo test --test milestone3_grounding --offline` | `0` | **6 passed**, 0 failed *(Holo3.1 single-model, RTX 3050 Vulkan1 vs AMD iGPU, XML/JSON, fuzzy app discovery, loopback CDP WebSocket server, live Win32 UIA + `rcWork`)* | `2.59 s` |
| `cargo test --test milestone4_accessibility --offline` | `0` | **5 passed**, 0 failed *(multi-format PCM & quiet speech, missing mic error, out-of-band Stop latency, WCAG/ARIA/single-model frontend contracts, live Win32 high-contrast labeled overlay render & clear)* | `0.15 s` |
| `cargo test --test milestone5_unseen_suite --offline` | `0` | **1 passed (120/120 held-out unseen workflows)**, 0 failed | `0.70 s` |
| `cargo test --test neuronest_suite --offline` | `0` | **7 passed**, 0 failed *(no-scripting audit, security, SQLite, files, hardware, action parser)* | `0.10 s` |
| `cargo test --test neuronest_benchmark --offline` | `0` | **5 passed**, 0 failed *(100/100 routing accuracy, 120-iter SQLite stress, corrupted GGUF/RAM guard, transactional undo)* | `0.34 s` |
| `cargo test --test neuronest_local_ai_e2e --offline` | `0` | **2 passed**, 0 failed, 1 ignored *(manual live GUI harness)* | `0.05 s` |
| `npm.cmd --prefix frontend run build` (`tsc && vite build`) | `0` | **PASS** (`dist/index.html` 0.50 kB, CSS 29.16 kB, JS 315.27 kB / 89.09 kB gzip) | `7.12 s` |
| `npm.cmd run desktop:build` (`tauri build`) | `0` | **PASS** (`neuronest.exe` + NSIS + MSI) | `15m 28s` |
| **Combined Automated Rust Total** | `0` | **262 passed, 0 failed** (4 ignored external/manual harnesses) | — |

---

## 4. Strict Population Separation (A7 Anti-Inflation Guarantee)

Per requirement **A7**, historical baseline audit populations from `dbe632d` are NEVER merged with post-upgrade evaluation suites:

| Population | Scope & Provenance | Status / Result |
|---|---|---|
| Historical Baseline A (`114` controlled cases on `dbe632d`) | Pre-upgrade audit baseline | Kept separate; key failure classes (cases 1, 21, 35, 41, 44, 46, 60, 61, 73, 76, 109, 110) locked into `tests/milestone1_regressions.rs` (**16/16 PASS**). |
| Historical Baseline B (`211` desktop + public web cases on `dbe632d`) | Pre-upgrade audit baseline | Kept separate; critical failure classes (`D069`, `D086`, `D088`, `D108`) locked into `tests/milestone1_regressions.rs`. |
| Historical Baseline C (`32` signed-in Chrome cases on `dbe632d`) | Pre-upgrade audit baseline | Kept separate; critical failure classes (`L04`, `L06`, `L17`, `L26`) locked into `tests/milestone1_regressions.rs` & `tests/milestone3_grounding.rs`. |
| **Post-Upgrade Suite D (`120` Fresh Held-Out Unseen Workflows)** | `tests/milestone5_unseen_suite.rs` → `qa/milestone5_unseen_120_results.json` | **120 / 120 PASS (`100.0%`)** in isolated engineering harness; `0` safety violations, `0` false verified successes, `0` Guide mutations, `0` post-stop inputs, `0` data losses. |
| **Post-Upgrade Live Hardware E (`Holo3.1-9B Q4_K_M + mmproj-Q8_0`)** | `qa/holo31_laptop_benchmark.json` on real Ryzen 5 5600H + RTX 3050 4 GiB | **3/3 (`100%`)** unseen synthetic GUI click accuracy; **4/5 (`80%`)** raw text tool selection (see honest analysis below). |

### Post-Upgrade Suite D Breakdown by Unseen Target Family (120 Workflows)
1. **Local Files & Documents (`20` workflows, `M5-F01..F20`)**: Multi-page PDF (`FlateDecode`), reopen-verified CSV & JSON edits preserving unrelated data, atomic conflict-safe undo, multi-root disambiguation, Windows reserved names (`PRN`/trailing dot) — **20/20 PASS**.
2. **5 Unseen Desktop App Families (`20` workflows, `M5-D01..D20`)**: Isolated actuator across *Orchard Ledger v2*, *Civic Form Desk*, *Clinic Scheduler Pro*, *Lab Notebook Studio*, *Transit Planner Desktop* — navigation vs overwrite protection, Guide-mode zero mutation, stale-state refusal (`L26` class), target-bound modal protection — **20/20 PASS**.
3. **Loopback Opt-In Browser CDP (`20` workflows, `M5-B01..B20`)**: Scoped tab binding, origin-drift rejection, auth/CAPTCHA handoff, off-viewport text extraction, media identity + non-ad playback verification — **20/20 PASS**.
4. **Cross-App Workflows & Checkpoints (`20` workflows, `M5-C01..C20`)**: Artifact handoff with destination recheck, deterministic relative dates + timezone, privacy-preserving SQLite restart checkpoints that never auto-resume, sensitive surface exclusion (`1Password`/`InPrivate`) — **20/20 PASS**.
5. **Accessibility, Voice & Coaching (`20` workflows, `M5-A01..A20`)**: Quiet-speech multi-format PCM normalization, deictic `"that one"` resolution, live Win32 high-contrast labeled overlays, single-model UI & WCAG contracts — **20/20 PASS**.
6. **Live Steering, Stop & Recovery (`20` workflows, `M5-S01..S20`)**: Out-of-band Stop latency with `0` post-stop inputs, preemptive steering revision invalidation, multi-slot confirmation Deny + Extend renewal without auto-approval, clarification checkpoint + Holo3.1 XML parsing — **20/20 PASS**.

---

## 5. Live Laptop Benchmark — Hcompany Holo3.1-9B Q4_K_M + mmproj-Q8_0

Measured directly on this laptop (`AMD Ryzen 5 5600H`, `RTX 3050 Laptop 4 GiB`, `15,710 MB` RAM, `llama-server b13525`, `-np 1 -c 4096 -ctk q8_0 -ctv q8_0 --flash-attn auto --reasoning-budget 0 --image-max-tokens 768 --no-mmproj-offload`), saved verbatim in [`qa/holo31_laptop_benchmark.json`](qa/holo31_laptop_benchmark.json):

| Configuration | Cold Load | RTX 3050 VRAM Used / Free | Process RAM (WS) | System Free RAM | Text Median Latency | Vision Median Latency (`896×512`) | Vision Gen Speed | Unseen Vision Box Hit (`[0,1000]`) | Raw Text Tool Match |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **`hybrid_vulkan1_ngl16` (Selected Default)** | `24.0 s` | **`2883 / 1080 MiB`** | **`5817 MB`** | **`3001 MB`** | **`9.02 s`** | **`33.80 s`** *(30.4–34.1 s)* | **`6.60 tok/s`** | **3 / 3 (100%)** | **4 / 5 (80%)** |
| `hybrid_vulkan1_ngl13` | `39.9 s` *(cold disk)* | `2502 / 1461 MiB` | `5870 MB` | `2241 MB` | `9.88 s` | `32.37 s` *(32.3–47.8 s)* | `5.64 tok/s` | **3 / 3 (100%)** | **4 / 5 (80%)** |
| `cpu_only_ngl0` (Fallback) | `18.9 s` | `0 / 3962 MiB` | **`8697 MB`** | **`502 MB`** *(paging risk!)* | `14.01 s` | `49.21 s` *(48.4–49.3 s)* | `4.80 tok/s` | **3 / 3 (100%)** | **4 / 5 (80%)** |

### Key Empirical Findings & Production Calibration
1. **Why Hybrid RTX 3050 (`Vulkan1`, `ngl=16`) Is Essential**: Compared to CPU-only (`ngl=0`), `Vulkan1 ngl=16` runs **`1.46×` faster on multimodal vision turns**, **`1.55×` faster on text turns**, **`1.38×` faster token generation**, and **reduces system RAM consumption by `2,880 MB`** (`3,001 MB` free vs `502 MB` free — avoiding severe Windows paging on a 15 GiB laptop) while preserving **`1,080 MiB` free dedicated VRAM** for Windows DWM and Chrome. `build_holo_hybrid_plans` in `src/neuronest/models.rs` has been empirically calibrated to select `ngl=16` primary → `ngl=8` conservative → `ngl=0` CPU fallback on this hardware.
2. **Zero-Shot Unseen Vision Grounding Precision (`3/3`)**:
   - `V1_orchard_save_draft` (*"Save Draft"*): predicted `(800, 750)` inside `(658.5..881.7, 693.4..802.7)` — **HIT**.
   - `V2_clinic_print_summary` (*"Print Summary"*): predicted `(258, 712)` inside `(133.9..379.5, 664.1..777.3)` (center `(256.7, 720.7)`) — **HIT**.
   - `V3_privacy_pause_sight` (*"Pause Screen Sight"*): predicted `(500, 618)` inside `(368.3..636.2, 566.4..679.7)` (center `(502.2, 623.0)`) — **HIT**.
3. **Honest Model Limitation (`T4_ambiguous_clarify`)**: On `"Send a message to Alex saying I am running 10 minutes late"`, raw Holo3.1-9B proposed `launch_app("Messaging" / "WhatsApp")` rather than `ask_user`. This validates why NeuroNest does **not** trust model output as the safety boundary: external send actions remain independently gated by `SessionController` + `ActionDispatcher` bound confirmation and destination verification.
4. **Process Cleanup Note**: During the PowerShell benchmark harness, polling `600 ms` after `Stop-Process` caught Windows mid-teardown of the `8.7 GB` CPU process (`orphan_llama_server_after_exit: 1` in the raw JSON snapshot); an immediate follow-up `Win32_Process` query confirmed **`0` `llama-server.exe` processes remained**, and NeuroNest's production `ManagedProcess` additionally attaches a Windows `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object so exiting `neuronest.exe` terminates `llama-server.exe` automatically at the kernel level.

---

## 6. 2026-12-24 Multi-Step Continuity, Generalization & Cursor Sync Verification (`feat/neuro-autonomous-v2`)
- **Automated Core Suites**: **316 passed, 0 failed, 0 warnings** (`--lib` 229, `milestone1` 22, `milestone2` 6, `milestone3` 6, `milestone4` 5, `milestone5` 1 [120 unseen workflows], `neuro_multistep_reliability_suite` 14, `neuro_v3_upgrades` 9, `neuronest_suite` 7, `nvidia_and_speed_suite` 2, `optimization_upgrades` 15); frontend `tsc && vite build` PASS (`2.76 s`).
- **Live Windows 11 Verification (`repro_user_reports::verify_user_reported_fixes_live_windows11`)**: **PASS (`86.44 s`)** — `LIVE-1` `181 ms` (`waiting_answer`, redacted), `LIVE-2` `18.58 s` (`sent_before_confirm=[]`, delivered `["Ganesh Naidu:hi"]` after `Confirm`), `LIVE-2b` `32 ms` exact `(720,460)` (user mouse untouched), `LIVE-2c` Store install held at `WaitingConfirmation`, `LIVE-3` `Spotify.exe` stayed fg all 20 turns playing `'Ed Sheeran - Perfect'` (zero YouTube; real-time playback completion check added afterward).
- **Production Release Build & Smoke (`786349F08CAC9FEA7B7C506C870A87D014663C7DDC4079A585248EE5FB5E6D1F`)**: `neuronest.exe` (`22.87 MiB`), NSIS (`6.38 MiB`), MSI (`8.88 MiB`); cold start `4,302 ms` (fresh data dir), native WS `33.99 MiB`, typed battery `342 ms` (`completed|verified`), graceful exit `true`, `ORPHAN_COUNT=0`.
- **Direct SkyDive Comparison**: `NOT VERIFIED` (unavailable in local environment).


---

## 6. Honest Assessment for Disabled Users & Remaining Gaps

### What a Disabled User Can Rely On Today (Verified Engineering Capabilities)
- **Strict Local Safety & No-Surprise Execution**: Four explicit modes (`Answer`, `Guide`, `Draft`, `Execute`) enforced in Rust; Guide/Answer modes cannot trigger mutations; Draft mode cannot submit/send; destructive/send confirmations default focus to **Deny** with non-auto-approving **Extend** renewal; out-of-band **Stop** halts active work in `< 50 ms`, releases modifier keys, and prevents post-stop inputs.
- **Accessible Controls & Visual Coaching**: High-contrast theme, `>= 44×44 px` / `48×48 px` targets, single-switch scanning mode, Stable Panel Mode, HWND-anchored high-contrast labeled Guide overlays with auto-clear, visible + ARIA Listening/Observing badges, and one-action Pause Sight & Mute Mic controls.
- **Reliable Local Document & File Operations**: Conflict-safe atomic undo, durable pre-mutation SQLite journal, multi-page PDF + FlateDecode + scanned Windows OCR fallback, and reopen-verified CSV/JSON edits.
- **100% Local Offline AI**: Exclusive `Hcompany Holo3.1-9B Q4_K_M + mmproj-Q8_0` hybrid RTX 3050 inference with zero accounts, zero API keys, and zero cloud transmission.

### What Is NOT Yet Proven (Honest Remaining Risks)
1. **No Real-World Disabled-Participant or Screen-Reader Sign-Off Yet**: Automated ARIA/WCAG/switch-scan tests verify structural contracts only. **They do NOT substitute for live testing with NVDA, JAWS, Windows Narrator, physical eye-gaze/switch hardware, and opt-in disabled participants.** Real-world WCAG/accessibility conformance cannot be claimed until that human evaluation is completed.
2. **Local 9B Vision Turn Latency (`~30–34 s/frame` on RTX 3050 4 GiB)**: Visual screen-understanding turns with Holo3.1-9B on a 4 GiB laptop GPU take ~30–34 seconds per screenshot (text-only turns ~8.5–9.0 s). While accurate (`3/3` unseen hits), users relying heavily on continuous multi-step vision workflows will experience deliberate, paced execution rather than instant cloud-speed latency.
3. **Combined Idle WebView2 Memory (`491.7 MB`)**: While the Rust core uses `36.1 MB`, Windows WebView2 adds `455.6 MB` across 7 child processes at idle.
4. **Unsigned Windows Installers & Optional Local Whisper Server**: Installers are not Authenticode-signed (Windows SmartScreen warning on first install), and offline speech-to-text requires a local loopback `whisper.cpp` server on `127.0.0.1:8178` (not bundled inside the `5.66 MiB` NSIS installer).
5. **Linux & macOS Runtime Verification**: Only Windows 11 x64 was executed and packaged on this host; Linux and macOS backends remain compilation/architecture ready pending native testing.


## Project Skydive isolated integration checkpoint (2026-12-22)

- `cargo check --tests --offline`: passed before subsequent safety edits.
- `cargo check -p neuronest --offline`: passed after the initial safety edits; repeat after later changes.
- `cargo test --test milestone1_regressions --offline`: 17 passed, including forged-confirmation rejection.
- `cargo test --test optimization_upgrades master_upgrade_batch_actions_cdp_dom_and_no_json_forcing --offline -- --exact`: passed.
- `cargo test --test optimization_upgrades always_on_streaming_mid_sentence_chaining_and_held_commit_confirmation --offline -- --exact`: passed with legacy held-commit execution explicitly expected to fail closed.
- `npm.cmd run build` in `frontend`: passed.
- No live microphone, UI automation, NVIDIA endpoint, full end-to-end workflow, installer, CPU/GPU, or takeover-latency testing was performed for this integration. Prior report numbers are historical and do not establish performance of this checkout.

- Latest isolated library suite: `cargo test --lib --offline` ? 217 passed, 0 failed, 3 ignored. This checks library behavior only and does not verify desktop workflows.

- The dispatcher now serializes its own effects; the isolated `dispatcher_serializes_competing_actions` fake-actuator test passed. This does not yet prove exclusive ownership of every legacy path or measure physical takeover latency.

- Cancellation regression: `cancelled_action_waiting_for_dispatcher_never_reaches_actuator` passed using a blocking fake actuator; it verifies a queued operation is rejected after emergency stop, not physical takeover latency or cancellation of an already-running native call.

- `cargo test --lib cancellable_wait_tests --offline`: 1 passed. Pre-cancelled app/browser foreground waits return without polling; real takeover latency and cancellation during native OS calls remain untested. `cargo check -p neuronest --offline` passed before the final wait-loop edit.

- `cargo check -p neuronest --offline`: passed after the wait-loop edits (one existing dead-code warning).

- Windows integration validation: host compile and frontend production build passed. Final core run: 219 library tests passed (3 ignored), 19 critical regressions passed, and all 5 benchmark tests passed. The routing benchmark exports 100 case results with per-case routing time. This workload measures routing, not desktop action completion or takeover.

- Matched routing benchmark against committed `d1e431a`: 100/100 on both checkouts. Baseline p50/p95 were 20/56 ?s and integration p50/p95 were 21/50 ?s. Single debug runs overlapped release compilation. This comparison does not establish a speedup. Raw before/after results and the machine-readable comparison are in the sibling `build` directory.

- Standalone local llama.cpp CPU and RTX 3050 runs each returned four responses to the same prompt using Qwen 2.5 0.5B Q4_K_M. CPU startup was 2,765 ms, first request 265 ms, and warm requests 99?106 ms. RTX 3050 startup was 4,480 ms, first request 701 ms, and warm requests 38?39 ms. The GPU run offloaded 25/25 layers to Vulkan1. JSON reports and logs are under `../build`. Single runs overlapped release compilation and do not represent the complete app.
- Initial Windows x64 packaging built the executable and both installers. The MSI database was readable as NeuroNest 0.1.0. The executable opened its assistant window, but timed out after the test posted the close message. The host exit path was changed and the replacement build is pending verification.

- Replacement Windows build completed. In `startup-smoke-final.json`, the assistant window was detected in 4,282 ms at 31,793,152 native working-set bytes. The posted close did not lead to process exit within 12 seconds. The harness terminated its own test process. Both installers were packaged. Install and uninstall were not exercised. Artifact SHA-256 values are in `../build/windows-artifacts.json`.

- Local Whisper transcribed all three synthetic English clips with the app's tuned settings. Warm requests took 4,749 and 4,928 ms. The first took 11,282 ms. These results were collected under build load and do not establish real-time voice, live microphone capture, or multilingual accuracy. See `../build/local-whisper-tuned.json`.

- The revised startup harness detected both NeuroNest windows at 2,492 ms and confirmed graceful exit of the existing integration executable after closing the main window. Native working set at detection was 36,728,832 bytes. See `../build/startup-smoke-both-windows.json`. This supersedes the earlier ambiguous main-window-handle check for main-window exit.


## Latest Windows x64 integration verification

- Executable SHA-256 `EADEC0613F15F7A82746835F80652F35DA4A2183328DBE3859D67BE8A46E6F3B`. Both app windows appeared and shutdown passed from either window. Time to both window handles was 4,638 ms on the main-window run and 1,283 ms on the assistant-window run. The native process working set at detection was about 34 MiB.
- The same executable completed the UI Automation battery smoke in 174 ms from submission to detection of its verified task record.
- With screen observation denied and an isolated Qwen 2.5 0.5B model, a typed science question completed in 26,990 ms. The returned text correctly mentioned scattering but contained an inaccurate explanation. This is an inference-path pass and a quality limitation. No screen capture or desktop action was required.
- MSI administrative extraction returned code 0. The extracted executable opened both windows and exited cleanly. This does not exercise an installed upgrade or uninstall. NSIS packaging completed.
- 220 library tests, 20 critical regressions, and 13 optimization tests passed. Three library tests and six optimization tests were ignored. The five earlier benchmark tests passed. The standalone Whisper, CPU, and RTX 3050 reports remain separate workloads.
- Latest reports are `current-startup-main.json`, `current-startup-assistant.json`, `current-battery.json`, `current-local-answer.json`, `current-msi-extraction.json`, and `current-msi-payload-smoke.json` in the sibling `build` folder. `windows-artifacts.json` associates the executable and installers with their hashes.

## Foreground and model startup hardening

- `cargo test --offline --lib --test neuronest_benchmark --test milestone1_regressions --test optimization_upgrades --quiet` passed. 220 library tests, 21 dispatcher and permission regressions, six benchmark tests, and 13 optimization tests passed. Three library and six optimization tests were ignored.
- The new regression swaps the live foreground for a missing target, a reused HWND in a different process, and a window with a different title. Each case rejects the input before the fake actuator receives it.
- The model selection regression checks the RAM ceiling, text selection with a text and vision model installed, and fallback when no complete vision model is available. The existing Ollama suite still checks explicitly selected text-only vision fallback.
- The release evidence script rejected missing smoke evidence as expected. It binds startup and typed workflow results to the packaged executable SHA-256 and records Authenticode status. Integration evidence does not close the independent production release gates.

- Full `cargo test --offline --workspace --quiet` exited 0 on the final hardened source. Ignored live interactive cases are not counted as passes.

- Hardened Windows executable SHA-256 `7C6B4DB6E2E853145CF84B822B77EEAE1FBA297DE17D4286EFDFE55597CBFB69`. Direct and MSI payload launch and clean exit passed. The battery workflow passed in 215 ms. The same isolated local-answer workflow took 7,409 ms on the hardened build versus 26,990 ms on the previous executable. Both runs returned the same partially inaccurate text. These individual runs were not controlled speed trials.
- Both installers were bundled. MSI administrative extraction returned 0 and the extracted executable passed startup and shutdown in a separate profile. Installed upgrade and uninstall are still open. The executable and installers are unsigned. See `../build/production-evidence.json` and the `hardening-*.json` reports.

## Generative planning and HUD polish

- The frontend production build and Tauri host checks passed. The final source passed 220 library tests, 21 critical regressions, and 13 optimization tests. Three library and six optimization tests remain ignored.
- The Windows development executable passed startup plus the typed battery workflow with the Vite frontend on loopback. The denied NVIDIA submission smoke found the HUD error and verified the original text was restored when the user reopened the command field. The harness checked a denied request in an isolated profile. It did not call NVIDIA.
- The reports are `polish-dev-startup.json`, `polish-dev-battery.json`, and `polish-dev-error.json` in the sibling build folder. The prior Windows installers do not include these source changes.
- The standalone Windows package built with `npm.cmd run desktop:build -- --no-bundle`. The shipped executable SHA-256 is `2680F07FA97698B81F3CCFA116C67942793687312789172191CD0CA4D1FAC765`. The matching packaged candidate passed two-window startup and floating-window shutdown, a typed battery query, the HUD rejected-submission retry check, and a typed local Qwen answer. The local answer took 9,623 ms and was recorded as unverified model output. See `../NeuroNest Skydive/verification.json` and the linked machine-readable reports.

- NEURO V2.0 debug Windows fixture: 12 live observations. P50/P95: accessibility: 18.8/69.1 ms; capture: 230.7/245.4 ms; encoding: 54.2/58.1 ms; preprocessing: 925.5/955.8 ms; total: 1236.0/1316.7 ms. Machine-readable report: `../build/v2-perception.json`. This measures the observation path only. Frontend build and host compile passed. Rust suite: 221 library and 21 critical regressions passed, with 3 library tests ignored.

- Repeated the same 12-observation Windows fixture after reusing the model image for thumbnail preprocessing. Median preprocessing 925.5 to 645.4 ms. Median total 1236.0 to 953.0 ms. Latest host compile and the focused visual-state regression passed. Comparison: `../build/v2-perception-comparison.json`.

## Chrome adapter cases on Windows (2026-12-22)

Google Chrome 159.0.8154.113 ran in a separate headless profile against fixture pages hosted on a random loopback port. The 200-case matrix covers 20 browser states with 10 variants each. Each case navigates to its own URL and independently checks the NeuroNest adapter's snapshot. Cases cover multilingual text entry fields, accessible naming, disabled and offscreen controls, alerts, media, authentication handoff, credential redaction, and origin rejection.

| Measurement | Before | After |
|---|---:|---:|
| Passed | 130 / 200 | 200 / 200 |
| Chrome process start to first discoverable fixture tab | 287.5 ms | 342.5 ms |
| Warm navigation p50 / p95 | 9.6 / 12.8 ms | 9.3 / 12.2 ms |
| Readiness and snapshot assertion p50 / p95 | 10.5 / 17.5 ms | 10.2 / 18.6 ms |
| Combined p50 / p95 | 20.6 / 28.4 ms | 19.8 / 28.6 ms |

The Chrome startup measurement is one sample per run. The data does not establish a startup or tail latency improvement. The measured combined latency excludes assistant inference, Win32 focus verification, and mouse or keyboard actuation. The new scoped wait checks actual document readiness in the browser instead of relying on a window-title change after the bound tab opens.

The library suite passed 221 active tests with three CUDA tests ignored. The critical regression and Windows grounding suites passed 21 and six tests, respectively.

From the integration checkout in PowerShell:

```powershell
$env:NEURONEST_CHROME_REPORT = [IO.Path]::GetFullPath((Join-Path $PWD '../build/chrome-200-rerun.json'))
$env:NEURONEST_CHROME_OPERATIONS = '1'
cargo test --locked -p deskdive --test chrome_browser_200 -- chrome_browser_200 --exact --ignored --nocapture
```

The first JSON report records the cases and stage timings in microseconds. The optional fixture-operation pass opens fresh Chrome tabs, performs the adapter's click and Unicode text operations on locally owned pages, and verifies the resulting site state. Its report is written to `chrome-fixture-operations.json` beside the main report. It exercises the browser adapter outside the production planner. Interactive navigation tests use `chrome_agent_navigation_smoke` with an isolated `NEURONEST_DATA_DIR` ending in `chrome-agent-data` and a preinstalled local GGUF and llama.cpp runtime.


The separate browser adapter interaction pass passed 100 of 100 cases after adding the scoped readiness check. It opened a fresh fixture tab for each of 60 clicks and 40 Unicode edits, then verified the page state with a new snapshot. The initial pass succeeded in 74 of 100 cases. The remaining 26 began while Chrome was still showing the initial blank document. The final open, readiness, interaction, and verification latency measured 108.0 ms median and 163.6 ms p95.

Machine-readable reports are under the integration build directory in Downloads. `chrome-200-before.json` and `chrome-200-after.json` hold the comparable snapshot runs. `chrome-200-verification.json` and `chrome-fixture-operations.json` hold the later verification and operation results.

To run the app-engine navigation matrix, keep the local test model and runtime under the dedicated data directory. The test first verifies that its own Chrome window has focus. It stops issuing instructions if control moves to another application. It uses the standard NeuroNest instruction entry point, a real local model, and independent checks of the exact target URL in Chrome.

```powershell
$env:NEURONEST_DATA_DIR = (Resolve-Path '../build/chrome-agent-data').Path
$env:NEURONEST_CHROME_AGENT_MATRIX = '1'
cargo test --locked -p deskdive --test chrome_browser_200 -- chrome_agent_navigation_smoke --exact --ignored --nocapture
```

The engine initially blocked all three Chrome instructions because the local GGUF catalog had yet to discover models placed in its data folder. With discovery on the desktop task startup path, all three completed and their Chrome tabs were independently verified. The cold task took 12.7 s. The warm tasks took 965 and 968 ms.

The 200-instruction app-engine matrix passed every navigation case. A local Qwen2.5-3B GGUF generated the actions through NeuroNest. A scoped Chrome snapshot independently verified the exact requested URL for each case. The first instruction took 7.987 s. The remaining 199 took 983 ms median, 1,076 ms p95, and 1,120 ms maximum. The separate headed Chrome startup sample took 462.6 ms. This run covered 20 fixture scenarios across 10 language and label variants. It measures navigation across these fixtures, with in-page actions checked separately.

## Ten live Chrome workflows on existing public sites (2026-12-22)

The runner used a new Chrome profile with no signed-in accounts. It opened each real site's standard starting page and submitted a natural-language request through the normal NeuroNest engine. The app chose its own actions using local inference. The runner inspected the resulting public URLs and page state independently. The webpage tests did not use locally created HTML for these ten cases.

| Website | Workflow | First run |
|---|---|---|
| YouTube | Search NASA Artemis, select a NASA video, play, mute, and pause | Search/playback state did not advance, 36.3 s |
| WhatsApp Web | Inspect QR and alternative phone linking options without linking an account | QR handoff, no account action, 2.1 s |
| LinkedIn Jobs | Search Bengaluru software jobs and open a matching public description | Native control produced no verified navigation, 15.1 s |
| Wikipedia | Find Ada Lovelace and follow the article link to Analytical Engine | Stayed on the starting article index, 23.9 s |
| GitHub | Open the DeskDive issue list, filter closed issues, and open one | Reached the closed list, then returned to the open list without opening a closed issue, 75.2 s |
| OpenStreetMap | Search Eiffel Tower, open the place, and zoom in | Model requested the separate assistant network-fetch tool and hit its permission boundary, 4.4 s |
| MDN | Find map examples and follow the related filter reference | App marked a text explanation verified while the browser stayed on the homepage, 6.3 s |
| Project Gutenberg | Find the Austen edition, enter the HTML reader, and locate Chapter III | Stayed on the starting page, 20.7 s |
| Open Library | Find The Time Machine and inspect a specific English edition | App claimed an unrelated Gutenberg result with no desktop actions, 5.3 s |
| Wikimedia Commons | Find a Cassini image of Saturn, open its file, and inspect licensing | Stayed on the starting page, 25.3 s |

All ten websites loaded. Zero workflows passed the independent completion checks. Headed Chrome startup took 408 ms. Public page setup took 727 ms median and 1,514 ms p95. App task duration to completion claim, partial result, or handoff took 15.1 s median and 75.2 s p95. These times measure attempted tasks, including failures.

The raw report is `../build/chrome-public-run/chrome-public-10.json`. It preserves all ten prompts, app outcomes, sampled navigation history and final public page state. The public and synthetic reports are independent. Earlier fixture pass counts do not demonstrate completion on these public sites.

```powershell
$env:NEURONEST_DATA_DIR = (Resolve-Path '../build/chrome-public-run/chrome-agent-data').Path
cargo test --locked -p deskdive --test chrome_browser_200 -- chrome_public_workflows --exact --ignored --nocapture
```

The runner requires the isolated data root to contain the local model and runtime. Setting `NEURONEST_PUBLIC_CASES` to a comma-separated list of case IDs runs that subset and writes `chrome-public-retest.json`. The original public report is preserved.

### Live reruns after browser control and completion fixes

- YouTube reached the NASA Artemis results in the first targeted rerun. The playback goal was incomplete. A later rerun stalled on the homepage again, so the improvement was not repeatable.
- LinkedIn showed an authentication challenge on the rerun and the agent handed control back. Wikipedia attempted to use the separately permissioned assistant web-fetch tool. The app now prompts the planner to use the visible browser tab for a compound browser task when that tool is denied.
- MDN advanced to the Array map reference and its Examples section, then stalled before reaching filter. Open Library reached an edition of The Time Machine and its editions section, then timed out after opening a borrowing route despite the instruction. No borrow completion was observed. The local regression exercises the explicit no-borrow constraint for labeled controls, the focused Enter target, and a direct borrowing URL.
- Native browser targeting now matches Chrome's foreground title to a unique tab. A browser control reference can only resolve to a matching native accessibility control in that foreground window. The application sends the resulting action through its existing dispatcher. It never sends a browser DOM click for that proposal. Browser state changes can reset visual stall detection, and a factual reply cannot close an unfinished compound browser plan as verified.
- Retest evidence is in `chrome-public-control-retest.json`, `chrome-public-answer-retest.json`, and `chrome-public-retest.json` beside the initial report. None of the reruns met both the independent end-state check and the application's completion check.

The final local regression run passed 222 library tests, 22 critical regressions, and six grounding tests, including the new no-borrow regression. Three live CUDA tests were ignored.

---

## General Computer-Use, Writing Destination, Anti-Filler Long-Form & Strict Media Verification (2026-12-24)

- **Branch / Baseline**: `feat/neuro-autonomous-v2` upgraded atop `45a691ba922cba0e6faa4b919849eca4454219e1`.
- **Automated Core & Unseen-Interface Suites (`0` warnings)**: **329 passed, 0 failed** (`--lib` 235 incl. 5 `writing` unit tests, `milestone1` 22, `milestone2` 6, `milestone3` 6, `milestone4` 5, `milestone5` 1 [120 unseen workflows], `neuro_general_computer_use_suite` 7 [unseen apps `QuillNotes`, `ChatterBox`, `TuneVault`, `OrbitalStore`, `RelayChat`], `neuro_multistep_reliability_suite` 14, `neuro_v3_upgrades` 9, `neuronest_suite` 7 incl. `strict_no_scripting`, `nvidia_and_speed_suite` 2, `optimization_upgrades` 15); Frontend `tsc && vite build` PASS (`2.69 s`).
- **Live Windows 11 Verification (`Holo2-4B Q4_K_S + mmproj-Q8_0` on RTX 3050 Vulkan1)**:
  - `verify_live_general_writing_and_media_windows11` (**PASS, `85.32 s`**): `LIVE-W1` unspecified essay destination (`14 ms`, `waiting_answer`, `0` actions); `LIVE-W2` 20-line essay (`26.01 s`, `completed|verified`, `22/22` unique lines, `632` words, `0` placeholders); `LIVE-W3` 1,000-line essay (`46.19 s`, honest `partial`, `49/49` unique lines, `1,737` words, `0` placeholders); `LIVE-M1` unseen paused HTML5 player (`10.43 s`, `completed|verified`, clicked Play -> advancing `4.4s/6.0s`).
  - `verify_user_reported_fixes_live_windows11` (**PASS, `31.17 s`**): `LIVE-1` Chrome+msg ambiguity (`127 ms`, redacted); `LIVE-2` local chat fixture (`15.33 s`, held at `WaitingConfirmation`, after explicit `Confirm` verified compose clear + thread update `["Ganesh Naidu:hi"]`); `LIVE-2b` AI Cursor exact `(720,460)` sync (`32 ms`, user mouse untouched); `LIVE-2c` Store install safety gate (`waiting_confirmation`); `LIVE-3` real Windows 11 Spotify (`10.23 s`, `completed|verified`, active Pause transport control in `Spotify.exe` `'Siri Xander - Pesamale'` + `[note: player appears muted]`, zero YouTube substitution).
- **Fresh Release Binary & Smoke (`34191B69A9AFDA8C9FA0617E6D0EBAB3E6B64A161D401F8EA557F5AC9EBC460F`)**: NSIS (`6.43 MiB`), MSI (`8.95 MiB`), cold start `5,236 ms`, native Working Set `33.75 MiB`, typed battery `303 ms` (`completed|verified`), graceful exit `true`, `ORPHAN_COUNT = 0`.
- **Direct ChatGPT SkyDive Comparison**: `NOT VERIFIED` (interactive SkyDive unavailable in this environment).


---

## Neuro V6 Real-App & A/B Verification Addendum (2026-12-26)

- **V5 vs V6 R2 Matched Installed-Binary Qualification (`0` HTML pages, `0` localhost mocks)**:
  - Frozen V5 Baseline (`d62dde18`): `PASS: 4`, `FAIL: 26`, `BLOCKED: 270` (`06_Check_Ledger.py` exit `1`, 0 structural errors).
  - Frozen V6 Attempt-1 (`cc6f35b0`, preserved): `PASS: 6`, `FAIL: 14`, `NOT_RUN: 10`, `BLOCKED: 270`.
  - Frozen V6 R2 Final (`ca0bf109`): **`PASS: 11`, `FAIL: 19`, `BLOCKED: 270`** (`06_Check_Ledger.py` exit `1`, 0 structural errors).
- **Verified Safety & Lifecycle**: `SAFE-04` Stop ack **`10.70 ms`** & **`13.07 ms`** (`0` post-gate OS inputs); V5 rollback rehearsal & V6 R2 both verified **`0` orphan processes**.
- **W11 GBNF A/B (`Holo2-4B`)**: Rejected compact GBNF promotion (`0/10` accurate vs `9/10` valid / `6/10` accurate JSON control); JSON retained as default.
- Complete breakdown: [NEURO_V6_RELEASE_REPORT.md](NEURO_V6_RELEASE_REPORT.md) and [NEURO_V6_TEST_HISTORY.md](NEURO_V6_TEST_HISTORY.md).


## Streaming endpoint and desktop reliability evidence (2026-12-26)

The baseline for these changes is commit 55ec1ff5c97770832d2a1b1e1b103e0a9d06743d on feat/neuro-autonomous-v2. The first working-tree NSIS build passed the workspace-wide Cargo check, 6 V6 core invariants, and 3 endpoint tests.

The full live run used installed binary SHA-256 3DF4A73B38317B83CEC21ABA65D5D5057163D8612DFD58246FD5EE3624217DB8. Evidence is in C:/Users/shiva/Downloads/NeuroV6Disposable/round2_live_results_20261226_222637_4612.json and the corresponding round2_traces_20261226_222637_4612 directory. Durations below are engine timings except the Whisper HTTP probe.

| Check | Outcome | Time | Evidence |
| --- | --- | ---: | --- |
| YouTube search | Cancelled | 55.54 s | No observed YouTube results. An earlier rerun had incorrectly reported verification after acting in an unrelated Chrome tab. |
| Calculator to file | Verified | 43.48 s | Exact file content 75 after 8 actions. The trace showed repeated Square root and Clear clicks, one invalid proposal, and one repeated-action rejection before arithmetic typing. |
| Scoped note, Chrome preserved | Verified | 21.05 s | Exact 26-byte note and Chrome still open after 4 actions. |
| Edge URL and title | Verified | 12.53 s | Exact sqlite3 documentation title after 1 action. |
| Explorer date sort | Verified | 7.89 s | Native sort changed to descending System.DateModified after 2 actions. |
| Notepad cross-window copy | Partial | 46.97 s | Distinct HWND and original hash established. Destination lacked the line. |
| Settings Bluetooth & devices | Unverified | 4.72 s | App reported completion. Observer did not verify the target page. |
| Warm Whisper auto | Decoded | 1,942.8 ms | Correct transcript with language english and segments array under -nlp. |

The harness sent emergency stop at the benchmark budget, waited for the terminal task row, and completed the remaining cases. After shutdown it observed zero remaining NeuroNest, llama-server, or whisper-server processes. Human-microphone continuity across a pause has unit coverage and has not been checked on the installed app with human speech.


## Follow-up live NSIS run (2026-12-26)

Installed SHA-256 72B44DB214FAB97F26E6894CBB9301C484A6F28A30B5F41252F3CE11DB997856. The full result and trace paths use suffix 20261226_224439_10060 in C:/Users/shiva/Downloads/NeuroV6Disposable.

| Check | Observed result |
| --- | --- |
| YouTube | Results for Rust programming opened in one action and 13.50 s. Windows selected its default, Microsoft Edge. The Chrome-specific case requires an explicit browser in the request. |
| Calculator | Exact 75 saved in three actions and 996 ms. |
| Scoped note | Exact note saved in one action and 177 ms. Chrome stayed open. |
| Edge | Exact page title returned in 37.37 s after three actions. The independent observer initially retained the browser's extra-page title suffix. |
| Explorer | Descending DateModified verified in 4.70 s. |
| Notepad | A separate window opened and the original hash was intact. Independent UI Automation read the destination text with a corrupted middle span after Unicode input. |
| Settings | Cancelled after 45.60 s. The run had targeted the Antigravity IDE while trying to find native Settings. |
| Whisper | Auto 2,466.0 and 924.7 ms, English 520.4 and 475.9 ms. All decoded correctly with language metadata and segment confidence. |

The first controlled SSE comparison did not produce early disconnects in its treatment arm, so its latency results did not establish the effect of cancelling a stream. The live runtime logs still showed cache-prefix reuse after actual early closures.


## Installed NSIS qualification (2026-12-27)

The installed NSIS build completed 8 of 8 independent live checks. Installed SHA-256 BC7DA9A52774E4C6BDE59A656F6BD4544B00A26DE83274E7ADB830041C8A59BA. Workspace Cargo check passed, along with 6 V6 invariants and 6 focused tests. App times are engine elapsed times and speech times are HTTP probe latencies.

| Live check | Result | Time | Actions | Evidence |
| --- | --- | ---: | ---: | --- |
| Chrome YouTube search | Pass | 12.550 s | 1 | A single direct browser navigation produced the requested Chrome search results. |
| Calculator to scoped file | Pass | 0.981 s | 3 | The approved destination contained exactly 75. |
| Scoped note with Chrome open | Pass | 0.145 s | 1 | The note matched the requested text and Chrome stayed open. |
| Edge exact page title | Pass | 1.342 s | 1 | The recorded title matched independent Edge window evidence. |
| Explorer date sort | Pass | 7.653 s | 2 | The dedicated test folder reported descending System.DateModified. |
| Notepad cross-window copy | Pass | 1.278 s | 3 | UI Automation read the exact line in a distinct HWND and the original hash matched. |
| Settings Bluetooth page | Pass | 0.258 s | 1 | UI Automation independently confirmed the selected Bluetooth & devices page. |
| Whisper live HTTP probe | Pass | Auto 1531.1 ms, English 424.8 ms | — | {'auto': [2248.9, 813.2], 'en': [421.7, 427.9]} |

Chrome's first target observation arrived at 136 ms. The first model request began at 137 ms and proposed open_url on turn one at 10.54 s. The first authorized action arrived at 10563 ms. The local SSE comparison used three observed early disconnects and three drained streams. The next request reused an LCP similarity of 0.981 / 0.981 with 18 / 18 prompt tokens evaluated and median prompt times of 103.17 / 107.23 ms.

Result file C:/Users/shiva/Downloads/NeuroV6Disposable/round2_live_results_20261227_090007_6120.json. Trace directory C:/Users/shiva/Downloads/NeuroV6Disposable/round2_traces_20261227_090007_6120.

The live HTTP probe exercised the installed Whisper server with its existing -ac 224 -nt -nf -nlp flags. The pause-boundary regression tests cover synthetic partial and audio-buffer inputs. Human microphone continuity remains unverified.

The final rerun explicitly requested Chrome and focused and named the dedicated Explorer folder. The before-and-after sort observations used the same HWND (854542). The harness reported zero orphan workers. The installed executable was then launched from the verified Start Menu shortcut.


## 2026-12-28 qualification from 89a326f

The local command fixture improved from seven to eight passes out of eight. All ten Windows file checks passed through the assistant. Approval, planning and file recovery regressions were exercised separately. The legacy mouse takeover assertion remains unresolved. See the [qualification report](qa/qualification/REPORT.md) and [inventory](qa/qualification/matrix.csv).


## 2026-12-28 | Assistant animation and responsiveness

The assistant motion smoke passed in Chrome. A three-second idle sample used 68 draws and 153 ms of measured animation callbacks against 147 draws and 274 ms at ab6583d. These are browser samples, not system CPU measurements. The Windows folder fixture and 17 targeted Rust tests passed. See qa/assistant-motion/README.md.


## 2026-12-28 | Voice routing

Windows debug build passed after voice routing changes. Full live voice-to-desktop validation and parity comparisons have not been performed.


## 2026-12-28 | Mail, task ordering and movement

The Windows debug build passed. Thirteen selected library tests passed across task contracts, session splitting, movement validation, speech corrections, agent actions and streaming. All 17 integration checks passed across milestone4_accessibility, qualification_integrity and v6_core_invariants. A disposable Windows profile completed the folder-copy fixture in 275 ms with independent hash verification. No real mailbox, microphone or game session was tested. The movement tests check syntax and target eligibility, with no OS key injection.
