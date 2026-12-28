//! Local SQLite storage with schema migrations for NeuroNest.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub instruction: String,
    pub mode: String,
    pub route: String,
    pub status: String,
    pub verification_status: String,
    pub summary: String,
    pub actions_count: i64,
    pub duration_ms: i64,
    pub can_undo: bool,
    pub undo_id: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoRecord {
    pub id: String,
    pub operation: String,
    pub source_path: String,
    pub target_path: Option<String>,
    pub created_at: String,
    pub undone: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileJournalRecord {
    pub id: String,
    pub run_id: Option<String>,
    pub operation: String,
    /// `planned` | `committed` | `conflict` | `partial_undone` | `undone` | `failed`
    pub status: String,
    pub root_path: String,
    pub payload_json: String,
    pub created_at: String,
    pub updated_at: String,
}

fn default_tremor_deadband_px() -> i32 {
    35
}
fn default_scan_interval_ms() -> u64 {
    1500
}
fn default_speech_verbosity() -> String {
    "concise".to_string()
}
fn default_true() -> bool {
    true
}
fn default_chrome_cdp_port() -> u16 {
    9222
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: String,
    pub global_shortcut: String,
    pub dock_position: String,
    pub interaction_mode: String,
    pub performance_profile: String,
    pub tts_enabled: bool,
    pub tts_volume: f32,
    pub tts_voice: String,
    pub continuous_listening: bool,
    pub wake_word_enabled: bool,
    pub selected_mic: String,
    pub action_speed: String,
    pub max_ram_budget_mb: u64,
    pub retention_days: u32,
    pub launch_at_startup: bool,
    pub onboarding_completed: bool,
    pub approved_folders: Vec<String>,
    pub local_llm_endpoint: String,
    pub whisper_endpoint: String,
    // Accessibility & v2 session settings (serde-defaulted to preserve existing user configs)
    #[serde(default = "default_tremor_deadband_px")]
    pub tremor_deadband_px: i32,
    #[serde(default)]
    pub high_contrast: bool,
    #[serde(default)]
    pub large_targets: bool,
    #[serde(default)]
    pub switch_scan_enabled: bool,
    #[serde(default = "default_scan_interval_ms")]
    pub scan_interval_ms: u64,
    #[serde(default)]
    pub stable_panel_mode: bool,
    #[serde(default = "default_speech_verbosity")]
    pub speech_verbosity: String,
    #[serde(default = "default_true")]
    pub redact_sensitive_speech: bool,
    #[serde(default = "default_true")]
    pub chrome_cdp_enabled: bool,
    #[serde(default = "default_chrome_cdp_port")]
    pub chrome_cdp_port: u16,
    #[serde(default)]
    pub read_only_rollback: bool,
    #[serde(default = "default_true")]
    pub use_v2_session_engine: bool,
    #[serde(default = "default_true")]
    pub record_activity_history: bool,
    // A2 & A6 accessible coaching and privacy controls (serde-defaulted)
    #[serde(default = "default_overlay_contrast")]
    pub overlay_contrast: String,
    #[serde(default = "default_overlay_text_scale")]
    pub overlay_text_scale: f32,
    #[serde(default = "default_pointer_pace_ms")]
    pub pointer_pace_ms: u64,
    #[serde(default)]
    pub observation_paused: bool,
    #[serde(default = "default_excluded_surfaces")]
    pub excluded_surfaces: Vec<String>,
    // Multilingual offline voice (English / Telugu / Kannada) + hands-free Voice Mode auto-stop
    #[serde(default = "default_voice_language")]
    pub voice_language: String,
    #[serde(default = "default_true")]
    pub voice_mode_auto_send: bool,
    // Physical human takeover (V6 Appendix A TAKE-01): defaults to true on new installs so
    // deliberate human pointer intervention immediately pauses automation (existing saved configs
    // preserve their explicit user preference).
    #[serde(default = "default_true")]
    pub pause_on_mouse_move: bool,
    // Always-On Skydive Live Streaming Voice: keeps mic continuously open while executing tasks,
    // dispatches mid-sentence instant actions, and supports hands-free voice confirmation.
    #[serde(default = "default_true")]
    pub always_on_live_voice: bool,
    // AI Inference Provider ("local" default for 100% offline privacy, or opt-in "nvidia" free BYOK)
    #[serde(default = "default_ai_provider")]
    pub ai_provider: String,
    #[serde(default = "default_nvidia_model")]
    pub nvidia_model: String,
    #[serde(default = "default_true")]
    pub nvidia_fast_mode: bool,
    // V6 Privacy, Accessibility, Dictation & Experimental Feature Flags (serde-defaulted)
    #[serde(default)]
    pub private_session_mode: bool,
    #[serde(default)]
    pub literal_dictation_mode: bool,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default)]
    pub experimental_compact_policy: bool,
}

fn default_ai_provider() -> String {
    "local".to_string()
}

fn default_nvidia_model() -> String {
    super::nvidia::DEFAULT_NVIDIA_MODEL_ID.to_string()
}

fn default_overlay_contrast() -> String {
    "standard".to_string()
}

