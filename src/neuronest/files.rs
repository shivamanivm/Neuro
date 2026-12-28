//! Safe local file management with approved folder scopes, strict Windows filename validation,
//! symlink traversal protection, pre-mutation durable SQLite journals, conflict-safe atomic
//! no-replace undo (preserving both versions on conflict and pre-existing folders), Recycle Bin
//! deletion, and complete structured query reports.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use super::storage::{FileJournalRecord, LocalStore, UndoRecord};

#[derive(Debug, Error)]
pub enum FileError {
    #[error("path '{0}' is outside approved folders")]
    OutsideApprovedScope(String),
    #[error("path traversal or unsafe symlink rejected: {0}")]
    UnsafePath(String),
    #[error("invalid or reserved filename rejected without rewriting: {0}")]
    InvalidName(String),
    #[error("ambiguous approved folder scope: {0}")]
    AmbiguousScope(String),
    #[error("target already exists: {0}")]
    Collision(String),
    #[error("undo conflict preserved both versions: {0}")]
    UndoConflict(String),
    #[error("undo record not found or already applied: {0}")]
    UndoUnavailable(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("trash error: {0}")]
    Trash(String),
    #[error("storage error: {0}")]
    Storage(#[from] super::storage::StorageError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntryInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub category: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePropertiesInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub human_size: String,
    pub extension: String,
    pub category: String,
    pub readonly: bool,
    pub created_rfc3339: Option<String>,
    pub modified_rfc3339: Option<String>,
    pub child_count: Option<usize>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ZipJournalPayload {
    archive_path: String,
    target_dir: Option<String>,
    extracted_files: Vec<(String, String)>,
    created_dirs: Vec<String>,
    archive_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizePlanItem {
    pub source: String,
    pub destination: String,
    pub category: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub sha256: String,
    pub size_bytes: u64,
    pub paths: Vec<String>,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateReport {
    pub groups: Vec<DuplicateGroup>,
    pub savings_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MoveJournalItem {
    original_path: String,
    moved_path: String,
    sha256: Option<String>,
    /// `planned` | `committed` | `restored` | `conflict` | `skipped`
    status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BatchJournalPayload {
    items: Vec<MoveJournalItem>,
    /// Only directories newly created by THIS operation — pre-existing folders are never listed here.
    created_dirs: Vec<String>,
    skipped_collisions: Vec<String>,
}

/// Strictly validate a single file/folder name for Windows & cross-platform safety without
/// silently rewriting the user's literal string (fixes F33 / Case 73 / Case 61).
pub fn validate_entry_name(name: &str) -> Result<&str, FileError> {
    if name.is_empty() || name.trim().is_empty() {
        return Err(FileError::InvalidName("name cannot be empty".to_string()));
    }
    if name == "." || name == ".." || name.contains("..") {
        return Err(FileError::InvalidName(name.to_string()));
    }
    // Reject path separators, control chars, and Windows invalid filename characters
    if name.chars().any(|c| {
        c.is_control()
            || matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        return Err(FileError::InvalidName(name.to_string()));
    }
    // Windows silently strips trailing dots and spaces, creating unresettable or ambiguous entries
    if name.ends_with('.') || name.ends_with(' ') || name.starts_with(' ') {
        return Err(FileError::InvalidName(format!(
            "'{name}' has a trailing dot or leading/trailing space disallowed on Windows"
        )));
    }
    // Reject Windows reserved device names (CON, PRN, AUX, NUL, COM1-9, LPT1-9)
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        return Err(FileError::InvalidName(format!(
            "'{name}' is a Windows reserved device name"
        )));
    }
    Ok(name)
}

/// Resolve explicit approved root(s) by directory basename (`Alpha`, `Beta`, `both`), or return
/// `AmbiguousScope` when multiple approved roots exist and none was explicitly specified.
pub fn resolve_approved_roots(
    root_hint: Option<&str>,
    approved_roots: &[PathBuf],
    allow_default_single: bool,
) -> Result<Vec<PathBuf>, FileError> {
    if approved_roots.is_empty() {
        return Err(FileError::OutsideApprovedScope(
            "no approved folders configured".to_string(),
        ));
    }
    if let Some(hint) = root_hint.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let low = hint.to_lowercase();
        if low == "both" || low == "all" {
            return Ok(approved_roots.to_vec());
        }
        let mut matched = Vec::new();
        for r in approved_roots {
            let base = r
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            let full = r.to_string_lossy().to_lowercase();
            if base == low || full == low {
                matched.push(r.clone());
            }
        }
        if !matched.is_empty() {
            return Ok(matched);
        }
        return Err(FileError::OutsideApprovedScope(format!(
            "no approved folder matched '{hint}'"
        )));
    }
    if approved_roots.len() == 1 || allow_default_single {
        return Ok(vec![approved_roots[0].clone()]);
    }
    let names: Vec<String> = approved_roots
        .iter()
        .map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("root")
                .to_string()
        })
        .collect();
    Err(FileError::AmbiguousScope(format!(
        "multiple approved folders available ({}); please specify which folder",
        names.join(", ")
    )))
}

/// Validate that `candidate` is strictly inside one of `approved_roots`,
/// rejecting `..` traversal and symlink escapes.
pub fn validate_scoped_path(
    candidate: &Path,
    approved_roots: &[PathBuf],
) -> Result<PathBuf, FileError> {
    if approved_roots.is_empty() {
        return Err(FileError::OutsideApprovedScope(
            candidate.to_string_lossy().to_string(),
        ));
    }

    for comp in candidate.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(FileError::UnsafePath(
                candidate.to_string_lossy().to_string(),
            ));
        }
    }

    let mut cur = Some(candidate);
    while let Some(p) = cur {
        if let Ok(meta) = fs::symlink_metadata(p) {
            if meta.file_type().is_symlink() {
                return Err(FileError::UnsafePath(p.to_string_lossy().to_string()));
            }
        }
        cur = p.parent();
    }

    let resolved = if candidate.exists() {
        fs::canonicalize(candidate)?
    } else {
        let parent = candidate.parent().ok_or_else(|| {
            FileError::UnsafePath(candidate.to_string_lossy().to_string())
        })?;
        let file_name = candidate.file_name().ok_or_else(|| {
            FileError::UnsafePath(candidate.to_string_lossy().to_string())
        })?;
        if let Some(name_str) = file_name.to_str() {
            validate_entry_name(name_str)?;
        }
        let canon_parent = fs::canonicalize(parent)?;
        canon_parent.join(file_name)
    };

    for root in approved_roots {
        if let Ok(canon_root) = fs::canonicalize(root) {
            if resolved.starts_with(&canon_root) {
                return Ok(resolved);
            }
        }
    }

    Err(FileError::OutsideApprovedScope(
        candidate.to_string_lossy().to_string(),
    ))
}

fn sha256_path(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    sha256_file_hex(path).ok()
}

/// Atomic rename that NEVER overwrites an existing destination file (fixes F1 on Windows & Unix).
fn rename_no_replace(src: &Path, dst: &Path) -> Result<(), FileError> {
    if dst.exists() {
        return Err(FileError::UndoConflict(format!(
            "destination '{}' already exists; preserved both '{}' and '{}'",
            dst.display(),
            dst.display(),
            src.display()
        )));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(existing: *const u16, new_name: *const u16, flags: u32) -> i32;
        }
        let s: Vec<u16> = src
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let d: Vec<u16> = dst
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // flags = 0 (strictly NO MOVEFILE_REPLACE_EXISTING!)
        let ok = unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), 0) };
        if ok != 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::AlreadyExists || dst.exists() {
            return Err(FileError::UndoConflict(format!(
                "destination '{}' already exists; preserved both '{}' and '{}'",
                dst.display(),
                dst.display(),
                src.display()
            )));
        }
        return Err(FileError::Io(err));
    }
    #[cfg(not(target_os = "windows"))]
    {
        if dst.exists() {
            return Err(FileError::UndoConflict(format!(
                "destination '{}' already exists; preserved both '{}' and '{}'",
                dst.display(),
                dst.display(),
                src.display()
            )));
        }
        fs::rename(src, dst)?;
        Ok(())
    }
}

