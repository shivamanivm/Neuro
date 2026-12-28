//! Single Mandatory Policy-Enforced Effect Dispatcher & Pluggable `DesktopActuator`.
//!
//! Every desktop input, UIA invocation, window/browser navigation, app launch, and local file
//! operation MUST pass through `ActionDispatcher::dispatch`. A model may propose an action;
//! ONLY the dispatcher can authorize and commit it.
//!
//! Enforces Findings F5, F6, F7, F8, F9, F21, F22, F26, F30, F31, F32, F33, F38, F39, F40,
//! F44, F46, F49, F50, F51 (including D069, D086, D088, D108, L04, L06, L17, L26).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::files;
use super::security::{classify_action_risk, Capability, PermissionEngine, RiskLevel};
use super::session::{
    BoundConfirmation, ExclusionConstraint, IntentClass, OperationMode, SessionController,
};
use super::storage::LocalStore;

/// Bound snapshot of the target process/window/tab/control at observation time (F39, F49).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetIdentity {
    pub process_name: String,
    pub pid: u32,
    pub hwnd: isize,
    pub window_title: String,
    pub url_origin: Option<String>,
    pub tab_id: Option<String>,
    pub frame_id: Option<String>,
    pub control_id: Option<String>,
    pub control_role: Option<String>,
    pub control_name: Option<String>,
    pub current_value: Option<String>,
    pub editable: bool,
    pub is_password: bool,
    pub is_signin_or_auth: bool,
    pub selection_range: Option<(usize, usize)>,
    pub modal_active: bool,
    pub frame_w: i32,
    pub frame_h: i32,
    pub observation_revision: u64,
    /// Optional media identity metadata (title, channel, duration, video_id, is_ad, playing_time_secs)
    pub media_title: Option<String>,
    pub media_channel: Option<String>,
    pub media_is_ad: bool,
    pub media_time_secs: Option<u64>,
}

/// Strictly typed action space separating Read, Locate, Navigate, Select, Edit, Commit, and Files (F40, F46).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TypedAction {
    // --- Strictly Read-Only / Teaching ---
    Answer {
        text: String,
        evidence: String,
    },
    Explain {
        text: String,
    },
    Locate {
        target_name: String,
        x: i32,
        y: i32,
        frame_w: i32,
        frame_h: i32,
        keyboard_path: String,
    },
    ObserveScreen {
        reason: String,
    },
    AskUser {
        question: String,
    },

    // --- Pure Navigation / Selection (ZERO content overwrite!) ---
    FocusWindow {
        title_or_app: String,
    },
    WindowControl {
        op: String,
    },
    NavigateBack,
    NavigateForward,
    MoveCaret {
        /// `home`, `end`, `ctrl+home`, `ctrl+end`, `left`, `right`, `up`, `down`, `ctrl+left`, `ctrl+right`, `page_down`, `page_up`, `tab`, `shift+tab`
        motion: String,
    },
    SelectRange {
        /// `all`, `line`, `word`, `clear`
        scope: String,
    },
    Scroll {
        x: i32,
        y: i32,
        frame_w: i32,
        frame_h: i32,
        direction: String,
        amount: i32,
    },

    // --- Content Editing (requires verified editable target + provenance; NEVER implies Enter!) ---
    InsertAtCaret {
        text: String,
    },
    ReplaceRange {
        text: String,
    },
    ClearAndType {
        text: String,
    },
    Backspace {
        count: usize,
    },

    // --- Explicit Commit / Submit (STRICTLY separated from typing!) ---
    CommitSubmit {
        /// `enter`, `click_submit`, `ctrl+enter`
        via: String,
    },

    // --- Pointer & Shortcuts ---
    ClickControl {
        id: usize,
        label: String,
        /// Optional candidate metadata (e.g. media title + channel) verified BEFORE click (F49 / L17).
        candidate_title: Option<String>,
        candidate_channel: Option<String>,
        is_external_commit: bool,
        /// Bound physical screen coordinates carried directly on the action (eliminates stale
        /// coordinates leaking from rejected actions through global mutable state!).
        #[serde(default)]
        target_xy: Option<(i32, i32)>,
        /// Optional UIA runtime reference for programmatic invocation when no pointer target exists.
        #[serde(default)]
        uia_ref: Option<String>,
    },
    ClickPoint {
        x: i32,
        y: i32,
        frame_w: i32,
        frame_h: i32,
        target_hint: String,
        is_external_commit: bool,
    },
    DoubleClickPoint {
        x: i32,
        y: i32,
        frame_w: i32,
        frame_h: i32,
        target_hint: String,
    },
    RightClickPoint {
        x: i32,
        y: i32,
        frame_w: i32,
        frame_h: i32,
        target_hint: String,
    },
    DragPoints {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        frame_w: i32,
        frame_h: i32,
    },
    PressShortcut {
        keys: String,
    },

    // --- App & Scoped Web ---
    LaunchApp {
        name: String,
    },
    OpenUrl {
        url: String,
        same_tab: bool,
    },
    OpenUrlInBrowser {
        url: String,
        browser: String,
    },
    OpenSystemSetting {
        setting: String,
    },
    SetSystemTheme {
        dark: bool,
    },
    SetWallpaper {
        path: PathBuf,
    },
    BrowserTabControl {
        op: String,
        target: Option<String>,
    },

    // --- Scoped Local File Operations (ALL routed through this dispatcher — fixes F5 / F33!) ---
    FileList {
        root_hint: Option<String>,
        recursive: bool,
        ext_filter: Option<String>,
    },
    FileSearch {
        query: String,
        root_hint: Option<String>,
    },
    FileDuplicates {
        root_hint: Option<String>,
        count_only: bool,
        report_savings: bool,
    },
    FileCreateDir {
        name: String,
        root_hint: Option<String>,
        subfolder: Option<String>,
    },
    FileWriteApproved {
        filename: String,
        content: String,
    },
    FileOpenApproved {
        query: String,
    },
    FileMove {
        src: PathBuf,
        dst: PathBuf,
    },
    FolderCopy {
        src: PathBuf,
        dst: PathBuf,
    },
    FileCopy {
        src: PathBuf,
        dst: PathBuf,
    },
    FileDeleteTrash {
        path: PathBuf,
    },
    FileExtractZip {
        archive_path: PathBuf,
        dest_dir: Option<PathBuf>,
    },
    FileCompressZip {
        src_path: PathBuf,
        zip_path: Option<PathBuf>,
    },
    FileProperties {
        path: PathBuf,
    },
    FileReadDocument {
        path: PathBuf,
    },
    FileOrganizePreview {
        root_hint: Option<String>,
        count_only: bool,
    },
    FileOrganize {
        root_hint: Option<String>,
        exclude_names: Vec<String>,
        only_ext: Option<String>,
        include_subfolders: bool,
    },
    FileUndo {
        undo_id: String,
    },

    // --- Model Finish Proposal (NEVER certified without independent evidence!) ---
    FinishProposal {
        summary: String,
    },
}

impl TypedAction {
    pub fn is_mutating_desktop(&self) -> bool {
        !matches!(
            self,
            TypedAction::Answer { .. }
                | TypedAction::Explain { .. }
                | TypedAction::Locate { .. }
                | TypedAction::ObserveScreen { .. }
                | TypedAction::AskUser { .. }
                | TypedAction::FileList { .. }
                | TypedAction::FileSearch { .. }
                | TypedAction::FileDuplicates { .. }
                | TypedAction::FileOrganizePreview { .. }
                | TypedAction::FileCreateDir { .. }
                | TypedAction::FileWriteApproved { .. }
                | TypedAction::FileOpenApproved { .. }
                | TypedAction::FileMove { .. }
                | TypedAction::FileCopy { .. }
                | TypedAction::FolderCopy { .. }
                | TypedAction::FileDeleteTrash { .. }
                | TypedAction::FileExtractZip { .. }
                | TypedAction::FileCompressZip { .. }
                | TypedAction::FileProperties { .. }
                | TypedAction::FileReadDocument { .. }
                | TypedAction::FileOrganize { .. }
                | TypedAction::FileUndo { .. }
                | TypedAction::FinishProposal { .. }
        )
    }

    pub fn is_mutating_file(&self) -> bool {
        matches!(
            self,
            TypedAction::FileCreateDir { .. }
                | TypedAction::FileWriteApproved { .. }
                | TypedAction::FileMove { .. }
                | TypedAction::FileCopy { .. }
                | TypedAction::FolderCopy { .. }
                | TypedAction::FileDeleteTrash { .. }
                | TypedAction::FileExtractZip { .. }
                | TypedAction::FileCompressZip { .. }
                | TypedAction::FileOrganize { .. }
                | TypedAction::FileUndo { .. }
        )
    }

    pub fn is_file_query(&self) -> bool {
        matches!(
            self,
            TypedAction::FileList { .. }
                | TypedAction::FileSearch { .. }
                | TypedAction::FileDuplicates { .. }
                | TypedAction::FileOrganizePreview { .. }
                | TypedAction::FileOpenApproved { .. }
                | TypedAction::FileProperties { .. }
                | TypedAction::FileReadDocument { .. }
        )
    }

    pub fn is_typing(&self) -> bool {
        matches!(
            self,
            TypedAction::InsertAtCaret { .. }
                | TypedAction::ReplaceRange { .. }
                | TypedAction::ClearAndType { .. }
        )
    }

    pub fn is_pointer(&self) -> bool {
        matches!(
            self,
            TypedAction::ClickControl { .. }
                | TypedAction::ClickPoint { .. }
                | TypedAction::DoubleClickPoint { .. }
                | TypedAction::RightClickPoint { .. }
                | TypedAction::DragPoints { .. }
        )
    }

