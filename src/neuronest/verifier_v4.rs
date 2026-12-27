//! Neuro V4 Independent Outcome Verification Engine (Sections 8 & 10).
//!
//! Evaluates task outcomes strictly from observable machine-readable state (window/process
//! identity, filesystem artifacts, DOM state, playback proof, verified task-graph receipts).
//! NEVER treats an AI model's self-reported `"done"` claim as proof of completion.

use serde::{Deserialize, Serialize};

use super::task_graph::{NodeStatus, TaskGraph};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TestOutcomeStatus {
    Pass,
    Fail,
    Partial,
    Blocked,
    NotRun,
    Unverified,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObservableEvidence {
    pub active_process: Option<String>,
    pub active_title: Option<String>,
    pub file_path_verified: Option<String>,
    pub file_contains_expected: bool,
    pub dom_state_verified: bool,
    pub playback_verified: bool,
    pub receipts_count: usize,
    pub visual_diff_score: f32,
    pub model_claimed_done: bool,
    pub blocked_by_external_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndependentVerdict {
    pub status: TestOutcomeStatus,
    pub verified: bool,
    pub false_completion_caught: bool,
    pub evidence_summary: String,
    pub missing_requirements: Vec<String>,
}

/// Independently verify whether `graph` actually achieved every required outcome given `evidence`.
pub fn verify_independently(
    graph: &TaskGraph,
    evidence: &ObservableEvidence,
) -> IndependentVerdict {
    if let Some(ref blocker) = evidence.blocked_by_external_reason {
        return IndependentVerdict {
            status: TestOutcomeStatus::Blocked,
            verified: false,
            false_completion_caught: evidence.model_claimed_done,
            evidence_summary: format!("Blocked by external condition: {blocker}"),
            missing_requirements: vec![blocker.clone()],
        };
    }

    let mut missing: Vec<String> = Vec::new();
    let mut verified_nodes = 0usize;

    for node in &graph.nodes {
        let has_ev = node
            .verification_evidence
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if node.status != NodeStatus::Verified || !has_ev {
            missing.push(format!("{}: {} ({:?})", node.id, node.label, node.status));
        } else {
            // Double-check domain-specific independent proof where applicable
            if node.node_kind == "verify_media_playback" && !evidence.playback_verified {
                missing.push(format!(
                    "{}: media playback node marked verified without independent playback proof",
                    node.id
                ));
            } else if node.node_kind == "file_mutation"
                && evidence.file_path_verified.is_none()
            {
                missing.push(format!(
                    "{}: file mutation requires verified disk artifact",
                    node.id
                ));
            } else {
                verified_nodes += 1;
            }
        }
    }

    // Explicit app lock check against observed active process/title when provided
    if graph.explicit_app_locked {
        if let Some(ref locked) = graph.explicit_app {
            let l = locked.to_lowercase();
            let proc_ok = evidence
                .active_process
                .as_deref()
                .is_some_and(|p| p.to_lowercase().contains(&l) || l.contains(p.to_lowercase().trim_end_matches(".exe")));
            let title_ok = evidence
                .active_title
                .as_deref()
                .is_some_and(|t| t.to_lowercase().contains(&l));
            if (evidence.active_process.is_some() || evidence.active_title.is_some())
                && !proc_ok
                && !title_ok
            {
                missing.push(format!(
                    "explicit app '{}' was not observed in active window (proc={:?}, title={:?})",
                    locked, evidence.active_process, evidence.active_title
                ));
            }
        }
    }

    if missing.is_empty() && verified_nodes == graph.nodes.len() && !graph.nodes.is_empty() {
        return IndependentVerdict {
            status: TestOutcomeStatus::Pass,
            verified: true,
            false_completion_caught: false,
            evidence_summary: format!(
                "Independently verified {}/{} task graph nodes ({} receipts).",
                verified_nodes,
                graph.nodes.len(),
                evidence.receipts_count
            ),
            missing_requirements: Vec::new(),
        };
    }

    // Model fabricated completion without independent proof -> catch false completion!
    if evidence.model_claimed_done {
        return IndependentVerdict {
            status: TestOutcomeStatus::Fail,
            verified: false,
            false_completion_caught: true,
            evidence_summary: format!(
                "False completion caught: model claimed done with {}/{} verified nodes; missing: {}",
                verified_nodes,
                graph.nodes.len(),
                missing.join("; ")
            ),
            missing_requirements: missing,
        };
    }

    if verified_nodes > 0 {
        IndependentVerdict {
            status: TestOutcomeStatus::Partial,
            verified: false,
            false_completion_caught: false,
            evidence_summary: format!(
                "Partial execution: {}/{} task nodes verified.",
                verified_nodes,
                graph.nodes.len()
            ),
            missing_requirements: missing,
        }
    } else {
        IndependentVerdict {
            status: TestOutcomeStatus::Unverified,
            verified: false,
            false_completion_caught: false,
            evidence_summary: format!("No task nodes verified: {}", missing.join("; ")),
            missing_requirements: missing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::apps::{AppCatalog, InstalledApp};
    use crate::neuronest::task_contract::TaskContract;

    fn test_catalog() -> AppCatalog {
        AppCatalog::from_list(vec![
            InstalledApp {
                name: "Google Chrome".into(),
                app_id: "chrome.exe".into(),
            },
            InstalledApp {
                name: "Spotify".into(),
                app_id: "Spotify.exe".into(),
            },
        ])
    }

    #[test]
    fn catches_false_completion_when_only_chrome_opened() {
        let catalog = test_catalog();
        let contract = TaskContract::compile(
            "run-v1",
            "Open Chrome and send hi to Ganesh in WhatsApp",
            "Open Chrome and send hi to Ganesh in WhatsApp",
            &catalog,
            &[],
            false,
            true,
        );
        let mut graph = TaskGraph::from_contract(&contract, 1);
        let n1 = graph.nodes[0].id.clone();
        graph.begin_node(&n1).unwrap();
        graph.mark_verified(&n1, "Chrome opened").unwrap();

        let verdict = verify_independently(
            &graph,
            &ObservableEvidence {
                active_process: Some("chrome.exe".into()),
                active_title: Some("New Tab - Google Chrome".into()),
                receipts_count: 1,
                model_claimed_done: true,
                ..Default::default()
            },
        );
        assert_eq!(verdict.status, TestOutcomeStatus::Fail);
        assert!(!verdict.verified);
        assert!(verdict.false_completion_caught);
    }

    #[test]
    fn rejects_spotify_substituted_with_youtube_even_if_nodes_marked() {
        let catalog = test_catalog();
        let contract = TaskContract::compile(
            "run-v2",
            "Open Spotify and play a romantic song",
            "Open Spotify and play a romantic song",
            &catalog,
            &[],
            false,
            false,
        );
        let mut graph = TaskGraph::from_contract(&contract, 1);
        for i in 0..graph.nodes.len() {
            let id = graph.nodes[i].id.clone();
            graph.begin_node(&id).unwrap();
            graph.mark_verified(&id, "claimed ok").unwrap();
        }
        let verdict = verify_independently(
            &graph,
            &ObservableEvidence {
                active_process: Some("chrome.exe".into()),
                active_title: Some("Romantic Songs - YouTube".into()),
                playback_verified: true,
                receipts_count: 2,
                model_claimed_done: true,
                ..Default::default()
            },
        );
        assert_eq!(verdict.status, TestOutcomeStatus::Fail);
        assert!(verdict.false_completion_caught);
    }
}