pub fn categorize_extension(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" => "Documents",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" => "Images",
        "mp4" | "mkv" | "mov" | "avi" | "webm" => "Videos",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => "Audio",
        "zip" | "tar" | "gz" | "7z" | "rar" => "Archives",
        "rs" | "ts" | "tsx" | "js" | "py" | "json" | "toml" | "yaml" | "yml" | "html" | "css" => {
            "Code"
        }
        "csv" | "xlsx" | "xls" | "ods" => "Spreadsheets",
        _ => "Other",
    }
}

pub fn list_directory(
    dir: &Path,
    approved_roots: &[PathBuf],
) -> Result<Vec<FileEntryInfo>, FileError> {
    list_directory_filtered(dir, approved_roots, false, None)
}

pub fn list_directory_filtered(
    dir: &Path,
    approved_roots: &[PathBuf],
    recursive: bool,
    ext_filter: Option<&str>,
) -> Result<Vec<FileEntryInfo>, FileError> {
    let safe_dir = validate_scoped_path(dir, approved_roots)?;
    let ext_needle = ext_filter.map(|e| e.trim_start_matches('.').to_lowercase());
    let mut entries = Vec::new();
    let mut stack = vec![safe_dir.clone()];
    let mut visited = 0usize;

    while let Some(current) = stack.pop() {
        if visited >= 1000 {
            break;
        }
        for item in fs::read_dir(&current)? {
            visited += 1;
            let item = item?;
            let p = item.path();
            if fs::symlink_metadata(&p)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                continue;
            }
            let meta = item.metadata()?;
            let is_dir = meta.is_dir();
            if recursive && is_dir {
                stack.push(p.clone());
            }
            if let Some(ref ext_req) = ext_needle {
                if is_dir {
                    continue;
                }
                let actual_ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if &actual_ext != ext_req {
                    continue;
                }
            }
            let rel_name = p
                .strip_prefix(&safe_dir)
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| item.file_name().to_string_lossy().to_string());
            entries.push(FileEntryInfo {
                name: rel_name,
                path: p.to_string_lossy().to_string(),
                is_dir,
                size_bytes: meta.len(),
                category: if is_dir {
                    "Folder".to_string()
                } else {
                    categorize_extension(&p).to_string()
                },
            });
        }
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Ok(entries)
}

pub fn create_folder(
    dir: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<(PathBuf, String), FileError> {
    let safe_path = validate_scoped_path(dir, approved_roots)?;
    if safe_path.exists() {
        return Err(FileError::Collision(
            safe_path.to_string_lossy().to_string(),
        ));
    }

    let undo_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    // Persist durable pre-mutation journal BEFORE disk write (F3)
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "create_dir".to_string(),
        status: "planned".to_string(),
        root_path: safe_path.to_string_lossy().to_string(),
        payload_json: serde_json::json!({ "created_dir": safe_path.to_string_lossy() }).to_string(),
        created_at: now.clone(),
        updated_at: now.clone(),
    })?;

    if let Err(io_err) = fs::create_dir(&safe_path) {
        let _ = store.save_file_journal(&FileJournalRecord {
            id: undo_id,
            run_id: None,
            operation: "create_dir".to_string(),
            status: "failed".to_string(),
            root_path: safe_path.to_string_lossy().to_string(),
            payload_json: serde_json::json!({ "error": io_err.to_string() }).to_string(),
            created_at: now,
            updated_at: Utc::now().to_rfc3339(),
        });
        return Err(FileError::Io(io_err));
    }

    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "create_dir".to_string(),
        status: "committed".to_string(),
        root_path: safe_path.to_string_lossy().to_string(),
        payload_json: serde_json::json!({ "created_dir": safe_path.to_string_lossy() }).to_string(),
        created_at: now.clone(),
        updated_at: Utc::now().to_rfc3339(),
    })?;
    store.save_undo_record(&UndoRecord {
        id: undo_id.clone(),
        operation: "create_dir".to_string(),
        source_path: safe_path.to_string_lossy().to_string(),
        target_path: None,
        created_at: now,
        undone: false,
    })?;
    Ok((safe_path, undo_id))
}

pub fn move_or_rename(
    src: &Path,
    dst: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<String, FileError> {
    let safe_src = validate_scoped_path(src, approved_roots)?;
    let safe_dst = resolve_destination(dst, approved_roots)?;
    if safe_src.is_dir() && safe_dst.starts_with(&safe_src) {
        return Err(FileError::UnsafePath("Cannot move a directory inside itself".into()));
    }
    if safe_dst.exists() {
        return Err(FileError::Collision(
            safe_dst.to_string_lossy().to_string(),
        ));
    }
    let src_hash = Some(if safe_src.is_dir() {
        folder_digest(&safe_src, None)?
    } else {
        sha256_file_hex(&safe_src)?
    });
    let undo_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let planned_payload = MoveJournalItem {
        original_path: safe_src.to_string_lossy().to_string(),
        moved_path: safe_dst.to_string_lossy().to_string(),
        sha256: src_hash.clone(),
        status: "planned".to_string(),
    };

    // Persist pre-mutation intent journal BEFORE disk rename (F3)
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "move".to_string(),
        status: "planned".to_string(),
        root_path: safe_src.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&planned_payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: now.clone(),
    })?;

    let safe_dst = prepare_destination(&safe_dst, approved_roots)?;
    if let Err(e) = rename_no_replace(&safe_src, &safe_dst) {
        let _ = store.save_file_journal(&FileJournalRecord {
            id: undo_id,
            run_id: None,
            operation: "move".to_string(),
            status: "failed".to_string(),
            root_path: safe_src.to_string_lossy().to_string(),
            payload_json: serde_json::to_string(&planned_payload).unwrap_or_default(),
            created_at: now,
            updated_at: Utc::now().to_rfc3339(),
        });
        return Err(e);
    }

    let committed = MoveJournalItem {
        status: "committed".to_string(),
        ..planned_payload
    };
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "move".to_string(),
        status: "committed".to_string(),
        root_path: safe_src.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&committed).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: Utc::now().to_rfc3339(),
    })?;
    store.save_undo_record(&UndoRecord {
        id: undo_id.clone(),
        operation: "move".to_string(),
        source_path: safe_src.to_string_lossy().to_string(),
        target_path: Some(safe_dst.to_string_lossy().to_string()),
        created_at: now,
        undone: false,
    })?;
    Ok(undo_id)
}

// Keep incomplete output private until the stream and its digest are complete.
fn stage_output(dst: &Path) -> Result<tempfile::NamedTempFile, FileError> {
    let dir = dst.parent().ok_or_else(|| FileError::UnsafePath(dst.display().to_string()))?;
    Ok(tempfile::NamedTempFile::new_in(dir)?)
}

fn publish_output(file: tempfile::NamedTempFile, dst: &Path) -> Result<(), FileError> {
    file.as_file().sync_all()?;
    file.persist_noclobber(dst).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            FileError::Collision(dst.display().to_string())
        } else {
            FileError::Io(e.error)
        }
    })?;
    Ok(())
}

// Digest relative names, entry kinds and file content in stable order.
// An added file or empty directory must also invalidate a folder undo.
fn folder_digest(root: &Path, copy_to: Option<&Path>) -> Result<String, FileError> {
    let mut hash = Sha256::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let mut entries = fs::read_dir(&dir)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();
        for path in entries {
            let meta = fs::symlink_metadata(&path)?;
            #[cfg(windows)]
            if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                return Err(FileError::UnsafePath(path.display().to_string()));
            }
            if !(meta.is_file() || meta.is_dir()) {
                return Err(FileError::UnsafePath(path.display().to_string()));
            }
            let relative = path.strip_prefix(root)
                .map_err(|_| FileError::UnsafePath(path.display().to_string()))?;
            let name = relative.as_os_str().as_encoded_bytes();
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
            hash.update([u8::from(meta.is_dir())]);
            if meta.is_dir() {
                if let Some(dst) = copy_to {
                    fs::create_dir(dst.join(relative))?;
                }
                pending.push(path);
            } else {
                hash.update(sha256_file_hex(&path)?.as_bytes());
                if let Some(dst) = copy_to {
                    let mut output = fs::File::create_new(dst.join(relative))?;
                    std::io::copy(&mut fs::File::open(path)?, &mut output)?;
                    output.sync_all()?;
                }
            }
        }
    }
    Ok(format!("tree:{:x}", hash.finalize()))
}