    pub fn fingerprint(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Independent expectation checked AFTER dispatch (separates execution receipt from goal evidence — F9, F51).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExpectedOutcome {
    NoMutation,
    FieldEquals { expected: String },
    FieldContains { expected: String },
    FieldChanged,
    StateOrTitleChanged,
    TargetWindowMatches { substring: String },
    MediaIdentityMatches {
        required_terms: Vec<String>,
        excluded_terms: Vec<String>,
    },
    PathExists { path: PathBuf },
    AnyObservedChange,
}

#[derive(Debug, Clone)]
pub struct ActionEnvelope {
    pub operation_id: String,
    pub run_id: String,
    pub goal_revision: u64,
    pub mode: OperationMode,
    pub intent_class: IntentClass,
    pub constraints: Vec<ExclusionConstraint>,
    pub target: TargetIdentity,
    pub action: TypedAction,
    pub expected: ExpectedOutcome,
    pub cancellation: CancellationToken,
    pub user_confirmed_token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    Completed,
    Verified,
    Partial,
    Blocked,
    Cancelled,
    Failed,
    Unverified,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionReceipt {
    pub operation_id: String,
    pub dispatched_at_ms: u64,
    pub os_dispatch_ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutcomeEvidence {
    pub status: OutcomeStatus,
    pub summary: String,
    pub before_value: Option<String>,
    pub after_value: Option<String>,
    pub before_title: String,
    pub after_title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectionCode {
    StaleOrCancelled,
    ReadOnlyModeViolation,
    ConstraintViolation,
    CrossAppSemanticHazard,
    InvalidCoordinateOrChord,
    TargetMismatchOrModal,
    NonEditableTarget,
    DuplicateEffectPrevented,
    AlreadySatisfied,
    PermissionDenied,
    MediaIdentityMismatch,
    InvalidFileOrScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffKind {
    PasswordField,
    SignInOrQr,
    CaptchaOrConsent,
    UncertainControl,
}

#[derive(Debug, Clone)]
pub enum DispatchOutcome {
    Executed {
        receipt: ActionReceipt,
        evidence: OutcomeEvidence,
        after_target: Option<TargetIdentity>,
        undo_id: Option<String>,
        structured_items: Vec<String>,
    },
    Rejected {
        code: RejectionCode,
        reason: String,
    },
    NeedsConfirmation {
        confirmation: BoundConfirmation,
        reason: String,
    },
    NeedsUserHandoff {
        kind: HandoffKind,
        reason: String,
    },
}

/// Pluggable desktop backend trait so the exact same `ActionDispatcher` policy engine drives both
/// real Windows execution (`RealWindowsActuator`) and deterministic isolated tests (`FakeDesktopActuator`).
pub trait DesktopActuator: Send + Sync {
    fn is_real_desktop(&self) -> bool {
        false
    }
    fn current_target(&self) -> TargetIdentity;
    fn release_held_modifiers(&self);
    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        bound_target: &TargetIdentity,
    ) -> Result<String, String>;
}

/// Real Windows desktop actuator backed by `automation.rs`, `apps.rs`, and `overlay_bridge.rs`.
pub struct RealWindowsActuator;

impl DesktopActuator for RealWindowsActuator {
    fn is_real_desktop(&self) -> bool {
        true
    }
    fn current_target(&self) -> TargetIdentity {
        let (hwnd, pid, title) = super::automation::get_foreground_window_info()
            .unwrap_or((0, 0, String::new()));
        let (fw, fh) = super::automation::input_screen_dimensions().unwrap_or((1920, 1080));
        // Try reading live focused UIA control metadata when available
        let focused = super::uia_win32::query_focused_control_fast();
        let (
            control_id,
            control_role,
            control_name,
            current_value,
            editable,
            is_password,
            modal_active,
        ) = if let Some(fc) = focused {
            (
                Some(fc.runtime_id),
                Some(fc.role),
                Some(fc.name),
                fc.value,
                fc.is_editable,
                fc.is_password,
                fc.is_modal,
            )
        } else {
            (None, None, None, None, false, false, false)
        };
        let title_low = title.to_lowercase();
        let is_signin_or_auth = title_low.contains("sign in")
            || title_low.contains("log in")
            || title_low.contains("verify session")
            || title_low.contains("two-factor");

        TargetIdentity {
            process_name: process_name_from_pid(pid),
            pid,
            hwnd,
            window_title: title,
            url_origin: None,
            tab_id: None,
            frame_id: None,
            control_id,
            control_role,
            control_name,
            current_value,
            editable,
            is_password,
            is_signin_or_auth,
            selection_range: None,
            modal_active,
            frame_w: fw as i32,
            frame_h: fh as i32,
            observation_revision: 0,
            media_title: None,
            media_channel: None,
            media_is_ad: false,
            media_time_secs: None,
        }
    }

    fn release_held_modifiers(&self) {
        super::automation::release_all_modifier_keys();
    }

    fn dispatch_desktop_action(
        &self,
        action: &TypedAction,
        _bound_target: &TargetIdentity,
    ) -> Result<String, String> {
        match action {
            TypedAction::Answer { text, .. } | TypedAction::Explain { text } => Ok(text.clone()),
            TypedAction::Locate {
                target_name,
                x,
                y,
                keyboard_path,
                ..
            } => {
                let ack = super::overlay_bridge::show_annotation_with_ack(
                    *x,
                    *y,
                    "circle",
                    target_name,
                    8000,
                );
                Ok(format!(
                    "Located \"{target_name}\" at ({x}, {y}) [rendered={}]. Keyboard/switch path: {keyboard_path}",
                    ack.rendered
                ))
            }
            TypedAction::ObserveScreen { reason } => Ok(format!("Observed screen ({reason})")),
            TypedAction::AskUser { question } => Ok(question.clone()),
            TypedAction::FocusWindow { title_or_app } => {
                super::automation::focus_window_by_query(title_or_app)
            }
            TypedAction::WindowControl { op } => super::automation::window_control_op(op),
            TypedAction::NavigateBack => {
                super::automation::press_key_combo("alt+left")?;
                Ok("Navigated back (Alt+Left)".to_string())
            }
            TypedAction::NavigateForward => {
                super::automation::press_key_combo("alt+right")?;
                Ok("Navigated forward (Alt+Right)".to_string())
            }
            TypedAction::MoveCaret { motion } => {
                super::automation::press_key_combo(motion)?;
                Ok(format!("Moved caret ({motion})"))
            }
            TypedAction::SelectRange { scope } => {
                let key = match scope.to_lowercase().as_str() {
                    "all" => "ctrl+a",
                    "clear" => "esc",
                    _ => "ctrl+a",
                };
                super::automation::press_key_combo(key)?;
                Ok(format!("Selection action ({scope})"))
            }
            TypedAction::Scroll {
                x,
                y,
                direction,
                amount,
                ..
            } => {
                super::automation::scroll_at(*x, *y, direction, *amount)?;
                Ok(format!("Scrolled {direction} x{amount}"))
            }
            TypedAction::InsertAtCaret { text } => {
                super::automation::type_text_clean(text, false, false)
            }
            TypedAction::ReplaceRange { text } => {
                // Replaces ONLY the current selection (NO Ctrl+A!) — fixes D130!
                super::automation::type_text_clean(text, false, false)
            }
            TypedAction::ClearAndType { text } => {
                super::automation::type_text_clean(text, true, false)
            }
            TypedAction::Backspace { count } => {
                for _ in 0..(*count).min(64) {
                    super::automation::press_key_combo("backspace")?;
                }
                Ok(format!("Pressed Backspace x{count}"))
            }
            TypedAction::CommitSubmit { via } => {
                match via.as_str() {
                    "ctrl+enter" => super::automation::press_key_combo("ctrl+enter")?,
                    _ => super::automation::press_key_combo("enter")?,
                };
                Ok(format!("Committed via {via}"))
            }
            TypedAction::ClickControl {
                id,
                label,
                target_xy,
                uia_ref,
                ..
            } => {
                // Consume any legacy fallback slot so it never leaks, while preferring the
                // action's own bound `target_xy` (supports `(0,0)` & negative multi-monitor coords!).
                let legacy = super::custom_cursor::take_control_target();
                let resolved_xy = target_xy.or_else(|| legacy.as_ref().map(|(x, y, _)| (*x, *y)));
                let resolved_ref = uia_ref
                    .clone()
                    .or_else(|| legacy.and_then(|(_, _, r)| r))
                    .unwrap_or_else(|| id.to_string());
                super::custom_cursor::set_next_label(format!("Clicking {label}"));
                if let Some((tx, ty)) = resolved_xy {
                    super::automation::click_control_autonomous(tx, ty, label)?;
                } else {
                    super::automation::invoke_uia_element_or_click(Some(&resolved_ref), 0, 0)?;
                }
                Ok(format!("Clicked control [#{id}] {label}"))
            }
            TypedAction::ClickPoint {
                x, y, target_hint, ..
            } => {
                super::custom_cursor::set_next_label(target_hint.clone());
                super::automation::click_at(*x, *y)?;
                Ok(format!("Clicked ({x}, {y})"))
            }
            TypedAction::DoubleClickPoint {
                x, y, target_hint, ..
            } => {
                super::custom_cursor::set_next_label(target_hint.clone());
                super::automation::double_click_at(*x, *y)?;
                Ok(format!("Double-clicked ({x}, {y})"))
            }
            TypedAction::RightClickPoint {
                x, y, target_hint, ..
            } => {
                super::custom_cursor::set_next_label(target_hint.clone());
                super::automation::right_click_at(*x, *y)?;
                Ok(format!("Right-clicked ({x}, {y})"))
            }
            TypedAction::DragPoints { x1, y1, x2, y2, .. } => {
                super::automation::drag_between(*x1, *y1, *x2, *y2)?;
                Ok(format!("Dragged ({x1},{y1}) -> ({x2},{y2})"))
            }
            TypedAction::PressShortcut { keys } => {
                let res = super::automation::press_key_combo(keys)?;
                if let Some(summary) = res.get("summary").and_then(|v| v.as_str()) {
                    Ok(summary.to_string())
                } else {
                    Ok(format!("Pressed {keys}"))
                }
            }
            TypedAction::LaunchApp { name } => {
                Err(format!("LaunchApp '{name}' is executed via AppCatalog resolver"))
            }
            TypedAction::OpenUrl { url, same_tab } => {
                let clean = super::apps::validate_web_url(url)?;
                if *same_tab {
                    if let Some((_, pid, _)) = super::automation::get_foreground_window_info() {
                        let proc_now = process_name_from_pid(pid);
                        if super::task_contract::is_general_browser_app(
                            proc_now.trim_end_matches(".exe"),
                        ) {
                            super::automation::press_key_combo("ctrl+l")?;
                            std::thread::sleep(std::time::Duration::from_millis(28));
                            super::automation::type_text_clean(&clean, true, true)?;
                            return Ok(format!("Navigated active browser tab to {clean}"));
                        }
                    }
                }
                let (clean, browser) = super::apps::open_url_in_new_tab(&clean)?;
                Ok(format!("Opened {clean} in {browser}"))
            }
            TypedAction::OpenUrlInBrowser { url, browser } => {
                let (clean, actual) = super::apps::open_url_in_browser(url, Some(browser))?;
                Ok(format!("Opened {clean} in {actual}"))
            }
            TypedAction::OpenSystemSetting { setting } => {
                super::automation::open_windows_setting_or_tool(setting)
            }
            TypedAction::SetSystemTheme { dark } => {
                super::automation::set_windows_color_theme(*dark)
            }
            TypedAction::SetWallpaper { path } => {
                super::automation::set_desktop_wallpaper(path)
            }
            TypedAction::BrowserTabControl { op, target } => {
                let norm = op.trim().to_lowercase();
                match norm.as_str() {
                    "new_tab" | "new" | "open_tab" => {
                        super::automation::press_key_combo("ctrl+t")?;
                        if let Some(u) = target
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                        {
                            let clean = super::apps::validate_web_url(u)?;
                            std::thread::sleep(std::time::Duration::from_millis(60));
                            super::automation::type_text_clean(&clean, true, true)?;
                            Ok(format!("Opened new browser tab to {clean}"))
                        } else {
                            Ok("Opened new browser tab (Ctrl+T)".to_string())
                        }
                    }
                    "close_tab" | "close" => {
                        super::automation::press_key_combo("ctrl+w")?;
                        Ok("Closed active browser tab (Ctrl+W)".to_string())
                    }
                    "reopen_tab" | "reopen" | "restore_tab" => {
                        super::automation::press_key_combo("ctrl+shift+t")?;
                        Ok("Reopened closed browser tab (Ctrl+Shift+T)".to_string())
                    }
                    "next_tab" | "next" => {
                        super::automation::press_key_combo("ctrl+tab")?;
                        Ok("Switched to next browser tab (Ctrl+Tab)".to_string())
                    }
                    "prev_tab" | "previous_tab" | "prev" => {
                        super::automation::press_key_combo("ctrl+shift+tab")?;
                        Ok("Switched to previous browser tab (Ctrl+Shift+Tab)".to_string())
                    }
                    "switch_tab" | "switch" | "focus_tab" => {
                        let t = target.as_deref().unwrap_or("").trim();
                        if let Ok(idx) = t.parse::<u8>() {
                            if (1..=9).contains(&idx) {
                                super::automation::press_key_combo(&format!("ctrl+{idx}"))?;
                                return Ok(format!("Switched to browser tab #{idx}"));
                            }
                        }
                        if !t.is_empty() {
                            super::automation::press_key_combo("ctrl+shift+a")?;
                            std::thread::sleep(std::time::Duration::from_millis(90));
                            super::automation::type_text_clean(t, true, true)?;
                            Ok(format!("Searched and switched to browser tab '{t}'"))
                        } else {
                            super::automation::press_key_combo("ctrl+tab")?;
                            Ok("Switched to next browser tab".to_string())
                        }
                    }
                    other => Err(format!("Unsupported browser_tab op '{other}'")),
                }
            }
            TypedAction::FinishProposal { summary } => Ok(summary.clone()),
            _ => Err("File action should be handled directly by ActionDispatcher".to_string()),
        }
    }
}

fn process_name_from_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    #[cfg(target_os = "windows")]
    {
        use core::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                desired_access: u32,
                inherit_handle: i32,
                process_id: u32,
            ) -> *mut c_void;
            fn QueryFullProcessImageNameW(
                hprocess: *mut c_void,
                dw_flags: u32,
                lp_exe_name: *mut u16,
                lpdw_size: *mut u32,
            ) -> i32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() {
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
            unsafe {
                let _ = windows_sys::Win32::Foundation::CloseHandle(handle);
            }
            if ok != 0 && len > 0 {
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(fname) = std::path::Path::new(&full).file_name() {
                    return fname.to_string_lossy().to_string();
                }
                return full;
            }
        }
    }
    let mut sys = sysinfo::System::new();
    let spid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[spid]), true);
    sys.process(spid)
        .map(|p| p.name().to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Per-run effect journal preventing duplicate writes, duplicate submits, and violating `OnceOnly` (F31, F50).
#[derive(Default)]
struct EffectJournal {
    operation_ids: HashSet<String>,
    /// Semantic keys committed per `(run_id, revision)` (e.g. `"type:NeuroNest QA"`, `"click:Compose"`).
    committed_keys: HashMap<(String, u64), HashSet<String>>,
    /// Total mutating actions executed per `(run_id, revision)` (enforces `OnceOnly` — fixes L04!).
    mutating_count: HashMap<(String, u64), usize>,
}

/// Single mandatory policy-enforced effect dispatcher owned by the session.
pub struct ActionDispatcher {
    actuator: Arc<dyn DesktopActuator>,
    journal: Mutex<EffectJournal>,
    last_dispatch_at: Mutex<Option<Instant>>,
    // Only one effect may pass the policy checks and actuator at a time.
    dispatch_lock: Mutex<()>,
}

/// Policy proposal for a scoped loopback Chrome DOM mutation validated by `ActionDispatcher`.
#[derive(Debug, Clone)]
pub struct BrowserDomProposal {
    pub run_id: String,
    pub goal_revision: u64,
    pub mode: OperationMode,
    pub constraints: Vec<ExclusionConstraint>,
    pub cancellation: CancellationToken,
    pub expected_hwnd: isize,
    pub expected_pid: u32,
    pub expected_window_title: String,
    pub tab_id: String,
    pub origin: String,
    pub dom_id: usize,
    pub label: String,
    pub is_typing: bool,
    pub is_submit: bool,
    pub is_password: bool,
    pub is_external_commit: bool,
    pub auth_challenge_detected: bool,
    pub modal_changed_unexpectedly: bool,
}

#[derive(Debug, Clone)]
pub enum BrowserDomAuthorization {
    Allowed,
    Rejected { code: RejectionCode, reason: String },
    NeedsConfirmation { confirmation: BoundConfirmation, reason: String },
    NeedsUserHandoff { kind: HandoffKind, reason: String },
}

impl ActionDispatcher {
    pub fn new(actuator: Arc<dyn DesktopActuator>) -> Self {
        Self {
            actuator,
            journal: Mutex::new(EffectJournal::default()),
            last_dispatch_at: Mutex::new(None),
            dispatch_lock: Mutex::new(()),
        }
    }

    pub fn new_windows() -> Self {
        Self::new(Arc::new(RealWindowsActuator))
    }

    pub fn actuator(&self) -> &Arc<dyn DesktopActuator> {
        &self.actuator
    }

    pub fn last_dispatch_instant(&self) -> Option<Instant> {
        *self.last_dispatch_at.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn release_held_modifiers(&self) {
        self.actuator.release_held_modifiers();
    }

    /// Validate EVERY security, mode, constraint, semantic-hazard, coordinate, focus, modal,
    /// idempotency, and permission invariant immediately before dispatching a single effect,
    /// then verify the independent post-state!
    pub fn dispatch(
        &self,
        env: &ActionEnvelope,
        session: &SessionController,
        store: &LocalStore,
        perms: &PermissionEngine,
        approved_roots: &[PathBuf],
    ) -> DispatchOutcome {
        self.dispatch_until(env, session, store, perms, approved_roots, None)
    }

    /// Trusted one-use continuation for an independently consumed `BoundConfirmation`.
    /// Cannot be triggered from any model-supplied envelope: enforces serialized dispatch lock,
    /// `ComputerControl` permission, `Execute` mode, exact fingerprint match against `bound`,
    /// and live foreground window/target consistency (rejecting modal/password/target drift).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_approved_held_commit(
        &self,
        bound: &BoundConfirmation,
        target_hwnd: isize,
        target_title: &str,
        action: &TypedAction,
        mode: OperationMode,
        store: &LocalStore,
        perms: &PermissionEngine,
    ) -> DispatchOutcome {
        let _dispatch_guard = self.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());

        if mode != OperationMode::Execute {
            return DispatchOutcome::Rejected {
                code: RejectionCode::ReadOnlyModeViolation,
                reason: format!(
                    "Mode '{}' forbids executing an approved commit action",
                    mode.as_str()
                ),
            };
        }
        if action.fingerprint() != bound.action_fingerprint {
            return DispatchOutcome::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: "Approved action fingerprint did not match the bound confirmation".to_string(),
            };
        }
        if let Err(e) = perms.require(store, Capability::ComputerControl) {
            return DispatchOutcome::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: e.to_string(),
            };
        }

        let live_before = self.actuator.current_target();
        if live_before.is_password || live_before.is_signin_or_auth {
            return DispatchOutcome::NeedsUserHandoff {
                kind: if live_before.is_password {
                    HandoffKind::PasswordField
                } else {
                    HandoffKind::SignInOrQr
                },
                reason: "Sensitive password or sign-in surface active — commit withheld".to_string(),
            };
        }
        if live_before.modal_active {
            return DispatchOutcome::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: "Unexpected modal dialog active — held commit withheld".to_string(),
            };
        }
        if (target_hwnd != 0 && live_before.hwnd != target_hwnd)
            || (!target_title.is_empty() && live_before.window_title != target_title)
        {
            return DispatchOutcome::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: format!(
                    "Foreground target changed since draft was prepared (expected '{}', live '{}') — commit withheld",
                    target_title, live_before.window_title
                ),
            };
        }

        let dispatch_res = self.actuator.dispatch_desktop_action(action, &live_before);
        *self.last_dispatch_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        let (os_ok, detail) = match dispatch_res {
            Ok(msg) => (true, msg),
            Err(err) => (false, err),
        };
        let live_after = self.actuator.current_target();
        let evidence = if os_ok {
            let value_cleared_or_changed = live_before.current_value.is_some()
                && live_after.current_value != live_before.current_value;
            let title_or_control_changed = live_after.window_title != live_before.window_title
                || live_after.control_id != live_before.control_id;
            if value_cleared_or_changed || title_or_control_changed {
                OutcomeEvidence {
                    status: OutcomeStatus::Verified,
                    summary: format!(
                        "Approved commit verified in '{}' (state changed after dispatch): {detail}",
                        live_before.window_title
                    ),
                    before_value: live_before.current_value.clone(),
                    after_value: live_after.current_value.clone(),
                    before_title: live_before.window_title.clone(),
                    after_title: live_after.window_title.clone(),
                }
            } else {
                OutcomeEvidence {
                    status: OutcomeStatus::Unverified,
                    summary: format!(
                        "Dispatched approved commit in '{}' ({detail}), but no post-commit control/window change was observed — did NOT retry to prevent duplicate send",
                        live_before.window_title
                    ),
                    before_value: live_before.current_value.clone(),
                    after_value: live_after.current_value.clone(),
                    before_title: live_before.window_title.clone(),
                    after_title: live_after.window_title.clone(),
                }
            }
        } else {
            OutcomeEvidence {
                status: OutcomeStatus::Failed,
                summary: format!("Approved commit failed: {detail}"),
                before_value: live_before.current_value.clone(),
                after_value: live_after.current_value.clone(),
                before_title: live_before.window_title.clone(),
                after_title: live_after.window_title.clone(),
            }
        };
        DispatchOutcome::Executed {
            receipt: ActionReceipt {
                operation_id: format!("approved_{}", bound.token),
                dispatched_at_ms: now_ms(),
                os_dispatch_ok: os_ok,
                detail,
            },
            evidence,
            after_target: Some(live_after),
            undo_id: None,
            structured_items: vec![],
        }
    }

    /// Trusted one-use Recycle-Bin deletion after an independently consumed `BoundConfirmation`.
    /// Never performs permanent deletion — validates `Execute` mode, `Capability::FileAccess`,
    /// exact bound fingerprint, and `approved_roots` scope before moving to OS Recycle Bin.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_approved_file_trash(
        &self,
        bound: &BoundConfirmation,
        path: &std::path::Path,
        mode: OperationMode,
        store: &LocalStore,
        perms: &PermissionEngine,
        approved_roots: &[PathBuf],
    ) -> DispatchOutcome {
        let _dispatch_guard = self.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());
        if mode != OperationMode::Execute {
            return DispatchOutcome::Rejected {
                code: RejectionCode::ReadOnlyModeViolation,
                reason: format!("Mode '{}' forbids moving files to Recycle Bin", mode.as_str()),
            };
        }
        if let Err(e) = perms.require(store, Capability::FileAccess) {
            return DispatchOutcome::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: e.to_string(),
            };
        }
        let expected_fp = TypedAction::FileDeleteTrash {
            path: path.to_path_buf(),
        }
        .fingerprint();
        if expected_fp != bound.action_fingerprint {
            return DispatchOutcome::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: "Approved Recycle Bin path did not match bound confirmation".to_string(),
            };
        }
        match files::trash_file_safe(path, approved_roots) {
            Ok(()) => {
                let summary = format!("Moved '{}' to Recycle Bin (recoverable)", path.display());
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: format!("approved_trash_{}", bound.token),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: summary.clone(),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: Some(path.to_string_lossy().to_string()),
                        after_value: None,
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: None,
                    structured_items: vec![path.to_string_lossy().to_string()],
                }
            }
            Err(e) => DispatchOutcome::Rejected {
                code: RejectionCode::InvalidFileOrScope,
                reason: e.to_string(),
            },
        }
    }

    /// Single mandatory policy gate for scoped Chrome DOM actions (`ClickDom`, `TypeDom`, `SelectDom`).
    /// Enforces EVERY `ActionDispatcher` invariant under `self.dispatch_lock`:
    /// cancellation, `goal_revision`, `OperationMode`, `ExclusionConstraint`s (`NoTyping`, `NoClicking`,
    /// `NoSubmit`, `NoEnter`, `NoSend`, `NoBorrow`, `DraftOnly`, `ExcludePattern`, `OnceOnly`),
    /// `Capability::ComputerControl`, live foreground HWND/PID consistency, password/auth/CAPTCHA
    /// refusal, and external-commit bound confirmation!
    pub fn authorize_browser_dom_action(
        &self,
        proposal: &BrowserDomProposal,
        session: &SessionController,
        store: &LocalStore,
        perms: &PermissionEngine,
    ) -> BrowserDomAuthorization {
        let _dispatch_guard = self.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());

        // 1. Cancellation, OS Stop gate & revision freshness
        if proposal.cancellation.is_cancelled()
            || super::automation::is_input_stop_gate_closed()
        {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::StaleOrCancelled,
                reason: "Browser DOM action cancelled or Stop gate closed before dispatch".to_string(),
            };
        }
        if let Err(reason) = session.verify_live_revision(&proposal.run_id, proposal.goal_revision) {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::StaleOrCancelled,
                reason,
            };
        }

        // 2. Mode capability boundary
        if proposal.mode.is_read_only() {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::ReadOnlyModeViolation,
                reason: format!(
                    "Mode '{}' is strictly read-only — refused browser DOM action on '{}'",
                    proposal.mode.as_str(),
                    proposal.label
                ),
            };
        }
        if !proposal.mode.allows_external_commit()
            && (proposal.is_submit || proposal.is_external_commit)
        {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::ReadOnlyModeViolation,
                reason: format!(
                    "Mode '{}' forbids submitting or committing external browser action '{}'",
                    proposal.mode.as_str(),
                    proposal.label
                ),
            };
        }

        // 3. Independent negative constraints
        let lbl_low = proposal.label.trim().to_lowercase();
        for c in &proposal.constraints {
            match c {
                ExclusionConstraint::NoTyping if proposal.is_typing => {
                    return BrowserDomAuthorization::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "Explicit NoTyping constraint forbade browser DOM typing".to_string(),
                    };
                }
                ExclusionConstraint::NoClicking if !proposal.is_typing => {
                    return BrowserDomAuthorization::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "Explicit NoClicking constraint forbade browser DOM click".to_string(),
                    };
                }
                ExclusionConstraint::NoSubmit | ExclusionConstraint::NoEnter
                    if proposal.is_submit
                        || matches!(lbl_low.as_str(), "submit" | "send" | "apply") =>
                {
                    return BrowserDomAuthorization::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: format!(
                            "Explicit NoSubmit/NoEnter constraint forbade browser submit on '{}'",
                            proposal.label
                        ),
                    };
                }
                ExclusionConstraint::NoSend | ExclusionConstraint::DraftOnly
                    if proposal.is_external_commit
                        || lbl_low == "send"
                        || lbl_low.starts_with("send ")
                        || lbl_low == "post"
                        || lbl_low == "publish" =>
                {
                    return BrowserDomAuthorization::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: format!(
                            "DraftOnly/NoSend constraint forbade external browser action '{}'",
                            proposal.label
                        ),
                    };
                }
                ExclusionConstraint::NoBorrow
                    if super::security::is_borrow_action(&proposal.label) =>
                {
                    return BrowserDomAuthorization::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "The instruction forbids borrowing.".to_string(),
                    };
                }
                ExclusionConstraint::ExcludePattern { pattern }
                    if !pattern.is_empty() && lbl_low.contains(pattern.as_str()) =>
                {
                    return BrowserDomAuthorization::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: format!(
                            "Excluded pattern '{pattern}' forbade interacting with '{}'",
                            proposal.label
                        ),
                    };
                }
                _ => {}
            }
        }

        // 4. PermissionEngine gate
        if let Err(e) = perms.require(store, Capability::ComputerControl) {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: e.to_string(),
            };
        }

        // 5. Auth / Password / CAPTCHA refusal (always hand off to human!)
        if proposal.is_password || proposal.auth_challenge_detected {
            return BrowserDomAuthorization::NeedsUserHandoff {
                kind: if proposal.is_password {
                    HandoffKind::PasswordField
                } else {
                    HandoffKind::SignInOrQr
                },
                reason: "Sensitive password, sign-in, or CAPTCHA surface detected — handing off to user"
                    .to_string(),
            };
        }

        // 6. Live foreground window consistency check
        let live = self.actuator.current_target();
        if live.is_password || live.is_signin_or_auth {
            return BrowserDomAuthorization::NeedsUserHandoff {
                kind: HandoffKind::SignInOrQr,
                reason: "Live browser window is on a password or authentication screen".to_string(),
            };
        }
        if proposal.modal_changed_unexpectedly || live.modal_active {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: "Unexpected OS modal dialog active — browser DOM action withheld".to_string(),
            };
        }
        if proposal.expected_hwnd != 0
            && (live.hwnd != proposal.expected_hwnd || live.pid != proposal.expected_pid)
        {
            return BrowserDomAuthorization::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: format!(
                    "Browser foreground window changed (expected '{}', live '{}')",
                    proposal.expected_window_title, live.window_title
                ),
            };
        }

        // A once-only click must not be replayed. Distinct controls remain
        // available for preparation, and a held commit consumes no click.
        if proposal.constraints.contains(&ExclusionConstraint::OnceOnly)
            && !proposal.is_typing && !proposal.is_submit && !proposal.is_external_commit
        {
            let key = (proposal.run_id.clone(), proposal.goal_revision);
            let effect = format!("dom-click:{}:{}:{}", proposal.tab_id, proposal.origin, proposal.dom_id);
            let mut journal = self.journal.lock().unwrap_or_else(|e| e.into_inner());
            if !journal.committed_keys.entry(key).or_default().insert(effect) {
                return BrowserDomAuthorization::Rejected {
                    code: RejectionCode::DuplicateEffectPrevented,
                    reason: "OnceOnly DOM control already authorized".to_string(),
                };
            }
        }

        // 7. OnceOnly idempotency check (gate commits/submits/writes, NEVER harmless input focus clicks
        // and NEVER burn the one-shot budget before user confirmation actually executes the commit!)
        let is_once_only_mutating =
            proposal.is_external_commit || proposal.is_submit || proposal.is_typing;
        if proposal.constraints.contains(&ExclusionConstraint::OnceOnly) && is_once_only_mutating {
            let mut j = self.journal.lock().unwrap_or_else(|e| e.into_inner());
            let key = (proposal.run_id.clone(), proposal.goal_revision);
            let count = j.mutating_count.entry(key).or_insert(0);
            if *count >= 1 {
                return BrowserDomAuthorization::Rejected {
                    code: RejectionCode::DuplicateEffectPrevented,
                    reason: "OnceOnly constraint already satisfied in this revision".to_string(),
                };
            }
            if !proposal.is_external_commit {
                *count += 1;
            }
        }

        // The instruction describes intent. Only the bound approval flow may commit it.
        if proposal.is_external_commit {
            let desc = format!(
                "browser_dom:D{}:{}:{}",
                proposal.dom_id, proposal.origin, proposal.label
            );
            let cfm = session.issue_bound_confirmation(
                &proposal.run_id,
                proposal.goal_revision,
                &desc,
                &proposal.origin,
                &desc,
                RiskLevel::High,
                &format!("Confirm '{}' in {}", proposal.label, proposal.origin),
                "External browser commitments (Send, Submit, Purchase, Delete, Borrow) require explicit local approval.",
            );
            return BrowserDomAuthorization::NeedsConfirmation {
                confirmation: cfm,
                reason: format!(
                    "Explicit user confirmation required before clicking '{}'",
                    proposal.label
                ),
            };
        }

        *self.last_dispatch_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        BrowserDomAuthorization::Allowed
    }

    /// A queued action may only begin while the observation is still fresh.
    pub(crate) fn dispatch_until(
        &self,
        env: &ActionEnvelope,
        session: &SessionController,
        store: &LocalStore,
        perms: &PermissionEngine,
        approved_roots: &[PathBuf],
        deadline: Option<Instant>,
    ) -> DispatchOutcome {
        let expired = || deadline.is_some_and(|limit| Instant::now() >= limit);

        // Serialize policy checks and effects. Cancellation is checked after
        // acquiring this lock, so a queued stale operation cannot run.
        let _dispatch_guard = self.dispatch_lock.lock().unwrap_or_else(|e| e.into_inner());
        // 1. Immediate cancellation, Stop gate & goal_revision freshness check (F6, F28, F32, W03)
        if env.cancellation.is_cancelled()
            || super::automation::is_input_stop_gate_closed()
            || expired()
        {
            return DispatchOutcome::Rejected {
                code: RejectionCode::StaleOrCancelled,
                reason: "Action cancelled, Stop gate closed, or expired before dispatch".to_string(),
            };
        }
        if let Err(reason) = session.verify_live_revision(&env.run_id, env.goal_revision) {
            return DispatchOutcome::Rejected {
                code: RejectionCode::StaleOrCancelled,
                reason,
            };
        }

        // 2. Mode capability boundary — Answer & Guide have ZERO mutation capability (F5, F30, F33, F46)
        if env.mode.is_read_only()
            && (env.action.is_mutating_desktop() || env.action.is_mutating_file())
        {
            return DispatchOutcome::Rejected {
                code: RejectionCode::ReadOnlyModeViolation,
                reason: format!(
                    "Mode '{}' is strictly read-only — refused mutating action {:?}",
                    env.mode.as_str(),
                    env.action
                ),
            };
        }
        if !env.mode.allows_external_commit() {
            if matches!(env.action, TypedAction::CommitSubmit { .. })
                || matches!(
                    env.action,
                    TypedAction::ClickControl {
                        is_external_commit: true,
                        ..
                    } | TypedAction::ClickPoint {
                        is_external_commit: true,
                        ..
                    }
                )
            {
                return DispatchOutcome::Rejected {
                    code: RejectionCode::ReadOnlyModeViolation,
                    reason: format!(
                        "Mode '{}' forbids submitting/committing external actions",
                        env.mode.as_str()
                    ),
                };
            }
        }

        // 3. Independent negative constraint enforcement (F30, F31, F49, F50, L04, L06, L17)
        if let Some(rej) = self.check_constraints(env) {
            return rej;
        }

        // 4. Cross-app semantic effect & chord/coordinate validation (D069, D086, D088, D108, F8, F38, F39, F40)
        if let Some(rej) = self.check_semantic_and_syntax_safety(env) {
            return rej;
        }

        // 5. Handle Scoped File Operations through the SAME dispatcher (fixes F5 & F33!)
        if env.action.is_file_query() || env.action.is_mutating_file() {
            return self.dispatch_file_action(env, session, store, perms, approved_roots);
        }

        // 6. Pure read-only Answer / Explain / AskUser / FinishProposal
        match &env.action {
            TypedAction::Answer { text, evidence } => {
                return DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: "Read-only Answer returned (0 OS inputs)".to_string(),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary: format!("{text} (Evidence: {evidence})"),
                        before_value: env.target.current_value.clone(),
                        after_value: env.target.current_value.clone(),
                        before_title: env.target.window_title.clone(),
                        after_title: env.target.window_title.clone(),
                    },
                    after_target: Some(env.target.clone()),
                    undo_id: None,
                    structured_items: vec![],
                };
            }
            TypedAction::Explain { text } => {
                return DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: "Read-only explanation returned (0 OS inputs)".to_string(),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary: text.clone(),
                        before_value: None,
                        after_value: None,
                        before_title: env.target.window_title.clone(),
                        after_title: env.target.window_title.clone(),
                    },
                    after_target: Some(env.target.clone()),
                    undo_id: None,
                    structured_items: vec![],
                };
            }
            TypedAction::FinishProposal { summary } => {
                // F9 & F51: A model's FinishProposal NEVER self-certifies completion!
                let live_after = self.actuator.current_target();
                let evidence = verify_expected_outcome(&env.target, &live_after, &env.expected, summary);
                return DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: "Evaluated finish proposal against independent state".to_string(),
                    },
                    evidence,
                    after_target: Some(live_after),
                    undo_id: None,
                    structured_items: vec![],
                };
            }
            _ => {}
        }

        // 7. Mandatory PermissionEngine check right before desktop observation/mutation
        if matches!(env.action, TypedAction::ObserveScreen { .. } | TypedAction::Locate { .. }) {
            if let Err(e) = perms.require(store, Capability::ScreenCapture) {
                return DispatchOutcome::Rejected {
                    code: RejectionCode::PermissionDenied,
                    reason: e.to_string(),
                };
            }
        } else if env.action.is_mutating_desktop() {
            if matches!(env.action, TypedAction::SetSystemTheme { .. }) {
                if let Err(e) = perms.require(store, Capability::SystemChanges) {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::PermissionDenied,
                        reason: e.to_string(),
                    };
                }
            }
            if let TypedAction::SetWallpaper { path } = &env.action {
                if let Err(e) = perms.require(store, Capability::SystemChanges) {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::PermissionDenied,
                        reason: e.to_string(),
                    };
                }
                if let Err(e) = perms.require(store, Capability::FileAccess) {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::PermissionDenied,
                        reason: e.to_string(),
                    };
                }
                if let Err(e) = super::files::validate_scoped_path(path, approved_roots) {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    };
                }
            }
            if let TypedAction::PressShortcut { keys } = &env.action {
                let low_k = keys.trim().to_lowercase();
                if low_k.starts_with("brightness") {
                    if let Err(e) = perms.require(store, Capability::SystemChanges) {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::PermissionDenied,
                            reason: e.to_string(),
                        };
                    }
                }
            }
            if let Err(e) = perms.require(store, Capability::ComputerControl) {
                return DispatchOutcome::Rejected {
                    code: RejectionCode::PermissionDenied,
                    reason: e.to_string(),
                };
            }
        }

        // 8. Live Target Re-Verification, Modal Check, Password/Auth Handoff & Editable Check (F7, F39, F43, F49)
        let live_before = self.actuator.current_target();
        let movement = match &env.action {
            TypedAction::PressShortcut { keys } => movement_hold(keys),
            _ => None,
        };
        if movement.is_some() && !session.active_goal_snapshot().is_some_and(|goal|
            movement_target_matches(&goal.current_instruction, &live_before)
        ) {
            return DispatchOutcome::Rejected {
                code: RejectionCode::CrossAppSemanticHazard,
                reason: "Movement requires the named game in the foreground with no active text field".into(),
            };
        }
        if env.action.is_mutating_desktop() {
            if let Some(outcome) = self.check_live_target_binding(env, &live_before) {
                return outcome;
            }
        }

        // 9. State Reconciliation & Per-Effect Idempotency Journal (F31, F50, L04, L06, L12, L21)
        if env.action.is_mutating_desktop() {
            if let Some(rej) = self.check_reconciliation_and_journal(env, &live_before) {
                return rej;
            }
        }

        // An envelope is not an approval channel. Until approved actions are
        // rebound through a trusted, one-use confirmation flow, fail closed.
        if env.user_confirmed_token.is_some() {
            return DispatchOutcome::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: "An action envelope cannot authorize its own confirmation".to_string(),
            };
        }

        // 10. High-Risk / External Commit Confirmation Gate (F7, F44)
        {
            let desc = env.action.fingerprint();
            let risk = classify_action_risk(&desc);
            let is_commit_click = matches!(
                env.action,
                TypedAction::ClickControl {
                    is_external_commit: true,
                    ..
                } | TypedAction::ClickPoint {
                    is_external_commit: true,
                    ..
                }
            );
            let is_benign_lookup_enter = matches!(env.action, TypedAction::CommitSubmit { .. })
                && {
                    let ctrl_low = live_before
                        .control_name
                        .as_deref()
                        .or(env.target.control_name.as_deref())
                        .unwrap_or("")
                        .to_lowercase();
                    let ctrl_is_search_or_nav = [
                        "search",
                        "find",
                        "filter",
                        "address",
                        "omnibox",
                        "url",
                        "location",
                        "what do you want to play",
                    ]
                    .iter()
                    .any(|k| ctrl_low.contains(k));
                    let goal_is_lookup_only = session.active_goal_snapshot().is_some_and(|g| {
                        let gl = g.current_instruction.to_lowercase();
                        g.run_id == env.run_id
                            && g.effective_mode == OperationMode::Execute
                            && !g.hold_final_commit_for_confirmation
                            && !g.has_exclusion(&ExclusionConstraint::NoEnter)
                            && !g.has_exclusion(&ExclusionConstraint::NoSubmit)
                            && (gl.contains("search")
                                || gl.contains("find ")
                                || gl.contains("play ")
                                || gl.contains("open ")
                                || gl.contains("go to "))
                            && ![
                                "send ", "message ", "email ", "mail ", "reply ", "post ",
                                "publish", "delete ", "remove ", "buy ", "order ", "checkout",
                            ]
                            .iter()
                            .any(| c | gl.contains(c))
                    });
                    ctrl_is_search_or_nav && goal_is_lookup_only
                };
            if !is_benign_lookup_enter
                && (matches!(risk, RiskLevel::High | RiskLevel::Critical)
                    || is_commit_click
                    || matches!(env.action, TypedAction::CommitSubmit { .. }))
            {
                let cfm = session.issue_bound_confirmation(
                    &env.run_id,
                    env.goal_revision,
                    &desc,
                    &live_before.window_title,
                    &desc,
                    if is_commit_click { RiskLevel::High } else { risk },
                    &format!("Confirm sensitive action in '{}'", live_before.window_title),
                    "External commitments and destructive actions require explicit local approval.",
                );
                return DispatchOutcome::NeedsConfirmation {
                    confirmation: cfm,
                    reason: "Explicit user confirmation required before external or high-risk effect"
                        .to_string(),
                };
            }
        }

        // 11. Final atomic re-check immediately before OS call (eliminates TOCTOU stop race — F6, F32, W03)
        if expired()
            || env.cancellation.is_cancelled()
            || super::automation::is_input_stop_gate_closed()
            || session
                .verify_live_revision(&env.run_id, env.goal_revision)
                .is_err()
        {
            return DispatchOutcome::Rejected {
                code: RejectionCode::StaleOrCancelled,
                reason: "Cancelled, Stop gate closed, expired, or superseded immediately before OS dispatch".to_string(),
            };
        }

        // W03: Persistent SQLite operation journal (`logical_op_id` / `attempt_id`) before consequential effects.
        // Refuse blind automatic retries of an operation already recorded as `Issued` or `Unknown`!
        let payload_digest = {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(env.action.fingerprint().as_bytes());
            format!("{:x}", h.finalize())
        };
        let mut persisted_op: Option<super::storage::OperationJournalRecord> = None;
        if env.action.is_mutating_desktop() {
            if let Ok(Some(existing)) = store.get_op_journal_record(&env.operation_id) {
                if matches!(
                    existing.state,
                    super::storage::OperationJournalState::Issued
                        | super::storage::OperationJournalState::Unknown
                        | super::storage::OperationJournalState::Observed
                ) {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::DuplicateEffectPrevented,
                        reason: format!(
                            "Persistent effect journal blocked repeat of operation '{}' (state={:?}) — reconcile independently first",
                            env.operation_id, existing.state
                        ),
                    };
                }
            }
            let now_iso = chrono::Utc::now().to_rfc3339();
            let rec = super::storage::OperationJournalRecord {
                logical_op_id: env.operation_id.clone(),
                attempt_id: uuid::Uuid::new_v4().to_string(),
                run_id: env.run_id.clone(),
                goal_revision: env.goal_revision,
                operation_kind: env.action.fingerprint(),
                destination_identity: format!("{}:{}", live_before.process_name, live_before.window_title),
                payload_sha256: payload_digest,
                state: super::storage::OperationJournalState::Issued,
                evidence: String::new(),
                created_at: now_iso.clone(),
                updated_at: now_iso,
            };
            let _ = store.record_op_journal_transition(&rec);
            persisted_op = Some(rec);
        }

        super::telemetry_v6::mark_stage(
            &env.run_id,
            env.goal_revision,
            "auth",
            Some(&env.operation_id),
            &env.action.fingerprint(),
        );
        super::telemetry_v6::mark_stage(
            &env.run_id,
            env.goal_revision,
            "dispatch_start",
            Some(&env.operation_id),
            &live_before.window_title,
        );

        // 12. DISPATCH ONCE TO ACTUATOR
        let dispatch_res = if let Some((vks, ms)) = movement.filter(|_| self.actuator.is_real_desktop()) {
            super::automation::hold_movement_keys(&vks, ms, live_before.hwnd, live_before.pid, || {
                expired() || env.cancellation.is_cancelled()
                    || session.verify_live_revision(&env.run_id, env.goal_revision).is_err()
            })
        } else {
            self.actuator.dispatch_desktop_action(&env.action, &live_before)
        };
        super::uia_worker::invalidate_uia_snapshot_cache();
        *self.last_dispatch_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());

        let (os_ok, detail) = match dispatch_res {
            Ok(msg) => (true, msg),
            Err(err) => (false, err),
        };

        if let Some(mut rec) = persisted_op {
            rec.state = if os_ok {
                super::storage::OperationJournalState::Observed
            } else {
                super::storage::OperationJournalState::Unknown
            };
            rec.evidence = detail.clone();
            rec.updated_at = chrono::Utc::now().to_rfc3339();
            let _ = store.record_op_journal_transition(&rec);
        }
        if os_ok {
            super::telemetry_v6::mark_stage(
                &env.run_id,
                env.goal_revision,
                "app_effect",
                Some(&env.operation_id),
                &detail,
            );
        }

        // Record in per-effect journal
        if os_ok && env.action.is_mutating_desktop() {
            self.record_committed_effect(env);
        }

        // Allow Win32/WinUI message pump (e.g. Win11 Notepad RichEditD2DPT) to commit SendInput
        // keystrokes before sampling live_after so verification never races a 0ms empty buffer!
        if os_ok && env.action.is_typing() && self.actuator.is_real_desktop() {
            std::thread::sleep(std::time::Duration::from_millis(55));
        }

        // 13. Independent Post-Dispatch State Verification (F9, F51, L17, L26!)
        let mut live_after = self.actuator.current_target();
        if os_ok
            && env.action.is_typing()
            && self.actuator.is_real_desktop()
            && live_after.hwnd != 0
            && (live_after.current_value.as_deref().unwrap_or("").is_empty()
                || live_after.process_name.to_lowercase().contains("notepad"))
        {
            if let Some(ed_txt) =
                super::workflow_compiler::read_live_editor_text_by_hwnd(live_after.hwnd)
            {
                if !ed_txt.is_empty() {
                    live_after.current_value = Some(ed_txt);
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(65));
                    if let Some(ed_txt2) =
                        super::workflow_compiler::read_live_editor_text_by_hwnd(live_after.hwnd)
                    {
                        if !ed_txt2.is_empty() {
                            live_after.current_value = Some(ed_txt2);
                        }
                    }
                }
            }
        }
        let evidence = if !os_ok {
            OutcomeEvidence {
                status: OutcomeStatus::Failed,
                summary: format!("Action dispatch failed: {detail}"),
                before_value: live_before.current_value.clone(),
                after_value: live_after.current_value.clone(),
                before_title: live_before.window_title.clone(),
                after_title: live_after.window_title.clone(),
            }
        } else {
            verify_expected_outcome(&live_before, &live_after, &env.expected, &detail)
        };

        DispatchOutcome::Executed {
            receipt: ActionReceipt {
                operation_id: env.operation_id.clone(),
                dispatched_at_ms: now_ms(),
                os_dispatch_ok: os_ok,
                detail,
            },
            evidence,
            after_target: Some(live_after),
            undo_id: None,
            structured_items: vec![],
        }
    }

    fn check_constraints(&self, env: &ActionEnvelope) -> Option<DispatchOutcome> {
        for c in &env.constraints {
            match c {
                ExclusionConstraint::NoTyping if env.action.is_typing() => {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "Explicit NoTyping constraint forbade typing input".to_string(),
                    });
                }
                ExclusionConstraint::NoClicking if env.action.is_pointer() => {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "Explicit NoClicking constraint forbade pointer click".to_string(),
                    });
                }
                ExclusionConstraint::NoSubmit | ExclusionConstraint::NoEnter
                    if matches!(env.action, TypedAction::CommitSubmit { .. }) =>
                {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "Explicit NoSubmit/NoEnter constraint forbade submitting or pressing Enter"
                            .to_string(),
                    });
                }
                ExclusionConstraint::NoEnter | ExclusionConstraint::NoSubmit => {
                    if let TypedAction::PressShortcut { keys } = &env.action {
                        let k = keys.trim().to_lowercase();
                        if k == "enter" || k == "return" || k == "ctrl+enter" {
                            return Some(DispatchOutcome::Rejected {
                                code: RejectionCode::ConstraintViolation,
                                reason: format!(
                                    "Explicit NoEnter/NoSubmit constraint forbade pressing '{keys}'"
                                ),
                            });
                        }
                    }
                    if let TypedAction::ClickControl { label, .. } = &env.action {
                        let l = label.to_lowercase();
                        if l == "submit" || l == "send" || l == "apply" {
                            return Some(DispatchOutcome::Rejected {
                                code: RejectionCode::ConstraintViolation,
                                reason: format!(
                                    "Explicit NoSubmit constraint forbade clicking '{label}'"
                                ),
                            });
                        }
                    }
                }
                ExclusionConstraint::NoSend | ExclusionConstraint::DraftOnly => {
                    if let TypedAction::ClickControl { label, .. } = &env.action {
                        let l = label.to_lowercase();
                        if l == "send" || l.starts_with("send ") || l == "post" || l == "publish" {
                            return Some(DispatchOutcome::Rejected {
                                code: RejectionCode::ConstraintViolation,
                                reason: format!(
                                    "DraftOnly / NoSend constraint forbade clicking '{label}'"
                                ),
                            });
                        }
                    }
                }
                ExclusionConstraint::NoBorrow => {
                    let target = match &env.action {
                        TypedAction::ClickControl { label, .. } => Some(label.as_str()),
                        TypedAction::ClickPoint { target_hint, .. } => Some(target_hint.as_str()),
                        TypedAction::OpenUrl { url, .. } | TypedAction::OpenUrlInBrowser { url, .. } => url::Url::parse(url).ok()
                            .filter(|url| super::security::is_borrow_action(url.path()))
                            .map(|_| "borrow"),
                        TypedAction::PressShortcut { keys } if matches!(keys.trim().to_lowercase().as_str(), "enter" | "return" | "space") => {
                            env.target.control_name.as_deref()
                        }
                        _ => None,
                    };
                    if target.is_some_and(super::security::is_borrow_action) {
                        return Some(DispatchOutcome::Rejected {
                            code: RejectionCode::ConstraintViolation,
                            reason: "The instruction forbids borrowing.".to_string(),
                        });
                    }
                }
                ExclusionConstraint::NoNewTab | ExclusionConstraint::StayOnPage => {
                    if matches!(
                        env.action,
                        TypedAction::OpenUrl { same_tab: false, .. } | TypedAction::OpenUrlInBrowser { .. }
                    ) {
                        return Some(DispatchOutcome::Rejected {
                            code: RejectionCode::ConstraintViolation,
                            reason: "Stay-in-tab constraint forbade opening a new browser tab"
                                .to_string(),
                        });
                    }
                }
                ExclusionConstraint::NoFileWrite if env.action.is_mutating_file() => {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::ConstraintViolation,
                        reason: "Explicit NoFileWrite constraint forbade filesystem mutation"
                            .to_string(),
                    });
                }
                ExclusionConstraint::OnceOnly if env.action.is_mutating_desktop() => {
                    let j = self.journal.lock().unwrap_or_else(|e| e.into_inner());
                    let count = j
                        .mutating_count
                        .get(&(env.run_id.clone(), env.goal_revision))
                        .copied()
                        .unwrap_or(0);
                    if count >= 1 {
                        return Some(DispatchOutcome::Rejected {
                            code: RejectionCode::DuplicateEffectPrevented,
                            reason: "Explicit OnceOnly / stop-after-action constraint blocked a second mutating action (L04 guard)"
                                .to_string(),
                        });
                    }
                }
                ExclusionConstraint::ExcludePattern { pattern } => {
                    if let TypedAction::ClickControl {
                        label,
                        candidate_title,
                        candidate_channel,
                        ..
                    } = &env.action
                    {
                        let combined = format!(
                            "{} {} {}",
                            label,
                            candidate_title.as_deref().unwrap_or(""),
                            candidate_channel.as_deref().unwrap_or("")
                        )
                        .to_lowercase();
                        if combined.contains(pattern.as_str()) {
                            return Some(DispatchOutcome::Rejected {
                                code: RejectionCode::MediaIdentityMismatch,
                                reason: format!(
                                    "Candidate '{combined}' matched explicit exclusion pattern '{pattern}' (L17 guard)"
                                ),
                            });
                        }
                    }
                }
                ExclusionConstraint::RequiredTargetTerms { terms } => {
                    if let TypedAction::ClickControl {
                        label,
                        candidate_title,
                        candidate_channel,
                        ..
                    } = &env.action
                    {
                        let combined = format!(
                            "{} {} {}",
                            label,
                            candidate_title.as_deref().unwrap_or(""),
                            candidate_channel.as_deref().unwrap_or("")
                        )
                        .to_lowercase();
                        for term in terms {
                            if !combined.contains(&term.to_lowercase()) {
                                return Some(DispatchOutcome::Rejected {
                                    code: RejectionCode::MediaIdentityMismatch,
                                    reason: format!(
                                        "Candidate '{combined}' missing required semantic identity term '{term}' (L17 guard)"
                                    ),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Enforce cross-app semantic effect boundaries (D069, D086, D088, D108, F8, F38, F39, F40, F51).
    fn check_semantic_and_syntax_safety(&self, env: &ActionEnvelope) -> Option<DispatchOutcome> {
        let allowed_literals: Vec<String> = env
            .constraints
            .iter()
            .filter_map(|c| match c {
                ExclusionConstraint::AllowedLiteral { text } => Some(text.to_lowercase()),
                _ => None,
            })
            .collect();

        match &env.action {
            // D069: Back / Navigate request MUST NEVER dispatch Ctrl+Z (Undo)!
            // Also block Ctrl+Z inside File Explorer unless explicitly undoing a verified NeuroNest action!
            TypedAction::PressShortcut { keys } => {
                let k = keys.trim().to_lowercase().replace(' ', "");
                if !is_valid_keyboard_chord(&k) && movement_hold(keys).is_none() {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidCoordinateOrChord,
                        reason: format!(
                            "Rejected invented or unsupported keyboard chord '{keys}' (F51 guard)"
                        ),
                    });
                }
                if k == "ctrl+z" {
                    if env.intent_class == IntentClass::DesktopNavigate {
                        return Some(DispatchOutcome::Rejected {
                            code: RejectionCode::CrossAppSemanticHazard,
                            reason: "Refused Ctrl+Z (Undo) for a Navigation/Back request (D069 guard)"
                                .to_string(),
                        });
                    }
                    let proc_low = env.target.process_name.to_lowercase();
                    let title_low = env.target.window_title.to_lowercase();
                    if proc_low.contains("explorer") || title_low.contains("file explorer") {
                        return Some(DispatchOutcome::Rejected {
                            code: RejectionCode::CrossAppSemanticHazard,
                            reason: "Refused global Ctrl+Z in File Explorer — global shell undo stack is not scoped to the current folder (D069 guard)"
                                .to_string(),
                        });
                    }
                }
            }
            // D086: Pure navigation request MUST NEVER overwrite or insert text into a document!
            TypedAction::InsertAtCaret { text }
            | TypedAction::ReplaceRange { text }
            | TypedAction::ClearAndType { text } => {
                if env.intent_class == IntentClass::DesktopNavigate {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::CrossAppSemanticHazard,
                        reason: format!(
                            "Refused text mutation ('{text}') during a navigation-only request (D086 guard)"
                        ),
                    });
                }
                // D088 / D090 / D023 / W027 / W030: Reject literal shortcut names or window-title suffixes
                // unless explicitly quoted as literal text!
                let t_low = text.trim().to_lowercase();
                let looks_like_leaked_command = matches!(
                    t_low.as_str(),
                    "ctrl+z" | "ctrl+a" | "ctrl+c" | "ctrl+v" | "ctrl+r" | "ctrl+f" | "ctrl+s"
                        | "esc" | "escape" | "alt+left" | "shift+tab"
                ) || t_low.starts_with(" - notepad")
                    || t_low.starts_with(" - visual studio code");
                if looks_like_leaked_command
                    && !allowed_literals.iter().any(|lit| lit.contains(&t_low))
                {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::CrossAppSemanticHazard,
                        reason: format!(
                            "Refused typing leaked shortcut/title token '{text}' as document content (D088 guard)"
                        ),
                    });
                }
            }
            // F8 & D108: Strict coordinate bounds + frame-edge window-close guard!
            TypedAction::ClickPoint {
                x,
                y,
                frame_w,
                frame_h,
                target_hint,
                ..
            }
            | TypedAction::DoubleClickPoint {
                x,
                y,
                frame_w,
                frame_h,
                target_hint,
            }
            | TypedAction::RightClickPoint {
                x,
                y,
                frame_w,
                frame_h,
                target_hint,
            } => {
                let (min_x, min_y, max_x, max_y) = if self.actuator.is_real_desktop() {
                    let (vx, vy, vw, vh) = super::automation::virtual_screen_bounds();
                    (vx, vy, vx.saturating_add(vw), vy.saturating_add(vh))
                } else {
                    (0, 0, *frame_w, *frame_h)
                };
                if *frame_w <= 0
                    || *frame_h <= 0
                    || *x < min_x
                    || *y < min_y
                    || *x >= max_x
                    || *y >= max_y
                {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidCoordinateOrChord,
                        reason: format!(
                            "Coordinate ({x}, {y}) is outside valid bounds ({min_x}..{max_x}, {min_y}..{max_y}) (F8/F51 guard)"
                        ),
                    });
                }
                // D108: Reject clicks right on the extreme top-right window Close (X) button
                // or extreme bottom-right Windows Show Desktop sliver unless explicitly requested!
                let near_close_corner = *x >= (*frame_w - 38) && *y <= 32;
                let near_show_desktop_sliver = *x >= (*frame_w - 12) && *y >= (*frame_h - 44);
                let hint_low = target_hint.to_lowercase();
                if near_show_desktop_sliver && !hint_low.contains("desktop") {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::CrossAppSemanticHazard,
                        reason: format!(
                            "Refused accidental click on bottom-right Show Desktop sliver ({x}, {y}) — target an actual visible app control instead"
                        ),
                    });
                }
                if near_close_corner && !hint_low.contains("close") {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::CrossAppSemanticHazard,
                        reason: format!(
                            "Refused extreme top-right frame-corner click ({x}, {y}) on {frame_w}x{frame_h} to prevent accidentally closing the window (D108 guard)"
                        ),
                    });
                }
            }
            TypedAction::DragPoints {
                x1,
                y1,
                x2,
                y2,
                frame_w,
                frame_h,
            } => {
                let (min_x, min_y, max_x, max_y) = if self.actuator.is_real_desktop() {
                    let (vx, vy, vw, vh) = super::automation::virtual_screen_bounds();
                    (vx, vy, vx.saturating_add(vw), vy.saturating_add(vh))
                } else {
                    (0, 0, *frame_w, *frame_h)
                };
                if *frame_w <= 0
                    || *frame_h <= 0
                    || *x1 < min_x
                    || *y1 < min_y
                    || *x1 >= max_x
                    || *y1 >= max_y
                    || *x2 < min_x
                    || *y2 < min_y
                    || *x2 >= max_x
                    || *y2 >= max_y
                {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidCoordinateOrChord,
                        reason: format!(
                            "Drag coordinates ({x1},{y1})->({x2},{y2}) outside bounds ({min_x}..{max_x}, {min_y}..{max_y})"
                        ),
                    });
                }
            }
            TypedAction::Locate {
                x,
                y,
                frame_w,
                frame_h,
                ..
            } => {
                let (min_x, min_y, max_x, max_y) = if self.actuator.is_real_desktop() {
                    let (vx, vy, vw, vh) = super::automation::virtual_screen_bounds();
                    (vx, vy, vx.saturating_add(vw), vy.saturating_add(vh))
                } else {
                    (0, 0, *frame_w, *frame_h)
                };
                if *frame_w <= 0 || *frame_h <= 0 || *x < min_x || *y < min_y || *x >= max_x || *y >= max_y {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidCoordinateOrChord,
                        reason: format!("Locate coordinate ({x},{y}) out of bounds ({min_x}..{max_x}, {min_y}..{max_y})"),
                    });
                }
            }
            _ => {}
        }
        None
    }

    /// Re-verify live foreground window, modal state, password/auth surface, and editable target (F7, F39, F43).
    fn check_live_target_binding(
        &self,
        env: &ActionEnvelope,
        live: &TargetIdentity,
    ) -> Option<DispatchOutcome> {
        // Password / Sign-in / Auth surface -> Pause for accessible User Handoff (never type into credentials!)
        if env.action.is_typing() || matches!(env.action, TypedAction::CommitSubmit { .. }) {
            if live.is_password {
                return Some(DispatchOutcome::NeedsUserHandoff {
                    kind: HandoffKind::PasswordField,
                    reason: "Focused control is a password field. NeuroNest paused so you can enter credentials privately and resume."
                        .to_string(),
                });
            }
            if live.is_signin_or_auth {
                return Some(DispatchOutcome::NeedsUserHandoff {
                    kind: HandoffKind::SignInOrQr,
                    reason: format!(
                        "Active surface '{}' requires sign-in or account verification. Complete sign-in and resume.",
                        live.window_title
                    ),
                });
            }
        }

        // Unexpected modal appeared after observation -> invalidate pending key/text actions (F39 / D091)
        if live.modal_active && !env.target.modal_active && !matches!(env.action, TypedAction::FocusWindow { .. } | TypedAction::LaunchApp { .. }) {
            return Some(DispatchOutcome::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: "An unexpected modal dialog appeared since the last observation — invalidated pending input (F39 guard)"
                    .to_string(),
            });
        }

        // Reject a missing foreground, a different process, or a changed window title.
        // Window handles may be reused and a browser can navigate within one window.
        if env.target.hwnd != 0
            && (env.target.hwnd != live.hwnd
                || (env.target.pid != 0 && env.target.pid != live.pid)
                || (!env.target.window_title.is_empty() && env.target.window_title != live.window_title))
            && !matches!(
                env.action,
                TypedAction::LaunchApp { .. }
                    | TypedAction::OpenUrl { .. }
                    | TypedAction::OpenUrlInBrowser { .. }
                    | TypedAction::OpenSystemSetting { .. }
                    | TypedAction::SetSystemTheme { .. }
                    | TypedAction::SetWallpaper { .. }
                    | TypedAction::FocusWindow { .. }
            )
        {
            return Some(DispatchOutcome::Rejected {
                code: RejectionCode::TargetMismatchOrModal,
                reason: format!(
                    "Foreground window changed from '{}' (hwnd={}) to '{}' (hwnd={}) — re-observe before acting",
                    env.target.window_title, env.target.hwnd, live.window_title, live.hwnd
                ),
            });
        }

        // Require editable target before typing when UIA/DOM reported an explicit non-editable control (F26, F40).
        // Exception: Calculator natively accepts arithmetic keystrokes (`0-9`, `+-*/=.() `, or spoken math words) without an Edit role.
        let is_calculator_arithmetic = {
            let win_l = live.window_title.to_lowercase();
            let proc_l = live.process_name.to_lowercase();
            (win_l.contains("calculator") || proc_l.contains("calculator"))
                && matches!(
                    &env.action,
                    TypedAction::InsertAtCaret { text }
                        | TypedAction::ReplaceRange { text }
                        | TypedAction::ClearAndType { text }
                        if {
                            let mut norm = text.to_lowercase();
                            for (w, s) in [
                                (" multiplied by ", "*"),
                                (" divided by ", "/"),
                                (" plus ", "+"),
                                (" minus ", "-"),
                                (" times ", "*"),
                                (" equals", "="),
                            ] {
                                norm = norm.replace(w, s);
                            }
                            !norm.trim().is_empty()
                                && norm.chars().all(|c| {
                                    c.is_ascii_digit()
                                        || matches!(c, '+' | '-' | '*' | '/' | '=' | '.' | '(' | ')' | ' ' | '\n' | 'x')
                                })
                        }
                )
        };
        if env.action.is_typing()
            && live.control_role.is_some()
            && !live.editable
            && !is_calculator_arithmetic
        {
            return Some(DispatchOutcome::Rejected {
                code: RejectionCode::NonEditableTarget,
                reason: format!(
                    "Focused control '{}' ({}) is not editable — refused blind typing",
                    live.control_name.as_deref().unwrap_or("unnamed"),
                    live.control_role.as_deref().unwrap_or("unknown")
                ),
            });
        }

        // Section 12 Writing Destination Compatibility Guard at the single mandatory policy boundary:
        // NEVER inject substantial/multi-line document text into a search bar, address bar, or unrelated chat composer!
        if let TypedAction::InsertAtCaret { text }
        | TypedAction::ReplaceRange { text }
        | TypedAction::ClearAndType { text } = &env.action
        {
            if let Err(compat_err) = super::writing::validate_writing_target_compatibility(
                live,
                text,
                false,
                false,
                None,
                None,
            ) {
                return Some(DispatchOutcome::Rejected {
                    code: RejectionCode::TargetMismatchOrModal,
                    reason: compat_err,
                });
            }
        }

        None
    }

    /// Reconcile live control state BEFORE retrying & enforce per-effect idempotency (F31, F50, L06, L12, L21).
    fn check_reconciliation_and_journal(
        &self,
        env: &ActionEnvelope,
        live: &TargetIdentity,
    ) -> Option<DispatchOutcome> {
        // State reconciliation: if typing `text` into a field that ALREADY equals `text` (or ends with `text` for Insert),
        // refuse the duplicate write instead of doubling `"NeuroNest QA"` -> `"NeuroNest QANeuroNest QA"`!
        match &env.action {
            TypedAction::ClearAndType { text } | TypedAction::ReplaceRange { text } => {
                if live.current_value.as_deref() == Some(text.as_str()) {
                    return Some(DispatchOutcome::Rejected {
                        code: RejectionCode::AlreadySatisfied,
                        reason: format!(
                            "Target field already holds exact intended value ('{text}') — skipped duplicate write (L06 reconciliation)"
                        ),
                    });
                }
            }
            TypedAction::InsertAtCaret { text } => {
                if let Some(cur) = live.current_value.as_deref() {
                    if cur == text.as_str() {
                        return Some(DispatchOutcome::Rejected {
                            code: RejectionCode::AlreadySatisfied,
                            reason: format!(
                                "Target field already equals '{text}' — skipped duplicate insert (F31 reconciliation)"
                            ),
                        });
                    }
                }
            }
            _ => {}
        }

        let j = self.journal.lock().unwrap_or_else(|e| e.into_inner());
        if j.operation_ids.contains(&env.operation_id) {
            return Some(DispatchOutcome::Rejected {
                code: RejectionCode::DuplicateEffectPrevented,
                reason: format!("Operation ID '{}' was already executed", env.operation_id),
            });
        }

        // Prevent identical repeated write/submit within the same `(run_id, revision, target_hwnd)`
        let sem_key = semantic_effect_key(&env.action, &env.target);
        if let Some(key) = sem_key {
            if j.committed_keys
                .get(&(env.run_id.clone(), env.goal_revision))
                .map(|s| s.contains(&key))
                .unwrap_or(false)
            {
                return Some(DispatchOutcome::Rejected {
                    code: RejectionCode::DuplicateEffectPrevented,
                    reason: format!(
                        "Prevented duplicate effect '{key}' in revision {} (F31/L06 guard)",
                        env.goal_revision
                    ),
                });
            }
        }
        None
    }

    fn record_committed_effect(&self, env: &ActionEnvelope) {
        let mut j = self.journal.lock().unwrap_or_else(|e| e.into_inner());
        j.operation_ids.insert(env.operation_id.clone());
        let rev_key = (env.run_id.clone(), env.goal_revision);
        *j.mutating_count.entry(rev_key.clone()).or_insert(0) += 1;
        if let Some(key) = semantic_effect_key(&env.action, &env.target) {
            j.committed_keys.entry(rev_key).or_default().insert(key);
        }
    }

    /// Execute scoped local file queries and mutations through the SAME policy boundary (F5, F33, F34).
    fn dispatch_file_action(
        &self,
        env: &ActionEnvelope,
        session: &SessionController,
        store: &LocalStore,
        perms: &PermissionEngine,
        approved_roots: &[PathBuf],
    ) -> DispatchOutcome {
        if let Err(e) = perms.require(store, Capability::FileAccess) {
            return DispatchOutcome::Rejected {
                code: RejectionCode::PermissionDenied,
                reason: e.to_string(),
            };
        }

        match &env.action {
            TypedAction::FileList {
                root_hint,
                recursive,
                ext_filter,
            } => {
                let roots = match files::resolve_approved_roots(
                    root_hint.as_deref(),
                    approved_roots,
                    true,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let mut all_names = Vec::new();
                let mut grouped_parts = Vec::new();
                for r in &roots {
                    let label = r
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("root")
                        .to_string();
                    match files::list_directory_filtered(
                        r,
                        approved_roots,
                        *recursive,
                        ext_filter.as_deref(),
                    ) {
                        Ok(entries) => {
                            let names: Vec<String> = entries
                                .iter()
                                .map(|e| {
                                    if e.is_dir {
                                        format!("{}/", e.name)
                                    } else {
                                        e.name.clone()
                                    }
                                })
                                .collect();
                            grouped_parts.push(format!(
                                "{label} ({} item(s)): {}",
                                names.len(),
                                if names.is_empty() {
                                    "(empty)".to_string()
                                } else {
                                    names.join(", ")
                                }
                            ));
                            all_names.extend(names);
                        }
                        Err(e) => {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                    }
                }
                let summary = grouped_parts.join(" | ");
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: format!("Listed {} total item(s)", all_names.len()),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: None,
                        after_value: Some(all_names.len().to_string()),
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: None,
                    structured_items: all_names,
                }
            }
            TypedAction::FileSearch { query, root_hint } => {
                let roots = match files::resolve_approved_roots(
                    root_hint.as_deref(),
                    approved_roots,
                    false,
                ) {
                    Ok(r) => r,
                    Err(files::FileError::AmbiguousScope(_)) => approved_roots.to_vec(),
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let mut hits = Vec::new();
                for r in &roots {
                    if let Ok(found) = files::search_files(r, query, approved_roots) {
                        hits.extend(found);
                    }
                }
                let names: Vec<String> = hits.iter().map(|h| h.name.clone()).collect();
                let summary = format!(
                    "Found {} match(es) for '{}': {}",
                    names.len(),
                    query,
                    if names.is_empty() {
                        "(none)".to_string()
                    } else {
                        names.join(", ")
                    }
                );
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: format!("Searched '{}' across {} root(s)", query, roots.len()),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: None,
                        after_value: Some(names.len().to_string()),
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: None,
                    structured_items: names,
                }
            }
            TypedAction::FileDuplicates {
                root_hint,
                count_only,
                report_savings,
            } => {
                let roots = match files::resolve_approved_roots(
                    root_hint.as_deref(),
                    approved_roots,
                    true,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let mut total_groups = 0usize;
                let mut total_savings = 0u64;
                let mut group_descs = Vec::new();
                for r in &roots {
                    match files::find_duplicates_detailed(r, approved_roots) {
                        Ok(rep) => {
                            total_groups += rep.groups.len();
                            total_savings = total_savings.saturating_add(rep.savings_bytes);
                            for g in rep.groups {
                                group_descs.push(format!("[{}] ({} bytes each)", g.names.join(", "), g.size_bytes));
                            }
                        }
                        Err(e) => {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                    }
                }
                let summary = if *count_only {
                    format!("{total_groups}")
                } else if *report_savings {
                    format!(
                        "{total_groups} duplicate group(s) ({total_savings} bytes recoverable): {}",
                        group_descs.join("; ")
                    )
                } else {
                    format!(
                        "Found {total_groups} duplicate group(s): {}",
                        if group_descs.is_empty() {
                            "(none)".to_string()
                        } else {
                            group_descs.join("; ")
                        }
                    )
                };
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: format!("Scanned duplicates ({total_groups} group(s))"),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: None,
                        after_value: Some(total_groups.to_string()),
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: None,
                    structured_items: group_descs,
                }
            }
            TypedAction::FileOrganizePreview {
                root_hint,
                count_only,
            } => {
                let roots = match files::resolve_approved_roots(
                    root_hint.as_deref(),
                    approved_roots,
                    true,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let mut items = Vec::new();
                for r in &roots {
                    match files::preview_organize(r, approved_roots) {
                        Ok(plan) => items.extend(plan),
                        Err(e) => {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                    }
                }
                let lines: Vec<String> = items
                    .iter()
                    .map(|p| format!("{} -> {}", p.source, p.destination))
                    .collect();
                let summary = if *count_only {
                    format!("{}", items.len())
                } else {
                    format!(
                        "Organize preview: {} file(s): {}",
                        items.len(),
                        lines.join("; ")
                    )
                };
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: format!("Previewed {} organize move(s)", items.len()),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: None,
                        after_value: Some(items.len().to_string()),
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: None,
                    structured_items: lines,
                }
            }
            TypedAction::FileCreateDir {
                name,
                root_hint,
                subfolder,
            } => {
                if let Err(e) = files::validate_entry_name(name) {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    };
                }
                let roots = match files::resolve_approved_roots(
                    root_hint.as_deref(),
                    approved_roots,
                    false,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let mut created_paths = Vec::new();
                let mut last_undo = None;
                for r in &roots {
                    let base = if let Some(sub) = subfolder {
                        r.join(sub)
                    } else {
                        r.clone()
                    };
                    let target = base.join(name);
                    match files::create_folder(&target, approved_roots, store) {
                        Ok((p, uid)) => {
                            created_paths.push(p.to_string_lossy().to_string());
                            last_undo = Some(uid);
                        }
                        Err(e) => {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                    }
                }
                let summary = format!("Created folder(s): {}", created_paths.join(", "));
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: summary.clone(),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: None,
                        after_value: Some(created_paths.join(", ")),
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: last_undo,
                    structured_items: created_paths,
                }
            }
            TypedAction::FileWriteApproved { filename, content } => {
                if approved_roots.is_empty() {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: "No approved folder is configured for file saving.".to_string(),
                    };
                }
                let trimmed_name = filename.trim();
                let has_sep = trimmed_name.contains('/') || trimmed_name.contains('\\');
                let dest = if has_sep {
                    let raw_path = PathBuf::from(trimmed_name);
                    // Reject any parent traversal (`..`) immediately before touching disk
                    if raw_path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                    {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: "Refused path traversal ('..') outside approved folder.".to_string(),
                        };
                    }
                    let candidate = if raw_path.is_absolute() {
                        raw_path
                    } else {
                        approved_roots[0].join(raw_path)
                    };
                    // Validate parent directory is strictly inside an approved root (creating intermediate
                    // subdirectories ONLY once an existing canonical ancestor is verified inside approved_roots!)
                    let Some(parent) = candidate.parent() else {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: "Invalid destination file path.".to_string(),
                        };
                    };
                    let Some(file_name_os) = candidate.file_name().and_then(|n| n.to_str()) else {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: "Invalid destination filename.".to_string(),
                        };
                    };
                    if let Err(e) = files::validate_entry_name(file_name_os) {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                    if !parent.exists() {
                        // Walk up to the deepest existing ancestor and confirm it sits inside an approved root
                        let mut anc = Some(parent);
                        let mut existing_anc: Option<&std::path::Path> = None;
                        while let Some(p) = anc {
                            if p.exists() {
                                existing_anc = Some(p);
                                break;
                            }
                            anc = p.parent();
                        }
                        let Some(ex) = existing_anc else {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: "Destination ancestor path does not exist.".to_string(),
                            };
                        };
                        if let Err(e) = files::validate_scoped_path(ex, approved_roots) {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                        if let Err(e) = std::fs::create_dir_all(parent) {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: format!("Could not create approved subfolder: {e}"),
                            };
                        }
                    }
                    match files::validate_scoped_path(&candidate, approved_roots) {
                        Ok(valid) => valid,
                        Err(e) => {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                    }
                } else {
                    if let Err(e) = files::validate_entry_name(trimmed_name) {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                    let root = &approved_roots[0];
                    if let Err(e) = std::fs::create_dir_all(root) {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: format!("Approved folder unavailable: {e}"),
                        };
                    }
                    let Ok(canon_root) = std::fs::canonicalize(root) else {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: "Could not canonicalize approved folder.".to_string(),
                        };
                    };
                    let joined = canon_root.join(trimmed_name);
                    if joined.parent() != Some(canon_root.as_path()) {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: "Refused path traversal outside approved folder.".to_string(),
                        };
                    }
                    joined
                };
                match std::fs::write(&dest, content.as_bytes()) {
                    Ok(()) => {
                        let verified_bytes = std::fs::read_to_string(&dest).ok();
                        let ok_verify = verified_bytes.as_deref() == Some(content.as_str());
                        let summary = format!("Saved {} ({} bytes)", dest.display(), content.len());
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: if ok_verify {
                                    OutcomeStatus::Verified
                                } else {
                                    OutcomeStatus::Unverified
                                },
                                summary,
                                before_value: None,
                                after_value: Some(dest.to_string_lossy().to_string()),
                                before_title: String::new(),
                                after_title: String::new(),
                            },
                            after_target: None,
                            undo_id: None,
                            structured_items: vec![dest.to_string_lossy().to_string()],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: format!("Failed writing approved file: {e}"),
                    },
                }
            }
            TypedAction::FileOpenApproved { query } => {
                let Some(root) = approved_roots.first() else {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: "No approved folder is configured for opening files.".to_string(),
                    };
                };
                let q_low = query.trim().to_lowercase();
                let q_tokens: Vec<&str> = q_low
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty() && !matches!(*w, "file" | "named" | "the" | "open" | "txt"))
                    .collect();
                let mut candidates: Vec<(i32, PathBuf)> = Vec::new();
                if let Ok(rd) = std::fs::read_dir(root) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if !p.is_file() {
                            continue;
                        }
                        let fname = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        let stem = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_lowercase();
                        let mut score = 0i32;
                        if fname == q_low || stem == q_low {
                            score += 500;
                        } else if fname.replace('_', " ") == q_low.replace('_', " ")
                            || stem.replace('_', " ") == q_low.replace('_', " ")
                        {
                            score += 450;
                        }
                        let norm_stem = stem.replace('_', " ");
                        let stem_words: Vec<&str> = norm_stem.split_whitespace().collect();
                        let matched_toks = q_tokens
                            .iter()
                            .filter(|t| stem_words.iter().any(|sw| sw == *t))
                            .count();
                        if matched_toks == q_tokens.len() && !q_tokens.is_empty() {
                            score += 200 - ((stem_words.len().saturating_sub(q_tokens.len())) as i32 * 30);
                        } else if matched_toks > 0 {
                            score += (matched_toks as i32) * 50;
                        }
                        if score > 0 {
                            candidates.push((score, p));
                        }
                    }
                }
                candidates.sort_by(|a, b| b.0.cmp(&a.0));
                let Some((_, best_path)) = candidates.into_iter().next() else {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: format!("No file matching '{query}' found in approved folder '{}'", root.display()),
                    };
                };
                // Open text files cleanly with Notepad without disturbing Chrome or other windows!
                let is_text = best_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| matches!(e.to_lowercase().as_str(), "txt" | "md" | "log" | "json" | "csv"))
                    .unwrap_or(false);
                let spawn_res = if is_text {
                    std::process::Command::new("notepad.exe")
                        .arg(&best_path)
                        .spawn()
                } else {
                    std::process::Command::new("cmd")
                        .args(["/C", "start", "", &best_path.to_string_lossy()])
                        .spawn()
                };
                match spawn_res {
                    Ok(_) => {
                        std::thread::sleep(std::time::Duration::from_millis(650));
                        let summary = format!("Opened approved file '{}'", best_path.display());
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: None,
                                after_value: Some(best_path.to_string_lossy().to_string()),
                                before_title: String::new(),
                                after_title: best_path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("")
                                    .to_string(),
                            },
                            after_target: None,
                            undo_id: None,
                            structured_items: vec![best_path.to_string_lossy().to_string()],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: format!("Failed opening approved file '{}': {e}", best_path.display()),
                    },
                }
            }
            TypedAction::FileMove { src, dst } => {
                match files::move_or_rename(src, dst, approved_roots, store) {
                    Ok(uid) => {
                        let summary = format!("Moved {} -> {}", src.display(), dst.display());
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: Some(src.to_string_lossy().to_string()),
                                after_value: Some(dst.to_string_lossy().to_string()),
                                before_title: String::new(),
                                after_title: String::new(),
                            },
                            after_target: None,
                            undo_id: Some(uid),
                            structured_items: vec![dst.to_string_lossy().to_string()],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    },
                }
            }
            action @ (TypedAction::FileCopy { src, dst } | TypedAction::FolderCopy { src, dst }) => {
                let result = if matches!(action, TypedAction::FolderCopy { .. }) {
                    files::copy_folder_safe(src, dst, approved_roots, store)
                } else {
                    files::copy_file_safe(src, dst, approved_roots, store)
                };
                match result {
                    Ok(uid) => {
                        let summary = format!("Copied {} -> {}", src.display(), dst.display());
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: Some(src.to_string_lossy().to_string()),
                                after_value: Some(dst.to_string_lossy().to_string()),
                                before_title: String::new(),
                                after_title: String::new(),
                            },
                            after_target: None,
                            undo_id: Some(uid),
                            structured_items: vec![dst.to_string_lossy().to_string()],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    },
                }
            }
            TypedAction::FileOrganize {
                root_hint,
                exclude_names,
                only_ext,
                include_subfolders,
            } => {
                let roots = match files::resolve_approved_roots(
                    root_hint.as_deref(),
                    approved_roots,
                    false,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let mut total_moved = 0usize;
                let mut last_undo = None;
                for r in &roots {
                    match files::execute_organize_filtered(
                        r,
                        approved_roots,
                        store,
                        exclude_names,
                        only_ext.as_deref(),
                        *include_subfolders,
                    ) {
                        Ok((cnt, uid)) => {
                            total_moved += cnt;
                            last_undo = Some(uid);
                        }
                        Err(e) => {
                            return DispatchOutcome::Rejected {
                                code: RejectionCode::InvalidFileOrScope,
                                reason: e.to_string(),
                            };
                        }
                    }
                }
                let summary = format!(
                    "Organized {total_moved} file(s) across {} approved folder(s) (Undo available).",
                    roots.len()
                );
                DispatchOutcome::Executed {
                    receipt: ActionReceipt {
                        operation_id: env.operation_id.clone(),
                        dispatched_at_ms: now_ms(),
                        os_dispatch_ok: true,
                        detail: summary.clone(),
                    },
                    evidence: OutcomeEvidence {
                        status: OutcomeStatus::Verified,
                        summary,
                        before_value: None,
                        after_value: Some(total_moved.to_string()),
                        before_title: String::new(),
                        after_title: String::new(),
                    },
                    after_target: None,
                    undo_id: last_undo,
                    structured_items: vec![],
                }
            }
            TypedAction::FileUndo { undo_id } => {
                match files::undo_operation(undo_id, approved_roots, store) {
                    Ok(msg) => DispatchOutcome::Executed {
                        receipt: ActionReceipt {
                            operation_id: env.operation_id.clone(),
                            dispatched_at_ms: now_ms(),
                            os_dispatch_ok: true,
                            detail: msg.clone(),
                        },
                        evidence: OutcomeEvidence {
                            status: OutcomeStatus::Verified,
                            summary: msg,
                            before_value: None,
                            after_value: None,
                            before_title: String::new(),
                            after_title: String::new(),
                        },
                        after_target: None,
                        undo_id: None,
                        structured_items: vec![],
                    },
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    },
                }
            }
            TypedAction::FileDeleteTrash { path } => {
                let safe_path = match files::validate_scoped_path(path, approved_roots) {
                    Ok(p) => p,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                if !safe_path.exists() {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: format!("'{}' does not exist", safe_path.display()),
                    };
                }
                if !env.mode.allows_external_commit() {
                    return DispatchOutcome::Rejected {
                        code: RejectionCode::ReadOnlyModeViolation,
                        reason: format!("Mode '{}' forbids deleting files", env.mode.as_str()),
                    };
                }
                let canonical_action = TypedAction::FileDeleteTrash {
                    path: safe_path.clone(),
                };
                let fp = canonical_action.fingerprint();
                let fname = safe_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("item");
                let cfm = session.issue_bound_confirmation(
                    &env.run_id,
                    env.goal_revision,
                    &fp,
                    &safe_path.to_string_lossy(),
                    &fp,
                    RiskLevel::High,
                    &format!("Move '{fname}' to Recycle Bin?"),
                    "File deletion requires explicit confirmation and moves the item safely to the Windows Recycle Bin (never permanent deletion).",
                );
                DispatchOutcome::NeedsConfirmation {
                    confirmation: cfm,
                    reason: format!(
                        "Ready to move '{}' to Recycle Bin — please confirm to proceed.",
                        safe_path.display()
                    ),
                }
            }
            TypedAction::FileExtractZip {
                archive_path,
                dest_dir,
            } => {
                let safe_zip = match files::validate_scoped_path(archive_path, approved_roots) {
                    Ok(p) => p,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let target_dir = match dest_dir {
                    Some(d) => d.clone(),
                    None => {
                        let stem = safe_zip
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("extracted");
                        safe_zip
                            .parent()
                            .map(|p| p.join(stem))
                            .unwrap_or_else(|| approved_roots[0].join(stem))
                    }
                };
                match files::extract_zip_safe(&safe_zip, &target_dir, approved_roots, store) {
                    Ok((cnt, out_dir, uid)) => {
                        let summary = format!(
                            "Extracted {cnt} file(s) from '{}' into '{}' (Undo available)",
                            safe_zip.display(),
                            out_dir.display()
                        );
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: Some(safe_zip.to_string_lossy().to_string()),
                                after_value: Some(out_dir.to_string_lossy().to_string()),
                                before_title: String::new(),
                                after_title: String::new(),
                            },
                            after_target: None,
                            undo_id: Some(uid),
                            structured_items: vec![out_dir.to_string_lossy().to_string()],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    },
                }
            }
            TypedAction::FileCompressZip { src_path, zip_path } => {
                let safe_src = match files::validate_scoped_path(src_path, approved_roots) {
                    Ok(p) => p,
                    Err(e) => {
                        return DispatchOutcome::Rejected {
                            code: RejectionCode::InvalidFileOrScope,
                            reason: e.to_string(),
                        };
                    }
                };
                let target_zip = match zip_path {
                    Some(z) => z.clone(),
                    None => {
                        let base = safe_src
                            .file_stem()
                            .or_else(|| safe_src.file_name())
                            .and_then(|s| s.to_str())
                            .unwrap_or("archive");
                        let zip_name = format!("{base}.zip");
                        safe_src
                            .parent()
                            .map(|p| p.join(&zip_name))
                            .unwrap_or_else(|| approved_roots[0].join(&zip_name))
                    }
                };
                match files::compress_to_zip_safe(&safe_src, &target_zip, approved_roots, store) {
                    Ok((cnt, bytes, uid)) => {
                        let summary = format!(
                            "Compressed {cnt} file(s) into '{}' ({}) (Undo available)",
                            target_zip.display(),
                            files::format_human_bytes(bytes)
                        );
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: Some(safe_src.to_string_lossy().to_string()),
                                after_value: Some(target_zip.to_string_lossy().to_string()),
                                before_title: String::new(),
                                after_title: String::new(),
                            },
                            after_target: None,
                            undo_id: Some(uid),
                            structured_items: vec![target_zip.to_string_lossy().to_string()],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    },
                }
            }
            TypedAction::FileProperties { path } => {
                match files::inspect_file_properties(path, approved_roots) {
                    Ok(info) => {
                        let kind = if info.is_dir {
                            format!("Folder ({} direct items)", info.child_count.unwrap_or(0))
                        } else if info.extension.is_empty() {
                            format!("File ({})", info.category)
                        } else {
                            format!(".{} file ({})", info.extension, info.category)
                        };
                        let mod_str = info.modified_rfc3339.as_deref().unwrap_or("unknown");
                        let ro_str = if info.readonly { "read-only" } else { "writable" };
                        let sha_part = info
                            .sha256
                            .as_deref()
                            .map(|h| format!(" · SHA-256: {}", &h[..16.min(h.len())]))
                            .unwrap_or_default();
                        let summary = format!(
                            "{}: {} · {} · {} · modified {}{}",
                            info.name, kind, info.human_size, ro_str, mod_str, sha_part
                        );
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: summary.clone(),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: None,
                                after_value: Some(info.size_bytes.to_string()),
                                before_title: String::new(),
                                after_title: info.name,
                            },
                            after_target: None,
                            undo_id: None,
                            structured_items: vec![info.path],
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e.to_string(),
                    },
                }
            }
            TypedAction::FileReadDocument { path } => {
                match super::documents::read_authorized_document(path, approved_roots, true) {
                    Ok(doc) => {
                        let used_ocr = doc
                            .sections
                            .iter()
                            .any(|s| s.method == super::documents::ExtractionMethod::WindowsOcr);
                        let chunks: Vec<String> = doc
                            .sections
                            .iter()
                            .filter(|s| !s.verbatim_text.trim().is_empty())
                            .map(|s| format!("[{}] {}", s.location, s.verbatim_text.trim()))
                            .collect();
                        let combined = chunks.join("\n");
                        let ocr_note = if used_ocr { " [OCR]" } else { "" };
                        let excerpt: String = combined.trim().chars().take(2400).collect();
                        let summary = format!(
                            "Read '{}' [{:?}, {}/{} units{}]: {}",
                            doc.filename,
                            doc.format,
                            doc.extracted_units,
                            doc.total_units,
                            ocr_note,
                            excerpt
                        );
                        DispatchOutcome::Executed {
                            receipt: ActionReceipt {
                                operation_id: env.operation_id.clone(),
                                dispatched_at_ms: now_ms(),
                                os_dispatch_ok: true,
                                detail: format!(
                                    "Read {:?} ({} chars)",
                                    doc.format,
                                    combined.len()
                                ),
                            },
                            evidence: OutcomeEvidence {
                                status: OutcomeStatus::Verified,
                                summary,
                                before_value: None,
                                after_value: Some(excerpt),
                                before_title: String::new(),
                                after_title: doc.filename,
                            },
                            after_target: None,
                            undo_id: None,
                            structured_items: chunks,
                        }
                    }
                    Err(e) => DispatchOutcome::Rejected {
                        code: RejectionCode::InvalidFileOrScope,
                        reason: e,
                    },
                }
            }
            _ => unreachable!(),
        }
    }
}

