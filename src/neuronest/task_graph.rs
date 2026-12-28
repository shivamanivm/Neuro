//! Neuro V4 Persistent Deterministic Task Graph & Irreversible-Node Guard (Section 10).
//!
//! Replaces informal prompt-tracked progress with an authoritative DAG compiled from `TaskContract`:
//! - Preserves the original user objective, explicit app locks, and restrictions across every turn.
//! - Prevents the AI model from silently rewriting the objective or substituting apps.
//! - Tracks every node's dependencies, preconditions, expected outcome, and verification evidence.
//! - Strictly blocks duplicate execution of any `irreversible` node (e.g., Send Message, Submit Order)
//!   across retries, interruptions, and SQLite checkpoint resumes (**ZERO duplicate irreversible actions**).
//! - Refuses `can_declare_complete()` until EVERY required node has `NodeStatus::Verified`
//!   backed by non-empty independent evidence.

use serde::{Deserialize, Serialize};

use super::task_contract::{RequiredOutcomeKind, TaskContract};
use super::world_model::now_epoch_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    InProgress,
    Verified,
    Failed,
    Blocked,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskNode {
    pub id: String,
    pub label: String,
    pub node_kind: String,
    pub dependencies: Vec<String>,
    pub preconditions: Vec<String>,
    pub expected_outcome: String,
    pub irreversible: bool,
    pub status: NodeStatus,
    pub attempts: u32,
    pub max_attempts: u32,
    pub verification_evidence: Option<String>,
    pub last_error: Option<String>,
    pub completed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum TaskGraphError {
    NodeNotFound {
        node_id: String,
    },
    UnmetDependencies {
        node_id: String,
        missing: Vec<String>,
    },
    DuplicateIrreversibleExecution {
        node_id: String,
    },
    ObjectiveRewriteForbidden {
        locked_app: String,
        attempted_app: String,
    },
    EmptyEvidenceForbidden {
        node_id: String,
    },
    UnverifiedCompletionForbidden {
        remaining_nodes: Vec<String>,
    },
    RetryBudgetExhausted {
        node_id: String,
        max_attempts: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskGraph {
    pub task_id: String,
    pub revision: u64,
    pub original_objective: String,
    pub explicit_app: Option<String>,
    pub explicit_app_locked: bool,
    pub restrictions: Vec<String>,
    pub nodes: Vec<TaskNode>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

impl TaskGraph {
    /// Compile a deterministic multi-step `TaskGraph` directly from `TaskContract`.
    pub fn from_contract(contract: &TaskContract, revision: u64) -> Self {
        let now = now_epoch_ms();
        let mut nodes: Vec<TaskNode> = Vec::new();
        let mut prev_id: Option<String> = None;

        for (idx, req) in contract.required_outcomes.iter().enumerate() {
            let id = format!("node_{}", idx + 1);
            let (node_kind, irreversible) = match &req.kind {
                RequiredOutcomeKind::AppActive { .. } => ("open_app", false),
                RequiredOutcomeKind::MessagingServiceResolved => ("navigate_service", false),
                RequiredOutcomeKind::RecipientSelected { .. } => ("select_recipient", false),
                RequiredOutcomeKind::DraftPrepared => ("compose_message", false),
                RequiredOutcomeKind::ExternalCommitSent => ("external_commit_send", true),
                RequiredOutcomeKind::MailMessageInspected => ("inspect_mail_message", false),
                RequiredOutcomeKind::MediaPlaybackActive => ("verify_media_playback", false),
                RequiredOutcomeKind::InstallOrDownloadInitiated => ("install_or_download", true),
                RequiredOutcomeKind::SettingChanged => ("system_setting", false),
                RequiredOutcomeKind::SearchResultOpened => ("search_query", false),
                RequiredOutcomeKind::ContentWritten => ("write_content", false),
                RequiredOutcomeKind::ControlInteractionVerified => ("custom_in_app_action", false),
                RequiredOutcomeKind::QuestionAnswered => ("question_answered", false),
            };
            let deps = prev_id.iter().cloned().collect();
            nodes.push(TaskNode {
                id: id.clone(),
                label: req.description.clone(),
                node_kind: node_kind.to_string(),
                dependencies: deps,
                preconditions: contract
                    .explicit_app
                    .as_ref()
                    .map(|a| vec![format!("target_app={a}")])
                    .unwrap_or_default(),
                expected_outcome: req.description.clone(),
                irreversible,
                status: if req.verified {
                    NodeStatus::Verified
                } else {
                    NodeStatus::Pending
                },
                attempts: if req.verified { 1 } else { 0 },
                max_attempts: if irreversible { 1 } else { 4 },
                verification_evidence: req.evidence.clone(),
                last_error: None,
                completed_at_ms: if req.verified { Some(now) } else { None },
            });
            prev_id = Some(id);
        }

        if nodes.is_empty() {
            nodes.push(TaskNode {
                id: "node_1".into(),
                label: contract.interpreted_goal.clone(),
                node_kind: "custom_in_app_action".into(),
                dependencies: Vec::new(),
                preconditions: Vec::new(),
                expected_outcome: contract.interpreted_goal.clone(),
                irreversible: false,
                status: NodeStatus::Pending,
                attempts: 0,
                max_attempts: 4,
                verification_evidence: None,
                last_error: None,
                completed_at_ms: None,
            });
        }

        Self {
            task_id: contract.run_id.clone(),
            revision,
            original_objective: contract.original_request.clone(),
            explicit_app: contract.explicit_app.clone(),
            explicit_app_locked: contract.explicit_app_locked,
            restrictions: contract
                .exclusions
                .iter()
                .map(|e| format!("{e:?}"))
                .collect(),
            nodes,
            created_at_ms: now,
            updated_at_ms: now,
        }
    }

    pub fn next_ready_node(&self) -> Option<&TaskNode> {
        self.nodes.iter().find(|n| {
            matches!(n.status, NodeStatus::Pending | NodeStatus::Failed)
                && n.attempts < n.max_attempts
                && n.dependencies.iter().all(|dep_id| {
                    self.nodes
                        .iter()
                        .find(|d| &d.id == dep_id)
                        .is_some_and(|d| d.status == NodeStatus::Verified)
                })
        })
    }

    /// Begin executing a node. Strictly enforces dependency readiness, retry budget, and
    /// ZERO duplicate execution of `irreversible` nodes.
    pub fn begin_node(&mut self, node_id: &str) -> Result<(), TaskGraphError> {
        let idx = self
            .nodes
            .iter()
            .position(|n| n.id == node_id)
            .ok_or_else(|| TaskGraphError::NodeNotFound {
                node_id: node_id.to_string(),
            })?;

        let missing: Vec<String> = self.nodes[idx]
            .dependencies
            .iter()
            .filter(|dep_id| {
                !self
                    .nodes
                    .iter()
                    .any(|d| &d.id == *dep_id && d.status == NodeStatus::Verified)
            })
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(TaskGraphError::UnmetDependencies {
                node_id: node_id.to_string(),
                missing,
            });
        }

        let node = &mut self.nodes[idx];
        if node.irreversible && (node.status == NodeStatus::Verified || node.attempts >= 1) {
            return Err(TaskGraphError::DuplicateIrreversibleExecution {
                node_id: node_id.to_string(),
            });
        }
        if node.attempts >= node.max_attempts {
            return Err(TaskGraphError::RetryBudgetExhausted {
                node_id: node_id.to_string(),
                max_attempts: node.max_attempts,
            });
        }
        node.attempts += 1;
        node.status = NodeStatus::InProgress;
        self.updated_at_ms = now_epoch_ms();
        Ok(())
    }

    pub fn mark_verified(
        &mut self,
        node_id: &str,
        evidence: &str,
    ) -> Result<(), TaskGraphError> {
        if evidence.trim().is_empty() {
            return Err(TaskGraphError::EmptyEvidenceForbidden {
                node_id: node_id.to_string(),
            });
        }
        let node = self
            .nodes
            .iter_mut()
            .find(|n| n.id == node_id)
            .ok_or_else(|| TaskGraphError::NodeNotFound {
                node_id: node_id.to_string(),
            })?;
        let now = now_epoch_ms();
        node.status = NodeStatus::Verified;
        node.verification_evidence = Some(evidence.trim().to_string());
        node.completed_at_ms = Some(now);
        node.last_error = None;
        self.updated_at_ms = now;
        Ok(())
    }

    pub fn mark_failed(&mut self, node_id: &str, reason: &str) -> Result<(), TaskGraphError> {
        let node = self
            .nodes
            .iter_mut()
            .find(|n| n.id == node_id)
            .ok_or_else(|| TaskGraphError::NodeNotFound {
                node_id: node_id.to_string(),
            })?;
        node.status = if node.attempts >= node.max_attempts {
            NodeStatus::Blocked
        } else {
            NodeStatus::Failed
        };
        node.last_error = Some(reason.to_string());
        self.updated_at_ms = now_epoch_ms();
        Ok(())
    }

    /// Prevent the model from silently switching away from an explicitly requested application.
    pub fn assert_app_not_substituted(&self, candidate_app: &str) -> Result<(), TaskGraphError> {
        if self.explicit_app_locked {
            if let Some(ref locked) = self.explicit_app {
                let l = locked.to_lowercase();
                let c = candidate_app.to_lowercase();
                if !c.is_empty() && !c.contains(&l) && !l.contains(&c) {
                    return Err(TaskGraphError::ObjectiveRewriteForbidden {
                        locked_app: locked.clone(),
                        attempted_app: candidate_app.to_string(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Authoritative completion gate: returns `Ok(())` ONLY when every node is independently `Verified`.
    pub fn can_declare_complete(&self) -> Result<(), TaskGraphError> {
        let remaining: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| {
                n.status != NodeStatus::Verified
                    || n.verification_evidence
                        .as_deref()
                        .unwrap_or("")
                        .trim()
                        .is_empty()
            })
            .map(|n| format!("{}:{}", n.id, n.label))
            .collect();
        if remaining.is_empty() {
            Ok(())
        } else {
            Err(TaskGraphError::UnverifiedCompletionForbidden {
                remaining_nodes: remaining,
            })
        }
    }

    pub fn verified_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Verified)
            .count()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn resume_from_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::apps::{AppCatalog, InstalledApp};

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
    fn irreversible_node_blocks_duplicate_after_checkpoint_resume() {
        let catalog = test_catalog();
        let contract = TaskContract::compile(
            "run-1",
            "Open Chrome and send hi to Ganesh in WhatsApp",
            "Open Chrome and send hi to Ganesh in WhatsApp",
            &catalog,
            &[],
            false,
            true,
        );
        let mut graph = TaskGraph::from_contract(&contract, 1);
        assert!(graph.nodes.len() >= 2);
        // Opening Chrome alone cannot complete the task
        let first_id = graph.nodes[0].id.clone();
        graph.begin_node(&first_id).unwrap();
        graph.mark_verified(&first_id, "Chrome focused").unwrap();
        assert!(matches!(
            graph.can_declare_complete(),
            Err(TaskGraphError::UnverifiedCompletionForbidden { .. })
        ));

        // Walk remaining nodes up to the irreversible send node
        for i in 1..graph.nodes.len() {
            let nid = graph.nodes[i].id.clone();
            graph.begin_node(&nid).unwrap();
            graph.mark_verified(&nid, "Verified step receipt").unwrap();
        }
        assert!(graph.can_declare_complete().is_ok());

        // Persist & resume from JSON checkpoint; attempting to re-run irreversible node MUST fail!
        let saved = graph.to_json().unwrap();
        let mut resumed = TaskGraph::resume_from_json(&saved).unwrap();
        let irrev_id = resumed
            .nodes
            .iter()
            .find(|n| n.irreversible)
            .expect("messaging graph should contain irreversible send node")
            .id
            .clone();
        assert!(matches!(
            resumed.begin_node(&irrev_id),
            Err(TaskGraphError::DuplicateIrreversibleExecution { .. })
        ));
    }

    #[test]
    fn explicit_app_lock_blocks_spotify_to_youtube_substitution() {
        let catalog = test_catalog();
        let contract = TaskContract::compile(
            "run-2",
            "Open Spotify and play a romantic song",
            "Open Spotify and play a romantic song",
            &catalog,
            &[],
            false,
            false,
        );
        let graph = TaskGraph::from_contract(&contract, 1);
        assert!(graph.assert_app_not_substituted("Spotify").is_ok());
        assert!(matches!(
            graph.assert_app_not_substituted("YouTube"),
            Err(TaskGraphError::ObjectiveRewriteForbidden { .. })
        ));
    }
}