fn matches_recorded_content(path: &Path, digest: Option<&str>) -> bool {
    digest.is_some_and(|expected| {
        if expected.starts_with("tree:") && path.is_dir() {
            folder_digest(path, None).as_deref().ok() == Some(expected)
        } else {
            sha256_path(path).as_deref() == Some(expected)
        }
    })
}

pub fn copy_file_safe(
    src: &Path,
    dst: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<String, FileError> {
    copy_item(src, dst, approved_roots, store, false)
}

pub fn copy_folder_safe(
    src: &Path,
    dst: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<String, FileError> {
    copy_item(src, dst, approved_roots, store, true)
}

fn copy_item(
    src: &Path,
    dst: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
    folder: bool,
) -> Result<String, FileError> {
    let safe_src = validate_scoped_path(src, approved_roots)?;
    let safe_dst = resolve_destination(dst, approved_roots)?;
    if safe_dst.exists() {
        return Err(FileError::Collision(safe_dst.display().to_string()));
    }
    if (folder && (!safe_src.is_dir() || safe_dst.starts_with(&safe_src)))
        || (!folder && !safe_src.is_file())
    {
        return Err(FileError::UnsafePath("Wrong source type or recursive copy".into()));
    }
    let src_hash = if folder { None } else { Some(sha256_file_hex(&safe_src)?) };
    let undo_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let planned = MoveJournalItem {
        original_path: safe_src.to_string_lossy().to_string(),
        moved_path: safe_dst.to_string_lossy().to_string(),
        sha256: src_hash,
        status: "planned".to_string(),
    };
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "copy".to_string(),
        status: "planned".to_string(),
        root_path: safe_src.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&planned).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: now.clone(),
    })?;

    let safe_dst = prepare_destination(&safe_dst, approved_roots)?;
    let mut planned = planned;
    if folder {
        let staged = tempfile::tempdir_in(safe_dst.parent().ok_or_else(|| {
            FileError::UnsafePath(safe_dst.display().to_string())
        })?)?;
        let expected = folder_digest(&safe_src, Some(staged.path()))?;
        if folder_digest(staged.path(), None)? != expected {
            return Err(FileError::Io(std::io::Error::other("folder verification failed")));
        }
        planned.sha256 = Some(expected);
        rename_no_replace(staged.path(), &safe_dst)?;
        let _ = staged.keep();
    } else {
        let mut staged = stage_output(&safe_dst)?;
        let mut source = fs::File::open(&safe_src)?;
        std::io::copy(&mut source, &mut staged)?;
        if Some(sha256_file_hex(staged.path())?) != planned.sha256 {
            return Err(FileError::Io(std::io::Error::other("copy failed content verification")));
        }
        staged.as_file().set_permissions(source.metadata()?.permissions())?;
        publish_output(staged, &safe_dst)?;
    }

    let committed = MoveJournalItem {
        status: "committed".to_string(),
        ..planned
    };
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "copy".to_string(),
        status: "committed".to_string(),
        root_path: safe_src.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&committed).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: Utc::now().to_rfc3339(),
    })?;
    store.save_undo_record(&UndoRecord {
        id: undo_id.clone(),
        operation: "copy".to_string(),
        source_path: safe_src.to_string_lossy().to_string(),
        target_path: Some(safe_dst.to_string_lossy().to_string()),
        created_at: now,
        undone: false,
    })?;
    Ok(undo_id)
}

/// Move a file to the OS Recycle Bin / Trash (never permanent deletion).
pub fn trash_file_safe(path: &Path, approved_roots: &[PathBuf]) -> Result<(), FileError> {
    let safe = validate_scoped_path(path, approved_roots)?;
    trash::delete(&safe).map_err(|e| FileError::Trash(e.to_string()))
}

pub fn format_human_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB ({bytes} bytes)", b / GB)
    } else if b >= MB {
        format!("{:.2} MB ({bytes} bytes)", b / MB)
    } else if b >= KB {
        format!("{:.1} KB ({bytes} bytes)", b / KB)
    } else {
        format!("{bytes} bytes")
    }
}

/// Resolve a user/model-supplied filename, relative subpath, or full path strictly inside
/// `approved_roots` (never escaping via `..` or symlinks).
pub fn resolve_scoped_item_path(
    raw: &str,
    root_hint: Option<&str>,
    approved_roots: &[PathBuf],
    must_exist: bool,
) -> Result<PathBuf, FileError> {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\''));
    if trimmed.is_empty() {
        return Err(FileError::InvalidName("path cannot be empty".to_string()));
    }
    let raw_path = PathBuf::from(trimmed);
    for comp in raw_path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(FileError::UnsafePath(trimmed.to_string()));
        }
    }

    if raw_path.is_absolute() {
        if !must_exist {
            return resolve_destination(&raw_path, approved_roots);
        }
        let validated = validate_scoped_path(&raw_path, approved_roots)?;
        if must_exist && !validated.exists() {
            return Err(FileError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("'{}' does not exist", validated.display()),
            )));
        }
        return Ok(validated);
    }

    let roots = match resolve_approved_roots(root_hint, approved_roots, !must_exist) {
        Ok(r) => r,
        Err(FileError::AmbiguousScope(_)) if must_exist => approved_roots.to_vec(),
        Err(e) => return Err(e),
    };

    if must_exist {
        for r in &roots {
            let candidate = r.join(&raw_path);
            if candidate.exists() {
                return validate_scoped_path(&candidate, approved_roots);
            }
        }
        // Fallback: exact case-insensitive filename search inside approved roots
        let target_low = trimmed.to_lowercase();
        let mut matches_found = Vec::new();
        for r in &roots {
            if let Ok(found) = search_files(r, trimmed, approved_roots) {
                for f in found {
                    let p = PathBuf::from(&f.path);
                    let fname_low = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    if fname_low == target_low || f.name.to_lowercase() == target_low {
                        matches_found.push(p);
                    }
                }
            }
        }
        matches_found.sort();
        matches_found.dedup();
        if matches_found.len() == 1 {
            return validate_scoped_path(&matches_found[0], approved_roots);
        }
        if matches_found.len() > 1 {
            return Err(FileError::AmbiguousScope(format!(
                "Multiple items matched '{trimmed}' across approved folders; specify subfolder or root"
            )));
        }
        return Err(FileError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("No approved file or folder named '{trimmed}' was found"),
        )));
    }

    let base_root = &roots[0];
    let candidate = base_root.join(&raw_path);
    resolve_destination(&candidate, approved_roots)
}

// Planning and permission checks must not create directories. Canonicalize
// the nearest existing ancestor, then validate every missing component.
fn resolve_destination(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, FileError> {
    let mut ancestor = path;
    let mut tail = Vec::new();
    while !ancestor.try_exists()? {
        let name = ancestor.file_name().and_then(|n| n.to_str())
            .ok_or_else(|| FileError::InvalidName(path.display().to_string()))?;
        tail.push(validate_entry_name(name)?);
        ancestor = ancestor.parent().ok_or_else(|| FileError::UnsafePath(path.display().to_string()))?;
    }
    let mut resolved = validate_scoped_path(ancestor, roots)?;
    resolved.extend(tail.into_iter().rev());
    Ok(resolved)
}

// Only called by authorized mutation handlers.
fn prepare_destination(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, FileError> {
    let resolved = resolve_destination(path, roots)?;
    if !resolved.exists() {
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent)?;
        }
    }
    validate_scoped_path(&resolved, roots)
}