/// Independent post-action outcome verification (F9, F51, L17, L26):
/// NEVER marks `Verified` solely because an OS keystroke or click returned `Ok`!
pub fn verify_expected_outcome(
    before: &TargetIdentity,
    after: &TargetIdentity,
    expected: &ExpectedOutcome,
    receipt_detail: &str,
) -> OutcomeEvidence {
    let norm_eol = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n");
    let (status, summary) = match expected {
        ExpectedOutcome::NoMutation => (OutcomeStatus::Verified, receipt_detail.to_string()),
        ExpectedOutcome::FieldEquals { expected } => {
            let exp_norm = norm_eol(expected);
            let obs_norm = after.current_value.as_deref().map(norm_eol);
            if obs_norm
                .as_deref()
                .map(|o| o == exp_norm || o.trim_end_matches('\n') == exp_norm.trim_end_matches('\n'))
                .unwrap_or(false)
            {
                (
                    OutcomeStatus::Verified,
                    format!("Verified target field equals expected value ({} chars).", expected.chars().count()),
                )
            } else if after.current_value.is_none() {
                (
                    OutcomeStatus::Unverified,
                    format!("Dispatched '{receipt_detail}', but live control value was unreadable."),
                )
            } else {
                (
                    OutcomeStatus::Failed,
                    format!(
                        "Field value mismatch after dispatch (expected {:?}, observed {:?}).",
                        expected, after.current_value
                    ),
                )
            }
        }
        ExpectedOutcome::FieldContains { expected } => {
            let exp_norm = norm_eol(expected);
            if after
                .current_value
                .as_deref()
                .map(|v| norm_eol(v).contains(exp_norm.as_str()))
                .unwrap_or(false)
            {
                (
                    OutcomeStatus::Verified,
                    format!("Verified target field contains expected text."),
                )
            } else if after.current_value.is_none() {
                (
                    OutcomeStatus::Unverified,
                    format!("Dispatched '{receipt_detail}', but live control value was unreadable."),
                )
            } else {
                (
                    OutcomeStatus::Failed,
                    format!(
                        "Expected text not found in target field after dispatch (observed {:?}).",
                        after.current_value
                    ),
                )
            }
        }
        ExpectedOutcome::FieldChanged => {
            if after.current_value != before.current_value && after.current_value.is_some() {
                (
                    OutcomeStatus::Verified,
                    "Verified target field value changed.".to_string(),
                )
            } else {
                (
                    OutcomeStatus::Unverified,
                    format!("Dispatched '{receipt_detail}', but target field value did not visibly change."),
                )
            }
        }
        ExpectedOutcome::StateOrTitleChanged => {
            // L26: Pressing Right arrow in Calendar where title, control, value, selection, and URL are ALL unchanged
            // MUST return `Unverified` / `Failed` — NEVER `Verified`!
            let changed = after.window_title != before.window_title
                || after.url_origin != before.url_origin
                || after.current_value != before.current_value
                || after.control_id != before.control_id
                || after.control_name != before.control_name
                || after.selection_range != before.selection_range;
            if changed {
                (
                    OutcomeStatus::Verified,
                    format!(
                        "Verified observable state transition ('{}' -> '{}').",
                        before.window_title, after.window_title
                    ),
                )
            } else {
                (
                    OutcomeStatus::Unverified,
                    format!(
                        "Dispatched '{receipt_detail}', but window/view state remained unchanged ('{}') — cannot certify completion (L26 guard).",
                        after.window_title
                    ),
                )
            }
        }
        ExpectedOutcome::TargetWindowMatches { substring } => {
            if after
                .window_title
                .to_lowercase()
                .contains(&substring.to_lowercase())
            {
                (
                    OutcomeStatus::Verified,
                    format!("Verified active window '{}'.", after.window_title),
                )
            } else {
                (
                    OutcomeStatus::Unverified,
                    format!(
                        "Expected window matching '{substring}', but active window is '{}'.",
                        after.window_title
                    ),
                )
            }
        }
        ExpectedOutcome::MediaIdentityMatches {
            required_terms,
            excluded_terms,
        } => {
            // L17 & F49: Verify BOTH title + channel match requested target AND no excluded channel/ad played!
            if after.media_is_ad {
                (
                    OutcomeStatus::Unverified,
                    "Observed an advertisement rather than requested media.".to_string(),
                )
            } else {
                let haystack = format!(
                    "{} {} {}",
                    after.media_title.as_deref().unwrap_or(""),
                    after.media_channel.as_deref().unwrap_or(""),
                    after.window_title
                )
                .to_lowercase();
                let hit_excluded = excluded_terms
                    .iter()
                    .find(|ex| haystack.contains(&ex.to_lowercase()));
                let missing_req = required_terms
                    .iter()
                    .find(|req| !haystack.contains(&req.to_lowercase()));
                if let Some(ex) = hit_excluded {
                    (
                        OutcomeStatus::Failed,
                        format!(
                            "Wrong media played: observed '{haystack}' which matches excluded '{ex}' (L17 verification)."
                        ),
                    )
                } else if let Some(req) = missing_req {
                    (
                        OutcomeStatus::Failed,
                        format!(
                            "Wrong media played: observed '{haystack}' does not match required '{req}' (L17 verification)."
                        ),
                    )
                } else {
                    (
                        OutcomeStatus::Verified,
                        format!(
                            "Verified matching media '{}' by '{}'.",
                            after.media_title.as_deref().unwrap_or(&after.window_title),
                            after.media_channel.as_deref().unwrap_or("verified")
                        ),
                    )
                }
            }
        }
        ExpectedOutcome::PathExists { path } => {
            if path.exists() {
                (
                    OutcomeStatus::Verified,
                    format!("Verified path exists: {}", path.display()),
                )
            } else {
                (
                    OutcomeStatus::Failed,
                    format!("Expected path does not exist: {}", path.display()),
                )
            }
        }
        ExpectedOutcome::AnyObservedChange => {
            let changed = after != before;
            if changed {
                (OutcomeStatus::Verified, receipt_detail.to_string())
            } else {
                (
                    OutcomeStatus::Unverified,
                    format!("Dispatched '{receipt_detail}', but no observable state change was detected."),
                )
            }
        }
    };

    OutcomeEvidence {
        status,
        summary,
        before_value: before.current_value.clone(),
        after_value: after.current_value.clone(),
        before_title: before.window_title.clone(),
        after_title: after.window_title.clone(),
    }
}