fn default_overlay_text_scale() -> f32 {
    1.0
}

fn default_pointer_pace_ms() -> u64 {
    250
}

fn default_voice_language() -> String {
    "auto".to_string()
}

fn default_excluded_surfaces() -> Vec<String> {
    vec![
        "1Password".to_string(),
        "Bitwarden".to_string(),
        "KeePass".to_string(),
        "Windows Security".to_string(),
        "Credential Manager".to_string(),
        "InPrivate".to_string(),
        "Incognito".to_string(),
        "Private Browsing".to_string(),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCheckpointRecord {
    pub checkpoint_id: String,
    pub run_id: String,
    pub redacted_goal: String,
    pub mode: String,
    pub goal_revision: u64,
    pub verified_steps_json: String,
    pub pending_step: String,
    pub status: String,
    pub updated_at: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        let mut approved = Vec::new();
        if let Some(docs) = dirs::document_dir() {
            approved.push(docs.to_string_lossy().to_string());
        }
        if let Some(dl) = dirs::download_dir() {
            approved.push(dl.to_string_lossy().to_string());
        }
        Self {
            theme: "dark".to_string(),
            global_shortcut: "Alt+Space".to_string(),
            dock_position: "top-center".to_string(),
            interaction_mode: "execute".to_string(),
            performance_profile: "balanced".to_string(),
            tts_enabled: false,
            tts_volume: 0.85,
            tts_voice: "default".to_string(),
            continuous_listening: false,
            wake_word_enabled: false,
            selected_mic: "default".to_string(),
            action_speed: "normal".to_string(),
            max_ram_budget_mb: 8192,
            retention_days: 30,
            launch_at_startup: false,
            onboarding_completed: false,
            approved_folders: approved,
            local_llm_endpoint: "http://127.0.0.1:11434/v1".to_string(),
            whisper_endpoint: "http://127.0.0.1:8178".to_string(),
            tremor_deadband_px: default_tremor_deadband_px(),
            high_contrast: false,
            large_targets: false,
            switch_scan_enabled: false,
            scan_interval_ms: default_scan_interval_ms(),
            stable_panel_mode: false,
            speech_verbosity: default_speech_verbosity(),
            redact_sensitive_speech: true,
            chrome_cdp_enabled: true,
            chrome_cdp_port: default_chrome_cdp_port(),
            read_only_rollback: false,
            use_v2_session_engine: true,
            record_activity_history: true,
            overlay_contrast: default_overlay_contrast(),
            overlay_text_scale: default_overlay_text_scale(),
            pointer_pace_ms: default_pointer_pace_ms(),
            observation_paused: false,
            excluded_surfaces: default_excluded_surfaces(),
            voice_language: default_voice_language(),
            voice_mode_auto_send: true,
            pause_on_mouse_move: true,
            always_on_live_voice: false,
            ai_provider: default_ai_provider(),
            nvidia_model: default_nvidia_model(),
            nvidia_fast_mode: true,
            private_session_mode: false,
            literal_dictation_mode: false,
            reduced_motion: false,
            experimental_compact_policy: false,
        }
    }
}

pub struct LocalStore {
    conn: Mutex<Connection>,
    db_path: PathBuf,
}

/// Resolve one data root for the database, models and managed voice runtime.
pub(crate) fn app_data_root() -> PathBuf {
    if let Some(root) = std::env::var_os("NEURONEST_DATA_DIR").map(PathBuf::from) {
        if root.is_absolute() {
            return root;
        }
    }
    let legacy = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("NeuroNest");
    // Keep existing installs intact. New Windows installs use the Downloads folder.
    #[cfg(target_os = "windows")]
    if !legacy.exists() {
        if let Some(downloads) = dirs::download_dir() {
            return downloads.join("NeuroNestData");
        }
    }
    legacy
}

impl LocalStore {
    pub fn open_default() -> Result<Self, StorageError> {
        let base = app_data_root();
        std::fs::create_dir_all(&base)?;
        Self::open(&base.join("neuronest.sqlite"))
    }

    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let store = Self {
            conn: Mutex::new(conn),
            db_path: path.to_path_buf(),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn migrate(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS permissions (
                capability TEXT PRIMARY KEY,
                granted INTEGER NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                instruction TEXT NOT NULL,
                mode TEXT NOT NULL,
                route TEXT NOT NULL,
                status TEXT NOT NULL,
                verification_status TEXT NOT NULL,
                summary TEXT NOT NULL,
                actions_count INTEGER NOT NULL DEFAULT 0,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                can_undo INTEGER NOT NULL DEFAULT 0,
                undo_id TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS undo_records (
                id TEXT PRIMARY KEY,
                operation TEXT NOT NULL,
                source_path TEXT NOT NULL,
                target_path TEXT,
                created_at TEXT NOT NULL,
                undone INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS models (
                id TEXT PRIMARY KEY,
                local_path TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                installed_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS resource_metrics (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                cpu_pct REAL NOT NULL,
                ram_mb REAL NOT NULL,
                pressure TEXT NOT NULL,
                recorded_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS file_journal (
                id TEXT PRIMARY KEY,
                run_id TEXT,
                operation TEXT NOT NULL,
                status TEXT NOT NULL,
                root_path TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS session_checkpoints (
                checkpoint_id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                redacted_goal TEXT NOT NULL,
                mode TEXT NOT NULL,
                goal_revision INTEGER NOT NULL,
                verified_steps_json TEXT NOT NULL,
                pending_step TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS long_term_memory (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                topic TEXT NOT NULL,
                content TEXT NOT NULL,
                keywords TEXT NOT NULL,
                success_count INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS task_scratchpad (
                task_id TEXT PRIMARY KEY,
                goal TEXT NOT NULL,
                completed_steps TEXT NOT NULL,
                current_findings TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS task_graph_checkpoints (
                task_id TEXT PRIMARY KEY,
                revision INTEGER NOT NULL,
                graph_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS operation_effect_journal (
                logical_op_id TEXT PRIMARY KEY,
                attempt_id TEXT NOT NULL,
                run_id TEXT NOT NULL,
                goal_revision INTEGER NOT NULL,
                operation_kind TEXT NOT NULL,
                destination_identity TEXT NOT NULL,
                payload_sha256 TEXT NOT NULL,
                state TEXT NOT NULL,
                evidence TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS user_preferences (
                pref_key TEXT PRIMARY KEY,
                pref_value TEXT NOT NULL,
                scope TEXT NOT NULL,
                provenance TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT,
                revoked INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS undo_snapshots (
                undo_id TEXT PRIMARY KEY,
                operation TEXT NOT NULL,
                source_path TEXT NOT NULL,
                target_path TEXT NOT NULL,
                source_sha256 TEXT NOT NULL,
                target_sha256_after TEXT NOT NULL,
                created_at TEXT NOT NULL,
                undone INTEGER NOT NULL DEFAULT 0
            );
            ",
        )?;
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
            params![now],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (2, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (3, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (4, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (5, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (6, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Result<AppSettings, StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare("SELECT value_json FROM settings WHERE key = 'app_settings'")?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            Ok(serde_json::from_str(&raw).unwrap_or_default())
        } else {
            Ok(AppSettings::default())
        }
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        let raw = serde_json::to_string(settings)?;
        conn.execute(
            "INSERT INTO settings (key, value_json, updated_at) VALUES ('app_settings', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![raw, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_permission(&self, capability: &str) -> Result<Option<(bool, String)>, StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        let mut stmt =
            conn.prepare("SELECT granted, updated_at FROM permissions WHERE capability = ?1")?;
        let mut rows = stmt.query(params![capability])?;
        if let Some(row) = rows.next()? {
            let granted: i64 = row.get(0)?;
            let updated_at: String = row.get(1)?;
            Ok(Some((granted != 0, updated_at)))
        } else {
            Ok(None)
        }
    }

    pub fn set_permission(&self, capability: &str, granted: bool) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO permissions (capability, granted, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(capability) DO UPDATE SET granted = excluded.granted, updated_at = excluded.updated_at",
            params![capability, if granted { 1 } else { 0 }, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn record_task(&self, task: &TaskRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "INSERT OR REPLACE INTO tasks (
                id, instruction, mode, route, status, verification_status,
                summary, actions_count, duration_ms, can_undo, undo_id, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                task.id,
                task.instruction,
                task.mode,
                task.route,
                task.status,
                task.verification_status,
                task.summary,
                task.actions_count,
                task.duration_ms,
                if task.can_undo { 1 } else { 0 },
                task.undo_id,
                task.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_tasks(&self, limit: usize) -> Result<Vec<TaskRecord>, StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, instruction, mode, route, status, verification_status,
                    summary, actions_count, duration_ms, can_undo, undo_id, created_at
             FROM tasks ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(TaskRecord {
                id: row.get(0)?,
                instruction: row.get(1)?,
                mode: row.get(2)?,
                route: row.get(3)?,
                status: row.get(4)?,
                verification_status: row.get(5)?,
                summary: row.get(6)?,
                actions_count: row.get(7)?,
                duration_ms: row.get(8)?,
                can_undo: row.get::<_, i64>(9)? != 0,
                undo_id: row.get(10)?,
                created_at: row.get(11)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn save_undo_record(&self, rec: &UndoRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "INSERT OR REPLACE INTO undo_records (id, operation, source_path, target_path, created_at, undone)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                rec.id,
                rec.operation,
                rec.source_path,
                rec.target_path,
                rec.created_at,
                if rec.undone { 1 } else { 0 }
            ],
        )?;
        Ok(())
    }

    pub fn get_undo_record(&self, id: &str) -> Result<Option<UndoRecord>, StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, operation, source_path, target_path, created_at, undone
             FROM undo_records WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(UndoRecord {
                id: row.get(0)?,
                operation: row.get(1)?,
                source_path: row.get(2)?,
                target_path: row.get(3)?,
                created_at: row.get(4)?,
                undone: row.get::<_, i64>(5)? != 0,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn mark_undo_applied(&self, id: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute("UPDATE undo_records SET undone = 1 WHERE id = ?1", params![id])?;
        conn.execute("UPDATE tasks SET can_undo = 0 WHERE undo_id = ?1", params![id])?;
        Ok(())
    }

    pub fn record_metric(&self, cpu_pct: f32, ram_mb: f64, pressure: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO resource_metrics (cpu_pct, ram_mb, pressure, recorded_at) VALUES (?1, ?2, ?3, ?4)",
            params![cpu_pct, ram_mb, pressure, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn save_file_journal(&self, rec: &FileJournalRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO file_journal (id, run_id, operation, status, root_path, payload_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               status = excluded.status,
               payload_json = excluded.payload_json,
               updated_at = excluded.updated_at",
            params![
                rec.id,
                rec.run_id,
                rec.operation,
                rec.status,
                rec.root_path,
                rec.payload_json,
                rec.created_at,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_file_journal(&self, id: &str) -> Result<Option<FileJournalRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, run_id, operation, status, root_path, payload_json, created_at, updated_at
             FROM file_journal WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(FileJournalRecord {
                id: row.get(0)?,
                run_id: row.get(1)?,
                operation: row.get(2)?,
                status: row.get(3)?,
                root_path: row.get(4)?,
                payload_json: row.get(5)?,
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn list_incomplete_file_journals(&self) -> Result<Vec<FileJournalRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, run_id, operation, status, root_path, payload_json, created_at, updated_at
             FROM file_journal
             WHERE status IN ('planned', 'conflict', 'partial_undone')
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(FileJournalRecord {
                id: row.get(0)?,
                run_id: row.get(1)?,
                operation: row.get(2)?,
                status: row.get(3)?,
                root_path: row.get(4)?,
                payload_json: row.get(5)?,
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn latest_undoable_journal_id(&self) -> Result<Option<String>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id FROM file_journal
             WHERE status IN ('committed', 'conflict', 'partial_undone')
             ORDER BY created_at DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn clear_history_and_metrics(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        // Keep `file_journal` intact for durable recovery (F18) while clearing activity history & telemetry.
        conn.execute_batch("DELETE FROM tasks; DELETE FROM resource_metrics;")?;
        Ok(())
    }

    pub fn prune_expired(&self, retention_days: u32) -> Result<usize, StorageError> {
        if retention_days == 0 {
            return Ok(0);
        }
        let cutoff = (Utc::now() - chrono::Duration::days(retention_days as i64)).to_rfc3339();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n1 = conn.execute("DELETE FROM tasks WHERE created_at < ?1", params![cutoff])?;
        let n2 = conn.execute(
            "DELETE FROM resource_metrics WHERE recorded_at < ?1",
            params![cutoff],
        )?;
        let n3 = conn.execute(
            "DELETE FROM long_term_memory WHERE updated_at < ?1",
            params![cutoff],
        )?;
        let n4 = conn.execute(
            "DELETE FROM task_scratchpad WHERE updated_at < ?1",
            params![cutoff],
        )?;
        Ok(n1 + n2 + n3 + n4)
    }

    pub fn record_installed_model(
        &self,
        id: &str,
        local_path: &str,
        sha256: &str,
        size_bytes: u64,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT OR REPLACE INTO models (id, local_path, sha256, size_bytes, installed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, local_path, sha256, size_bytes as i64, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_installed_model_sha(&self, id: &str) -> Result<Option<String>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare("SELECT sha256 FROM models WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn remove_installed_model(&self, id: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute("DELETE FROM models WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Save a privacy-preserving restart checkpoint (A4: redacted text only, NEVER auto-resumed).
    pub fn save_session_checkpoint(
        &self,
        rec: &SessionCheckpointRecord,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT OR REPLACE INTO session_checkpoints
             (checkpoint_id, run_id, redacted_goal, mode, goal_revision, verified_steps_json, pending_step, status, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                rec.checkpoint_id,
                rec.run_id,
                rec.redacted_goal,
                rec.mode,
                rec.goal_revision as i64,
                rec.verified_steps_json,
                rec.pending_step,
                rec.status,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_session_checkpoints(&self) -> Result<Vec<SessionCheckpointRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT checkpoint_id, run_id, redacted_goal, mode, goal_revision, verified_steps_json, pending_step, status, updated_at
             FROM session_checkpoints
             WHERE status = 'pending_user_resume'
             ORDER BY updated_at DESC LIMIT 20",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SessionCheckpointRecord {
                checkpoint_id: row.get(0)?,
                run_id: row.get(1)?,
                redacted_goal: row.get(2)?,
                mode: row.get(3)?,
                goal_revision: row.get::<_, i64>(4)? as u64,
                verified_steps_json: row.get(5)?,
                pending_step: row.get(6)?,
                status: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_session_checkpoint(
        &self,
        checkpoint_id: &str,
    ) -> Result<Option<SessionCheckpointRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT checkpoint_id, run_id, redacted_goal, mode, goal_revision, verified_steps_json, pending_step, status, updated_at
             FROM session_checkpoints
             WHERE checkpoint_id = ?1",
        )?;
        let mut rows = stmt.query(params![checkpoint_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(SessionCheckpointRecord {
                checkpoint_id: row.get(0)?,
                run_id: row.get(1)?,
                redacted_goal: row.get(2)?,
                mode: row.get(3)?,
                goal_revision: row.get::<_, i64>(4)? as u64,
                verified_steps_json: row.get(5)?,
                pending_step: row.get(6)?,
                status: row.get(7)?,
                updated_at: row.get(8)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn update_session_checkpoint_status(
        &self,
        checkpoint_id: &str,
        status: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE session_checkpoints SET status = ?2, updated_at = ?3 WHERE checkpoint_id = ?1",
            params![checkpoint_id, status, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn upsert_long_term_memory(
        &self,
        id: &str,
        kind: &str,
        topic: &str,
        content: &str,
        keywords: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO long_term_memory (id, kind, topic, content, keywords, success_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)
             ON CONFLICT(id) DO UPDATE SET
               content = excluded.content,
               keywords = excluded.keywords,
               success_count = long_term_memory.success_count + 1,
               updated_at = excluded.updated_at",
            params![id, kind, topic, content, keywords, now],
        )?;
        // Cap long-term memory table to 500 freshest entries
        conn.execute(
            "DELETE FROM long_term_memory WHERE id NOT IN (
                SELECT id FROM long_term_memory ORDER BY updated_at DESC LIMIT 500
             )",
            [],
        )?;
        Ok(())
    }

    pub fn list_long_term_memories(
        &self,
        limit: usize,
    ) -> Result<Vec<(String, String, String, String, String, i64, String)>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, kind, topic, content, keywords, success_count, updated_at
             FROM long_term_memory
             ORDER BY updated_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_long_term_memory(&self, id: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute("DELETE FROM long_term_memory WHERE id = ?1", params![id])?;
        Ok(rows > 0)
    }

    pub fn clear_long_term_memories(&self) -> Result<usize, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n1 = conn.execute("DELETE FROM long_term_memory", [])?;
        let _ = conn.execute("DELETE FROM task_scratchpad", []);
        Ok(n1)
    }

    pub fn save_task_scratchpad(
        &self,
        task_id: &str,
        goal: &str,
        completed_steps: &str,
        current_findings: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT OR REPLACE INTO task_scratchpad (task_id, goal, completed_steps, current_findings, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![task_id, goal, completed_steps, current_findings, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn save_secret(&self, secret_name: &str, protected_value: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let db_key = format!("secret:{secret_name}");
        conn.execute(
            "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![db_key, protected_value, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn load_secret(&self, secret_name: &str) -> Result<Option<String>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let db_key = format!("secret:{secret_name}");
        let mut stmt = conn.prepare("SELECT value_json FROM settings WHERE key = ?1")?;
        let mut rows = stmt.query(params![db_key])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn delete_secret(&self, secret_name: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let db_key = format!("secret:{secret_name}");
        conn.execute("DELETE FROM settings WHERE key = ?1", params![db_key])?;
        Ok(())
    }

    pub fn load_task_scratchpad(
        &self,
        task_id: &str,
    ) -> Result<Option<(String, String, String)>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT goal, completed_steps, current_findings FROM task_scratchpad WHERE task_id = ?1",
        )?;
        let mut rows = stmt.query(params![task_id])?;
        if let Some(r) = rows.next()? {
            Ok(Some((r.get(0)?, r.get(1)?, r.get(2)?)))
        } else {
            Ok(None)
        }
    }

    pub fn save_task_graph_checkpoint(
        &self,
        task_id: &str,
        revision: u64,
        graph_json: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT OR REPLACE INTO task_graph_checkpoints (task_id, revision, graph_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![task_id, revision as i64, graph_json, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn load_task_graph_checkpoint(
        &self,
        task_id: &str,
    ) -> Result<Option<(u64, String)>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT revision, graph_json FROM task_graph_checkpoints WHERE task_id = ?1",
        )?;
        let mut rows = stmt.query(params![task_id])?;
        if let Some(r) = rows.next()? {
            let rev: i64 = r.get(0)?;
            Ok(Some((rev.max(0) as u64, r.get(1)?)))
        } else {
            Ok(None)
        }
    }

    // =========================================================================
    // V6 W03 Persistent Operation Effect Journal (`logical_op_id` / `attempt_id`)
    // =========================================================================

    pub fn record_op_journal_transition(
        &self,
        rec: &OperationJournalRecord,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO operation_effect_journal
             (logical_op_id, attempt_id, run_id, goal_revision, operation_kind, destination_identity, payload_sha256, state, evidence, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT(logical_op_id) DO UPDATE SET
               attempt_id = excluded.attempt_id,
               goal_revision = excluded.goal_revision,
               state = excluded.state,
               evidence = excluded.evidence,
               updated_at = excluded.updated_at",
            params![
                rec.logical_op_id,
                rec.attempt_id,
                rec.run_id,
                rec.goal_revision as i64,
                rec.operation_kind,
                rec.destination_identity,
                rec.payload_sha256,
                rec.state.as_str(),
                rec.evidence,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn get_op_journal_record(
        &self,
        logical_op_id: &str,
    ) -> Result<Option<OperationJournalRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT logical_op_id, attempt_id, run_id, goal_revision, operation_kind, destination_identity, payload_sha256, state, evidence, created_at, updated_at
             FROM operation_effect_journal WHERE logical_op_id = ?1",
        )?;
        let mut rows = stmt.query(params![logical_op_id])?;
        if let Some(r) = rows.next()? {
            Ok(Some(OperationJournalRecord {
                logical_op_id: r.get(0)?,
                attempt_id: r.get(1)?,
                run_id: r.get(2)?,
                goal_revision: r.get::<_, i64>(3)?.max(0) as u64,
                operation_kind: r.get(4)?,
                destination_identity: r.get(5)?,
                payload_sha256: r.get(6)?,
                state: OperationJournalState::from_str_lossy(&r.get::<_, String>(7)?),
                evidence: r.get(8)?,
                created_at: r.get(9)?,
                updated_at: r.get(10)?,
            }))
        } else {
            Ok(None)
        }
    }

    /// List consequential operations that were `issued` or marked `unknown` (e.g., interrupted by
    /// crash or Stop mid-effect) so Neuro reconciles them before ever retrying (`W03` / `RECOVER-01`).
    pub fn list_uncertain_operations(&self) -> Result<Vec<OperationJournalRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT logical_op_id, attempt_id, run_id, goal_revision, operation_kind, destination_identity, payload_sha256, state, evidence, created_at, updated_at
             FROM operation_effect_journal
             WHERE state IN ('issued', 'unknown')
             ORDER BY updated_at DESC LIMIT 50",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(OperationJournalRecord {
                logical_op_id: r.get(0)?,
                attempt_id: r.get(1)?,
                run_id: r.get(2)?,
                goal_revision: r.get::<_, i64>(3)?.max(0) as u64,
                operation_kind: r.get(4)?,
                destination_identity: r.get(5)?,
                payload_sha256: r.get(6)?,
                state: OperationJournalState::from_str_lossy(&r.get::<_, String>(7)?),
                evidence: r.get(8)?,
                created_at: r.get(9)?,
                updated_at: r.get(10)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // =========================================================================
    // V6 W10 Scoped Revocable User Preferences (`PREF-01` / `PRIV-01`)
    // =========================================================================

    pub fn upsert_user_preference(
        &self,
        pref: &UserPreferenceRecord,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO user_preferences
             (pref_key, pref_value, scope, provenance, created_at, expires_at, revoked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
             ON CONFLICT(pref_key) DO UPDATE SET
               pref_value = excluded.pref_value,
               scope = excluded.scope,
               provenance = excluded.provenance,
               expires_at = excluded.expires_at,
               revoked = 0",
            params![
                pref.pref_key,
                pref.pref_value,
                pref.scope,
                pref.provenance,
                if pref.created_at.is_empty() { now } else { pref.created_at.clone() },
                pref.expires_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_active_user_preferences(&self) -> Result<Vec<UserPreferenceRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        let mut stmt = conn.prepare(
            "SELECT pref_key, pref_value, scope, provenance, created_at, expires_at, revoked
             FROM user_preferences
             WHERE revoked = 0 AND (expires_at IS NULL OR expires_at = '' OR expires_at > ?1)
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![now], |r| {
            Ok(UserPreferenceRecord {
                pref_key: r.get(0)?,
                pref_value: r.get(1)?,
                scope: r.get(2)?,
                provenance: r.get(3)?,
                created_at: r.get(4)?,
                expires_at: r.get(5)?,
                revoked: r.get::<_, i64>(6)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn revoke_user_preference(&self, pref_key: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n = conn.execute(
            "UPDATE user_preferences SET revoked = 1 WHERE pref_key = ?1",
            params![pref_key],
        )?;
        Ok(n > 0)
    }

    pub fn delete_user_preference(&self, pref_key: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n = conn.execute(
            "DELETE FROM user_preferences WHERE pref_key = ?1",
            params![pref_key],
        )?;
        Ok(n > 0)
    }

    pub fn clear_all_user_preferences(&self) -> Result<usize, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n = conn.execute("DELETE FROM user_preferences", [])?;
        Ok(n)
    }

    // =========================================================================
    // V6 Appendix A Conflict-Aware Undo Snapshots (`UNDO-01`)
    // =========================================================================

    pub fn save_undo_snapshot(&self, snap: &UndoSnapshotRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT OR REPLACE INTO undo_snapshots
             (undo_id, operation, source_path, target_path, source_sha256, target_sha256_after, created_at, undone)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                snap.undo_id,
                snap.operation,
                snap.source_path,
                snap.target_path,
                snap.source_sha256,
                snap.target_sha256_after,
                snap.created_at,
                if snap.undone { 1i64 } else { 0i64 },
            ],
        )?;
        Ok(())
    }

    pub fn load_undo_snapshot(
        &self,
        undo_id: &str,
    ) -> Result<Option<UndoSnapshotRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT undo_id, operation, source_path, target_path, source_sha256, target_sha256_after, created_at, undone
             FROM undo_snapshots WHERE undo_id = ?1",
        )?;
        let mut rows = stmt.query(params![undo_id])?;
        if let Some(r) = rows.next()? {
            Ok(Some(UndoSnapshotRecord {
                undo_id: r.get(0)?,
                operation: r.get(1)?,
                source_path: r.get(2)?,
                target_path: r.get(3)?,
                source_sha256: r.get(4)?,
                target_sha256_after: r.get(5)?,
                created_at: r.get(6)?,
                undone: r.get::<_, i64>(7)? != 0,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn mark_undo_snapshot_undone(&self, undo_id: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE undo_snapshots SET undone = 1 WHERE undo_id = ?1",
            params![undo_id],
        )?;
        Ok(())
    }

    // =========================================================================
    // Advanced Local AI Intelligence: Hybrid RAG & Controlled Experience Storage
    // =========================================================================

    pub fn exec_batch_raw(&self, sql: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch(sql)?;
        Ok(())
    }

    pub fn rag_get_doc_sha(&self, doc_id: &str) -> Result<Option<String>, String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare("SELECT sha256 FROM knowledge_docs WHERE doc_id = ?1")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query(params![doc_id]).map_err(|e| e.to_string())?;
        if let Some(r) = rows.next().map_err(|e| e.to_string())? {
            Ok(Some(r.get(0).map_err(|e| e.to_string())?))
        } else {
            Ok(None)
        }
    }

    pub fn rag_upsert_doc_with_chunks(
        &self,
        doc: &super::local_rag::KnowledgeDocument,
        chunks: &[(String, String, Option<String>, String, Vec<u8>, bool)],
    ) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR REPLACE INTO knowledge_docs
             (doc_id, path, title, source_kind, app_family, sha256, modified_at, chunk_count, injection_flagged)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                doc.doc_id,
                doc.path,
                doc.title,
                doc.source_kind,
                doc.app_family,
                doc.sha256,
                doc.modified_at,
                doc.chunk_count as i64,
                if doc.injection_flagged { 1i64 } else { 0i64 },
            ],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM knowledge_chunks WHERE doc_id = ?1",
            params![doc.doc_id],
        )
        .map_err(|e| e.to_string())?;
        for (cid, loc, heading, text, emb, flagged) in chunks {
            tx.execute(
                "INSERT INTO knowledge_chunks
                 (chunk_id, doc_id, location, heading, text, embedding_blob, injection_flagged)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    cid,
                    doc.doc_id,
                    loc,
                    heading,
                    text,
                    emb,
                    if *flagged { 1i64 } else { 0i64 },
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn rag_load_all_chunks(
        &self,
        filter: &super::local_rag::RetrievalFilter,
    ) -> Result<Vec<(super::local_rag::KnowledgeChunk, Vec<u8>)>, String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT c.chunk_id, c.doc_id, d.path, d.title, d.source_kind, d.app_family,
                        c.location, c.text, c.heading, d.modified_at, c.injection_flagged, c.embedding_blob
                 FROM knowledge_chunks c
                 JOIN knowledge_docs d ON d.doc_id = c.doc_id
                 LIMIT 2000",
            )
            .map_err(|e| e.to_string())?;
        let now = Utc::now();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    super::local_rag::KnowledgeChunk {
                        chunk_id: r.get(0)?,
                        doc_id: r.get(1)?,
                        source_path: r.get(2)?,
                        source_title: r.get(3)?,
                        source_kind: r.get(4)?,
                        app_family: r.get(5)?,
                        location: r.get(6)?,
                        text: r.get(7)?,
                        heading: r.get(8)?,
                        modified_at: r.get(9)?,
                        injection_flagged: r.get::<_, i64>(10)? != 0,
                    },
                    r.get::<_, Vec<u8>>(11)?,
                ))
            })
            .map_err(|e| e.to_string())?;

        let mut out = Vec::new();
        for row in rows.flatten() {
            let (chunk, emb) = row;
            if !filter.include_flagged && chunk.injection_flagged {
                continue;
            }
            if let Some(ref sk) = filter.source_kind {
                if !chunk.source_kind.eq_ignore_ascii_case(sk) {
                    continue;
                }
            }
            if let Some(ref af) = filter.app_family {
                if chunk
                    .app_family
                    .as_deref()
                    .is_none_or(|c| !c.eq_ignore_ascii_case(af))
                {
                    continue;
                }
            }
            if let Some(max_days) = filter.max_age_days {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&chunk.modified_at) {
                    let age = now.signed_duration_since(dt.with_timezone(&Utc)).num_days();
                    if age > max_days {
                        continue;
                    }
                }
            }
            out.push((chunk, emb));
        }
        Ok(out)
    }

    pub fn rag_prune_missing_file_docs(
        &self,
        dir_prefix: &str,
        live_paths: &std::collections::HashSet<String>,
    ) -> Result<usize, String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let prefix_low = dir_prefix.to_lowercase();
        let mut stmt = conn
            .prepare("SELECT doc_id, path FROM knowledge_docs WHERE path NOT LIKE 'virtual://%'")
            .map_err(|e| e.to_string())?;
        let to_remove: Vec<String> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|(id, p)| {
                let p_low = p.to_lowercase();
                if p_low.starts_with(&prefix_low) && !live_paths.contains(&p) {
                    Some(id)
                } else {
                    None
                }
            })
            .collect();
        drop(stmt);
        let mut removed = 0usize;
        for id in to_remove {
            let _ = conn.execute("DELETE FROM knowledge_chunks WHERE doc_id = ?1", params![id]);
            removed += conn
                .execute("DELETE FROM knowledge_docs WHERE doc_id = ?1", params![id])
                .unwrap_or(0);
        }
        Ok(removed)
    }

    pub fn rag_stats(&self) -> Result<(usize, usize), String> {
        let _ = super::local_rag::ensure_rag_tables(self);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let docs: i64 = conn
            .query_row("SELECT COUNT(*) FROM knowledge_docs", [], |r| r.get(0))
            .unwrap_or(0);
        let chunks: i64 = conn
            .query_row("SELECT COUNT(*) FROM knowledge_chunks", [], |r| r.get(0))
            .unwrap_or(0);
        Ok((docs.max(0) as usize, chunks.max(0) as usize))
    }

    pub fn rag_clear_all(&self) -> Result<usize, String> {
        let _ = super::local_rag::ensure_rag_tables(self);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute("DELETE FROM knowledge_chunks", []);
        let n = conn
            .execute("DELETE FROM knowledge_docs", [])
            .map_err(|e| e.to_string())?;
        Ok(n)
    }

    pub fn insert_task_experience(
        &self,
        rec: &super::experience_loop::TaskExperienceRecord,
    ) -> Result<(), String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT OR REPLACE INTO task_experiences
             (experience_id, run_id, redacted_request, task_kind, app_family, strategy,
              verified_success, failure_kind, recovery_strategy, predicted_confidence,
              duration_ms, actions_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                rec.experience_id,
                rec.run_id,
                rec.redacted_request,
                rec.task_kind,
                rec.app_family,
                rec.strategy,
                if rec.verified_success { 1i64 } else { 0i64 },
                rec.failure_kind,
                rec.recovery_strategy,
                rec.predicted_confidence as f64,
                rec.duration_ms as i64,
                rec.actions_count as i64,
                rec.created_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        // Keep bounded history of freshest 1000 experiences
        let _ = conn.execute(
            "DELETE FROM task_experiences WHERE experience_id NOT IN (
                SELECT experience_id FROM task_experiences ORDER BY created_at DESC LIMIT 1000
             )",
            [],
        );
        Ok(())
    }

    pub fn list_task_experiences(
        &self,
        limit: usize,
    ) -> Result<Vec<super::experience_loop::TaskExperienceRecord>, String> {
        super::experience_loop::ensure_experience_tables(self)?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT experience_id, run_id, redacted_request, task_kind, app_family, strategy,
                        verified_success, failure_kind, recovery_strategy, predicted_confidence,
                        duration_ms, actions_count, created_at
                 FROM task_experiences
                 ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(super::experience_loop::TaskExperienceRecord {
                    experience_id: r.get(0)?,
                    run_id: r.get(1)?,
                    redacted_request: r.get(2)?,
                    task_kind: r.get(3)?,
                    app_family: r.get(4)?,
                    strategy: r.get(5)?,
                    verified_success: r.get::<_, i64>(6)? != 0,
                    failure_kind: r.get(7)?,
                    recovery_strategy: r.get(8)?,
                    predicted_confidence: r.get::<_, f64>(9)? as f32,
                    duration_ms: r.get::<_, i64>(10)? as u64,
                    actions_count: r.get::<_, i64>(11)? as usize,
                    created_at: r.get(12)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            out.push(row);
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationJournalState {
    Proposed,
    Authorized,
    Issued,
    Observed,
    Unknown,
    Cancelled,
}

impl OperationJournalState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Authorized => "authorized",
            Self::Issued => "issued",
            Self::Observed => "observed",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "proposed" => Self::Proposed,
            "authorized" => Self::Authorized,
            "issued" => Self::Issued,
            "observed" => Self::Observed,
            "cancelled" => Self::Cancelled,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationJournalRecord {
    pub logical_op_id: String,
    pub attempt_id: String,
    pub run_id: String,
    pub goal_revision: u64,
    pub operation_kind: String,
    pub destination_identity: String,
    pub payload_sha256: String,
    pub state: OperationJournalState,
    pub evidence: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPreferenceRecord {
    pub pref_key: String,
    pub pref_value: String,
    pub scope: String,
    pub provenance: String,
    pub created_at: String,
    pub expires_at: Option<String>,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UndoSnapshotRecord {
    pub undo_id: String,
    pub operation: String,
    pub source_path: String,
    pub target_path: String,
    pub source_sha256: String,
    pub target_sha256_after: String,
    pub created_at: String,
    pub undone: bool,
}
