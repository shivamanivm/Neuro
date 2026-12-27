//! Neuro V5 Cross-Application Workflow Compiler, Persistent Typed Working Memory,
//! Live Artifact Extractors, and Independent Destination Outcome Verifier.
//!
//! Implements V5 `01_Research/02_Workflow_compiler.md`, `02_Engineering/WORKFLOW_EXAMPLE.json`,
//! and `04_Tools/dag_lint.py` invariants in 100% general Rust:
//! - Compiles multi-application instructions into a validated acyclic `WorkflowGraph` DAG of
//!   typed nodes (`Observe`, `Extract`, `Transform`, `Calculate`, `Validate`, `OpenApplication`,
//!   `FocusApplication`, `Draft`, `Write`, `Commit`, `Verify`, `AskUser`).
//! - Maintains revision-bound `TypedWorkingMemory` storing exact `TypedArtifact` values with
//!   provenance (`source_app`, `hwnd`, `pid`, `origin`, `timestamp_ms`, `evidence_sha256`),
//!   `ArtifactVerification` (`Unknown`, `ObservedVerified`, `ComputedVerified`, `StaleInvalidated`),
//!   and `SensitivityClass` + `allowed_destinations` scoping.
//! - Preserves exact observed values (including authorized contact emails/phone numbers) in-memory
//!   for authorized destination nodes while redacting all persistent audit logs and summaries.
//! - Never invents missing fields (`"John Doe"`, `"test@example.com"`) and refuses completion
//!   unless independent live destination state (Notepad UIA/Win32 text, DOM form values, or disk file)
//!   actually reflects the requested outcome.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::apps::AppCatalog;
use super::browser_cdp::BrowserPageSnapshot;
use super::redact_sensitive_text;
use super::task_contract::{self, TaskContract};
use super::uia_win32::UiaControlNode;
use super::world_model::now_epoch_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactDataType {
    Text,
    Number,
    Currency,
    StructuredRecord,
    ContactInfo,
    TableRows,
    DocumentBody,
    ComputationResult,
    FilePath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactVerification {
    Unknown,
    ObservedVerified,
    ComputedVerified,
    StaleInvalidated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitivityClass {
    Public,
    Internal,
    ContactPii,
    Financial,
    RestrictedSecret,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypedArtifact {
    pub id: String,
    pub data_type: ArtifactDataType,
    pub exact_value: String,
    pub structured_fields: BTreeMap<String, String>,
    pub units: Option<String>,
    pub source_app: String,
    pub source_window_title: String,
    pub source_hwnd: isize,
    pub source_pid: u32,
    pub source_origin: Option<String>,
    pub timestamp_ms: u64,
    pub goal_revision: u64,
    pub evidence_sha256: String,
    pub verification_status: ArtifactVerification,
    pub sensitivity: SensitivityClass,
    pub allowed_destinations: Vec<String>,
    pub dependent_nodes: Vec<String>,
}

impl TypedArtifact {
    pub fn is_usable_for_revision(&self, current_revision: u64) -> bool {
        self.goal_revision == current_revision
            && matches!(
                self.verification_status,
                ArtifactVerification::ObservedVerified | ArtifactVerification::ComputedVerified
            )
            && self.sensitivity != SensitivityClass::RestrictedSecret
    }

    pub fn allows_destination(&self, destination_tag: &str) -> bool {
        if self.sensitivity == SensitivityClass::RestrictedSecret {
            return false;
        }
        if self.allowed_destinations.is_empty() || self.allowed_destinations.iter().any(|d| d == "*")
        {
            return true;
        }
        let dest_low = destination_tag.trim().to_lowercase();
        self.allowed_destinations.iter().any(|allowed| {
            let al = allowed.trim().to_lowercase();
            al == dest_low || dest_low.contains(&al) || al.contains(&dest_low)
        })
    }

    /// Safe redacted summary for persistent SQLite audit logs and diagnostic traces.
    pub fn redacted_audit_summary(&self) -> String {
        let preview = redact_sensitive_text(&self.exact_value)
            .chars()
            .take(120)
            .collect::<String>();
        format!(
            "artifact[id={}, type={:?}, status={:?}, src='{}', sha256={}]: {}",
            self.id,
            self.data_type,
            self.verification_status,
            self.source_app,
            &self.evidence_sha256[..12.min(self.evidence_sha256.len())],
            preview
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TypedWorkingMemory {
    pub run_id: String,
    pub current_revision: u64,
    pub artifacts: BTreeMap<String, TypedArtifact>,
    /// HWND of any pre-existing document window observed at task start so `"new Notepad window"`
    /// tasks verify they wrote to a distinct HWND and left the original untouched.
    pub initial_document_hwnds: Vec<isize>,
    pub initial_document_texts: HashMap<isize, String>,
}

impl TypedWorkingMemory {
    pub fn new(run_id: &str, revision: u64) -> Self {
        Self {
            run_id: run_id.to_string(),
            current_revision: revision,
            artifacts: BTreeMap::new(),
            initial_document_hwnds: Vec::new(),
            initial_document_texts: HashMap::new(),
        }
    }

    /// Store a verified artifact in ephemeral working memory.
    /// Explicitly refuses storing `RestrictedSecret` values (passwords, API keys, OTPs).
    pub fn insert_artifact(&mut self, mut artifact: TypedArtifact) -> Result<(), String> {
        if artifact.sensitivity == SensitivityClass::RestrictedSecret {
            return Err("Security policy refused storing RestrictedSecret in working memory".into());
        }
        if artifact.evidence_sha256.is_empty() {
            artifact.evidence_sha256 = sha256_hex(artifact.exact_value.as_bytes());
        }
        self.artifacts.insert(artifact.id.clone(), artifact);
        Ok(())
    }

    /// Invalidate artifacts from superseded revisions when the user changes or cancels the goal.
    pub fn on_revision_change(&mut self, new_revision: u64, preserve_observed_sources: bool) {
        self.current_revision = new_revision;
        for art in self.artifacts.values_mut() {
            if art.goal_revision < new_revision {
                if preserve_observed_sources
                    && art.verification_status == ArtifactVerification::ObservedVerified
                {
                    art.goal_revision = new_revision;
                } else {
                    art.verification_status = ArtifactVerification::StaleInvalidated;
                }
            }
        }
    }

    pub fn latest_verified_by_type(&self, dt: ArtifactDataType) -> Option<&TypedArtifact> {
        self.artifacts
            .values()
            .filter(|a| a.data_type == dt && a.is_usable_for_revision(self.current_revision))
            .max_by_key(|a| a.timestamp_ms)
    }

    pub fn latest_verified_any(&self) -> Option<&TypedArtifact> {
        self.artifacts
            .values()
            .filter(|a| a.is_usable_for_revision(self.current_revision))
            .max_by_key(|a| a.timestamp_ms)
    }

    /// Format a compact, exact working-memory block for the active agent turn prompt.
    /// Authorized in-run prompts see exact observed values (so emails/numbers transfer without
    /// `[redacted-email]` corruption) while explicitly forbidding invented values for missing keys.
    pub fn format_prompt_block(&self, active_destination_hint: Option<&str>) -> String {
        let usable: Vec<&TypedArtifact> = self
            .artifacts
            .values()
            .filter(|a| {
                a.is_usable_for_revision(self.current_revision)
                    && active_destination_hint
                        .map(|d| a.allows_destination(d))
                        .unwrap_or(true)
            })
            .collect();
        if usable.is_empty() {
            return String::new();
        }
        let mut lines = Vec::with_capacity(usable.len() + 2);
        lines.push(
            "VERIFIED WORKING MEMORY ARTIFACTS (use these EXACT observed values; NEVER invent placeholders like 'John Doe' or 'test@example.com' for missing fields):"
                .to_string(),
        );
        for art in usable.into_iter().take(6) {
            if !art.structured_fields.is_empty() {
                let kvs: Vec<String> = art
                    .structured_fields
                    .iter()
                    .map(|(k, v)| format!("{k}={v:?}"))
                    .collect();
                lines.push(format!(
                    "- [{}] ({:?} from '{}'): {}",
                    art.id,
                    art.data_type,
                    art.source_app,
                    kvs.join(", ")
                ));
            } else {
                let unit_str = art
                    .units
                    .as_deref()
                    .map(|u| format!(" {u}"))
                    .unwrap_or_default();
                let norm_val = art.exact_value.replace("\r\n", "\n").replace('\r', "\n");
                let first_line = norm_val
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                let line_count = norm_val.lines().filter(|l| !l.trim().is_empty()).count();
                if line_count >= 2 && art.data_type == ArtifactDataType::DocumentBody {
                    let preview: String = norm_val.chars().take(300).collect();
                    lines.push(format!(
                        "- [{}] ({:?} from '{}'): Line 1 / Title={:?} | Full text={:?}{unit_str}",
                        art.id, art.data_type, art.source_app, first_line, preview
                    ));
                } else {
                    let val_clean: String = norm_val.trim().chars().take(360).collect();
                    lines.push(format!(
                        "- [{}] ({:?} from '{}'): {:?}{unit_str}",
                        art.id, art.data_type, art.source_app, val_clean
                    ));
                }
            }
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowNodeKind {
    Observe,
    Extract,
    Transform,
    Calculate,
    Validate,
    OpenApplication,
    FocusApplication,
    Draft,
    Write,
    Commit,
    Verify,
    AskUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteSemantics {
    ReadOnly,
    Replace,
    Append,
    NewDocument,
    FillStructuredFields,
    SaveScopedFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowNodeStatus {
    Pending,
    Ready,
    InProgress,
    Verified,
    Blocked,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowNode {
    pub id: String,
    pub kind: WorkflowNodeKind,
    pub label: String,
    pub target_app: Option<String>,
    pub depends_on: Vec<String>,
    pub consumes_artifacts: Vec<String>,
    pub produces_artifact: Option<(String, ArtifactDataType)>,
    pub write_semantics: WriteSemantics,
    pub irreversible: bool,
    pub requires_confirmation: bool,
    pub status: WorkflowNodeStatus,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DagValidationError {
    EmptyGraph,
    DuplicateNodeId(String),
    DuplicateArtifactProducer {
        artifact_id: String,
        first_node: String,
        second_node: String,
    },
    UnknownDependency { node_id: String, missing_dep: String },
    CycleDetected(Vec<String>),
    UnproducedArtifact { node_id: String, artifact_id: String },
    ProducerNotAncestor {
        consumer_node: String,
        producer_node: String,
        artifact_id: String,
    },
    WriteMissingVerifyNode { write_node: String },
    MissingTerminalVerification,
    ForbiddenDestination {
        node_id: String,
        destination: String,
    },
}

/// Sealed validated workflow plan (W02).
/// Can ONLY be constructed via `WorkflowGraph::compile_and_validate` or `WorkflowGraph::into_validated`,
/// guaranteeing no unvalidated DAG can ever execute or dispatch OS side effects.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidatedWorkflowPlan {
    graph: WorkflowGraph,
}

impl ValidatedWorkflowPlan {
    pub fn graph(&self) -> &WorkflowGraph {
        &self.graph
    }

    pub fn graph_mut(&mut self) -> &mut WorkflowGraph {
        &mut self.graph
    }

    pub fn into_graph(self) -> WorkflowGraph {
        self.graph
    }

    pub fn workflow_id(&self) -> &str {
        &self.graph.workflow_id
    }

    pub fn goal_revision(&self) -> u64 {
        self.graph.goal_revision
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextTransformRule {
    pub find_text: String,
    pub replace_with: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowGraph {
    pub workflow_id: String,
    pub goal_revision: u64,
    pub original_instruction: String,
    pub is_cross_app: bool,
    pub source_surface: Option<String>,
    pub destination_surface: Option<String>,
    pub target_filename: Option<String>,
    pub write_semantics: WriteSemantics,
    pub transform_rule: Option<TextTransformRule>,
    pub arithmetic_expression: Option<String>,
    pub allowed_destinations: Vec<String>,
    pub nodes: Vec<WorkflowNode>,
}

impl WorkflowGraph {
    /// Single enforced W02 entry point: compiles and strictly validates a `WorkflowGraph`,
    /// returning a sealed `ValidatedWorkflowPlan` or a structured `DagValidationError`.
    pub fn compile_and_validate(
        run_id: &str,
        revision: u64,
        instruction: &str,
        contract: &TaskContract,
        apps: &AppCatalog,
    ) -> Result<ValidatedWorkflowPlan, DagValidationError> {
        let graph = Self::compile(run_id, revision, instruction, contract, apps);
        graph.into_validated()
    }

    /// Consume and validate an existing graph (e.g., modified or deserialized plan).
    pub fn into_validated(self) -> Result<ValidatedWorkflowPlan, DagValidationError> {
        self.validate_dag()?;
        Ok(ValidatedWorkflowPlan { graph: self })
    }

    /// Compile a general natural-language instruction + `TaskContract` into a typed
    /// `WorkflowGraph` DAG (zero hardcoded test IDs, zero site-specific selectors).
    pub fn compile(
        run_id: &str,
        revision: u64,
        instruction: &str,
        contract: &TaskContract,
        apps: &AppCatalog,
    ) -> Self {
        let low = instruction.trim().to_lowercase();
        let mentioned_apps = task_contract::discover_mentioned_installed_apps(instruction, apps);

        let write_semantics = detect_write_semantics(instruction, &low);
        let target_filename = extract_target_filename(instruction);
        let transform_rule = extract_replace_transform(instruction);
        let arithmetic_expression = extract_arithmetic_expression(instruction);

        // Identify source and destination surfaces generically
        // Strip non-target preservation clauses ("keep Chrome open", "leave Edge open") before checking browser mentions
        let mut low_clean = low.clone();
        for marker in [" and keep ", ", keep ", " keep ", " and leave ", ", leave ", " without closing ", " without touching "] {
            while let Some(pos) = low_clean.find(marker) {
                let tail = &low_clean[pos + marker.len()..];
                let end_rel = tail
                    .find('.')
                    .or_else(|| tail.find(';'))
                    .or_else(|| tail.find(" open").map(|i| i + 5))
                    .or_else(|| tail.find(" intact").map(|i| i + 7))
                    .or_else(|| tail.find(" running").map(|i| i + 8))
                    .unwrap_or(tail.len());
                let mut next = String::with_capacity(low_clean.len());
                next.push_str(&low_clean[..pos]);
                next.push(' ');
                next.push_str(&tail[end_rel..]);
                low_clean = next;
            }
        }
        let mentions_notepad = low_clean.contains("notepad")
            || low_clean.contains("the note")
            || low_clean.contains("existing note")
            || low_clean.contains("test note")
            || low_clean.contains("open document")
            || low_clean.contains("text document");
        let mentions_calculator = low_clean.contains("calculator");
        let mentions_browser = low_clean.contains("http://")
            || low_clean.contains("https://")
            || low_clean.contains("browser")
            || low_clean.contains("chrome")
            || low_clean.contains("edge")
            || low_clean.contains("page")
            || low_clean.contains("form")
            || low_clean.contains("table")
            || low_clean.contains("invoice")
            || low_clean.contains("receipt")
            || low_clean.contains("catalogue")
            || low_clean.contains("catalog")
            || low_clean.contains("website")
            || low_clean.contains("directory");

        let (source_surface, destination_surface) = infer_source_and_destination(
            &low,
            &mentioned_apps,
            mentions_notepad,
            mentions_calculator,
            mentions_browser,
            write_semantics,
            target_filename.as_deref(),
        );

        let is_cross_app = (source_surface.is_some()
            && destination_surface.is_some()
            && source_surface != destination_surface)
            || mentioned_apps.len() >= 2
            || write_semantics == WriteSemantics::NewDocument;

        let mut allowed_destinations = vec!["neuro_reply".to_string()];
        if let Some(ref dst) = destination_surface {
            allowed_destinations.push(dst.to_lowercase());
        }
        for app in &mentioned_apps {
            let al = app.to_lowercase();
            if !allowed_destinations.contains(&al) {
                allowed_destinations.push(al);
            }
        }
        if mentions_notepad && !allowed_destinations.iter().any(|d| d.contains("notepad")) {
            allowed_destinations.push("notepad".to_string());
        }
        if mentions_browser && !allowed_destinations.iter().any(|d| d.contains("chrome")) {
            allowed_destinations.push("chrome".to_string());
        }
        if target_filename.is_some() {
            allowed_destinations.push("approved_file".to_string());
        }

        let mut nodes: Vec<WorkflowNode> = Vec::new();
        let mut last_id: Option<String> = None;
        let mut active_artifact_id: Option<String> = None;

        // Stage 1: Open / Focus / Observe / Extract from source surface if applicable
        if let Some(ref src) = source_surface {
            let open_id = "wf_source_focus".to_string();
            nodes.push(WorkflowNode {
                id: open_id.clone(),
                kind: if src == "calculator" || src == "chrome" {
                    WorkflowNodeKind::OpenApplication
                } else {
                    WorkflowNodeKind::FocusApplication
                },
                label: format!("Access source surface '{src}'"),
                target_app: Some(src.clone()),
                depends_on: last_id.iter().cloned().collect(),
                consumes_artifacts: Vec::new(),
                produces_artifact: None,
                write_semantics: WriteSemantics::ReadOnly,
                irreversible: false,
                requires_confirmation: false,
                status: WorkflowNodeStatus::Ready,
                evidence: None,
            });
            last_id = Some(open_id);

            let art_id = "art_source_1".to_string();
            let art_type = if src == "calculator" {
                ArtifactDataType::ComputationResult
            } else if low.contains("email") || low.contains("phone") || low.contains("contact") {
                ArtifactDataType::ContactInfo
            } else if low.contains("total")
                || low.contains("price")
                || low.contains("invoice")
                || low.contains("receipt")
                || low.contains("amount")
            {
                ArtifactDataType::Currency
            } else {
                ArtifactDataType::DocumentBody
            };
            let ext_id = "wf_extract_1".to_string();
            nodes.push(WorkflowNode {
                id: ext_id.clone(),
                kind: WorkflowNodeKind::Extract,
                label: format!("Extract verified data from '{src}'"),
                target_app: Some(src.clone()),
                depends_on: last_id.iter().cloned().collect(),
                consumes_artifacts: Vec::new(),
                produces_artifact: Some((art_id.clone(), art_type)),
                write_semantics: WriteSemantics::ReadOnly,
                irreversible: false,
                requires_confirmation: false,
                status: WorkflowNodeStatus::Pending,
                evidence: None,
            });
            last_id = Some(ext_id);
            active_artifact_id = Some(art_id);
        }

        // Stage 2: Optional Transform or Calculate node
        if let Some(ref rule) = transform_rule {
            let in_art = active_artifact_id.clone().into_iter().collect();
            let out_art = "art_transformed_1".to_string();
            let tr_id = "wf_transform_1".to_string();
            nodes.push(WorkflowNode {
                id: tr_id.clone(),
                kind: WorkflowNodeKind::Transform,
                label: format!(
                    "Transform text replacing '{}' with '{}'",
                    rule.find_text, rule.replace_with
                ),
                target_app: source_surface.clone(),
                depends_on: last_id.iter().cloned().collect(),
                consumes_artifacts: in_art,
                produces_artifact: Some((out_art.clone(), ArtifactDataType::DocumentBody)),
                write_semantics: WriteSemantics::ReadOnly,
                irreversible: false,
                requires_confirmation: false,
                status: WorkflowNodeStatus::Pending,
                evidence: None,
            });
            last_id = Some(tr_id);
            active_artifact_id = Some(out_art);
        } else if let Some(ref expr) = arithmetic_expression {
            let in_art = active_artifact_id.clone().into_iter().collect();
            let out_art = "art_calc_1".to_string();
            let calc_id = "wf_calculate_1".to_string();
            nodes.push(WorkflowNode {
                id: calc_id.clone(),
                kind: WorkflowNodeKind::Calculate,
                label: format!("Evaluate exact expression '{expr}'"),
                target_app: source_surface.clone(),
                depends_on: last_id.iter().cloned().collect(),
                consumes_artifacts: in_art,
                produces_artifact: Some((out_art.clone(), ArtifactDataType::ComputationResult)),
                write_semantics: WriteSemantics::ReadOnly,
                irreversible: false,
                requires_confirmation: false,
                status: WorkflowNodeStatus::Pending,
                evidence: None,
            });
            last_id = Some(calc_id);
            active_artifact_id = Some(out_art);
        }

        // Stage 3: Destination Focus / Open + Write + Verify
        if write_semantics != WriteSemantics::ReadOnly {
            if let Some(ref dst) = destination_surface {
                if dst != "approved_file" && Some(dst) != source_surface.as_ref()
                    || write_semantics == WriteSemantics::NewDocument
                {
                    let dst_open_id = "wf_dest_open".to_string();
                    nodes.push(WorkflowNode {
                        id: dst_open_id.clone(),
                        kind: if write_semantics == WriteSemantics::NewDocument {
                            WorkflowNodeKind::OpenApplication
                        } else {
                            WorkflowNodeKind::FocusApplication
                        },
                        label: if write_semantics == WriteSemantics::NewDocument {
                            format!("Open distinct new '{dst}' window")
                        } else {
                            format!("Focus destination '{dst}'")
                        },
                        target_app: Some(dst.clone()),
                        depends_on: last_id.iter().cloned().collect(),
                        consumes_artifacts: Vec::new(),
                        produces_artifact: None,
                        write_semantics,
                        irreversible: false,
                        requires_confirmation: false,
                        status: WorkflowNodeStatus::Pending,
                        evidence: None,
                    });
                    last_id = Some(dst_open_id);
                }
            }

            let write_id = "wf_write_1".to_string();
            nodes.push(WorkflowNode {
                id: write_id.clone(),
                kind: WorkflowNodeKind::Write,
                label: format!("Deliver verified payload ({write_semantics:?})"),
                target_app: destination_surface.clone(),
                depends_on: last_id.iter().cloned().collect(),
                consumes_artifacts: active_artifact_id.clone().into_iter().collect(),
                produces_artifact: None,
                write_semantics,
                irreversible: false,
                requires_confirmation: false,
                status: WorkflowNodeStatus::Pending,
                evidence: None,
            });
            last_id = Some(write_id);

            if contract.hold_final_commit {
                let commit_id = "wf_commit_1".to_string();
                nodes.push(WorkflowNode {
                    id: commit_id.clone(),
                    kind: WorkflowNodeKind::Commit,
                    label: "Hold external commit for explicit user confirmation".to_string(),
                    target_app: destination_surface.clone(),
                    depends_on: last_id.iter().cloned().collect(),
                    consumes_artifacts: active_artifact_id.clone().into_iter().collect(),
                    produces_artifact: None,
                    write_semantics,
                    irreversible: true,
                    requires_confirmation: true,
                    status: WorkflowNodeStatus::Pending,
                    evidence: None,
                });
                last_id = Some(commit_id);
            }
        }

        // Terminal Verify Node (every workflow ends with independent outcome verification!)
        let verify_id = "wf_verify_final".to_string();
        nodes.push(WorkflowNode {
            id: verify_id,
            kind: WorkflowNodeKind::Verify,
            label: "Verify independent destination state matches goal".to_string(),
            target_app: destination_surface.clone().or_else(|| source_surface.clone()),
            depends_on: last_id.iter().cloned().collect(),
            consumes_artifacts: active_artifact_id.into_iter().collect(),
            produces_artifact: None,
            write_semantics,
            irreversible: false,
            requires_confirmation: false,
            status: if nodes.is_empty() {
                WorkflowNodeStatus::Ready
            } else {
                WorkflowNodeStatus::Pending
            },
            evidence: None,
        });

        Self {
            workflow_id: format!("wf_{run_id}_r{revision}"),
            goal_revision: revision,
            original_instruction: instruction.to_string(),
            is_cross_app,
            source_surface,
            destination_surface,
            target_filename,
            write_semantics,
            transform_rule,
            arithmetic_expression,
            allowed_destinations,
            nodes,
        }
    }

    /// Port of V5 `04_Tools/dag_lint.py`: verifies acyclic structure, dependency existence,
    /// producer-before-consumer artifact lineage, destination scoping, and terminal verification.
    pub fn validate_dag(&self) -> Result<(), DagValidationError> {
        if self.nodes.is_empty() {
            return Err(DagValidationError::EmptyGraph);
        }

        let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(self.nodes.len());
        let mut producer_of: HashMap<&str, &str> = HashMap::new();

        for (idx, n) in self.nodes.iter().enumerate() {
            if n.id.trim().is_empty() || id_to_idx.insert(n.id.as_str(), idx).is_some() {
                return Err(DagValidationError::DuplicateNodeId(n.id.clone()));
            }
            if let Some((ref art_id, _)) = n.produces_artifact {
                if let Some(first_node) = producer_of.insert(art_id.as_str(), n.id.as_str()) {
                    return Err(DagValidationError::DuplicateArtifactProducer {
                        artifact_id: art_id.clone(),
                        first_node: first_node.to_string(),
                        second_node: n.id.clone(),
                    });
                }
            }
        }

        // Check all dependency references exist
        for n in &self.nodes {
            for dep in &n.depends_on {
                if !id_to_idx.contains_key(dep.as_str()) {
                    return Err(DagValidationError::UnknownDependency {
                        node_id: n.id.clone(),
                        missing_dep: dep.clone(),
                    });
                }
            }
        }

        // Kahn's topological sort to guarantee strict DAG acyclicity
        let mut in_degree: Vec<usize> = self.nodes.iter().map(|n| n.depends_on.len()).collect();
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for (idx, n) in self.nodes.iter().enumerate() {
            for dep in &n.depends_on {
                let dep_idx = id_to_idx[dep.as_str()];
                adj[dep_idx].push(idx);
            }
        }
        let mut q: VecDeque<usize> = in_degree
            .iter()
            .enumerate()
            .filter_map(|(i, &deg)| (deg == 0).then_some(i))
            .collect();
        let mut visited = 0usize;
        while let Some(u) = q.pop_front() {
            visited += 1;
            for &v in &adj[u] {
                in_degree[v] -= 1;
                if in_degree[v] == 0 {
                    q.push_back(v);
                }
            }
        }
        if visited != self.nodes.len() {
            let cycle_nodes: Vec<String> = in_degree
                .iter()
                .enumerate()
                .filter_map(|(i, &deg)| (deg > 0).then(|| self.nodes[i].id.clone()))
                .collect();
            return Err(DagValidationError::CycleDetected(cycle_nodes));
        }

        // Ancestor reachability helper
        let is_ancestor = |anc_id: &str, desc_id: &str| -> bool {
            let mut stack = vec![desc_id];
            let mut seen = HashSet::new();
            while let Some(cur) = stack.pop() {
                let idx = id_to_idx[cur];
                for dep in &self.nodes[idx].depends_on {
                    if dep == anc_id {
                        return true;
                    }
                    if seen.insert(dep.as_str()) {
                        stack.push(dep.as_str());
                    }
                }
            }
            false
        };

        // Verify artifact producer-before-consumer lineage & write->verify contract
        for n in &self.nodes {
            for art in &n.consumes_artifacts {
                let Some(&prod_node) = producer_of.get(art.as_str()) else {
                    return Err(DagValidationError::UnproducedArtifact {
                        node_id: n.id.clone(),
                        artifact_id: art.clone(),
                    });
                };
                if prod_node != n.id && !is_ancestor(prod_node, &n.id) {
                    return Err(DagValidationError::ProducerNotAncestor {
                        consumer_node: n.id.clone(),
                        producer_node: prod_node.to_string(),
                        artifact_id: art.clone(),
                    });
                }
            }
            if matches!(n.kind, WorkflowNodeKind::Write | WorkflowNodeKind::Commit) {
                if let Some(ref target) = n.target_app {
                    let tl = target.to_lowercase();
                    let allowed = self.allowed_destinations.is_empty()
                        || self
                            .allowed_destinations
                            .iter()
                            .any(|d| d == "*" || tl.contains(d) || d.contains(&tl));
                    if !allowed {
                        return Err(DagValidationError::ForbiddenDestination {
                            node_id: n.id.clone(),
                            destination: target.clone(),
                        });
                    }
                }
                let has_downstream_verify = self.nodes.iter().any(|cand| {
                    cand.kind == WorkflowNodeKind::Verify && is_ancestor(&n.id, &cand.id)
                });
                if !has_downstream_verify {
                    return Err(DagValidationError::WriteMissingVerifyNode {
                        write_node: n.id.clone(),
                    });
                }
            }
        }

        if !self.nodes.iter().any(|n| n.kind == WorkflowNodeKind::Verify) {
            return Err(DagValidationError::MissingTerminalVerification);
        }

        Ok(())
    }

    pub fn format_prompt_guidance(&self) -> String {
        if !self.is_cross_app
            && self.transform_rule.is_none()
            && self.target_filename.is_none()
            && self.write_semantics == WriteSemantics::ReadOnly
        {
            return String::new();
        }
        let mut parts = Vec::new();
        let sem_hint = match self.write_semantics {
            WriteSemantics::Append => {
                "WRITE CONSTRAINT: APPEND — preserve existing document content and append only the new verified content."
            }
            WriteSemantics::NewDocument => {
                "WRITE CONSTRAINT: NEW DOCUMENT — create a separate new document/window and keep the original source document untouched."
            }
            WriteSemantics::Replace => {
                "WRITE CONSTRAINT: REPLACE — update the target document text accurately and preserve all unaffected parts."
            }
            WriteSemantics::SaveScopedFile => {
                "WRITE CONSTRAINT: SCOPED FILE — persist the verified output to the requested destination without modifying source files."
            }
            WriteSemantics::FillStructuredFields => {
                "WRITE CONSTRAINT: STRUCTURED FORM — fill only requested fields using verified values; leave unmentioned fields unchanged and never invent missing values."
            }
            WriteSemantics::ReadOnly => "",
        };
        if !sem_hint.is_empty() {
            parts.push(sem_hint.to_string());
        }
        if let Some(ref fname) = self.target_filename {
            parts.push(format!("TARGET FILENAME CONSTRAINT: {fname}"));
        }
        parts.join("\n")
    }
}

fn detect_write_semantics(instruction: &str, low: &str) -> WriteSemantics {
    if extract_target_filename(instruction).is_some()
        && (low.contains("save ") || low.contains("write ") || low.contains("store "))
    {
        return WriteSemantics::SaveScopedFile;
    }
    if low.contains("new window")
        || low.contains("new document")
        || low.contains("separate window")
        || low.contains("new note")
        || low.contains("new file")
        || low.contains("new notepad window")
        || low.contains("into a new ")
    {
        return WriteSemantics::NewDocument;
    }
    if low.contains("existing note")
        || low.contains("append ")
        || low.contains("add it to the note")
        || low.contains("record the ") && low.contains("existing ")
        || low.contains("at the end of")
    {
        return WriteSemantics::Append;
    }
    if low.contains("fill ") && (low.contains("form") || low.contains("fields"))
        || (low.contains("enter ") && low.contains("form"))
    {
        return WriteSemantics::FillStructuredFields;
    }
    if low.contains("replace ")
        || low.contains("enter it in notepad")
        || low.contains("put the ")
        || low.contains("write ")
        || low.contains("copy ")
        || low.contains("paste ")
        || low.contains("record ")
    {
        return WriteSemantics::Replace;
    }
    WriteSemantics::ReadOnly
}

pub fn extract_target_filename(instruction: &str) -> Option<String> {
    for raw in instruction.split_whitespace() {
        let tok = raw.trim_matches(|c: char| {
            matches!(c, '"' | '\'' | ',' | '.' | ';' | '(' | ')' | '[' | ']')
        });
        if tok.len() >= 5 && !tok.contains("://") && !tok.contains("..") {
            let low = tok.to_lowercase();
            let has_doc_ext = low.ends_with(".txt")
                || low.ends_with(".md")
                || low.ends_with(".csv")
                || low.ends_with(".json")
                || low.ends_with(".log");
            if !has_doc_ext {
                continue;
            }
            let base = Path::new(tok)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            let valid_base = base.len() >= 5
                && base
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            if valid_base {
                return Some(tok.to_string());
            }
        }
    }
    None
}

/// Generic parser for `"replace '<A>' with '<B>'"` or `"replace <A> with <B>"`.
pub fn extract_replace_transform(instruction: &str) -> Option<TextTransformRule> {
    let low = instruction.to_lowercase();
    let rep_pos = low.find("replace ")?;
    let after_rep = instruction[rep_pos + "replace ".len()..].trim();
    let after_low = after_rep.to_lowercase();
    let with_pos = after_low.find(" with ")?;
    let raw_find = after_rep[..with_pos].trim();
    let tail_after_with = after_rep[with_pos + " with ".len()..].trim();

    let unquote = |s: &str| -> String {
        let t = s.trim();
        if (t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')) {
            t[1..t.len() - 1].to_string()
        } else {
            t.split(['.', ',', ';'])
                .next()
                .unwrap_or(t)
                .split(" in ")
                .next()
                .unwrap_or(t)
                .split(" and ")
                .next()
                .unwrap_or(t)
                .trim()
                .trim_matches(|c| c == '\'' || c == '"')
                .to_string()
        }
    };

    let find_text = if (raw_find.starts_with('\'') && raw_find.ends_with('\''))
        || (raw_find.starts_with('"') && raw_find.ends_with('"'))
    {
        unquote(raw_find)
    } else if raw_find.split_whitespace().count() <= 4 {
        unquote(raw_find)
    } else {
        return None;
    };

    let replace_with = if let Some(stripped) = tail_after_with.strip_prefix('\'') {
        stripped.split('\'').next()?.to_string()
    } else if let Some(stripped) = tail_after_with.strip_prefix('"') {
        stripped.split('"').next()?.to_string()
    } else {
        unquote(tail_after_with)
    };

    if find_text.is_empty() || find_text == replace_with {
        return None;
    }
    Some(TextTransformRule {
        find_text,
        replace_with,
    })
}

/// Extract a general arithmetic expression when the user asks to calculate numbers (e.g. `17 + 25`, `245 * 18`).
pub fn extract_arithmetic_expression(instruction: &str) -> Option<String> {
    // Normalize common English operator words around numbers ("plus", "minus", "times", "multiplied by", "divided by")
    let mut norm = instruction.to_lowercase();
    for (word, sym) in [
        (" multiplied by ", " * "),
        (" divided by ", " / "),
        (" plus ", " + "),
        (" minus ", " - "),
        (" times ", " * "),
    ] {
        norm = norm.replace(word, sym);
    }
    let bytes = norm.as_bytes();
    let mut best = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() || bytes[i] == b'(' {
            let start = i;
            let mut has_op = false;
            let mut digits_after_op = false;
            while i < bytes.len() {
                let c = bytes[i] as char;
                if c.is_ascii_digit() || c == '.' {
                    if has_op {
                        digits_after_op = true;
                    }
                    i += 1;
                } else if matches!(c, '+' | '-' | '*' | '/') {
                    has_op = true;
                    i += 1;
                } else if c.is_ascii_whitespace() || c == '(' || c == ')' {
                    i += 1;
                } else {
                    break;
                }
            }
            if has_op && digits_after_op {
                let cand = norm[start..i].trim().to_string();
                if cand.len() > best.len() && evaluate_simple_arithmetic(&cand).is_some() {
                    best = cand;
                }
            }
        } else {
            i += 1;
        }
    }
    if best.is_empty() {
        None
    } else {
        Some(best)
    }
}

/// Safe, deterministic recursive-descent arithmetic evaluator (`+`, `-`, `*`, `/`, parentheses).
pub fn evaluate_simple_arithmetic(expr: &str) -> Option<f64> {
    struct Parser<'a> {
        s: &'a [u8],
        pos: usize,
    }
    impl<'a> Parser<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
        }
        fn parse_expr(&mut self) -> Option<f64> {
            let mut v = self.parse_term()?;
            loop {
                self.skip_ws();
                if self.pos >= self.s.len() {
                    break;
                }
                match self.s[self.pos] {
                    b'+' => {
                        self.pos += 1;
                        v += self.parse_term()?;
                    }
                    b'-' => {
                        self.pos += 1;
                        v -= self.parse_term()?;
                    }
                    _ => break,
                }
            }
            Some(v)
        }
        fn parse_term(&mut self) -> Option<f64> {
            let mut v = self.parse_factor()?;
            loop {
                self.skip_ws();
                if self.pos >= self.s.len() {
                    break;
                }
                match self.s[self.pos] {
                    b'*' => {
                        self.pos += 1;
                        v *= self.parse_factor()?;
                    }
                    b'/' => {
                        self.pos += 1;
                        let rhs = self.parse_factor()?;
                        if rhs.abs() < 1e-12 {
                            return None;
                        }
                        v /= rhs;
                    }
                    _ => break,
                }
            }
            Some(v)
        }
        fn parse_factor(&mut self) -> Option<f64> {
            self.skip_ws();
            if self.pos >= self.s.len() {
                return None;
            }
            if self.s[self.pos] == b'(' {
                self.pos += 1;
                let v = self.parse_expr()?;
                self.skip_ws();
                if self.pos >= self.s.len() || self.s[self.pos] != b')' {
                    return None;
                }
                self.pos += 1;
                return Some(v);
            }
            let start = self.pos;
            if self.s[self.pos] == b'-' || self.s[self.pos] == b'+' {
                self.pos += 1;
            }
            let mut saw_digit = false;
            while self.pos < self.s.len()
                && (self.s[self.pos].is_ascii_digit() || self.s[self.pos] == b'.')
            {
                if self.s[self.pos].is_ascii_digit() {
                    saw_digit = true;
                }
                self.pos += 1;
            }
            if !saw_digit {
                return None;
            }
            std::str::from_utf8(&self.s[start..self.pos])
                .ok()?
                .parse::<f64>()
                .ok()
        }
    }

    let mut p = Parser {
        s: expr.as_bytes(),
        pos: 0,
    };
    let val = p.parse_expr()?;
    p.skip_ws();
    if p.pos == p.s.len() && val.is_finite() {
        Some(val)
    } else {
        None
    }
}

pub fn format_clean_number(val: f64) -> String {
    if (val - val.round()).abs() < 1e-9 {
        format!("{}", val.round() as i64)
    } else {
        format!("{val:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn infer_source_and_destination(
    low: &str,
    mentioned_apps: &[String],
    mentions_notepad: bool,
    mentions_calculator: bool,
    mentions_browser: bool,
    write_semantics: WriteSemantics,
    target_filename: Option<&str>,
) -> (Option<String>, Option<String>) {
    if target_filename.is_some() && write_semantics == WriteSemantics::SaveScopedFile {
        let src = if mentions_calculator {
            Some("calculator".to_string())
        } else if mentions_browser {
            Some("chrome".to_string())
        } else if mentions_notepad {
            Some("notepad".to_string())
        } else {
            None
        };
        return (src, Some("approved_file".to_string()));
    }

    if write_semantics == WriteSemantics::NewDocument && mentions_notepad {
        return (Some("notepad".to_string()), Some("notepad".to_string()));
    }

    if write_semantics == WriteSemantics::FillStructuredFields && mentions_notepad {
        return (Some("notepad".to_string()), Some("chrome".to_string()));
    }

    if mentions_browser && mentions_notepad {
        if write_semantics == WriteSemantics::Append {
            return (Some("chrome".to_string()), Some("notepad".to_string()));
        }
        let note_pos = low
            .find("notepad")
            .or_else(|| low.find("existing note"))
            .or_else(|| low.find("the note"))
            .or_else(|| low.find("test note"))
            .or_else(|| low.find("open document"))
            .or_else(|| low.find("text document"))
            .unwrap_or(usize::MAX);
        let browser_pos = [
            "http",
            "browser",
            "chrome",
            "edge",
            "page",
            "form",
            "table",
            "invoice",
            "receipt",
            "catalogue",
            "catalog",
            "website",
            "directory",
        ]
        .iter()
        .filter_map(|kw| low.find(kw))
        .min()
        .unwrap_or(usize::MAX);
        if browser_pos < note_pos {
            return (Some("chrome".to_string()), Some("notepad".to_string()));
        } else {
            return (Some("notepad".to_string()), Some("chrome".to_string()));
        }
    }

    if mentioned_apps.len() >= 2 {
        return (
            Some(mentioned_apps[0].to_lowercase()),
            Some(mentioned_apps[1].to_lowercase()),
        );
    }

    if mentions_notepad && write_semantics != WriteSemantics::ReadOnly {
        return (Some("notepad".to_string()), Some("notepad".to_string()));
    }

    if mentions_calculator {
        return (Some("calculator".to_string()), None);
    }

    (None, None)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Parse structured `Key: Value` lines from any observed note or document without hardcoding field schemas.
pub fn parse_key_value_lines(raw_text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw_text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', '•']).trim();
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty()
                && key.len() <= 36
                && !val.is_empty()
                && !key.contains("http")
                && key
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
            {
                map.insert(key.to_lowercase(), val.to_string());
            }
        }
    }
    map
}

/// Classify sensitivity of extracted text so working memory tracks PII/financial tags accurately
/// and blocks secret storage.
pub fn classify_text_sensitivity(raw_text: &str) -> SensitivityClass {
    let low = raw_text.to_lowercase();
    for tok in low.split_whitespace() {
        if tok.starts_with("nvapi-") || tok.starts_with("sk-") || tok.starts_with("ghp_") {
            return SensitivityClass::RestrictedSecret;
        }
    }
    if raw_text.contains('@') && raw_text.contains('.') {
        return SensitivityClass::ContactPii;
    }
    if raw_text.contains('$') || raw_text.contains('₹') || raw_text.contains('€') {
        return SensitivityClass::Financial;
    }
    SensitivityClass::Internal
}

/// Read the live document text from an open Win32/Win11 Notepad (or classic editor) HWND in `< 5 ms`.
/// Checks Win32 child `RichEditD2DPT` / `Edit` via `WM_GETTEXT` AND COM UIA `UITextPattern` / `ValueValue`
/// so both Windows 10 classic Notepad and Windows 11 tabbed WinUI Notepad return exact live editor text!
pub fn read_live_editor_text_by_hwnd(hwnd: isize) -> Option<String> {
    if hwnd == 0 {
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(txt) = read_child_edit_wm_gettext(hwnd) {
            if !txt.is_empty() {
                return Some(txt);
            }
        }
        if let Some(txt) = read_uia_document_text_on_hwnd(hwnd) {
            if !txt.is_empty() {
                return Some(txt);
            }
        }
        // Return Some("") if an editor child window exists and is currently empty!
        if has_editable_child_hwnd(hwnd) {
            return Some(String::new());
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn has_editable_child_hwnd(parent_hwnd: isize) -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumChildWindows(
            hwnd_parent: isize,
            lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn GetClassNameW(hwnd: isize, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
    }
    unsafe extern "system" fn cb(hwnd: isize, lparam: isize) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 96];
            let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                let cls = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
                if cls == "edit" || cls.contains("richedit") {
                    *(lparam as *mut bool) = true;
                    return 0;
                }
            }
        }
        1
    }
    let mut found = false;
    unsafe {
        let _ = EnumChildWindows(parent_hwnd, cb, (&mut found as *mut bool) as isize);
    }
    found
}

#[cfg(target_os = "windows")]
fn read_child_edit_wm_gettext(parent_hwnd: isize) -> Option<String> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumChildWindows(
            hwnd_parent: isize,
            lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn GetClassNameW(hwnd: isize, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: isize,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }
    const WM_GETTEXT: u32 = 0x000D;
    const WM_GETTEXTLENGTH: u32 = 0x000E;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    struct EditCollector {
        best_text: Option<String>,
    }

    unsafe extern "system" fn cb(hwnd: isize, lparam: isize) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 96];
            let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len <= 0 {
                return 1;
            }
            let cls = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
            if cls != "edit" && !cls.contains("richedit") {
                return 1;
            }
            let mut text_len: usize = 0;
            let ok_len = SendMessageTimeoutW(
                hwnd,
                WM_GETTEXTLENGTH,
                0,
                0,
                SMTO_ABORTIFHUNG,
                60,
                &mut text_len,
            ) != 0;
            if !ok_len || text_len == 0 {
                return 1;
            }
            let cap = text_len.min(16384) + 1;
            let mut vbuf = vec![0u16; cap];
            let mut copied: usize = 0;
            let ok_txt = SendMessageTimeoutW(
                hwnd,
                WM_GETTEXT,
                cap,
                vbuf.as_mut_ptr() as isize,
                SMTO_ABORTIFHUNG,
                80,
                &mut copied,
            ) != 0;
            if ok_txt && copied > 0 {
                let txt = String::from_utf16_lossy(&vbuf[..copied.min(vbuf.len())]);
                let col = &mut *(lparam as *mut EditCollector);
                if col
                    .best_text
                    .as_ref()
                    .map(|b| txt.len() > b.len())
                    .unwrap_or(true)
                {
                    col.best_text = Some(txt);
                }
            }
        }
        1
    }

    let mut col = EditCollector { best_text: None };
    unsafe {
        let _ = EnumChildWindows(parent_hwnd, cb, (&mut col as *mut EditCollector) as isize);
    }
    col.best_text
}

#[cfg(target_os = "windows")]
fn read_uia_document_text_on_hwnd(hwnd: isize) -> Option<String> {
    let report = super::uia_worker::inspect_hwnd_on_mta_worker(hwnd, 24)
        .ok()
        .map(|((_r, _o, _e, nodes), _us)| nodes)?;
    report
        .into_iter()
        .filter(|c| c.is_editable && !c.is_password)
        .filter_map(|c| c.value)
        .find(|v| !v.trim().is_empty())
}

/// Record an observed Notepad/editor document into `TypedWorkingMemory`.
pub fn record_observed_document_artifact(
    mem: &mut TypedWorkingMemory,
    raw_text: &str,
    window_title: &str,
    hwnd: isize,
    pid: u32,
    allowed_destinations: &[String],
) {
    let clean = raw_text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return;
    }
    let kv = parse_key_value_lines(trimmed);
    let sensitivity = classify_text_sensitivity(trimmed);
    if sensitivity == SensitivityClass::RestrictedSecret {
        return;
    }
    let data_type = if kv.contains_key("email") || kv.contains_key("phone") || kv.contains_key("name")
    {
        ArtifactDataType::ContactInfo
    } else if !kv.is_empty() {
        ArtifactDataType::StructuredRecord
    } else {
        ArtifactDataType::DocumentBody
    };
    let art = TypedArtifact {
        id: format!("doc_hwnd_{hwnd:x}"),
        data_type,
        exact_value: trimmed.to_string(),
        structured_fields: kv,
        units: None,
        source_app: "Notepad".to_string(),
        source_window_title: window_title.to_string(),
        source_hwnd: hwnd,
        source_pid: pid,
        source_origin: None,
        timestamp_ms: now_epoch_ms(),
        goal_revision: mem.current_revision,
        evidence_sha256: sha256_hex(trimmed.as_bytes()),
        verification_status: ArtifactVerification::ObservedVerified,
        sensitivity,
        allowed_destinations: allowed_destinations.to_vec(),
        dependent_nodes: Vec::new(),
    };
    let _ = mem.insert_artifact(art);
}

/// Extract `"Display is <number>"` from Calculator UIA controls into `TypedWorkingMemory`.
pub fn record_calculator_uia_artifact(
    mem: &mut TypedWorkingMemory,
    controls: &[UiaControlNode],
    window_title: &str,
    hwnd: isize,
    pid: u32,
    allowed_destinations: &[String],
) -> Option<String> {
    for c in controls {
        let low = c.name.trim().to_lowercase();
        if let Some(rest) = low.strip_prefix("display is ") {
            let raw_val = c.name.trim()["Display is ".len().min(c.name.trim().len())..]
                .trim()
                .replace(',', "");
            let candidate = if raw_val.is_empty() {
                rest.trim().replace(',', "")
            } else {
                raw_val
            };
            if !candidate.is_empty()
                && candidate
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | '-'))
            {
                let art = TypedArtifact {
                    id: "calc_display_result".to_string(),
                    data_type: ArtifactDataType::ComputationResult,
                    exact_value: candidate.clone(),
                    structured_fields: BTreeMap::new(),
                    units: None,
                    source_app: "Calculator".to_string(),
                    source_window_title: window_title.to_string(),
                    source_hwnd: hwnd,
                    source_pid: pid,
                    source_origin: None,
                    timestamp_ms: now_epoch_ms(),
                    goal_revision: mem.current_revision,
                    evidence_sha256: sha256_hex(candidate.as_bytes()),
                    verification_status: ArtifactVerification::ObservedVerified,
                    sensitivity: SensitivityClass::Internal,
                    allowed_destinations: allowed_destinations.to_vec(),
                    dependent_nodes: Vec::new(),
                };
                let _ = mem.insert_artifact(art);
                return Some(candidate);
            }
        }
    }
    None
}

/// Extract structured currency/total/key-value facts from an observed `BrowserPageSnapshot`
/// into `TypedWorkingMemory` so cross-app Browser -> Notepad / File / Form transfers stay exact.
pub fn record_browser_dom_artifacts(
    mem: &mut TypedWorkingMemory,
    snap: &BrowserPageSnapshot,
    allowed_destinations: &[String],
) {
    let text_src = if !snap.viewport_text.trim().is_empty() {
        &snap.viewport_text
    } else {
        &snap.full_document_text
    };
    if text_src.trim().is_empty() {
        return;
    }

    let mut kv = BTreeMap::new();
    for seg in text_src.split(['\n', '|']) {
        let t = seg.trim();
        if let Some((k, v)) = t.split_once(':') {
            let key = k.trim().to_lowercase();
            let val = v.trim();
            if !key.is_empty() && key.len() <= 36 && !val.is_empty() && val.len() <= 120 {
                kv.insert(key, val.to_string());
            }
        }
    }

    // Detect explicit currency totals (e.g., "Total: $48.50" or "$128.40").
    // When multiple prices appear without a single "Total:" line (e.g., product catalogue),
    // keep the FIRST currency price rather than overwriting with the last unrelated item!
    let mut detected_total: Option<String> = None;
    for (k, v) in &kv {
        if k.contains("total") || k.contains("amount") || k.contains("balance") || k.contains("due")
        {
            detected_total = Some(v.clone());
            break;
        }
    }
    if detected_total.is_none() {
        let mut all_prices: Vec<String> = Vec::new();
        for tok in text_src.split_whitespace() {
            let clean = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '('));
            if (clean.starts_with('$') || clean.starts_with('₹') || clean.starts_with('€'))
                && clean.chars().any(|c| c.is_ascii_digit())
            {
                all_prices.push(clean.to_string());
            }
        }
        // Only treat an unlabeled currency token as `browser_observed_total` when there is
        // either a single price on the page OR a read-only text page (`controls.is_empty()`),
        // never picking the first arbitrary card's price on an interactive multi-product storefront!
        if all_prices.len() == 1 || (snap.controls.is_empty() && !all_prices.is_empty()) {
            detected_total = all_prices.into_iter().next();
        }
    }

    if let Some(tot) = detected_total {
        let _ = mem.insert_artifact(TypedArtifact {
            id: "browser_observed_total".to_string(),
            data_type: ArtifactDataType::Currency,
            exact_value: tot,
            structured_fields: kv.clone(),
            units: None,
            source_app: "Chrome".to_string(),
            source_window_title: snap.title.clone(),
            source_hwnd: 0,
            source_pid: 0,
            source_origin: Some(snap.origin.clone()),
            timestamp_ms: now_epoch_ms(),
            goal_revision: mem.current_revision,
            evidence_sha256: sha256_hex(text_src.as_bytes()),
            verification_status: ArtifactVerification::ObservedVerified,
            sensitivity: SensitivityClass::Financial,
            allowed_destinations: allowed_destinations.to_vec(),
            dependent_nodes: Vec::new(),
        });
    } else if !kv.is_empty() {
        let summary = kv
            .iter()
            .take(5)
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = mem.insert_artifact(TypedArtifact {
            id: "browser_observed_record".to_string(),
            data_type: ArtifactDataType::StructuredRecord,
            exact_value: summary,
            structured_fields: kv,
            units: None,
            source_app: "Chrome".to_string(),
            source_window_title: snap.title.clone(),
            source_hwnd: 0,
            source_pid: 0,
            source_origin: Some(snap.origin.clone()),
            timestamp_ms: now_epoch_ms(),
            goal_revision: mem.current_revision,
            evidence_sha256: sha256_hex(text_src.as_bytes()),
            verification_status: ArtifactVerification::ObservedVerified,
            sensitivity: classify_text_sensitivity(text_src),
            allowed_destinations: allowed_destinations.to_vec(),
            dependent_nodes: Vec::new(),
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationVerdict {
    Verified(String),
    Incomplete { reason: String, recovery_hint: String },
}

/// Strict whole-number matcher (W01/W06): verifies `expected` appears as a complete standalone
/// number rather than a substring of a different number (e.g., `"157"` MUST NOT match `"57"`!).
pub fn contains_exact_whole_number(haystack: &str, expected: &str) -> bool {
    let exp = expected.trim();
    if exp.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(exp) {
        let idx = start + rel;
        let end = idx + exp.len();
        let left_ok = idx == 0
            || !matches!(bytes[idx - 1], b'0'..=b'9' | b'.');
        let right_ok = end >= bytes.len()
            || !matches!(bytes[end], b'0'..=b'9' | b'.');
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// Authoritative Independent Destination Outcome Gate (W06):
/// Refuses false completion claims (`Answer` / `Done`) on mutating cross-app, file, form, sort, and
/// editor workflows unless LIVE independent state proves the requested outcome!
pub fn verify_independent_destination_outcome(
    graph: &WorkflowGraph,
    mem: &TypedWorkingMemory,
    approved_roots: &[PathBuf],
    active_cdp_snapshot: Option<&BrowserPageSnapshot>,
) -> DestinationVerdict {
    // 0. File Explorer Sort Verification via read-only Windows Shell `IFolderView2::GetSortColumns` (W06 / FILE-02)
    let goal_low = graph.original_instruction.to_lowercase();
    if goal_low.contains("sort ") && (goal_low.contains("folder") || goal_low.contains("files")) {
        if let Some((fg_hwnd, fg_pid, _)) = super::automation::get_foreground_window_info() {
            let fg_proc = super::automation::process_basename_from_pid(fg_pid).to_lowercase();
            if fg_proc.contains("explorer") {
                if let Some(sort_state) = super::uia_win32::inspect_explorer_sort_columns(fg_hwnd) {
                    let col_low = sort_state.sort_column.to_lowercase();
                    let wants_date = goal_low.contains("date") || goal_low.contains("modified") || goal_low.contains("newest") || goal_low.contains("oldest");
                    let wants_desc = goal_low.contains("newest") || goal_low.contains("descending") || goal_low.contains("largest") || goal_low.contains("z to a");
                    let wants_asc = goal_low.contains("oldest") || goal_low.contains("ascending") || goal_low.contains("smallest") || goal_low.contains("a to z");
                    if wants_date && !col_low.contains("date") {
                        return DestinationVerdict::Incomplete {
                            reason: format!(
                                "File Explorer sort column is '{}' (descending={}), not a date column.",
                                sort_state.sort_column, sort_state.descending
                            ),
                            recovery_hint: format!(
                                "Current folder sort column is '{}'; sort by modification date before completing.",
                                sort_state.sort_column
                            ),
                        };
                    }
                    if wants_desc && !sort_state.descending {
                        return DestinationVerdict::Incomplete {
                            reason: format!(
                                "File Explorer sort direction on '{}' is ascending, but descending was requested.",
                                sort_state.sort_column
                            ),
                            recovery_hint: "Toggle sort direction to descending before completing.".to_string(),
                        };
                    }
                    if wants_asc && sort_state.descending {
                        return DestinationVerdict::Incomplete {
                            reason: format!(
                                "File Explorer sort direction on '{}' is descending, but ascending was requested.",
                                sort_state.sort_column
                            ),
                            recovery_hint: "Toggle sort direction to ascending before completing.".to_string(),
                        };
                    }
                    return DestinationVerdict::Verified(format!(
                        "Verified Shell IFolderView2 sort on '{}' (column='{}', descending={}, items={})",
                        sort_state.folder_path,
                        sort_state.sort_column,
                        sort_state.descending,
                        sort_state.item_names.len()
                    ));
                }
            }
        }
    }

    // 1. Scoped File Destination Check (`save ... in result.txt`)
    if graph.write_semantics == WriteSemantics::SaveScopedFile {
        if let Some(ref fname) = graph.target_filename {
            let mut found_path: Option<PathBuf> = None;
            let raw_p = Path::new(fname);
            if raw_p.is_absolute() {
                if super::files::validate_scoped_path(raw_p, approved_roots).is_ok() && raw_p.is_file() {
                    found_path = Some(raw_p.to_path_buf());
                }
            } else {
                for root in approved_roots {
                    let cand = Path::new(root).join(fname);
                    if cand.is_file() {
                        found_path = Some(cand);
                        break;
                    }
                }
            }
            let Some(path) = found_path else {
                let val_hint = mem
                    .latest_verified_by_type(ArtifactDataType::ComputationResult)
                    .or_else(|| mem.latest_verified_any())
                    .map(|a| a.exact_value.clone())
                    .unwrap_or_else(|| "<verified result>".to_string());
                return DestinationVerdict::Incomplete {
                    reason: format!("Target file '{fname}' does not exist yet in approved folder."),
                    recovery_hint: format!(
                        "File '{fname}' has NOT been saved yet! Call {{\"action\":\"save_approved_file\",\"filename\":\"{fname}\",\"content\":\"{val_hint}\"}} right now before finishing."
                    ),
                };
            };
            let disk_content = std::fs::read_to_string(&path).unwrap_or_default();
            if disk_content.trim().is_empty() {
                return DestinationVerdict::Incomplete {
                    reason: format!("Target file '{fname}' is empty on disk."),
                    recovery_hint: format!(
                        "File '{fname}' is empty! Call `save_approved_file` with the non-empty verified result."
                    ),
                };
            }
            if let Some(calc_art) = mem.latest_verified_by_type(ArtifactDataType::ComputationResult)
            {
                if !calc_art.exact_value.is_empty()
                    && !contains_exact_whole_number(&disk_content, calc_art.exact_value.trim())
                {
                    return DestinationVerdict::Incomplete {
                        reason: format!(
                            "File '{fname}' content ({:?}) does not match verified computation ({:?}).",
                            disk_content.trim(),
                            calc_art.exact_value
                        ),
                        recovery_hint: format!(
                            "Observed file content does not match the exact verified value {:?}.",
                            calc_art.exact_value
                        ),
                    };
                }
            }
            if let Some(ref expr) = graph.arithmetic_expression {
                if let Some(expected_val) = eval_simple_arithmetic_expr(expr) {
                    if !contains_exact_whole_number(&disk_content, &expected_val) {
                        return DestinationVerdict::Incomplete {
                            reason: format!(
                                "File '{fname}' content ({:?}) does not match exact computed result of '{expr}' ({expected_val}).",
                                disk_content.trim()
                            ),
                            recovery_hint: format!(
                                "Target file '{fname}' does not contain the exact computed result '{expected_val}' yet."
                            ),
                        };
                    }
                }
            }
            return DestinationVerdict::Verified(format!(
                "Verified file '{}' on disk ({} bytes)",
                path.display(),
                disk_content.len()
            ));
        }
    }

    // 2. Structured Browser Form Destination Check (`fill ... form`)
    if graph.write_semantics == WriteSemantics::FillStructuredFields {
        let Some(snap) = active_cdp_snapshot else {
            return DestinationVerdict::Incomplete {
                reason: "Browser form tab is not currently inspected/verified.".to_string(),
                recovery_hint:
                    "Switch to the browser form window (`focus_window('Chrome')`) and fill the form inputs using `type_dom`."
                        .to_string(),
            };
        };
        let non_search_editables: Vec<&super::browser_cdp::DomInteractiveControl> = snap
            .controls
            .iter()
            .filter(|c| {
                c.is_editable
                    && !c.is_password
                    && !c.label.to_lowercase().contains("search")
                    && !c.label.to_lowercase().contains("filter")
            })
            .collect();
        let filled_count = non_search_editables
            .iter()
            .filter(|c| !c.value_preview.trim().is_empty())
            .count();
        if !non_search_editables.is_empty() && filled_count == 0 {
            let first = non_search_editables[0];
            return DestinationVerdict::Incomplete {
                reason: "All browser form fields are still empty ([VAL:\"\"]).".to_string(),
                recovery_hint: format!(
                    "STOP — the browser form fields are STILL EMPTY (e.g. D{} '{}' has [VAL:\"\"]). Use `type_dom` to enter the verified values into the form fields before calling done!",
                    first.index, first.label
                ),
            };
        }
        // If working memory holds an observed ContactInfo / StructuredRecord from a note, verify
        // at least one matching field value from the note actually appears in the live form inputs!
        if let Some(note_art) = mem
            .latest_verified_by_type(ArtifactDataType::ContactInfo)
            .or_else(|| mem.latest_verified_by_type(ArtifactDataType::StructuredRecord))
        {
            for (k, expected_v) in &note_art.structured_fields {
                if let Some(matching_ctrl) = non_search_editables.iter().find(|c| {
                    let cl = c.label.to_lowercase();
                    cl.contains(k.as_str())
                        || (k == "phone" && (cl.contains("tel") || cl.contains("mobile")))
                        || (k == "name" && (cl.contains("name") || cl.contains("full name")))
                }) {
                    let actual = matching_ctrl.value_preview.trim();
                    let exp_prefix: String = expected_v.trim().chars().take(18).collect();
                    if actual.is_empty()
                        || (!actual.to_lowercase().contains(&exp_prefix.to_lowercase())
                            && !expected_v.to_lowercase().contains(&actual.to_lowercase()))
                    {
                        return DestinationVerdict::Incomplete {
                            reason: format!(
                                "Form field '{}' contains {:?} instead of verified note value {:?}.",
                                matching_ctrl.label, actual, expected_v
                            ),
                            recovery_hint: format!(
                                "Form field D{} ('{}') does not yet contain the verified value from the note! Call {{\"action\":\"type_dom\",\"id\":{},\"text\":{:?},\"replace\":true,\"submit\":false}} now.",
                                matching_ctrl.index, matching_ctrl.label, matching_ctrl.index, expected_v
                            ),
                        };
                    }
                }
            }
        }
        return DestinationVerdict::Verified(format!(
            "Verified {} populated browser form field(s)",
            filled_count
        ));
    }

    // 3. Notepad / Native Document Destination Check (`Replace`, `Append`, `NewDocument`)
    if graph.destination_surface.as_deref() == Some("notepad")
        && matches!(
            graph.write_semantics,
            WriteSemantics::Replace | WriteSemantics::Append | WriteSemantics::NewDocument
        )
    {
        let notepad_wins: Vec<_> =
            super::automation::list_visible_windows_detailed()
                .into_iter()
                .filter(|w| {
                    w.process_name.to_lowercase().contains("notepad")
                        || w.title.to_lowercase().contains("notepad")
                })
                .collect();
        if notepad_wins.is_empty() {
            return DestinationVerdict::Incomplete {
                reason: "No visible Notepad window is open.".to_string(),
                recovery_hint:
                    "Notepad is not open yet! Call `{\"action\":\"launch_app\",\"name\":\"Notepad\"}` and type the verified text into it."
                        .to_string(),
            };
        }

        // For `NewDocument` (`WIN-06`), verify a distinct HWND exists beyond `initial_document_hwnds`
        // AND has non-empty text, while the original HWND's text was not destroyed!
        if graph.write_semantics == WriteSemantics::NewDocument
            && !mem.initial_document_hwnds.is_empty()
        {
            let new_wins: Vec<_> = notepad_wins
                .iter()
                .filter(|w| !mem.initial_document_hwnds.contains(&w.hwnd))
                .collect();
            if new_wins.is_empty() {
                return DestinationVerdict::Incomplete {
                    reason: "No separate new Notepad window was opened yet.".to_string(),
                    recovery_hint:
                        "You have not opened a NEW Notepad window yet — emit `{\"action\":\"launch_app\",\"name\":\"Notepad\"}` (or press Ctrl+Shift+n) to open a separate Notepad window, then type the copied text there without modifying the original document."
                            .to_string(),
                };
            }
            // Extract expected source first line from observed source document (prevents Win11
            // Notepad's session-restored stale unsaved tabs from falsely passing verification!)
            let expected_first_line: Option<String> = mem
                .initial_document_texts
                .values()
                .chain(
                    mem.latest_verified_by_type(ArtifactDataType::DocumentBody)
                        .map(|a| &a.exact_value),
                )
                .filter_map(|s| {
                    s.replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(|l| l.to_string())
                })
                .next();
            let mut matched_new: Option<(String, usize)> = None;
            for nw in &new_wins {
                let live_txt = read_live_editor_text_by_hwnd(nw.hwnd).unwrap_or_default();
                let trimmed = live_txt.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(ref exp) = expected_first_line {
                    if trimmed.contains(exp.as_str()) {
                        matched_new = Some((nw.title.clone(), trimmed.len()));
                        break;
                    }
                } else {
                    matched_new = Some((nw.title.clone(), trimmed.len()));
                    break;
                }
            }
            let Some((win_title, char_len)) = matched_new else {
                let target_hint = expected_first_line
                    .as_deref()
                    .unwrap_or("<exact copied text>");
                return DestinationVerdict::Incomplete {
                    reason: format!(
                        "New Notepad window does not yet contain the copied text ({target_hint:?})."
                    ),
                    recovery_hint: format!(
                        "The new Notepad window does NOT yet contain {target_hint:?} (it may be empty or showing a stale restored tab)! Focus the new Notepad window and emit {{\"action\":\"type\",\"text\":{target_hint:?},\"replace\":true,\"submit\":false}} now."
                    ),
                };
            };
            return DestinationVerdict::Verified(format!(
                "Verified {char_len} chars written in new Notepad window '{win_title}'"
            ));
        }

        // Read live text across open Notepad windows
        let mut any_non_empty = false;
        let mut combined_texts = Vec::new();
        for w in &notepad_wins {
            if let Some(t) = read_live_editor_text_by_hwnd(w.hwnd) {
                if !t.trim().is_empty() {
                    any_non_empty = true;
                    combined_texts.push((w.hwnd, w.title.clone(), t));
                }
            }
        }

        if !any_non_empty {
            let payload_hint = mem
                .latest_verified_any()
                .map(|a| a.exact_value.chars().take(120).collect::<String>())
                .unwrap_or_else(|| "<requested text>".to_string());
            return DestinationVerdict::Incomplete {
                reason: "Notepad editor text is still empty.".to_string(),
                recovery_hint: format!(
                    "STOP — Notepad's text editor is STILL EMPTY! Focus/click the Notepad Document area and emit {{\"action\":\"type\",\"text\":{:?},\"replace\":false,\"submit\":false}} right now.",
                    payload_hint
                ),
            };
        }

        // If a text replacement rule (`replace 'draft' with 'approved'`) was requested, verify
        // the replaced word is present and the old word was actually replaced!
        if let Some(ref rule) = graph.transform_rule {
            let rule_satisfied = combined_texts.iter().any(|(_, _, txt)| {
                let tl = txt.to_lowercase();
                tl.contains(&rule.replace_with.to_lowercase())
                    && !tl.contains(&rule.find_text.to_lowercase())
            });
            if !rule_satisfied {
                let (_, _, cur_txt) = &combined_texts[0];
                let updated = case_preserving_replace(cur_txt, &rule.find_text, &rule.replace_with);
                return DestinationVerdict::Incomplete {
                    reason: format!(
                        "Notepad still contains '{}' or lacks '{}'.",
                        rule.find_text, rule.replace_with
                    ),
                    recovery_hint: format!(
                        "Notepad text has NOT replaced '{}' with '{}' yet! Focus Notepad and emit {{\"action\":\"type\",\"text\":{:?},\"replace\":true,\"submit\":false}} now.",
                        rule.find_text, rule.replace_with, updated.trim()
                    ),
                };
            }
        }

        // If the workflow included an explicit arithmetic expression (`Calculate` node),
        // verify destination text contains the exact whole-number result (e.g. rejects '157' for '57').
        if let Some(ref expr) = graph.arithmetic_expression {
            if let Some(expected_val) = eval_simple_arithmetic_expr(expr) {
                let has_expected = combined_texts
                    .iter()
                    .any(|(_, _, txt)| contains_exact_whole_number(txt, &expected_val));
                if !has_expected {
                    return DestinationVerdict::Incomplete {
                        reason: format!(
                            "Destination document does not contain the exact computed result of '{expr}'."
                        ),
                        recovery_hint: format!(
                            "Destination document does not yet contain the verified result of '{expr}'."
                        ),
                    };
                }
            }
        }

        // If an upstream browser Currency / ComputationResult artifact was extracted (e.g. `CROSS-01`, `CROSS-04`, `HOLD-06`),
        // verify its value actually appears in Notepad AND for `Append` verify initial note text is still preserved!
        if let Some(art) = mem
            .latest_verified_by_type(ArtifactDataType::Currency)
            .or_else(|| mem.latest_verified_by_type(ArtifactDataType::ComputationResult))
        {
            let val_trimmed = art.exact_value.trim();
            let numeric_core: String = val_trimmed
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            let has_val = combined_texts.iter().any(|(_, _, txt)| {
                txt.contains(val_trimmed)
                    || (!numeric_core.is_empty() && txt.contains(&numeric_core))
            });
            if !has_val {
                let rep_flag = graph.write_semantics != WriteSemantics::Append;
                return DestinationVerdict::Incomplete {
                    reason: format!(
                        "Notepad does not yet contain verified value {:?}.",
                        val_trimmed
                    ),
                    recovery_hint: format!(
                        "Notepad does NOT contain the verified value {:?} yet! Focus Notepad and emit {{\"action\":\"type\",\"text\":{:?},\"replace\":{rep_flag},\"submit\":false}} now.",
                        val_trimmed, val_trimmed
                    ),
                };
            }
        }

        if graph.write_semantics == WriteSemantics::Append && !mem.initial_document_texts.is_empty()
        {
            let mut appended_any = false;
            for orig_txt in mem.initial_document_texts.values() {
                let orig_norm = orig_txt.replace("\r\n", "\n").replace('\r', "\n");
                let orig_trim = orig_norm.trim();
                let orig_first_line = orig_trim.lines().next().unwrap_or("").trim();
                if orig_first_line.is_empty() {
                    continue;
                }
                if combined_texts.iter().any(|(_, _, now_txt)| {
                    let now_norm = now_txt.replace("\r\n", "\n").replace('\r', "\n");
                    let now_trim = now_norm.trim();
                    now_trim.contains(orig_first_line)
                        && now_trim != orig_trim
                        && now_trim.len() > orig_trim.len()
                }) {
                    appended_any = true;
                    break;
                }
            }
            if !appended_any {
                let orig_sample = mem
                    .initial_document_texts
                    .values()
                    .next()
                    .and_then(|s| s.lines().next())
                    .unwrap_or("")
                    .trim();
                let val_hint = mem
                    .latest_verified_by_type(ArtifactDataType::Currency)
                    .or_else(|| mem.latest_verified_by_type(ArtifactDataType::ComputationResult))
                    .map(|a| format!(" (observed value: {:?})", a.exact_value))
                    .unwrap_or_default();
                return DestinationVerdict::Incomplete {
                    reason: format!(
                        "Existing note was not yet appended with new content{val_hint}."
                    ),
                    recovery_hint: format!(
                        "The existing note still only contains its original header ({orig_sample:?}) with NO new text appended yet{val_hint}! Read the source value if needed, focus Notepad, and emit {{\"action\":\"type\",\"text\":\"<value>\",\"replace\":false,\"submit\":false}} to append beneath the original line."
                    ),
                };
            }
        }

        return DestinationVerdict::Verified(format!(
            "Verified live Notepad content ({} chars)",
            combined_texts[0].2.trim().len()
        ));
    }

    DestinationVerdict::Verified("No unsatisfied destination write gate".to_string())
}

/// General binary arithmetic evaluator for verifying `WorkflowNodeKind::Calculate` results
/// across any user-requested expression (`a + b`, `a - b`, `a * b`, `a / b`).
pub fn eval_simple_arithmetic_expr(expr: &str) -> Option<String> {
    let cleaned = expr.trim().replace(',', "");
    let bytes = cleaned.as_bytes();
    let mut op_pos = None;
    let mut op_ch = ' ';
    for (i, &b) in bytes.iter().enumerate() {
        let ch = b as char;
        if matches!(ch, '+' | '-' | '*' | '/') && i > 0 {
            op_pos = Some(i);
            op_ch = ch;
            break;
        }
    }
    let idx = op_pos?;
    let lhs: f64 = cleaned[..idx].trim().parse().ok()?;
    let rhs: f64 = cleaned[idx + 1..].trim().parse().ok()?;
    let res = match op_ch {
        '+' => lhs + rhs,
        '-' => lhs - rhs,
        '*' => lhs * rhs,
        '/' => {
            if rhs.abs() < 1e-12 {
                return None;
            }
            lhs / rhs
        }
        _ => return None,
    };
    if !res.is_finite() {
        return None;
    }
    if (res - res.round()).abs() < 1e-9 {
        Some(format!("{}", res.round() as i64))
    } else {
        let s = format!("{:.6}", res);
        Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
    }
}

pub fn case_preserving_replace(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let mut out = String::with_capacity(haystack.len());
    let hay_low = haystack.to_lowercase();
    let needle_low = needle.to_lowercase();
    let mut last = 0usize;
    while let Some(rel) = hay_low[last..].find(&needle_low) {
        let abs = last + rel;
        out.push_str(&haystack[last..abs]);
        out.push_str(replacement);
        last = abs + needle.len();
    }
    out.push_str(&haystack[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::apps::{AppCatalog, InstalledApp};

    fn sample_catalog() -> AppCatalog {
        AppCatalog::from_list(vec![
            InstalledApp {
                name: "Google Chrome".into(),
                app_id: "chrome.exe".into(),
            },
            InstalledApp {
                name: "Notepad".into(),
                app_id: "notepad.exe".into(),
            },
            InstalledApp {
                name: "Calculator".into(),
                app_id: "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(),
            },
        ])
    }

    #[test]
    fn workflow_compiler_builds_valid_acyclic_dag_for_cross_app_transfer() {
        let catalog = sample_catalog();
        let goal = "Read the total amount from the open invoice page in Chrome and record it in the existing note in Notepad.";
        let contract = TaskContract::compile("run-wf1", goal, goal, &catalog, &[], false, false);
        let wf = WorkflowGraph::compile("run-wf1", 1, goal, &contract, &catalog);
        assert!(wf.is_cross_app);
        assert_eq!(wf.source_surface.as_deref(), Some("chrome"));
        assert_eq!(wf.destination_surface.as_deref(), Some("notepad"));
        assert_eq!(wf.write_semantics, WriteSemantics::Append);
        assert_eq!(wf.validate_dag(), Ok(()));
    }

    #[test]
    fn dag_validator_detects_cycles_and_unproduced_artifacts() {
        let mut wf = WorkflowGraph {
            workflow_id: "wf_bad".into(),
            goal_revision: 1,
            original_instruction: "test".into(),
            is_cross_app: true,
            source_surface: Some("chrome".into()),
            destination_surface: Some("notepad".into()),
            target_filename: None,
            write_semantics: WriteSemantics::Replace,
            transform_rule: None,
            arithmetic_expression: None,
            allowed_destinations: vec!["notepad".into()],
            nodes: vec![
                WorkflowNode {
                    id: "n1".into(),
                    kind: WorkflowNodeKind::Extract,
                    label: "extract".into(),
                    target_app: Some("chrome".into()),
                    depends_on: vec!["n2".into()],
                    consumes_artifacts: Vec::new(),
                    produces_artifact: Some(("a1".into(), ArtifactDataType::Text)),
                    write_semantics: WriteSemantics::ReadOnly,
                    irreversible: false,
                    requires_confirmation: false,
                    status: WorkflowNodeStatus::Pending,
                    evidence: None,
                },
                WorkflowNode {
                    id: "n2".into(),
                    kind: WorkflowNodeKind::Verify,
                    label: "verify".into(),
                    target_app: Some("notepad".into()),
                    depends_on: vec!["n1".into()],
                    consumes_artifacts: vec!["a1".into()],
                    produces_artifact: None,
                    write_semantics: WriteSemantics::ReadOnly,
                    irreversible: false,
                    requires_confirmation: false,
                    status: WorkflowNodeStatus::Pending,
                    evidence: None,
                },
            ],
        };
        assert!(matches!(
            wf.validate_dag(),
            Err(DagValidationError::CycleDetected(_))
        ));

        // Remove cycle, introduce unproduced artifact consumption
        wf.nodes[0].depends_on.clear();
        wf.nodes[1].consumes_artifacts = vec!["missing_art".into()];
        assert!(matches!(
            wf.validate_dag(),
            Err(DagValidationError::UnproducedArtifact { .. })
        ));
    }

    #[test]
    fn typed_working_memory_preserves_contact_email_in_scope_and_redacts_audit_log() {
        let mut mem = TypedWorkingMemory::new("run-pii", 1);
        record_observed_document_artifact(
            &mut mem,
            "Name: Priya Nair\nEmail: priya1@example.test\nPhone: 555-014-8899",
            "contact_note.txt - Notepad",
            0x1234,
            42,
            &["chrome".to_string(), "notepad".to_string()],
        );
        let prompt = mem.format_prompt_block(Some("chrome"));
        assert!(
            prompt.contains("priya1@example.test"),
            "authorized in-run prompt must preserve exact observed email: {prompt}"
        );
        let art = mem.latest_verified_any().unwrap();
        let audit = art.redacted_audit_summary();
        assert!(
            !audit.contains("priya1@example.test") && audit.contains("[redacted-email]"),
            "persistent audit summary must redact email: {audit}"
        );
        // Unauthorized destination must be excluded
        let blocked_prompt = mem.format_prompt_block(Some("discord"));
        assert!(blocked_prompt.is_empty());
    }

    #[test]
    fn extract_replace_and_arithmetic_work_generically() {
        let r = extract_replace_transform(
            "In the open Notepad window, replace 'draft' with 'approved'.",
        )
        .expect("should parse replace transform");
        assert_eq!(r.find_text, "draft");
        assert_eq!(r.replace_with, "approved");

        let expr = extract_arithmetic_expression(
            "Open Calculator, compute 17 + 25, and save the result in calc_result.txt.",
        )
        .expect("should parse arithmetic");
        assert_eq!(expr, "17 + 25");
        assert_eq!(
            format_clean_number(evaluate_simple_arithmetic(&expr).unwrap()),
            "42"
        );
    }
}