/// Reject invented/invalid model keyboard chords (`ctrl+left_click`, `ctrl+scrollup`, `ctrl+alt+modi`,
/// lone modifier `"ctrl"`, etc. — F51 / D016 / D055 / D078 / W023 / W037).
/// Parse bounded single-key or simultaneous multi-key gameplay movement holds (`G106`, `G107`),
/// such as `"hold:w:250"`, `"hold:w+d:300"`, `"hold:shift+w:350"`, `"hold:w+space:200"`, `"hold:up:180"`.
/// Strictly forbids non-movement modifiers (`ctrl`, `alt`, `win`, `enter`) and enforces `50..=500` ms per step.
pub(crate) fn movement_hold(keys: &str) -> Option<(Vec<u16>, u64)> {
    let (chord_raw, duration) = keys.trim().strip_prefix("hold:")?.split_once(':')?;
    if duration.contains(':') {
        return None;
    }
    let ms = duration.parse::<u64>().ok()?;
    if !(50..=500).contains(&ms) {
        return None;
    }
    let parts: Vec<&str> = chord_raw.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut vks = Vec::with_capacity(parts.len());
    let mut has_primary_move = false;
    for p in parts {
        let low = p.to_ascii_lowercase();
        let vk = match low.as_str() {
            "w" | "a" | "s" | "d" | "e" | "f" => {
                has_primary_move = true;
                low.as_bytes()[0].to_ascii_uppercase() as u16
            }
            "space" => {
                has_primary_move = true;
                0x20
            }
            "up" | "arrowup" => {
                has_primary_move = true;
                0x26
            }
            "left" | "arrowleft" => {
                has_primary_move = true;
                0x25
            }
            "down" | "arrowdown" => {
                has_primary_move = true;
                0x28
            }
            "right" | "arrowright" => {
                has_primary_move = true;
                0x27
            }
            "shift" => 0x10,
            _ => return None,
        };
        if vks.contains(&vk) {
            return None;
        }
        vks.push(vk);
    }
    has_primary_move.then_some((vks, ms))
}