/// Inspect file or folder metadata (size, timestamps, read-only attribute, child count, SHA-256)
/// strictly inside `approved_roots`.
pub fn inspect_file_properties(
    path: &Path,
    approved_roots: &[PathBuf],
) -> Result<FilePropertiesInfo, FileError> {
    let safe = validate_scoped_path(path, approved_roots)?;
    let meta = fs::metadata(&safe)?;
    let is_dir = meta.is_dir();
    let name = safe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let extension = if is_dir {
        String::new()
    } else {
        safe.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase()
    };
    let (size_bytes, child_count) = if is_dir {
        let mut total = 0u64;
        let mut count = 0usize;
        if let Ok(rd) = fs::read_dir(&safe) {
            for entry in rd.flatten() {
                count += 1;
                if let Ok(m) = entry.metadata() {
                    if m.is_file() {
                        total = total.saturating_add(m.len());
                    }
                }
            }
        }
        (total, Some(count))
    } else {
        (meta.len(), None)
    };
    let to_iso = |st: std::io::Result<std::time::SystemTime>| -> Option<String> {
        st.ok().map(|t| {
            let dt: chrono::DateTime<Utc> = t.into();
            dt.to_rfc3339()
        })
    };
    let sha256 = if !is_dir && size_bytes <= 128 * 1024 * 1024 {
        sha256_path(&safe)
    } else {
        None
    };
    Ok(FilePropertiesInfo {
        name,
        path: safe.to_string_lossy().to_string(),
        is_dir,
        size_bytes,
        human_size: format_human_bytes(size_bytes),
        extension,
        category: if is_dir {
            "Folder".to_string()
        } else {
            categorize_extension(&safe).to_string()
        },
        readonly: meta.permissions().readonly(),
        created_rfc3339: to_iso(meta.created()),
        modified_rfc3339: to_iso(meta.modified()),
        child_count,
        sha256,
    })
}

/// Safely extract a `.zip` archive strictly inside `approved_roots`, enforcing:
/// - Zip-Slip traversal protection (`entry.enclosed_name()` + `validate_scoped_path`)
/// - Symlink entry rejection
/// - Zip-bomb caps (`<= 4,000` entries and `<= 512 MiB` uncompressed bytes)
/// - No silent file overwrite (`FileError::Collision`)
/// - Durable pre-mutation SQLite journal + conflict-safe Undo!
pub fn extract_zip_safe(
    zip_path: &Path,
    dest_dir: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<(usize, PathBuf, String), FileError> {
    const MAX_ZIP_ENTRIES: usize = 4_000;
    const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

    let safe_zip = validate_scoped_path(zip_path, approved_roots)?;
    if !safe_zip.is_file() {
        return Err(FileError::InvalidName(format!(
            "'{}' is not a regular ZIP file",
            safe_zip.display()
        )));
    }

    let mut created_dirs: Vec<String> = Vec::new();
    let safe_dest = if dest_dir.exists() {
        let d = validate_scoped_path(dest_dir, approved_roots)?;
        if !d.is_dir() {
            return Err(FileError::Collision(d.to_string_lossy().to_string()));
        }
        d
    } else {
        let validated = prepare_destination(dest_dir, approved_roots)?;
        fs::create_dir_all(&validated)?;
        let canon = fs::canonicalize(&validated)?;
        created_dirs.push(canon.to_string_lossy().to_string());
        canon
    };

    let file = fs::File::open(&safe_zip)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| {
        FileError::InvalidName(format!("Invalid or corrupted ZIP archive '{}': {e}", safe_zip.display()))
    })?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(FileError::UnsafePath(format!(
            "ZIP archive has {} entries (exceeds safety limit of {MAX_ZIP_ENTRIES})",
            archive.len()
        )));
    }

    // Pre-scan all entries BEFORE extracting a single byte so Zip-Slip, symlinks, bombs, or collisions abort cleanly!
    let mut total_uncompressed = 0u64;
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|e| {
            FileError::InvalidName(format!("ZIP read error at entry {idx}: {e}"))
        })?;
        if entry.is_symlink() {
            return Err(FileError::UnsafePath(format!(
                "ZIP archive contains symlink entry '{}'",
                entry.name()
            )));
        }
        let Some(rel) = entry.enclosed_name() else {
            return Err(FileError::UnsafePath(format!(
                "ZIP archive entry '{}' attempted path traversal (Zip-Slip blocked)",
                entry.name()
            )));
        };
        for comp in rel.components() {
            if let Component::Normal(os) = comp {
                if let Some(s) = os.to_str() {
                    validate_entry_name(s)?;
                }
            }
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_UNCOMPRESSED_BYTES {
            return Err(FileError::UnsafePath(format!(
                "ZIP uncompressed size exceeds 512 MiB safety cap"
            )));
        }
        let out_path = safe_dest.join(&rel);
        if entry.is_file() && out_path.exists() {
            return Err(FileError::Collision(out_path.to_string_lossy().to_string()));
        }
    }

    let undo_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let mut payload = ZipJournalPayload {
        archive_path: safe_zip.to_string_lossy().to_string(),
        target_dir: Some(safe_dest.to_string_lossy().to_string()),
        extracted_files: Vec::new(),
        created_dirs,
        archive_sha256: None,
    };

    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "extract_zip".to_string(),
        status: "planned".to_string(),
        root_path: safe_dest.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: now.clone(),
    })?;

    let mut extracted_count = 0usize;
    let mut bytes_written = 0u64;
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| {
            FileError::InvalidName(format!("ZIP read error at entry {idx}: {e}"))
        })?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(FileError::UnsafePath("Zip-Slip entry blocked".to_string()));
        };
        let out_path = safe_dest.join(&rel);
        if entry.is_dir() {
            if !out_path.exists() {
                fs::create_dir_all(&out_path)?;
                let canon_d = validate_scoped_path(&out_path, approved_roots)?;
                let ds = canon_d.to_string_lossy().to_string();
                if !payload.created_dirs.contains(&ds) {
                    payload.created_dirs.push(ds);
                }
            }
            continue;
        }
        if let Some(parent) = out_path.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent)?;
                let canon_p = validate_scoped_path(parent, approved_roots)?;
                let ps = canon_p.to_string_lossy().to_string();
                if !payload.created_dirs.contains(&ps) {
                    payload.created_dirs.push(ps);
                }
            }
        }
        let valid_out = validate_scoped_path(&out_path, approved_roots)?;
        let mut outfile = stage_output(&valid_out)?;
        let remaining = MAX_UNCOMPRESSED_BYTES - bytes_written;
        let mut limited = std::io::Read::take(&mut entry, remaining + 1);
        let copied = std::io::copy(&mut limited, &mut outfile)?;
        if copied > remaining {
            return Err(FileError::UnsafePath(
                "ZIP extraction exceeded 512 MiB runtime stream cap".to_string(),
            ));
        }
        bytes_written += copied;
        let file_sha = sha256_file_hex(outfile.path())?;
        publish_output(outfile, &valid_out)?;
        payload
            .extracted_files
            .push((valid_out.to_string_lossy().to_string(), file_sha));
        extracted_count += 1;
    }

    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "extract_zip".to_string(),
        status: "committed".to_string(),
        root_path: safe_dest.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: Utc::now().to_rfc3339(),
    })?;
    store.save_undo_record(&UndoRecord {
        id: undo_id.clone(),
        operation: "extract_zip".to_string(),
        source_path: safe_zip.to_string_lossy().to_string(),
        target_path: Some(safe_dest.to_string_lossy().to_string()),
        created_at: now,
        undone: false,
    })?;

    Ok((extracted_count, safe_dest, undo_id))
}

