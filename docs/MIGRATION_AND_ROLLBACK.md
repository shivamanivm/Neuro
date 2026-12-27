# NeuroNest Upgrade — Migration & Rollback Guide

## 1. Summary of Architecture & Storage Changes

Upgrading from baseline `dbe632d` to the Milestone 1–5 accessibility-first architecture preserves all existing user settings, SQLite history, permissions, and local model files on disk while introducing:

1. **SQLite Schema Migrations (Automatic & Forward-Only Safe)**:
   - **Migration v1** (existing): `settings`, `permissions`, `tasks`, `undo_records`, `models`, `resource_metrics`.
   - **Migration v2**: Adds `file_journal` table for pre-mutation durable file undo/conflict recovery independent of optional activity history (`clear_history_and_metrics` clears `tasks` and `resource_metrics` while keeping `file_journal` recovery records intact).
   - **Migration v3**: Adds `session_checkpoints` table for privacy-preserving interrupted-task checkpoints (stores redacted summaries and verified step IDs only; **never** stores raw screenshots, audio, or credentials; **never** auto-resumes on launch).
2. **Backward-Compatible `AppSettings` JSON**:
   - All newly added accessibility, privacy, coaching, and browser-grounding settings (`tremor_deadband_px`, `high_contrast`, `large_targets`, `switch_scan_enabled`, `scan_interval_ms`, `stable_panel_mode`, `speech_verbosity`, `redact_sensitive_speech`, `overlay_contrast`, `overlay_text_scale`, `pointer_pace_ms`, `observation_paused`, `excluded_surfaces`, `chrome_cdp_enabled`, `chrome_cdp_port`, `read_only_rollback`, `use_v2_session_engine`, `record_activity_history`) use `#[serde(default)]`.
   - Existing `neuronest.sqlite` settings deserialize cleanly without data loss.
3. **Single Local AI Model Transition (`Hcompany Holo3.1-9B Q4_K_M` + `Q8_0` Vision Projector)**:
   - Production inference exclusively loads `Holo-3.1-9B.Q4_K_M.gguf` + `Holo-3.1-9B.mmproj-Q8_0.gguf` via local `llama-server.exe` on `127.0.0.1:11435`.
   - Pre-existing older `.gguf` files in `%LOCALAPPDATA%\NeuroNest\models\` are **preserved untouched on disk** (never deleted automatically) and are never loaded or surfaced as model choices.

---

## 2. Runtime Safety Kill-Switch (Zero-Downtime Rollback to Read-Only Mode)

If an unexpected regression occurs in desktop or file mutation behavior, a user or administrator can immediately restrict NeuroNest to strictly read-only operation **without uninstalling**:

1. **Via Settings UI**:
   - Open **NeuroNest Control Window → Settings → Privacy, Browser Grounding & Safety Controls**.
   - Enable **Read-only safe rollback mode (disables all desktop & file mutations)**.
2. **Effect**:
   - `SessionController` clamps `user_mode_cap` to `OperationMode::Answer` across every run.
   - `ActionDispatcher` rejects every mutating desktop input, shortcut, URL navigation, app launch, and filesystem mutation independently of the AI model.
   - Model-free read queries (`Check battery`, `System information`, `List files`, `Search files`, `Find duplicates`) and read-only screen answering continue working safely.

---

## 3. Full Binary & Schema Rollback Procedure

To roll back to the previous release (`dbe632d`) if required:

1. **Stop NeuroNest cleanly**:
   - Quit NeuroNest from the UI or press global double-Escape; confirm no `neuronest.exe` or `llama-server.exe` process remains running.
2. **Back up `%LOCALAPPDATA%\NeuroNest\neuronest.sqlite`**:
   - Copy `neuronest.sqlite` (+ `-wal` / `-shm` if present) to a safe backup path.
3. **Reinstall or check out baseline revision `dbe632d`**:
   - `git checkout dbe632d` (or run the previous NSIS/MSI installer).
   - Because v2/v3 only added new tables (`file_journal`, `session_checkpoints`) and serde-defaulted JSON fields ignored by older `AppSettings` deserializers (unless `deny_unknown_fields` is set — which it is not), the existing SQLite database remains readable by `dbe632d` without destructive table drops.
   - Optional: to remove v2/v3 tables completely on an old build, run `DROP TABLE IF EXISTS session_checkpoints; DROP TABLE IF EXISTS file_journal; DELETE FROM schema_migrations WHERE version > 1;` against a copy of `neuronest.sqlite`.
4. **Verify**:
   - Re-launch NeuroNest and confirm permissions remain deny-by-default and existing approved folders/settings are intact.