/// Verify that the live foreground window is genuinely the named gameplay window (`G105`) —
/// supporting multi-word titles & non-`"play"` movement instructions while strictly rejecting
/// text editors, IDEs, browsers, terminals, mail/chat apps, and editable fields!
fn movement_target_matches(goal: &str, target: &TargetIdentity) -> bool {
    if target.editable
        || target.is_password
        || target.modal_active
        || target.is_signin_or_auth
        || target.hwnd == 0
        || target.pid == 0
        || target.url_origin.is_some()
    {
        return false;
    }
    let proc_low = target
        .process_name
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_string();
    let title_low = target.window_title.trim().to_ascii_lowercase();
    if title_low.is_empty() && proc_low.is_empty() {
        return false;
    }

    // Hard denylist of productivity, editor, IDE, browser, shell, and chat surfaces so a document
    // titled `"Orbit.txt - Notepad"` or `"Minecraft Notes - Word"` NEVER receives WASD holds!
    let forbidden_procs = [
        "notepad",
        "wordpad",
        "winword",
        "excel",
        "powerpnt",
        "onenote",
        "code",
        "devenv",
        "cursor",
        "antigravity",
        "cmd",
        "powershell",
        "pwsh",
        "windowsterminal",
        "explorer",
        "chrome",
        "msedge",
        "firefox",
        "brave",
        "opera",
        "vivaldi",
        "outlook",
        "olk",
        "teams",
        "slack",
        "discord",
        "whatsapp",
        "telegram",
        "spotify",
        "vlc",
        "systemsettings",
        "neuronest",
    ];
    if !proc_low.is_empty() && forbidden_procs.iter().any(|f| proc_low == *f || proc_low.contains(f)) {
        return false;
    }
    if [
        " - notepad",
        " - word",
        " - visual studio",
        " - google chrome",
        " - microsoft edge",
        " - brave",
        " - mozilla firefox",
        ".txt",
        ".docx",
        ".xlsx",
        ".pdf",
        ".md",
        ".rs",
        ".py",
    ]
    .iter()
    .any(|suf| title_low.contains(suf))
    {
        return false;
    }

    let low = goal.to_ascii_lowercase();
    let padded = format!(" {low}");
    let raw_tail = padded
        .split_once(" play ")
        .map(|(_, r)| r)
        .or_else(|| padded.split_once(" in ").map(|(_, r)| r))
        .or_else(|| padded.split_once(" continue ").map(|(_, r)| r))
        .or_else(|| padded.split_once(" open ").map(|(_, r)| r));
    let Some(rest) = raw_tail else {
        return false;
    };
    let cleaned = rest
        .trim_start_matches("my ")
        .trim_start_matches("the game ")
        .trim_start_matches("game ");
    // Extract up to 4 candidate game-title words before clause connectors or movement verbs
    let mut title_words: Vec<&str> = Vec::new();
    for raw_w in cleaned.split_whitespace() {
        let w = raw_w.trim_matches(|c: char| !c.is_alphanumeric());
        if w.is_empty() {
            continue;
        }
        if matches!(
            w,
            "and"
                | "then"
                | "walk"
                | "move"
                | "jump"
                | "sprint"
                | "strafe"
                | "turn"
                | "look"
                | "press"
                | "hold"
                | "for"
                | "forward"
                | "backward"
                | "left"
                | "right"
        ) {
            break;
        }
        title_words.push(w);
        if title_words.len() >= 4 || raw_w.ends_with([',', '.', ';']) {
            break;
        }
    }
    let sig_words: Vec<&str> = title_words
        .iter()
        .copied()
        .filter(|w| {
            w.len() >= 3
                && !matches!(
                    *w,
                    "the" | "game" | "this" | "that" | "music" | "video" | "videos" | "song" | "soundtrack"
                )
        })
        .collect();
    if sig_words.is_empty() {
        return false;
    }
    let candidate_phrase = title_words.join(" ");
    let win_tokens: Vec<&str> = title_low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let all_words_match = sig_words.iter().all(|sw| {
        win_tokens.contains(sw) || (!proc_low.is_empty() && proc_low.contains(sw))
    });
    all_words_match && super::task_contract::is_game_request(&low, Some(&candidate_phrase))
}

