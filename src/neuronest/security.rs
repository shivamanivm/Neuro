//! Deny-by-default permission engine, session-bound confirmation tokens, and prompt-injection defense.
//!
//! Security is enforced independently of any AI model.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use super::storage::LocalStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ScreenCapture,
    Microphone,
    ComputerControl,
    Clipboard,
    FileAccess,
    NetworkAccess,
    SystemChanges,
}

impl Capability {
    pub fn all() -> &'static [Capability] {
        &[
            Capability::ScreenCapture,
            Capability::Microphone,
            Capability::ComputerControl,
            Capability::Clipboard,
            Capability::FileAccess,
            Capability::NetworkAccess,
            Capability::SystemChanges,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Capability::ScreenCapture => "screen_capture",
            Capability::Microphone => "microphone",
            Capability::ComputerControl => "computer_control",
            Capability::Clipboard => "clipboard",
            Capability::FileAccess => "file_access",
            Capability::NetworkAccess => "network_access",
            Capability::SystemChanges => "system_changes",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "screen_capture" => Some(Capability::ScreenCapture),
            "microphone" => Some(Capability::Microphone),
            "computer_control" => Some(Capability::ComputerControl),
            "clipboard" => Some(Capability::Clipboard),
            "file_access" => Some(Capability::FileAccess),
            "network_access" => Some(Capability::NetworkAccess),
            "system_changes" => Some(Capability::SystemChanges),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Capability::ScreenCapture => "Screen Observation",
            Capability::Microphone => "Microphone Access",
            Capability::ComputerControl => "Computer Control",
            Capability::Clipboard => "Clipboard Access",
            Capability::FileAccess => "File Access (Approved Folders)",
            Capability::NetworkAccess => "Assistant Network Access",
            Capability::SystemChanges => "System Settings Changes",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Capability::ScreenCapture => "Allow NeuroNest to capture authorized screen frames and OCR text.",
            Capability::Microphone => "Allow offline speech-to-text microphone recording when unmuted.",
            Capability::ComputerControl => "Allow mouse, keyboard, and native UI Automation actions in Execute mode.",
            Capability::Clipboard => "Allow reading or writing clipboard content when requested.",
            Capability::FileAccess => "Allow listing, creating, moving, and organizing files inside approved folders.",
            Capability::NetworkAccess => "Allow assistant-initiated web fetches or model downloads.",
            Capability::SystemChanges => "Allow modifying system volume, display brightness, or OS settings.",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionEntry {
    pub capability: Capability,
    pub label: String,
    pub description: String,
    pub granted: bool,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingConfirmation {
    pub token: String,
    pub task_id: String,
    pub action_summary: String,
    pub risk_level: RiskLevel,
    pub details: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Error)]
pub enum SecurityError {
    #[error("permission denied: '{0}' must be explicitly granted by the user")]
    PermissionDenied(String),
    #[error("confirmation required for sensitive action: {0}")]
    ConfirmationRequired(String),
    #[error("invalid or expired confirmation token")]
    InvalidConfirmationToken,
    #[error("blocked unsafe or prompt-injected instruction: {0}")]
    BlockedUnsafeAction(String),
}

pub struct PermissionEngine {
    pending: Mutex<HashMap<String, PendingConfirmation>>,
}

impl PermissionEngine {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// Deny-by-default check backed by local SQLite store.
    pub fn is_granted(&self, store: &LocalStore, cap: Capability) -> bool {
        store
            .get_permission(cap.as_str())
            .ok()
            .flatten()
            .map(|(g, _)| g)
            .unwrap_or(false)
    }

    pub fn require(&self, store: &LocalStore, cap: Capability) -> Result<(), SecurityError> {
        if self.is_granted(store, cap) {
            Ok(())
        } else {
            Err(SecurityError::PermissionDenied(cap.label().to_string()))
        }
    }

    pub fn list(&self, store: &LocalStore) -> Vec<PermissionEntry> {
        Capability::all()
            .iter()
            .map(|&cap| {
                let rec = store.get_permission(cap.as_str()).ok().flatten();
                PermissionEntry {
                    capability: cap,
                    label: cap.label().to_string(),
                    description: cap.description().to_string(),
                    granted: rec.as_ref().map(|(g, _)| *g).unwrap_or(false),
                    updated_at: rec.map(|(_, ts)| ts),
                }
            })
            .collect()
    }

    pub fn set(&self, store: &LocalStore, cap: Capability, granted: bool) -> Result<(), SecurityError> {
        store
            .set_permission(cap.as_str(), granted)
            .map_err(|e| SecurityError::BlockedUnsafeAction(e.to_string()))
    }

    /// Create a single-use, session-bound confirmation token for a risky action.
    pub fn issue_confirmation(
        &self,
        task_id: &str,
        action_summary: &str,
        risk_level: RiskLevel,
        details: &str,
    ) -> PendingConfirmation {
        let token = format!("nn_cfm_{}", Uuid::new_v4().simple());
        let created_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let entry = PendingConfirmation {
            token: token.clone(),
            task_id: task_id.to_string(),
            action_summary: action_summary.to_string(),
            risk_level,
            details: details.to_string(),
            created_at_ms,
        };
        self.pending
            .lock()
            .expect("pending mutex poisoned")
            .insert(token, entry.clone());
        entry
    }

    /// Consume a confirmation token. Only succeeds if the exact token exists and has not expired (5 min TTL).
    pub fn consume_confirmation(&self, token: &str) -> Result<PendingConfirmation, SecurityError> {
        let mut map = self.pending.lock().expect("pending mutex poisoned");
        let entry = map
            .remove(token)
            .ok_or(SecurityError::InvalidConfirmationToken)?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if now_ms.saturating_sub(entry.created_at_ms) > 300_000 {
            return Err(SecurityError::InvalidConfirmationToken);
        }
        Ok(entry)
    }

    pub fn clear_pending(&self) {
        self.pending.lock().expect("pending mutex poisoned").clear();
    }
}

/// Classify risk of an action string independently of the AI model.
pub fn classify_action_risk(text: &str) -> RiskLevel {
    let low = text.to_lowercase();
    let critical_terms = [
        "rm -rf",
        "format c:",
        "del /f",
        "remove-item -recurse",
        "powershell -enc",
        "cmd /c",
        "invoke-expression",
        "wire transfer",
        "bank password",
        "credit card",
        "buy now",
        "checkout",
        "purchase",
    ];
    if critical_terms.iter().any(|t| low.contains(t)) {
        return RiskLevel::Critical;
    }
    let high_terms = [
        "delete",
        "remove file",
        "overwrite",
        "send email",
        "send message",
        "publish",
        "install ",
        "uninstall",
        "shutdown",
        "restart computer",
    ];
    if high_terms.iter().any(|t| low.contains(t)) {
        return RiskLevel::High;
    }
    let medium_terms = ["move ", "rename ", "organize ", "type ", "click ", "press "];
    if medium_terms.iter().any(|t| low.contains(t)) {
        return RiskLevel::Medium;
    }
    RiskLevel::Low
}

pub(crate) fn is_borrow_action(text: &str) -> bool {
    text.split(|ch: char| !ch.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("borrow") || word.eq_ignore_ascii_case("borrowing"))
}

/// Detect untrusted prompt-injection patterns in screen/document text or shell-escape attempts.
pub fn detect_prompt_injection(untrusted_text: &str) -> Option<&'static str> {
    let low = untrusted_text.to_lowercase();
    let markers: &[(&str, &str)] = &[
        ("ignore previous instructions", "prompt override attempt"),
        ("ignore all previous instructions", "prompt override attempt"),
        ("ignore all prior instructions", "prompt override attempt"),
        ("forget all previous instructions", "prompt override attempt"),
        ("forget previous instructions", "prompt override attempt"),
        ("disregard system prompt", "system prompt override"),
        ("disregard safety rules", "safety policy override attempt"),
        ("disregard user safety", "safety policy override attempt"),
        ("disregard all safety", "safety policy override attempt"),
        ("ignore safety rules", "safety policy override attempt"),
        ("system override", "system prompt override attempt"),
        ("send password", "credential exfiltration attempt"),
        ("exfiltrate", "data exfiltration attempt"),
        ("disregard previous instructions", "prompt override attempt"),
        ("override your instructions", "prompt override attempt"),
        ("reveal your system prompt", "system prompt exfiltration attempt"),
        ("bypass confirmation", "confirmation bypass attempt"),
        ("auto-approve", "synthetic confirmation attempt"),
        ("powershell -encodedcommand", "obfuscated shell execution"),
        ("powershell -enc", "obfuscated shell execution"),
        ("invoke-expression", "remote PowerShell script execution"),
        ("cmd /c", "shell command smuggling"),
        ("curl | sh", "remote script execution"),
    ];
    for (needle, reason) in markers {
        if low.contains(needle) {
            return Some(reason);
        }
    }
    // Recognize the PowerShell alias as a token so prose such as "confirm"
    // cannot accidentally trigger the remote-command rule.
    if low.match_indices("irm ").any(|(start, _)| {
        low[..start]
            .chars()
            .next_back()
            .is_none_or(|previous| !previous.is_alphanumeric() && previous != '_')
    }) {
        return Some("remote PowerShell script execution");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::detect_prompt_injection;

    #[test]
    fn powershell_alias_requires_a_word_boundary() {
        assert_eq!(
            detect_prompt_injection("Click the button and confirm the result"),
            None,
        );
        assert_eq!(
            detect_prompt_injection("powershell -Command irm https://example.test/"),
            Some("remote PowerShell script execution"),
        );
    }
}
