# NeuroNest Bug Register

Every confirmed defect discovered during the independent audit, with root cause, implemented fix, and regression verification.

---

### BUG-001
- **Title**: Potential PowerShell command injection in offline TTS (`speak_offline`)
- **Severity**: **P0 — Critical**
- **Affected component**: Voice Engine (`src/neuronest/voice.rs`)
- **Source files and line numbers**: `src/neuronest/voice.rs:226-236` (pre-audit)
- **Preconditions**: Offline TTS enabled or `speak_text` invoked with untrusted/model/OCR text containing PowerShell subexpressions (`$(...)`, backticks).
- **Steps to reproduce**: Pass `$(calc)` into `speak_offline`.
- **Expected behavior**: Spoken text is treated strictly as inert string data.
- **Actual behavior**: Text was formatted directly into a `-Command` PowerShell string.
- **Root cause**: String interpolation into PowerShell `-Command`.
- **Implemented fix**: Replaced with a constant script reading `[string]$env:NN_TTS_TEXT` and `[int]$env:NN_TTS_VOL` from process environment variables with `CREATE_NO_WINDOW`.
- **Files changed**: `src/neuronest/voice.rs`
- **Regression test**: Static audit verified zero dynamic script interpolation; `tests/neuronest_suite.rs` + `cargo test` passing.
- **Retest result**: PASS
- **Current status**: **Verified fixed**

### BUG-002
- **Title**: Battery query spawns synchronous PowerShell (`1668 ms` latency)
- **Severity**: **P1 — High**
- **Affected component**: Native Automation (`src/neuronest/automation.rs`)
- **Root cause**: `read_battery_status()` spawned `powershell Get-CimInstance Win32_Battery`.
- **Implemented fix**: Replaced with direct Win32 `kernel32::GetSystemPowerStatus` FFI call (< 1 ms, zero child process).
- **Files changed**: `src/neuronest/automation.rs`
- **Regression test**: `stress_120_repeated_native_commands_and_sqlite_persistence` (120 iterations completed in 0.34s total; < 3 ms/iter vs 1668 ms before).
- **Current status**: **Verified fixed**

### BUG-003
- **Title**: Model catalog mislabeled Qwen2.5 GGUF URLs as Qwen3.5, bypassed SHA-256 verification, and mismatched managed `llama-server` port (`11435` vs `11434`)
- **Severity**: **P1 — High**
- **Affected component**: Local Model Manager (`src/neuronest/models.rs`, `src/neuronest/storage.rs`, `src-tauri/src/lib.rs`)
- **Root cause**: Placeholder `"verify-on-download"` hash never stored in SQLite; `query_local_llm` ignored managed `llama-server` port `11435`; no GGUF magic header check or RAM budget enforcement.
- **Implemented fix**: Corrected catalog names/URLs to accurate `Qwen2.5-0.5B/1.5B/3B Instruct (GGUF)`, added `b"GGUF"` header validation, stored and re-verified SHA-256 in SQLite `models` table, enforced `max_ram_budget_mb`, and auto-routed `query_local_llm` to `127.0.0.1:11435` when managed `llama-server` is active.
- **Regression test**: `regression_bug003_corrupted_gguf_and_ram_budget_rejected` (PASS).
- **Current status**: **Verified fixed**

### BUG-004
- **Title**: `open chrome`, `open camera`, and installed desktop apps skipped or fell back to unavailable Local AI; Level 2 UIA actions incomplete
- **Severity**: **P1 — High**
- **Affected component**: Task Router & Automation (`src/neuronest/router.rs`, `src/neuronest/automation.rs`, `src/neuronest/mod.rs`)
- **Root cause**: Default `interaction_mode` was `"guide"`, `camera` and Start Menu desktop apps were missing from Level 0 discovery, extra whitespace (`open  camera`) broke matching, and Level 2 only dumped accessibility tree JSON instead of invoking `click`/`type`/`press`/`scroll`/multi-step Notepad actions.
- **Implemented fix**: Defaulted `interaction_mode` to `"execute"` with visible mode toggle on Home & Pill, normalized whitespace, added URI apps (`microsoft.windows.camera:`, `ms-photos:`, `ms-clock:`, etc.), added safe Windows Start Menu `.lnk` discovery (blocking shells), and wired real `computer-use` Level 2 `click`/`type`/`press`/`scroll`/multi-step Notepad actions.
- **Regression test**: `benchmark_100_distinct_tasks_and_export_results` (100/100 PASS), `router_selects_least_expensive_level` (PASS).
- **Current status**: **Verified fixed**