/// Compress an approved file or directory into a `.zip` archive strictly inside `approved_roots`,
/// skipping symlinks, refusing overwrites or self-inclusion, and recording a durable Undo journal.
pub fn compress_to_zip_safe(
    src_path: &Path,
    zip_dest: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<(usize, u64, String), FileError> {
    let safe_src = validate_scoped_path(src_path, approved_roots)?;
    if !safe_src.exists() {
        return Err(FileError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Source '{}' does not exist", safe_src.display()),
        )));
    }
    let safe_zip = resolve_destination(zip_dest, approved_roots)?;
    if safe_zip.exists() {
        return Err(FileError::Collision(safe_zip.to_string_lossy().to_string()));
    }
    if safe_src.is_dir() && safe_zip.starts_with(&safe_src) {
        return Err(FileError::UnsafePath(
            "Destination ZIP cannot be placed inside the folder being compressed".to_string(),
        ));
    }

    let undo_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let mut payload = ZipJournalPayload {
        archive_path: safe_zip.to_string_lossy().to_string(),
        target_dir: Some(safe_src.to_string_lossy().to_string()),
        extracted_files: Vec::new(),
        created_dirs: Vec::new(),
        archive_sha256: None,
    };

    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "compress_zip".to_string(),
        status: "planned".to_string(),
        root_path: safe_zip.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: now.clone(),
    })?;

    let safe_zip = prepare_destination(&safe_zip, approved_roots)?;
    let out_file = stage_output(&safe_zip)?;
    let mut writer = zip::ZipWriter::new(out_file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut archived_files = 0usize;

    if safe_src.is_file() {
        let fname = safe_src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| FileError::InvalidName("invalid source filename".to_string()))?;
        writer
            .start_file(fname, opts)
            .map_err(|e| FileError::InvalidName(format!("ZIP write error: {e}")))?;
        std::io::copy(&mut fs::File::open(&safe_src)?, &mut writer)?;
        archived_files = 1;
    } else {
        let mut stack = vec![safe_src.clone()];
        while let Some(cur) = stack.pop() {
            let mut entries = fs::read_dir(&cur)?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()?;
            entries.sort();
            for p in entries {
                let meta = fs::symlink_metadata(&p)?;
                if meta.file_type().is_symlink() {
                    continue;
                }
                #[cfg(windows)]
                if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                    return Err(FileError::UnsafePath(p.display().to_string()));
                }
                let rel = p
                    .strip_prefix(&safe_src)
                    .map_err(|_| FileError::UnsafePath(p.to_string_lossy().to_string()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                if meta.is_dir() {
                    writer
                        .add_directory(format!("{rel}/"), opts)
                        .map_err(|e| FileError::InvalidName(format!("ZIP dir error: {e}")))?;
                    stack.push(p);
                } else if meta.is_file() {
                    writer
                        .start_file(rel, opts)
                        .map_err(|e| FileError::InvalidName(format!("ZIP file error: {e}")))?;
                    let mut src_f = fs::File::open(&p)?;
                    std::io::copy(&mut src_f, &mut writer)?;
                    archived_files += 1;
                }
            }
        }
    }

    let finished_file = writer
        .finish()
        .map_err(|e| FileError::InvalidName(format!("ZIP finalize error: {e}")))?;
    let zip_bytes = finished_file.as_file().metadata()?.len();
    payload.archive_sha256 = Some(sha256_file_hex(finished_file.path())?);
    publish_output(finished_file, &safe_zip)?;
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "compress_zip".to_string(),
        status: "committed".to_string(),
        root_path: safe_zip.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: Utc::now().to_rfc3339(),
    })?;
    store.save_undo_record(&UndoRecord {
        id: undo_id.clone(),
        operation: "compress_zip".to_string(),
        source_path: safe_src.to_string_lossy().to_string(),
        target_path: Some(safe_zip.to_string_lossy().to_string()),
        created_at: now,
        undone: false,
    })?;

    Ok((archived_files, zip_bytes, undo_id))
}

/// Preview organizing files in `dir` into category subfolders without mutating disk.
pub fn preview_organize(
    dir: &Path,
    approved_roots: &[PathBuf],
) -> Result<Vec<OrganizePlanItem>, FileError> {
    preview_organize_filtered(dir, approved_roots, &[], None, false)
}

pub fn preview_organize_filtered(
    dir: &Path,
    approved_roots: &[PathBuf],
    exclude_names: &[String],
    only_ext: Option<&str>,
    include_subfolders: bool,
) -> Result<Vec<OrganizePlanItem>, FileError> {
    let safe_dir = validate_scoped_path(dir, approved_roots)?;
    let exclude_low: HashSet<String> = exclude_names.iter().map(|s| s.to_lowercase()).collect();
    let only_ext_low = only_ext.map(|e| e.trim_start_matches('.').to_lowercase());
    let mut plan = Vec::new();
    let mut stack = vec![safe_dir.clone()];

    while let Some(current) = stack.pop() {
        for item in fs::read_dir(&current)? {
            let item = item?;
            let src = item.path();
            if fs::symlink_metadata(&src)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                continue;
            }
            let meta = item.metadata()?;
            let name = item.file_name().to_string_lossy().to_string();
            let name_low = name.to_lowercase();
            if exclude_low.contains(&name_low) {
                continue;
            }
            if meta.is_dir() {
                if include_subfolders {
                    stack.push(src);
                }
                continue;
            }
            if let Some(ref ext_req) = only_ext_low {
                let actual = src
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if &actual != ext_req {
                    continue;
                }
            }
            let category = categorize_extension(&src);
            let dst = safe_dir.join(category).join(item.file_name());
            if dst == src {
                continue;
            }
            plan.push(OrganizePlanItem {
                source: src.to_string_lossy().to_string(),
                destination: dst.to_string_lossy().to_string(),
                category: category.to_string(),
            });
        }
    }
    plan.sort_by(|a, b| a.source.cmp(&b.source));
    Ok(plan)
}

/// Detect duplicate files by SHA-256 hash inside an approved directory.
pub fn find_duplicates(
    dir: &Path,
    approved_roots: &[PathBuf],
) -> Result<Vec<Vec<String>>, FileError> {
    let report = find_duplicates_detailed(dir, approved_roots)?;
    Ok(report.groups.into_iter().map(|g| g.paths).collect())
}

/// Detailed duplicate report including filenames, SHA-256 hashes, and exact recoverable bytes (F34 / Case 101–105).
pub fn find_duplicates_detailed(
    dir: &Path,
    approved_roots: &[PathBuf],
) -> Result<DuplicateReport, FileError> {
    let safe_dir = validate_scoped_path(dir, approved_roots)?;
    let mut by_hash: HashMap<String, (u64, Vec<PathBuf>)> = HashMap::new();
    for item in fs::read_dir(&safe_dir)? {
        let item = item?;
        let meta = item.metadata()?;
        if !meta.is_file() {
            continue;
        }
        let bytes = fs::read(item.path())?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let entry = by_hash.entry(hash).or_insert_with(|| (meta.len(), Vec::new()));
        entry.1.push(item.path());
    }
    let mut groups = Vec::new();
    let mut savings_bytes = 0u64;
    for (sha256, (size_bytes, mut paths)) in by_hash {
        if paths.len() > 1 {
            paths.sort();
            savings_bytes = savings_bytes.saturating_add(size_bytes * (paths.len() as u64 - 1));
            let names = paths
                .iter()
                .map(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            let path_strs = paths
                .into_iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            groups.push(DuplicateGroup {
                sha256,
                size_bytes,
                paths: path_strs,
                names,
            });
        }
    }
    groups.sort_by(|a, b| a.names.cmp(&b.names));
    Ok(DuplicateReport {
        groups,
        savings_bytes,
    })
}

/// Bounded recursive file search inside an approved directory.
pub fn search_files(
    dir: &Path,
    query: &str,
    approved_roots: &[PathBuf],
) -> Result<Vec<FileEntryInfo>, FileError> {
    let safe_dir = validate_scoped_path(dir, approved_roots)?;
    let needle = query.trim().to_lowercase();
    let mut results = Vec::new();
    let mut stack = vec![safe_dir.clone()];
    let mut visited = 0usize;
    while let Some(current) = stack.pop() {
        if visited >= 1000 || results.len() >= 250 {
            break;
        }
        let Ok(rd) = fs::read_dir(&current) else {
            continue;
        };
        for item in rd.flatten() {
            visited += 1;
            let p = item.path();
            if fs::symlink_metadata(&p)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                continue;
            };
            let name = item.file_name().to_string_lossy().to_string();
            let rel_name = p
                .strip_prefix(&safe_dir)
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| name.clone());
            if meta.is_dir() {
                stack.push(p.clone());
            }
            if needle.is_empty()
                || name.to_lowercase().contains(&needle)
                || rel_name.to_lowercase().contains(&needle)
            {
                results.push(FileEntryInfo {
                    name: rel_name,
                    path: p.to_string_lossy().to_string(),
                    is_dir: meta.is_dir(),
                    size_bytes: meta.len(),
                    category: if meta.is_dir() {
                        "Folder".to_string()
                    } else {
                        categorize_extension(&p).to_string()
                    },
                });
            }
        }
    }
    results.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(results)
}