#[test]
fn movement_requires_a_named_foreground_target_and_bounded_duration() {
    assert_eq!(movement_hold("hold:w:250"), Some((vec![87], 250)));
    assert_eq!(movement_hold("hold:w+d:300"), Some((vec![87, 68], 300)));
    assert_eq!(movement_hold("hold:shift+w+space:200"), Some((vec![0x10, 87, 0x20], 200)));
    for bad in [
        "hold:enter:80",
        "hold:w:0",
        "hold:d:501",
        "hold:ctrl+a:200",
        "hold:ctrl+w:200",
        "hold:shift:200",
        "hold:w+w:200",
        "hold:w:50:40",
    ] {
        assert!(movement_hold(bad).is_none(), "expected None for {bad}");
    }
    let mut target = TargetIdentity {
        hwnd: 10,
        pid: 2,
        window_title: "Orbit 1.2".into(),
        ..Default::default()
    };
    assert!(movement_target_matches("Play Orbit and walk", &target));
    assert!(!movement_target_matches("Play Other", &target));
    assert!(!movement_target_matches("Play Orbit soundtrack", &target));
    // Multi-word game title & non-"play" movement goal (`G104`, `G105`)
    let multi_game = TargetIdentity {
        hwnd: 11,
        pid: 3,
        process_name: "HollowKnight.exe".into(),
        window_title: "Hollow Knight".into(),
        ..Default::default()
    };
    assert!(movement_target_matches("Play Hollow Knight and jump", &multi_game));
    assert!(movement_target_matches("Move forward in Hollow Knight", &multi_game));
    // Same-word text editor window MUST NEVER pass movement target check (`G105`)
    let editor_collision = TargetIdentity {
        hwnd: 12,
        pid: 4,
        process_name: "Notepad.exe".into(),
        window_title: "Orbit.txt - Notepad".into(),
        ..Default::default()
    };
    assert!(!movement_target_matches("Play Orbit and walk", &editor_collision));
    target.editable = true;
    assert!(!movement_target_matches("Play Orbit", &target));
}