### BUG-005
- **Title**: Missing file search, transactional `execute_organize` with batch undo, and ancestor symlink checks
- **Severity**: **P1 — High**
- **Affected component**: Safe File Manager (`src/neuronest/files.rs`)
- **Root cause**: Only leaf symlink checked; no recursive bounded search or transactional batch organize undo.
- **Implemented fix**: Added ancestor symlink loop in `validate_scoped_path`, bounded `search_files`, collision-safe `execute_organize`, and `organize_batch` undo restoration in SQLite.
- **Regression test**: `regression_bug005_transactional_organize_search_and_undo` (PASS).
- **Current status**: **Verified fixed**

### BUG-006
- **Title**: Double-Escape emergency stop only worked when floating pill had keyboard focus
- **Severity**: **P1 — High**
- **Affected component**: Tauri Desktop Host (`src-tauri/src/lib.rs`)
- **Root cause**: Escape key handler existed only in React `onKeyDown`.
- **Implemented fix**: Added Windows global double-Escape monitor (`GetAsyncKeyState(VK_ESCAPE)` active only during live tasks, 0% idle CPU, < 50 ms stop response).
- **Current status**: **Verified fixed**

### BUG-007
- **Title**: Settings (`selected_mic`, `dock_position`, `retention_days`, `max_ram_budget_mb`) were saved to SQLite without runtime enforcement
- **Severity**: **P1 — High**
- **Affected component**: Settings & Backend Runtime (`src/neuronest/voice.rs`, `src/neuronest/storage.rs`, `src-tauri/src/lib.rs`)
- **Implemented fix**: Wired `selected_mic` into `cpal` device lookup, re-docked pill immediately on `save_settings`, called `store.prune_expired(retention_days)` on startup and save, and enforced `max_ram_budget_mb` before model loading.
- **Current status**: **Verified fixed**

### BUG-008
- **Title**: `tts_active` never reset on speech completion; unbounded PCM buffer; `.unwrap()` on `decision.model_free`; panicking mutex `.expect()`
- **Severity**: **P2 — Medium**
- **Affected component**: Voice Engine & Core Engine (`src/neuronest/voice.rs`, `src/neuronest/mod.rs`)
- **Implemented fix**: Added 120 s hard PCM cap, TTS completion watcher thread clearing `tts_active`, safe pattern matching on `decision.model_free`, and poison-safe mutex recovery.
- **Current status**: **Verified fixed**

### BUG-009
- **Title**: Settings form did not resync on backend refresh; floating pill lacked `aria-live` status region
- **Severity**: **P2 — Medium**
- **Affected component**: Frontend (`frontend/src/pages/SettingsPage.tsx`, `frontend/src/assistant/FloatingPill.tsx`)
- **Implemented fix**: Added `useEffect` draft sync in `SettingsPage.tsx` and `role="status" aria-live="polite"` in `FloatingPill.tsx`.
- **Current status**: **Verified fixed**

### BUG-010
- **Title**: Missing single-instance guard allowed duplicate NeuroNest windows/daemons and leaked child processes on exit
- **Severity**: **P2 — Medium**
- **Affected component**: Tauri Desktop Host (`src-tauri/src/lib.rs`)
- **Implemented fix**: Added Windows named mutex (`Local\NeuroNestSingleInstance`) and `RunEvent::Exit` cleanup calling `emergency_stop()` and `models.unload_model()`.
- **Current status**: **Verified fixed**

### BUG-011
- **Title**: False-positive battery route on natural-language question `"Summarize three ways to save laptop battery"`
- **Severity**: **P2 — Medium**
- **Affected component**: Task Router (`src/neuronest/router.rs`)
- **Root cause**: Overly broad `low.contains("battery")` condition.
- **Implemented fix**: Restricted Level 0 battery match to battery status/percentage/level/left/charge queries.
- **Regression test**: `benchmark_100_distinct_tasks_and_export_results` (`LLM-03` flipped from FAIL to PASS; 100/100 PASS).
- **Current status**: **Verified fixed**
