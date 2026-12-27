//! Post-action Result Verifier.
//!
//! Never claims success solely because an action was dispatched; checks real observable
//! evidence (process state, window state, filesystem state, OCR/UIA) and reports
//! `Unverified` if evidence is inconclusive.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Verified,
    Partial,
    Blocked,
    Unverified,
    Failed,
    Skipped,
}

impl VerificationStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerificationStatus::Verified => "verified",
            VerificationStatus::Partial => "partial",
            VerificationStatus::Blocked => "blocked",
            VerificationStatus::Unverified => "unverified",
            VerificationStatus::Failed => "failed",
            VerificationStatus::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    pub status: VerificationStatus,
    pub evidence: String,
}

pub fn verify_path_exists(path: &Path) -> VerificationReport {
    if path.exists() {
        VerificationReport {
            status: VerificationStatus::Verified,
            evidence: format!("Verified filesystem entry exists at {}", path.display()),
        }
    } else {
        VerificationReport {
            status: VerificationStatus::Failed,
            evidence: format!("Expected path not found at {}", path.display()),
        }
    }
}

pub fn verify_process_running(exe_hint: &str) -> VerificationReport {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let needle = exe_hint
        .trim_end_matches(".exe")
        .to_lowercase();
    let matched = sys.processes().values().any(|p| {
        let name = p.name().to_string_lossy().to_lowercase();
        name.contains(&needle)
            || (needle == "calc" && name.contains("calculator"))
            || (needle == "ms-settings:" && name.contains("systemsettings"))
            || (needle.contains("camera") && name.contains("windowscamera"))
            || (needle == "ms-photos:" && name.contains("photos"))
            || (needle == "ms-clock:" && name.contains("time"))
            || (needle == "ms-windows-store:" && name.contains("winstore"))
            || (needle == "ms-screenclip:" && name.contains("snippingtool"))
    });
    if matched {
        VerificationReport {
            status: VerificationStatus::Verified,
            evidence: format!("Verified active OS process matching '{exe_hint}'"),
        }
    } else {
        VerificationReport {
            status: VerificationStatus::Unverified,
            evidence: format!(
                "Launch was dispatched for '{exe_hint}', but no matching process was confirmed yet"
            ),
        }
    }
}