/// Execute a file organization plan with a pre-mutation durable SQLite journal, tracking newly
/// created category folders separately from pre-existing folders so undo NEVER deletes user folders
/// and NEVER loses recovery state on conflicts (fixes F2 & F3).
pub fn execute_organize(
    dir: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<(usize, String), FileError> {
    execute_organize_filtered(dir, approved_roots, store, &[], None, false)
}

pub fn execute_organize_filtered(
    dir: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
    exclude_names: &[String],
    only_ext: Option<&str>,
    include_subfolders: bool,
) -> Result<(usize, String), FileError> {
    let plan = preview_organize_filtered(
        dir,
        approved_roots,
        exclude_names,
        only_ext,
        include_subfolders,
    )?;
    let undo_id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();

    let mut journal_payload = BatchJournalPayload {
        items: plan
            .iter()
            .map(|item| MoveJournalItem {
                original_path: item.source.clone(),
                moved_path: item.destination.clone(),
                sha256: sha256_path(Path::new(&item.source)),
                status: "planned".to_string(),
            })
            .collect(),
        created_dirs: Vec::new(),
        skipped_collisions: Vec::new(),
    };

    // 1. Persist pre-mutation plan BEFORE touching disk (F3)
    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "organize_batch".to_string(),
        status: "planned".to_string(),
        root_path: dir.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&journal_payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: now.clone(),
    })?;

    let mut moved_pairs: Vec<(String, String)> = Vec::new();
    let mut created_set: HashSet<PathBuf> = HashSet::new();

    for entry in &mut journal_payload.items {
        let src = PathBuf::from(&entry.original_path);
        let dst = PathBuf::from(&entry.moved_path);

        if let Some(parent) = dst.parent() {
            if !parent.exists() {
                let safe_parent = validate_scoped_path(parent, approved_roots)?;
                fs::create_dir_all(&safe_parent)?;
                if created_set.insert(safe_parent.clone()) {
                    journal_payload
                        .created_dirs
                        .push(safe_parent.to_string_lossy().to_string());
                }
            }
        }

        let safe_src = validate_scoped_path(&src, approved_roots)?;
        let safe_dst = validate_scoped_path(&dst, approved_roots)?;
        if safe_dst.exists() {
            entry.status = "skipped".to_string();
            journal_payload
                .skipped_collisions
                .push(safe_dst.to_string_lossy().to_string());
            continue;
        }

        if let Err(err) = rename_no_replace(&safe_src, &safe_dst) {
            // Persist partial progress immediately so restart recovery knows exactly what moved!
            entry.status = "conflict".to_string();
            let _ = store.save_file_journal(&FileJournalRecord {
                id: undo_id.clone(),
                run_id: None,
                operation: "organize_batch".to_string(),
                status: "conflict".to_string(),
                root_path: dir.to_string_lossy().to_string(),
                payload_json: serde_json::to_string(&journal_payload).unwrap_or_default(),
                created_at: now.clone(),
                updated_at: Utc::now().to_rfc3339(),
            });
            return Err(err);
        }

        entry.original_path = safe_src.to_string_lossy().to_string();
        entry.moved_path = safe_dst.to_string_lossy().to_string();
        entry.status = "committed".to_string();
        moved_pairs.push((entry.original_path.clone(), entry.moved_path.clone()));
    }

    store.save_file_journal(&FileJournalRecord {
        id: undo_id.clone(),
        run_id: None,
        operation: "organize_batch".to_string(),
        status: "committed".to_string(),
        root_path: dir.to_string_lossy().to_string(),
        payload_json: serde_json::to_string(&journal_payload).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: Utc::now().to_rfc3339(),
    })?;

    let compat_payload = serde_json::to_string(&moved_pairs).unwrap_or_else(|_| "[]".to_string());
    store.save_undo_record(&UndoRecord {
        id: undo_id.clone(),
        operation: "organize_batch".to_string(),
        source_path: dir.to_string_lossy().to_string(),
        target_path: Some(compat_payload),
        created_at: now,
        undone: false,
    })?;
    Ok((moved_pairs.len(), undo_id))
}