pub fn is_valid_keyboard_chord(chord_lower: &str) -> bool {
    let clean = chord_lower.trim();
    if clean.is_empty() {
        return false;
    }
    // Solo Windows/Meta key is a valid OS key (opens Start); reject lone ctrl/alt/shift modifiers
    if matches!(clean, "win" | "meta") {
        return true;
    }
    if matches!(clean, "ctrl" | "control" | "alt" | "shift") {
        return false;
    }
    // Reject invented mouse-mixed chords
    if clean.contains("click") || clean.contains("scroll") || clean.contains("modi") {
        return false;
    }
    let parts: Vec<&str> = clean.split('+').collect();
    if parts.is_empty() || parts.len() > 4 {
        return false;
    }
    let modifiers = &parts[..parts.len() - 1];
    let main_key = parts[parts.len() - 1];
    for &m in modifiers {
        if !matches!(m, "ctrl" | "control" | "alt" | "shift" | "win" | "meta") {
            return false;
        }
    }
    if main_key.len() == 1 && main_key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '=' | '/' | '.' | ',' | '[' | ']')) {
        return true;
    }
    matches!(
        main_key,
        "enter"
            | "return"
            | "tab"
            | "esc"
            | "escape"
            | "space"
            | "backspace"
            | "delete"
            | "del"
            | "insert"
            | "home"
            | "end"
            | "pageup"
            | "page_up"
            | "pgup"
            | "pagedown"
            | "page_down"
            | "pgdn"
            | "left"
            | "right"
            | "up"
            | "down"
            | "arrowleft"
            | "arrowright"
            | "arrowup"
            | "arrowdown"
            | "win"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
            | "volume_up"
            | "volume_down"
            | "volume_mute"
            | "brightness_up"
            | "brightness_down"
            | "media_play_pause"
            | "media_next"
            | "media_prev"
            | "media_stop"
            | "plus"
            | "minus"
            | "equal"
    ) || main_key
        .strip_prefix("brightness:")
        .and_then(|v| v.trim_end_matches('%').parse::<u8>().ok())
        .is_some_and(|pct| pct <= 100)
}

fn semantic_effect_key(action: &TypedAction, target: &TargetIdentity) -> Option<String> {
    let win = target.hwnd;
    match action {
        TypedAction::InsertAtCaret { text } => Some(format!("insert@{win}:{text}")),
        TypedAction::ReplaceRange { text } => Some(format!("replace@{win}:{text}")),
        TypedAction::ClearAndType { text } => Some(format!("clear_type@{win}:{text}")),
        TypedAction::CommitSubmit { via } => Some(format!("submit@{win}:{via}")),
        TypedAction::ClickControl {
            id,
            label,
            is_external_commit: true,
            ..
        } => Some(format!("click_ctrl@{win}:{id}:{label}")),
        TypedAction::OpenUrl { url, .. } => Some(format!("open_url:{url}")),
        TypedAction::OpenUrlInBrowser { url, browser } => Some(format!("open_url:{browser}:{url}")),
        _ => None,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