/// Conflict-safe, journal-backed undo (fixes F1, F2, F3):
/// - Never overwrites an existing file at the original path (`rename_no_replace`).
/// - Preserves BOTH files and keeps the undo record pending on conflict so retry succeeds after resolution.
/// - Never removes pre-existing user folders; removes only empty folders explicitly recorded in `created_dirs`.
pub fn undo_operation(
    undo_id: &str,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<String, FileError> {
    if let Some(journal) = store.get_file_journal(undo_id)? {
        if matches!(journal.status.as_str(), "undone" | "planned") {
            return Err(FileError::UndoUnavailable(undo_id.to_string()));
        }
        return undo_from_journal(journal, approved_roots, store);
    }

    // Legacy fallback for undo records persisted before v2 schema migration
    let rec = store
        .get_undo_record(undo_id)?
        .ok_or_else(|| FileError::UndoUnavailable(undo_id.to_string()))?;
    if rec.undone {
        return Err(FileError::UndoUnavailable(undo_id.to_string()));
    }

    let msg = match rec.operation.as_str() {
        "move" => {
            let target = rec
                .target_path
                .as_deref()
                .ok_or_else(|| FileError::UndoUnavailable(undo_id.to_string()))?;
            let safe_target = validate_scoped_path(Path::new(target), approved_roots)?;
            let safe_src = validate_scoped_path(Path::new(&rec.source_path), approved_roots)?;
            rename_no_replace(&safe_target, &safe_src)?;
            format!("Restored moved item back to {}", safe_src.display())
        }
        "create_dir" => {
            let safe_dir = validate_scoped_path(Path::new(&rec.source_path), approved_roots)?;
            fs::remove_dir(&safe_dir)?;
            format!("Removed empty created folder {}", safe_dir.display())
        }
        // Legacy copies have no digest to distinguish a replacement from our output.
        "copy" => return Err(FileError::UndoUnavailable(undo_id.to_string())),
        "organize_batch" => {
            let raw = rec
                .target_path
                .as_deref()
                .ok_or_else(|| FileError::UndoUnavailable(undo_id.to_string()))?;
            let pairs: Vec<(String, String)> = serde_json::from_str(raw).unwrap_or_default();
            let mut restored = 0usize;
            let mut conflicts = Vec::new();
            for (orig, moved_to) in pairs.into_iter().rev() {
                let safe_moved = validate_scoped_path(Path::new(&moved_to), approved_roots)?;
                let safe_orig = validate_scoped_path(Path::new(&orig), approved_roots)?;
                if safe_orig.exists() {
                    conflicts.push(format!("{} (preserved both versions)", safe_orig.display()));
                    continue;
                }
                if safe_moved.exists() {
                    rename_no_replace(&safe_moved, &safe_orig)?;
                    restored += 1;
                }
            }
            if !conflicts.is_empty() {
                return Err(FileError::UndoConflict(format!(
                    "restored {restored} file(s), but {} conflict(s) remain pending: {}",
                    conflicts.len(),
                    conflicts.join("; ")
                )));
            }
            format!("Restored {restored} organized file(s) to original locations")
        }
        other => return Err(FileError::UndoUnavailable(other.to_string())),
    };

    store.mark_undo_applied(undo_id)?;
    Ok(msg)
}

fn undo_from_journal(
    mut journal: FileJournalRecord,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<String, FileError> {
    match journal.operation.as_str() {
        "create_dir" => {
            let safe_dir = validate_scoped_path(Path::new(&journal.root_path), approved_roots)?;
            if !safe_dir.exists() {
                journal.status = "undone".to_string();
                journal.updated_at = Utc::now().to_rfc3339();
                store.save_file_journal(&journal)?;
                let _ = store.mark_undo_applied(&journal.id);
                return Ok(format!("Folder {} was already absent", safe_dir.display()));
            }
            // Refuse to remove non-empty directory created earlier (preserves user files added inside!)
            if fs::read_dir(&safe_dir)?.next().is_some() {
                journal.status = "conflict".to_string();
                journal.updated_at = Utc::now().to_rfc3339();
                store.save_file_journal(&journal)?;
                return Err(FileError::UndoConflict(format!(
                    "folder '{}' is not empty; preserved its contents",
                    safe_dir.display()
                )));
            }
            fs::remove_dir(&safe_dir)?;
            journal.status = "undone".to_string();
            journal.updated_at = Utc::now().to_rfc3339();
            store.save_file_journal(&journal)?;
            let _ = store.mark_undo_applied(&journal.id);
            Ok(format!("Removed empty created folder {}", safe_dir.display()))
        }
        "move" => {
            let mut item: MoveJournalItem = serde_json::from_str(&journal.payload_json)
                .map_err(|_| FileError::UndoUnavailable(journal.id.clone()))?;
            let safe_moved = validate_scoped_path(Path::new(&item.moved_path), approved_roots)?;
            let safe_orig = validate_scoped_path(Path::new(&item.original_path), approved_roots)?;

            // Check conflict at original path first (never overwrite newer file!)
            if safe_orig.exists() {
                item.status = "conflict".to_string();
                journal.status = "conflict".to_string();
                journal.payload_json = serde_json::to_string(&item).unwrap_or_default();
                journal.updated_at = Utc::now().to_rfc3339();
                store.save_file_journal(&journal)?;
                return Err(FileError::UndoConflict(format!(
                    "'{}' was recreated or already exists; preserved both '{}' and '{}'. Move or rename the conflicting file and retry Undo.",
                    safe_orig.display(),
                    safe_orig.display(),
                    safe_moved.display()
                )));
            }
            // Check whether moved destination content was modified externally after the move
            if !matches_recorded_content(&safe_moved, item.sha256.as_deref()) {
                item.status = "conflict".to_string();
                journal.status = "conflict".to_string();
                journal.payload_json = serde_json::to_string(&item).unwrap_or_default();
                journal.updated_at = Utc::now().to_rfc3339();
                store.save_file_journal(&journal)?;
                return Err(FileError::UndoConflict(format!(
                    "'{}' was edited after moving or cannot be verified. Preserved without overwrite.",
                    safe_moved.display()
                )));
            }
            rename_no_replace(&safe_moved, &safe_orig)?;
            item.status = "restored".to_string();
            journal.status = "undone".to_string();
            journal.payload_json = serde_json::to_string(&item).unwrap_or_default();
            journal.updated_at = Utc::now().to_rfc3339();
            store.save_file_journal(&journal)?;
            let _ = store.mark_undo_applied(&journal.id);
            Ok(format!("Restored moved item back to {}", safe_orig.display()))
        }
        "copy" => {
            let mut item: MoveJournalItem = serde_json::from_str(&journal.payload_json)
                .map_err(|_| FileError::UndoUnavailable(journal.id.clone()))?;
            let safe_copy = validate_scoped_path(Path::new(&item.moved_path), approved_roots)?;
            if !matches_recorded_content(&safe_copy, item.sha256.as_deref()) {
                journal.status = "conflict".to_string();
                journal.updated_at = Utc::now().to_rfc3339();
                store.save_file_journal(&journal)?;
                return Err(FileError::UndoConflict(format!(
                    "copied file '{}' was edited or cannot be verified", safe_copy.display()
                )));
            }
            trash::delete(&safe_copy).map_err(|e| FileError::Trash(e.to_string()))?;
            item.status = "restored".to_string();
            journal.status = "undone".to_string();
            journal.payload_json = serde_json::to_string(&item).unwrap_or_default();
            journal.updated_at = Utc::now().to_rfc3339();
            store.save_file_journal(&journal)?;
            let _ = store.mark_undo_applied(&journal.id);
            Ok(format!("Moved copied file {} to Recycle Bin", safe_copy.display()))
        }
        "organize_batch" => {
            let mut payload: BatchJournalPayload = serde_json::from_str(&journal.payload_json)
                .map_err(|_| FileError::UndoUnavailable(journal.id.clone()))?;
            let mut restored_now = 0usize;
            let mut conflicts = Vec::new();
            let mut remaining_pending = 0usize;

            for item in payload.items.iter_mut().rev() {
                if item.status == "restored" || item.status == "skipped" || item.status == "planned"
                {
                    continue;
                }
                let safe_moved = validate_scoped_path(Path::new(&item.moved_path), approved_roots)?;
                let safe_orig =
                    validate_scoped_path(Path::new(&item.original_path), approved_roots)?;

                if safe_orig.exists() {
                    item.status = "conflict".to_string();
                    remaining_pending += 1;
                    conflicts.push(format!(
                        "'{}' exists (preserved both '{}' and '{}')",
                        safe_orig.display(),
                        safe_orig.display(),
                        safe_moved.display()
                    ));
                    continue;
                }
                if !safe_moved.exists() {
                    item.status = "conflict".to_string();
                    remaining_pending += 1;
                    conflicts.push(format!("moved file '{}' is missing", safe_moved.display()));
                    continue;
                }
                if let (Some(expected_sha), Some(actual_sha)) =
                    (&item.sha256, sha256_path(&safe_moved))
                {
                    if expected_sha != &actual_sha {
                        item.status = "conflict".to_string();
                        remaining_pending += 1;
                        conflicts.push(format!(
                            "'{}' was modified after organizing; preserved without overwrite",
                            safe_moved.display()
                        ));
                        continue;
                    }
                }
                match rename_no_replace(&safe_moved, &safe_orig) {
                    Ok(()) => {
                        item.status = "restored".to_string();
                        restored_now += 1;
                    }
                    Err(e) => {
                        item.status = "conflict".to_string();
                        remaining_pending += 1;
                        conflicts.push(e.to_string());
                    }
                }
            }

            // ONLY remove directories that THIS organize operation newly created — NEVER pre-existing folders!
            for dir_str in payload.created_dirs.iter().rev() {
                if let Ok(safe_dir) = validate_scoped_path(Path::new(dir_str), approved_roots) {
                    if safe_dir.exists()
                        && fs::read_dir(&safe_dir)
                            .map(|mut rd| rd.next().is_none())
                            .unwrap_or(false)
                    {
                        let _ = fs::remove_dir(&safe_dir);
                    }
                }
            }

            journal.payload_json = serde_json::to_string(&payload).unwrap_or_default();
            journal.updated_at = Utc::now().to_rfc3339();

            if remaining_pending > 0 {
                journal.status = if restored_now > 0 {
                    "partial_undone".to_string()
                } else {
                    "conflict".to_string()
                };
                store.save_file_journal(&journal)?;
                return Err(FileError::UndoConflict(format!(
                    "restored {restored_now} file(s); {remaining_pending} item(s) remain pending due to conflict (retry Undo after resolving): {}",
                    conflicts.join("; ")
                )));
            }

            journal.status = "undone".to_string();
            store.save_file_journal(&journal)?;
            let _ = store.mark_undo_applied(&journal.id);
            Ok(format!(
                "Restored {restored_now} organized file(s) to original locations"
            ))
        }
        "compress_zip" => {
            let payload: ZipJournalPayload = serde_json::from_str(&journal.payload_json)
                .map_err(|_| FileError::UndoUnavailable(journal.id.clone()))?;
            let safe_zip =
                validate_scoped_path(Path::new(&payload.archive_path), approved_roots)?;
            if safe_zip.exists() {
                if !payload.archive_sha256.as_deref().is_some_and(|expected| {
                    sha256_path(&safe_zip).as_deref() == Some(expected)
                }) {
                    journal.status = "conflict".to_string();
                    journal.updated_at = Utc::now().to_rfc3339();
                    store.save_file_journal(&journal)?;
                    return Err(FileError::UndoConflict(format!(
                        "ZIP archive '{}' was modified or cannot be verified", safe_zip.display()
                    )));
                }
                trash::delete(&safe_zip).map_err(|e| FileError::Trash(e.to_string()))?;
            }
            journal.status = "undone".to_string();
            journal.updated_at = Utc::now().to_rfc3339();
            store.save_file_journal(&journal)?;
            let _ = store.mark_undo_applied(&journal.id);
            Ok(format!(
                "Moved created ZIP archive {} to Recycle Bin",
                safe_zip.display()
            ))
        }
        "extract_zip" => {
            let payload: ZipJournalPayload = serde_json::from_str(&journal.payload_json)
                .map_err(|_| FileError::UndoUnavailable(journal.id.clone()))?;
            let mut removed = 0usize;
            let mut conflicts = Vec::new();
            for (f_str, exp_sha) in payload.extracted_files.iter().rev() {
                let safe_f = validate_scoped_path(Path::new(f_str), approved_roots)?;
                if !safe_f.exists() {
                    continue;
                }
                if sha256_path(&safe_f).as_ref() != Some(exp_sha) {
                    conflicts.push(format!("'{}' changed or cannot be verified", safe_f.display()));
                    continue;
                }
                trash::delete(&safe_f).map_err(|e| FileError::Trash(e.to_string()))?;
                removed += 1;
            }
            for dir_str in payload.created_dirs.iter().rev() {
                if let Ok(safe_dir) = validate_scoped_path(Path::new(dir_str), approved_roots) {
                    if safe_dir.exists()
                        && fs::read_dir(&safe_dir)
                            .map(|mut rd| rd.next().is_none())
                            .unwrap_or(false)
                    {
                        let _ = fs::remove_dir(&safe_dir);
                    }
                }
            }
            if !conflicts.is_empty() {
                journal.status = "conflict".to_string();
                journal.updated_at = Utc::now().to_rfc3339();
                store.save_file_journal(&journal)?;
                return Err(FileError::UndoConflict(format!(
                    "Moved {removed} extracted file(s) to Recycle Bin, preserved {} edited file(s): {}",
                    conflicts.len(),
                    conflicts.join("; ")
                )));
            }
            journal.status = "undone".to_string();
            journal.updated_at = Utc::now().to_rfc3339();
            store.save_file_journal(&journal)?;
            let _ = store.mark_undo_applied(&journal.id);
            Ok(format!(
                "Moved {removed} extracted file(s) to Recycle Bin and cleaned empty created folders"
            ))
        }
        other => Err(FileError::UndoUnavailable(other.to_string())),
    }
}

/// Inspect incomplete pre-mutation journals on startup so interrupted or conflicted file operations
/// are surfaced cleanly to the user without silent data loss (F3).
pub fn reconcile_incomplete_journals(store: &LocalStore) -> Vec<FileJournalRecord> {
    store.list_incomplete_file_journals().unwrap_or_default()
}

/// V6 Appendix A (`UNDO-01`): Conflict-aware undo outcome preserving both versions on divergence.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConflictUndoOutcome {
    Restored {
        undo_id: String,
        restored_path: String,
    },
    AlreadyUndone {
        undo_id: String,
    },
    ConflictPreserved {
        undo_id: String,
        reason: String,
        source_path: String,
        target_path: String,
    },
}

fn sha256_file_hex(path: &Path) -> Result<String, FileError> {
    let mut file = fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut file, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

/// Move a file inside approved roots while recording a content-digest `UndoSnapshotRecord` so
/// `execute_conflict_aware_undo_move` can prove whether target was edited or source path occupied (`UNDO-01`).
pub fn move_file_with_undo_snapshot(
    source: &Path,
    target: &Path,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<super::storage::UndoSnapshotRecord, FileError> {
    let safe_src = validate_scoped_path(source, approved_roots)?;
    let safe_dst_parent = target
        .parent()
        .ok_or_else(|| FileError::OutsideApprovedScope(target.display().to_string()))?;
    let _ = validate_scoped_path(safe_dst_parent, approved_roots)?;
    if target.exists() {
        return Err(FileError::UndoConflict(format!(
            "Destination '{}' already exists; refusing overwrite",
            target.display()
        )));
    }
    let src_hash = sha256_file_hex(&safe_src)?;
    fs::rename(&safe_src, target)?;
    let dst_hash = sha256_file_hex(target)?;
    let snap = super::storage::UndoSnapshotRecord {
        undo_id: Uuid::new_v4().to_string(),
        operation: "move_file".to_string(),
        source_path: safe_src.to_string_lossy().to_string(),
        target_path: target.to_string_lossy().to_string(),
        source_sha256: src_hash,
        target_sha256_after: dst_hash,
        created_at: Utc::now().to_rfc3339(),
        undone: false,
    };
    store.save_undo_snapshot(&snap)?;
    Ok(snap)
}

/// V6 `UNDO-01`: Reverse a recorded file move ONLY if:
/// 1. Original `source_path` is NOT occupied by another file, AND
/// 2. `target_path` still exists with its exact recorded `target_sha256_after` (no newer user edit).
/// On any conflict, preserves BOTH versions untouched and asks the user.
pub fn execute_conflict_aware_undo_move(
    undo_id: &str,
    approved_roots: &[PathBuf],
    store: &LocalStore,
) -> Result<ConflictUndoOutcome, FileError> {
    let Some(snap) = store.load_undo_snapshot(undo_id)? else {
        return Err(FileError::UndoUnavailable(format!(
            "No undo snapshot found for '{undo_id}'"
        )));
    };
    if snap.undone {
        return Ok(ConflictUndoOutcome::AlreadyUndone {
            undo_id: snap.undo_id,
        });
    }
    let src = PathBuf::from(&snap.source_path);
    let dst = PathBuf::from(&snap.target_path);
    if let Some(p) = src.parent() {
        let _ = validate_scoped_path(p, approved_roots)?;
    }
    if let Some(p) = dst.parent() {
        let _ = validate_scoped_path(p, approved_roots)?;
    }

    if src.exists() {
        return Ok(ConflictUndoOutcome::ConflictPreserved {
            undo_id: snap.undo_id,
            reason: format!(
                "Original path '{}' is now occupied by another file — preserving both versions.",
                src.display()
            ),
            source_path: snap.source_path,
            target_path: snap.target_path,
        });
    }
    if !dst.exists() {
        return Ok(ConflictUndoOutcome::ConflictPreserved {
            undo_id: snap.undo_id,
            reason: format!(
                "Moved file '{}' no longer exists at expected location — refusing blind undo.",
                dst.display()
            ),
            source_path: snap.source_path,
            target_path: snap.target_path,
        });
    }
    let live_dst_hash = sha256_file_hex(&dst)?;
    if live_dst_hash != snap.target_sha256_after {
        return Ok(ConflictUndoOutcome::ConflictPreserved {
            undo_id: snap.undo_id,
            reason: format!(
                "Moved file '{}' was edited after the move (digest diverged) — preserving edited file and asking user before moving.",
                dst.display()
            ),
            source_path: snap.source_path,
            target_path: snap.target_path,
        });
    }

    fs::rename(&dst, &src)?;
    store.mark_undo_snapshot_undone(&snap.undo_id)?;
    Ok(ConflictUndoOutcome::Restored {
        undo_id: snap.undo_id,
        restored_path: snap.source_path,
    })
}
