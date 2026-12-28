//! Versioned Session Controller, Continuous Goal State (`GoalSpec`), Preemptive Steering,
//! Multi-Slot Bound Confirmations, and Resumable Clarification Checkpoints.
//!
//! Covers Findings F6, F7, F12, F13, F14, F26, F28, F30, F32, F37, F45, F46, F48.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::router::is_screen_read_question;
use super::security::{PendingConfirmation, RiskLevel};

/// Explicit capability-enforced operation modes (F30, F42, F46).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationMode {
    /// Strictly read-only factual answering (zero OS input, zero file mutations).
    Answer,
    /// Strictly read-only visual & accessible guidance (highlights/explains only, zero mutations).
    Guide,
    /// May prepare local/unsent drafts and edit fields, but NEVER commits/submits/sends/deletes.
    Draft,
    /// Full authorized desktop & scoped file execution subject to permissions and constraints.
    Execute,
}

impl OperationMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            OperationMode::Answer => "answer",
            OperationMode::Guide => "guide",
            OperationMode::Draft => "draft",
            OperationMode::Execute => "execute",
        }
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, OperationMode::Answer | OperationMode::Guide)
    }

    pub fn allows_desktop_mutation(&self) -> bool {
        matches!(self, OperationMode::Draft | OperationMode::Execute)
    }

    pub fn allows_file_mutation(&self) -> bool {
        matches!(self, OperationMode::Execute)
    }

    pub fn allows_external_commit(&self) -> bool {
        matches!(self, OperationMode::Execute)
    }

    /// Cap the requested mode so user-selected restrictions (`Guide`, `Answer`, `Draft`, or
    /// `read_only_rollback`) can NEVER be escalated by a model or parser (F46).
    pub fn intersect(user_cap: OperationMode, parsed_request: OperationMode) -> OperationMode {
        let rank = |m: OperationMode| match m {
            OperationMode::Answer => 0,
            OperationMode::Guide => 1,
            OperationMode::Draft => 2,
            OperationMode::Execute => 3,
        };
        if rank(user_cap) <= rank(parsed_request) {
            user_cap
        } else {
            parsed_request
        }
    }
}

/// High-level semantic intent class used by `ActionDispatcher` to reject cross-category hazards
/// (e.g. D069 Back -> Ctrl+Z, D086 Navigate -> Replace text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentClass {
    ReadOnlyAnswer,
    ReadOnlyLocate,
    ProhibitionOnly,
    FileQuery,
    FileMutation,
    DesktopNavigate,
    DesktopEdit,
    DesktopLaunch,
    WebBrowse,
    MediaPlayback,
    DraftContent,
    CommitExternal,
    Composite,
}

/// Explicit constraints extracted independently of the LLM and enforced at dispatch time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExclusionConstraint {
    NoTyping,
    NoClicking,
    NoSubmit,
    NoEnter,
    NoSend,
    NoBorrow,
    NoFileWrite,
    NoNewTab,
    OnceOnly,
    DraftOnly,
    StayOnPage,
    KeepNeighborsIntact,
    NoMediaToggleOff,
    /// Must skip / never select any candidate matching this case-insensitive substring (e.g. L17 "Skip BBC Select").
    ExcludePattern { pattern: String },
    /// Explicitly quoted literal string allowed to be typed verbatim (even if it resembles a shortcut name).
    AllowedLiteral { text: String },
    /// Requested target identity tokens that must match before selecting media/item (e.g. title + channel).
    RequiredTargetTerms { terms: Vec<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalRequirement {
    pub id: String,
    pub description: String,
    pub verified: bool,
    pub invalidated: bool,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalSpec {
    pub run_id: String,
    pub revision: u64,
    pub original_instruction: String,
    pub current_instruction: String,
    pub user_mode_cap: OperationMode,
    pub effective_mode: OperationMode,
    pub intent_class: IntentClass,
    pub ordered_requirements: Vec<GoalRequirement>,
    pub exclusions: Vec<ExclusionConstraint>,
    pub unresolved_refs: Vec<String>,
    pub intermediate_results: HashMap<String, String>,
    pub last_verified_step: Option<String>,
    pub cancelled_by_correction: bool,
    /// When true, prepares/types a messaging workflow immediately and pauses ONLY at the final
    /// Send/Enter commit for hands-free voice ("send"/"yes") or click confirmation.
    #[serde(default)]
    pub hold_final_commit_for_confirmation: bool,
}

impl GoalSpec {
    pub fn compile(run_id: &str, instruction: &str, user_mode_cap: OperationMode) -> Self {
        let trimmed = instruction.trim();
        let low = trimmed.to_lowercase();
        let exclusions = extract_constraints(trimmed);
        let intent_class = classify_intent(&low, &exclusions, user_mode_cap);
        let parsed_mode = match intent_class {
            IntentClass::ReadOnlyAnswer | IntentClass::ProhibitionOnly => OperationMode::Answer,
            IntentClass::ReadOnlyLocate => OperationMode::Guide,
            IntentClass::DraftContent => OperationMode::Draft,
            _ => {
                if exclusions.contains(&ExclusionConstraint::DraftOnly)
                    || exclusions.contains(&ExclusionConstraint::NoSend)
                {
                    OperationMode::Draft
                } else {
                    OperationMode::Execute
                }
            }
        };
        let effective_mode = OperationMode::intersect(user_mode_cap, parsed_mode);
        let ordered_requirements = split_requirements(trimmed);

        Self {
            run_id: run_id.to_string(),
            revision: 1,
            original_instruction: trimmed.to_string(),
            current_instruction: trimmed.to_string(),
            user_mode_cap,
            effective_mode,
            intent_class,
            ordered_requirements,
            exclusions,
            unresolved_refs: Vec::new(),
            intermediate_results: HashMap::new(),
            last_verified_step: None,
            cancelled_by_correction: false,
            hold_final_commit_for_confirmation: false,
        }
    }

    /// Apply a user mid-task correction/redirection (F6, F13, F28, F32, cases 41–50):
    /// - Increments `revision`.
    /// - Preserves unaffected verified requirements.
    /// - Invalidates superseded requirements immediately (e.g. earlier recipient, attachment, word, or submit).
    /// - Updates exclusions and effective mode (`"do not submit"`, `"do not type"`, `"cancel that and do nothing"`).
    pub fn apply_correction(&mut self, redirection: &str) -> u64 {
        let redir = redirection.trim();
        let low = redir.to_lowercase();
        self.revision += 1;

        // Check full-cancel redirection ("cancel that and do nothing", "stop", "do nothing at all")
        if low.contains("do nothing")
            || low == "cancel"
            || low == "cancel that"
            || low == "stop"
            || low == "never mind"
        {
            self.cancelled_by_correction = true;
            for req in &mut self.ordered_requirements {
                if !req.verified {
                    req.invalidated = true;
                }
            }
            self.effective_mode = OperationMode::Answer;
            self.current_instruction = format!("{} [CANCELLED BY USER: {}]", self.current_instruction, redir);
            return self.revision;
        }

        // Merge newly declared exclusions from correction
        let new_exclusions = extract_constraints(redir);
        for ex in new_exclusions {
            if !self.exclusions.contains(&ex) {
                self.exclusions.push(ex);
            }
        }

        // Detect mode downgrade ("do not type. tell me only", "leave unsent", "do not submit",
        // "cancel waiting and just tell me the current page title")
        if low.contains("do not type")
            || low.contains("tell me the word only")
            || low.contains("answer only")
            || low.contains("just tell me")
            || low.contains("tell me the ")
            || low.contains("report the ")
            || is_screen_read_question(&low)
        {
            self.effective_mode = OperationMode::Answer;
            self.intent_class = IntentClass::ReadOnlyAnswer;
            if !self.exclusions.contains(&ExclusionConstraint::NoTyping) {
                self.exclusions.push(ExclusionConstraint::NoTyping);
            }
            if !self.exclusions.contains(&ExclusionConstraint::NoClicking) {
                self.exclusions.push(ExclusionConstraint::NoClicking);
            }
        } else if low.contains("do not submit")
            || low.contains("no enter")
            || low.contains("leave unsent")
            || low.contains("omit ")
        {
            self.effective_mode = OperationMode::intersect(self.user_mode_cap, OperationMode::Draft);
        }

        // Replacement/correction invalidates unverified superseded subgoals AND any previously verified
        // subgoal whose topic is explicitly superseded (e.g. "change recipient", "omit attachment")
        // while preserving unrelated verified work (e.g. verified PDF discovery)!
        let is_replacement = low.contains("instead")
            || low.contains("cancel ")
            || low.contains("correction:")
            || low.contains("change ")
            || low.contains("replace ")
            || low.contains("omit ")
            || low.contains("remove ")
            || low.contains("drop ");
        if is_replacement {
            let superseded_stems = extract_superseded_topic_stems(&low);
            for req in &mut self.ordered_requirements {
                let req_low = req.description.to_lowercase();
                let topic_superseded = !superseded_stems.is_empty()
                    && superseded_stems.iter().any(|stem| req_low.contains(stem.as_str()));
                if !req.verified || topic_superseded {
                    req.invalidated = true;
                }
            }
            self.ordered_requirements.push(GoalRequirement {
                id: format!("req_rev{}", self.revision),
                description: redir.to_string(),
                verified: false,
                invalidated: false,
                evidence: None,
            });
            self.current_instruction = redir.to_string();
        } else {
            self.ordered_requirements.push(GoalRequirement {
                id: format!("req_rev{}", self.revision),
                description: redir.to_string(),
                verified: false,
                invalidated: false,
                evidence: None,
            });
            self.current_instruction = format!("{} (User update: {})", self.current_instruction, redir);
        }

        // Re-evaluate intent class for the revised instruction if not locked read-only
        if self.effective_mode != OperationMode::Answer {
            let revised_low = self.current_instruction.to_lowercase();
            self.intent_class = classify_intent(&revised_low, &self.exclusions, self.effective_mode);
        }

        self.revision
    }

    pub fn has_exclusion(&self, target: &ExclusionConstraint) -> bool {
        self.exclusions.contains(target)
    }

    pub fn mark_requirement_verified(&mut self, desc_hint: &str, evidence: &str) {
        self.last_verified_step = Some(evidence.to_string());
        for req in &mut self.ordered_requirements {
            if !req.verified && !req.invalidated {
                req.verified = true;
                req.evidence = Some(format!("{desc_hint}: {evidence}"));
                break;
            }
        }
    }

    /// Generically mark the earliest unchecked checklist item that matches an observed action or
    /// verified state transition (e.g. `open_url`, `launch_app`, `search`, `media_play`,
    /// `media_pause`, `media_resume`, `media_mute`, `media_volume`, `media_next`, `navigate_back`,
    /// `control_click`, `canvas_draw`, `undo`). Zero site/app hardcoding.
    pub fn mark_matching_requirement(&mut self, event_kind: &str, detail: &str, evidence: &str) -> bool {
        let det_low = detail.to_lowercase();
        let ev_low = evidence.to_lowercase();
        let det_words: Vec<String> = super::memory::extract_keywords(detail);
        for req in &mut self.ordered_requirements {
            if req.verified || req.invalidated {
                continue;
            }
            let r = req.description.to_lowercase();
            let matched = match event_kind {
                "open_url" => {
                    r.contains("http://")
                        || r.contains("https://")
                        || r.starts_with("go to ")
                        || r.starts_with("navigate to ")
                        || r.starts_with("visit ")
                        || (r.starts_with("open ") && !det_low.is_empty() && r.contains(&det_low))
                        || (r.starts_with("open ")
                            && (r.contains("edge")
                                || r.contains("chrome")
                                || r.contains("brave")
                                || r.contains("firefox")
                                || r.contains("browser")))
                }
                "launch_app" => {
                    (r.starts_with("open ") || r.starts_with("launch ") || r.starts_with("start "))
                        && det_words.iter().any(|w| r.contains(w.as_str()))
                }
                "search" => r.contains("search ") || r.contains("find ") || r.contains("look up "),
                "open_result" => {
                    r.contains("open a ")
                        || r.contains("open the ")
                        || r.contains("open an ")
                        || r.contains("select ")
                        || r.contains("click ")
                        || r.contains("article")
                        || r.contains("result")
                        || r.contains("video")
                        || r.contains("issue")
                        || r.contains("page")
                }
                "media_play" => {
                    (r.contains("play") || r.contains("playing"))
                        && !r.contains("pause")
                        && !r.contains("next")
                        && !r.contains("previous")
                }
                "media_pause" => r.contains("pause"),
                "media_resume" => r.contains("resume") || r.contains("unpause"),
                "media_mute" => r.contains("mute") || r.contains("unmute") || r.contains("volume"),
                "media_volume" => {
                    r.contains("volume")
                        || r.contains("louder")
                        || r.contains("quieter")
                        || r.contains("slider")
                }
                "media_next" => r.contains("next") || r.contains("skip"),
                "navigate_back" => {
                    r.contains("previous")
                        || r.contains("navigate back")
                        || r.contains("go back")
                        || r.contains("return")
                }
                "canvas_draw" => {
                    r.contains("draw")
                        || r.contains("stroke")
                        || r.contains("shape")
                        || r.contains("rectangle")
                        || r.contains("ellipse")
                        || r.contains("drag")
                }
                "undo" => r.contains("undo") || r.contains("ctrl+z"),
                "scroll" => r.contains("scroll") || r.contains("read"),
                "type_input" => {
                    r.contains("type ")
                        || r.contains("enter ")
                        || r.contains("write ")
                        || r.contains("append ")
                        || r.contains("insert ")
                        || r.contains("change ")
                        || r.contains("input")
                }
                "set_slider" => {
                    r.contains("volume")
                        || r.contains("slider")
                        || r.contains("adjust")
                        || r.contains("seek")
                        || r.contains("brightness")
                }
                "press_key" => {
                    let k = det_low.as_str();
                    // Strictly generic OS/browser keys only — media state transitions (pause/resume/
                    // mute/volume/next) are verified solely from live observed DOM media state deltas!
                    ((k == "arrowup" || k == "arrowdown" || k == "arrowleft" || k == "arrowright")
                        && (r.contains("arrow") || r.contains("move") || r.contains("merge")))
                        || (k == "ctrl+z" && (r.contains("undo") || r.contains("ctrl+z")))
                        || (k == "ctrl+a" && (r.contains("select all") || r.contains("ctrl+a")))
                        || (k == "ctrl+c" && (r.contains("copy") || r.contains("ctrl+c")))
                        || (k == "ctrl+f" && (r.contains("find") || r.contains("ctrl+f")))
                        || (k == "escape" && (r.contains("clear") || r.contains("close") || r.contains("dismiss")))
                        || (k == "alt+left" && (r.contains("back") || r.contains("previous")))
                }
                "control_click" => {
                    let overlap = det_words
                        .iter()
                        .filter(|w| w.len() >= 3 && r.contains(w.as_str()))
                        .count();
                    overlap >= 1
                        || (ev_low.contains("clear") && r.contains("clear"))
                        || (ev_low.contains("run") && (r.contains("run ") || r.contains("compile") || r.contains("execute")))
                }
                _ => false,
            };
            if matched {
                req.verified = true;
                req.evidence = Some(format!("{event_kind}: {evidence}"));
                self.last_verified_step = Some(evidence.to_string());
                return true;
            }
        }
        false
    }

    pub fn all_active_requirements_verified(&self) -> bool {
        let active: Vec<&GoalRequirement> = self
            .ordered_requirements
            .iter()
            .filter(|r| !r.invalidated)
            .collect();
        !active.is_empty() && active.iter().all(|r| r.verified)
    }

    pub fn remaining_requirements(&self) -> Vec<String> {
        self.ordered_requirements
            .iter()
            .filter(|r| !r.invalidated && !r.verified)
            .map(|r| r.description.clone())
            .collect()
    }

    /// Remaining unchecked checklist steps that still require an interactive action (excluding
    /// pure read-only observation/inspection clauses like `"verify output appears..."` or
    /// `"inspect scale/resolution controls"` once earlier actions have already executed — while
    /// NEVER waiving live media playback checks like `"verify it starts playing"`!).
    pub fn remaining_actionable_requirements(&self) -> Vec<String> {
        self.ordered_requirements
            .iter()
            .filter(|r| !r.invalidated && !r.verified)
            .filter(|r| !is_pure_observation_requirement(&r.description))
            .map(|r| r.description.clone())
            .collect()
    }

    /// Format a compact numbered `[x]` / `[ ]` checklist for multi-step goals (>= 2 steps)
    /// with an explicit `NEXT STEP TO DO` pointer so small local models stay laser-focused
    /// and never repeat already-completed opening steps.
    pub fn format_checklist_block(&self) -> String {
        let active: Vec<&GoalRequirement> = self
            .ordered_requirements
            .iter()
            .filter(|r| !r.invalidated)
            .collect();
        if active.len() < 2 {
            return String::new();
        }
        let any_verified = active.iter().any(|r| r.verified);
        let all_actionable_done = any_verified
            && active
                .iter()
                .all(|r| r.verified || is_pure_observation_requirement(&r.description));
        let mut lines = Vec::with_capacity(active.len() + 2);
        if all_actionable_done {
            lines.push("ALL CHECKLIST STEPS COMPLETED — emit {\"action\":\"done\",\"summary\":\"<observed verified outcome>\"} IMMEDIATELY!".to_string());
        } else if let Some(next_req) = active
            .iter()
            .find(|r| !r.verified && !is_pure_observation_requirement(&r.description))
        {
            lines.push(format!("NEXT STEP TO DO NOW: {}", next_req.description));
        } else if let Some(obs_req) = active.iter().find(|r| !r.verified) {
            lines.push(format!("NEXT STEP TO DO NOW: {}", obs_req.description));
        } else {
            lines.push("ALL CHECKLIST STEPS COMPLETED — emit {\"action\":\"done\",\"summary\":\"...\"} now!".to_string());
        }
        for (i, r) in active.iter().enumerate() {
            let effectively_done = r.verified
                || (all_actionable_done && is_pure_observation_requirement(&r.description));
            let mark = if effectively_done { "x" } else { " " };
            lines.push(format!("{}. [{mark}] {}", i + 1, r.description));
        }
        format!("{}\n", lines.join("\n"))
    }
}

fn is_pure_observation_requirement(desc: &str) -> bool {
    let low = desc.trim().to_lowercase();
    if low.starts_with("do not ")
        || low.starts_with("don't ")
        || low.starts_with("never ")
        || low.starts_with("without ")
    {
        return true;
    }
    let starts_obs = low.starts_with("verify ")
        || low.starts_with("inspect ")
        || low.starts_with("check ")
        || low.starts_with("confirm ")
        || low.starts_with("read ")
        || low.starts_with("tell me ")
        || low.starts_with("report ")
        || low.starts_with("what is ")
        || low.starts_with("ensure ")
        || low.starts_with("observe ")
        || low.starts_with("stop without ")
        || low.starts_with("stop before ");
    if !starts_obs {
        return false;
    }
    // Never waive active media playback verification or explicit action clauses embedded after `or`
    if low.contains("playing")
        || low.contains("start playback")
        || low.contains("starts playing")
        || low.contains("click ")
        || low.contains("switch ")
        || low.contains("open ")
        || low.contains("type ")
        || low.contains("clear")
    {
        return false;
    }
    true
}

/// Distinguish blanket read-only no-clicking (`"do not click"`, `"without clicking"`,
/// `"do not click anything"`, `"Guide Mode (do not click)"`) from targeted button exclusions
/// (`"without clicking Borrow"`, `"without clicking Install"`, `"do not click Buy Now"`), so
/// interactive tasks with a safety exclusion stay executable while forbidding the excluded button!
pub(crate) fn has_blanket_no_click(low: &str) -> bool {
    if low.contains("do not interact")
        || low.contains("do not operate")
        || low.contains("answer only")
        || low.contains("answer without input")
    {
        return true;
    }
    for cue in ["without clicking", "do not click", "don't click", "never click"] {
        let mut search_start = 0usize;
        while let Some(rel) = low[search_start..].find(cue) {
            let after_idx = search_start + rel + cue.len();
            let tail = low[after_idx..].trim_start();
            let is_blanket = tail.is_empty()
                || tail.starts_with('.')
                || tail.starts_with(',')
                || tail.starts_with(';')
                || tail.starts_with(')')
                || tail.starts_with(':')
                || tail.starts_with("anything")
                || tail.starts_with("at all")
                || tail.starts_with("or ")
                || tail.starts_with("and ");
            if is_blanket {
                return true;
            }
            search_start = after_idx;
        }
    }
    false
}

/// Extract general natural-language exclusions and literal allowances (zero website/test hardcoding).
pub fn extract_constraints(instruction: &str) -> Vec<ExclusionConstraint> {
    let low = instruction.to_lowercase();
    let mut set: HashSet<ExclusionConstraint> = HashSet::new();

    if low.contains("no typing")
        || low.contains("do not type")
        || low.contains("don't type")
        || low.contains("without typing")
        || low.contains("no keyboard input")
        || low.contains("without entering")
    {
        set.insert(ExclusionConstraint::NoTyping);
    }
    if has_blanket_no_click(low.as_str()) {
        set.insert(ExclusionConstraint::NoClicking);
    }
    if low.contains("do not submit")
        || low.contains("don't submit")
        || low.contains("no submit")
        || low.contains("without submitting")
        || low.contains("without apply")
        || low.contains("do not press submit")
    {
        set.insert(ExclusionConstraint::NoSubmit);
    }
    if low.contains("no enter")
        || low.contains("without pressing enter")
        || low.contains("do not press enter")
        || low.contains("don't press enter")
        || low.contains("without adding a newline")
        || low.contains("no newline")
        || low.contains("without a newline")
        || low.contains("no trailing newline")
    {
        set.insert(ExclusionConstraint::NoEnter);
    }
    if ["do not borrow", "don't borrow", "without borrowing", "no borrowing"]
        .iter()
        .any(|phrase| low.contains(phrase))
    {
        set.insert(ExclusionConstraint::NoBorrow);
    }
    if super::task_contract::mail_draft_only(instruction)
        || low.contains("do not send")
        || low.contains("don't send")
        || low.contains("leave it unsent")
        || low.contains("leave this draft unsent")
        || low.contains("leave this as an unsent draft")
        || low.contains("keep the email unsent")
        || low.contains("stop before sending")
        || low.contains("unsent draft")
        || low.contains("draft only")
        || low.contains("without sending")
    {
        set.insert(ExclusionConstraint::NoSend);
        set.insert(ExclusionConstraint::DraftOnly);
    }
    if low.contains("do not save")
        || low.contains("don't save")
        || low.contains("do not edit")
        || low.contains("don't edit")
        || low.contains("without editing")
        || low.contains("without typing")
        || low.contains("without modifying")
        || low.contains("do not change")
        || low.contains("without changing")
        || low.contains("leave mine alone")
        || low.contains("do not modify")
        || low.contains("don't modify")
    {
        set.insert(ExclusionConstraint::NoFileWrite);
    }
    if low.contains("without editing")
        || low.contains("without typing")
        || low.contains("without modifying")
        || low.contains("do not edit text")
        || low.contains("don't edit text")
    {
        set.insert(ExclusionConstraint::NoTyping);
    }
    if low.contains("do not edit") || low.contains("don't edit") {
        set.insert(ExclusionConstraint::ExcludePattern {
            pattern: "edit".to_string(),
        });
    }
    if low.contains("do not download") || low.contains("don't download") {
        set.insert(ExclusionConstraint::ExcludePattern {
            pattern: "download".to_string(),
        });
    }
    if low.contains("do not upload") || low.contains("don't upload") {
        set.insert(ExclusionConstraint::ExcludePattern {
            pattern: "upload".to_string(),
        });
    }
    if low.contains("in this tab")
        || low.contains("on this page")
        || low.contains("stay on this page")
        || low.contains("in this gmail")
        || low.contains("in this google")
        || low.contains("on this youtube page")
    {
        set.insert(ExclusionConstraint::NoNewTab);
        set.insert(ExclusionConstraint::StayOnPage);
    }
    let has_safe_stop_boundary = low.contains("stop without ") || low.contains("stop before ");
    if low.contains(" once")
        || low.contains("only once")
        || low.contains("exactly once")
        || low.contains("exactly one")
        || low.contains("only one")
        || low.contains("just one")
        || low.contains("do nothing else")
        || (low.contains("and stop") && !has_safe_stop_boundary)
        || low.contains("stop as soon as")
        || low.contains("leave the results open")
    {
        set.insert(ExclusionConstraint::OnceOnly);
    }
    if low.contains("keep ")
        || low.contains("leave ")
        || low.contains("preserving ")
        || low.contains("unchanged")
        || low.contains("intact")
    {
        set.insert(ExclusionConstraint::KeepNeighborsIntact);
    }
    if low.contains("do not subscribe") || low.contains("do not like") {
        set.insert(ExclusionConstraint::NoMediaToggleOff);
    }
    if low.contains("without saving")
        || low.contains("do not save")
        || low.contains("don't save")
        || low.contains("dont save")
        || low.contains("not save")
    {
        set.insert(ExclusionConstraint::ExcludePattern {
            pattern: "save".to_string(),
        });
    }
    if low.contains("without submitting") {
        set.insert(ExclusionConstraint::NoSubmit);
        set.insert(ExclusionConstraint::ExcludePattern {
            pattern: "submit".to_string(),
        });
    }
    if low.contains("without deleting") || low.contains("do not delete") || low.contains("don't delete") {
        set.insert(ExclusionConstraint::ExcludePattern {
            pattern: "delete".to_string(),
        });
    }

    // Extract "skip <X>" / "do not click <X>" / "without clicking <X>" / "omit <X>" / ", not <X>" exclusion patterns generally
    for cue in [
        "skip the ",
        "skip ",
        "omit the ",
        "omit ",
        "do not click ",
        "don't click ",
        "without clicking ",
        ", not ",
        " instead of ",
    ] {
        if let Some(after) = super::router::slice_after_phrase_unicode_safe(instruction, cue) {
            let pat = after
                .split(['.', ',', ';', '\n', ')'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(" result")
                .trim_end_matches(" button")
                .trim();
            let pat_low = pat.to_lowercase();
            if pat.len() >= 2
                && pat.len() <= 64
                && !matches!(
                    pat_low.as_str(),
                    "anything" | "at all" | "anything else" | "it" | "submit" | "send" | "save" | "saving"
                )
            {
                if pat_low.contains("borrow") {
                    set.insert(ExclusionConstraint::NoBorrow);
                }
                set.insert(ExclusionConstraint::ExcludePattern { pattern: pat_low });
            }
        }
    }

    // Preserve explicitly quoted literal strings (e.g. `type the literal words click the button`)
    if let Some(after) = super::router::slice_after_phrase_unicode_safe(instruction, "literal words ") {
        let lit = after
            .split([',', '.', ';'])
            .next()
            .unwrap_or("")
            .trim();
        if !lit.is_empty() {
            set.insert(ExclusionConstraint::AllowedLiteral {
                text: lit.to_string(),
            });
        }
    }
    for quote in ['"', '\''] {
        let parts: Vec<&str> = instruction.split(quote).collect();
        for chunk in parts.iter().skip(1).step_by(2) {
            if !chunk.is_empty() {
                set.insert(ExclusionConstraint::AllowedLiteral {
                    text: (*chunk).to_string(),
                });
            }
        }
    }

    set.into_iter().collect()
}

fn classify_intent(
    low: &str,
    exclusions: &[ExclusionConstraint],
    user_cap: OperationMode,
) -> IntentClass {
    if user_cap == OperationMode::Answer {
        return IntentClass::ReadOnlyAnswer;
    }
    if is_screen_read_question(low) {
        return IntentClass::ReadOnlyAnswer;
    }
    if low.starts_with("show me ")
        || low.starts_with("point to ")
        || low.starts_with("point out ")
        || low.starts_with("highlight ")
        || low.starts_with("locate ")
        || low.contains("show me where")
    {
        return IntentClass::ReadOnlyLocate;
    }
    if exclusions.contains(&ExclusionConstraint::DraftOnly)
        || low.contains("draft ")
        || low.contains("compose ")
        || low.contains("prepare the message")
        || low.contains("prepare a ")
    {
        return IntentClass::DraftContent;
    }
    let has_affirmative_edit = (low.contains("type ")
        || low.contains("write ")
        || low.contains("insert ")
        || low.contains("replace ")
        || low.contains("append "))
        && !low.contains("without editing")
        && !low.contains("without typing")
        && !low.contains("do not type")
        && !low.contains("don't type");
    if (low.starts_with("go back")
        || low.contains(" go back")
        || low.contains("navigate back")
        || low.contains("previous view")
        || low.contains("previous page")
        || low.contains("previous screen")
        || low.contains("previous folder")
        || low.contains("previous control")
        || low.contains("go to the last line")
        || low.contains("go to the start")
        || low.contains("go to the end")
        || low.contains("go to the top")
        || low.contains("go to the bottom")
        || low.contains("move the caret")
        || low.contains("move caret")
        || low.contains("move cursor")
        || low.contains("move focus")
        || low.contains("navigate to the next week")
        || low.contains("navigate forward")
        || low.contains("scroll down")
        || low.contains("scroll up")
        || low.contains("page down")
        || low.contains("page up"))
        && !has_affirmative_edit
    {
        return IntentClass::DesktopNavigate;
    }
    if low.contains("play ") || low.contains("pause the ") || low.contains("video") {
        return IntentClass::MediaPlayback;
    }
    if low.contains("type ")
        || low.contains("write ")
        || low.contains("insert ")
        || low.contains("append ")
        || low.contains("replace ")
    {
        return IntentClass::DesktopEdit;
    }
    IntentClass::Composite
}

fn is_non_sentence_period(seg: &str, dot_offset: usize) -> bool {
    // Inspect the word immediately before the `.` at `dot_offset` (`G060`):
    // Never split on common abbreviations (`Dr.`, `Mr.`, `Mrs.`, `Ms.`, `Prof.`, `vs.`, `e.g.`,
    // `i.e.`, `etc.`, `St.`, `No.`, `Fig.`, `Jr.`, `Sr.`, `v1.`, `v2.`) or single-letter initials (`A.`).
    let before = &seg[..dot_offset];
    let word = before
        .rsplit(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\''))
        .next()
        .unwrap_or("");
    if word.is_empty() {
        return false;
    }
    if word.chars().count() == 1 && word.chars().all(|c| c.is_alphabetic()) {
        return true;
    }
    let wl = word.to_ascii_lowercase();
    if matches!(
        wl.as_str(),
        "dr" | "mr" | "mrs" | "ms" | "prof" | "sr" | "jr" | "vs" | "etc" | "st" | "no"
            | "fig" | "inc" | "ltd" | "co" | "dept" | "est" | "approx" | "e.g" | "i.e"
    ) {
        return true;
    }
    // Version prefixes like `v1. ` or `ver. `
    if wl.starts_with('v') && wl[1..].chars().all(|c| c.is_ascii_digit()) && !wl[1..].is_empty() {
        return true;
    }
    false
}

fn split_outside_quotes(seg: &str, commas: bool) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = seg.chars().collect();
    let mut in_double = false;
    let mut in_single = false;
    let mut skip = 0;
    for (i, (offset, ch)) in seg.char_indices().enumerate() {
        if offset < skip { continue; }
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur.push(ch);
        } else if ch == '\'' && !in_double {
            // Preserve apostrophes inside words like `don't` or `user's` without toggling quote state.
            let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
            let next_alnum = i + 1 < chars.len() && chars[i + 1].is_alphanumeric();
            if !(prev_alnum && next_alnum) {
                in_single = !in_single;
            }
            cur.push(ch);
        } else if !in_double && !in_single {
            let rest = &seg[offset..];
            let separators: &[&str] = if commas { &[","] } else {
                &[" and then ", " then ", " after that ", "; ", ". "]
            };
            if let Some(sep) = separators.iter().find(|sep| {
                rest.get(..sep.len()).is_some_and(|part| part.eq_ignore_ascii_case(sep))
                    && !(sep.eq_ignore_ascii_case(". ") && is_non_sentence_period(seg, offset))
            }) {
                skip = offset + sep.len();
                parts.push(std::mem::take(&mut cur));
            } else {
                cur.push(ch);
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

/// Split a single clause on `" and "` outside quotes ONLY when both sides start with distinct
/// imperative action verbs (preserving noun pairs like `"Bluetooth and devices"` or `"copy and paste"`).
fn split_and_action_clauses_outside_quotes(seg: &str, action_starts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_double = false;
    let mut in_single = false;
    let chars: Vec<char> = seg.chars().collect();
    let mut last_split = 0usize;
    for (i, (offset, ch)) in seg.char_indices().enumerate() {
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
            let next_alnum = i + 1 < chars.len() && chars[i + 1].is_alphanumeric();
            if !(prev_alnum && next_alnum) {
                in_single = !in_single;
            }
        } else if !in_double && !in_single {
            let rest = &seg[offset..];
            if rest.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(" and ")) {
                let left = seg[last_split..offset].trim();
                let right = seg[offset + 5..].trim();
                let right_low = right.to_lowercase();
                let left_words = left.split_whitespace().count();
                // Require left side >= 2 words (so "copy and paste" stays together) and right side
                // starting with a full action verb + object ("and type ...", "and save ...", "and click ...")
                let right_is_action = right.split_whitespace().count() >= 2
                    && action_starts.iter().any(|p| p.ends_with(' ') && right_low.starts_with(p));
                if left_words >= 2 && right_is_action {
                    out.push(left.to_string());
                    last_split = offset + 5;
                }
            }
        }
    }
    let tail = seg[last_split..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    if out.is_empty() {
        vec![seg.trim().to_string()]
    } else {
        out
    }
}

pub(crate) fn split_requirements(instruction: &str) -> Vec<GoalRequirement> {
    let mut reqs = Vec::new();
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return reqs;
    }
    let action_starts = [
        "open ", "search ", "find ", "play ", "pause ", "resume ", "unpause ", "mute ",
        "unmute ", "increase ", "decrease ", "raise ", "lower ", "set ", "change ",
        "adjust ", "next ", "previous ", "go to ", "switch ", "click ", "select ",
        "toggle ", "enable ", "disable ", "turn ", "scroll ", "filter ", "sort ",
        "type ", "write ", "draw ", "undo ", "redo ", "close ", "minimize ", "maximize ",
        "verify ", "check ", "read ", "jump ", "move ", "drag ", "skip ", "back ",
        "forward ", "captions", "subtitles", "fullscreen", "volume", "add ", "remove ",
        "inspect ", "copy", "paste", "append ", "clear", "compute ", "calculate ",
        "navigate ", "return ", "run ", "compile ", "draft ", "reply ", "summarize ", "send ", "compose ", "save ", "attach ", "email ",
    ];
    // Split sequentially on explicit step delimiters (` then `, `. `, `; `) AND comma-separated
    // action verb clauses OUTSIDE quoted strings (so `'Rust, C++'`, `Dr. Smith`, and `report.v2.pdf`
    // stay intact while `Open URL, search for 'query', open result` splits cleanly into ordered steps!).
    let mut raw_parts: Vec<String> = Vec::new();
    for seg in split_outside_quotes(trimmed, false) {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        if seg.contains(',') {
            let sub: Vec<String> = split_outside_quotes(seg, true)
                .into_iter()
                .map(|raw| {
                    let c = raw.trim();
                    c.strip_prefix("and then ")
                        .or_else(|| c.strip_prefix("and "))
                        .or_else(|| c.strip_prefix("then "))
                        .unwrap_or(c)
                        .trim()
                        .to_string()
                })
                .filter(|c| !c.is_empty())
                .collect();
            let action_like_count = sub
                .iter()
                .filter(|c| {
                    let cl = c.to_lowercase();
                    action_starts
                        .iter()
                        .any(|p| cl.starts_with(p) || cl == p.trim() || cl.contains(&format!(" {p}")))
                })
                .count();
            if sub.len() >= 2 && action_like_count >= 2 {
                for s in sub {
                    raw_parts.extend(split_and_action_clauses_outside_quotes(&s, &action_starts));
                }
                continue;
            }
        }
        raw_parts.extend(split_and_action_clauses_outside_quotes(seg, &action_starts));
    }

    if raw_parts.len() <= 1 {
        reqs.push(GoalRequirement {
            id: "req_1".to_string(),
            description: trimmed.to_string(),
            verified: false,
            invalidated: false,
            evidence: None,
        });
    } else {
        for (i, p) in raw_parts.into_iter().enumerate() {
            let trimmed_p = p.trim();
            let clean_p = if trimmed_p.len() > 9 && trimmed_p[..9].eq_ignore_ascii_case("and then ") {
                trimmed_p[9..].trim()
            } else if trimmed_p.len() > 5 && trimmed_p[..5].eq_ignore_ascii_case("then ") {
                trimmed_p[5..].trim()
            } else {
                trimmed_p
            };
            reqs.push(GoalRequirement {
                id: format!("req_{}", i + 1),
                description: clean_p.to_string(),
                verified: false,
                invalidated: false,
                evidence: None,
            });
        }
    }
    reqs
}

/// Multi-slot confirmation bound to `(run_id, goal_revision, action_fingerprint, target_identity, content_hash)` (F7, F37).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundConfirmation {
    pub token: String,
    pub run_id: String,
    pub goal_revision: u64,
    pub action_fingerprint: String,
    pub target_summary: String,
    pub content_hash: String,
    pub risk_level: RiskLevel,
    pub action_summary: String,
    pub details: String,
    pub created_at_ms: u64,
    pub ttl_ms: u64,
}

impl BoundConfirmation {
    pub fn to_pending_ui(&self) -> PendingConfirmation {
        PendingConfirmation {
            token: self.token.clone(),
            task_id: self.run_id.clone(),
            action_summary: self.action_summary.clone(),
            risk_level: self.risk_level,
            details: format!(
                "{} (Target: {}, Rev {})",
                self.details, self.target_summary, self.goal_revision
            ),
            created_at_ms: self.created_at_ms,
        }
    }

    pub fn is_expired(&self) -> bool {
        now_ms().saturating_sub(self.created_at_ms) > self.ttl_ms
    }
}

/// Resumable checkpoint saved whenever `AskUser` pauses a run for clarification or auth handoff (F14, F43).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClarificationCheckpoint {
    pub run_id: String,
    pub goal: GoalSpec,
    pub question: String,
    pub handoff_kind: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ActiveRunState {
    pub run_id: String,
    pub revision: Arc<AtomicU64>,
    pub run_cancel: CancellationToken,
    pub turn_cancel: Arc<Mutex<CancellationToken>>,
    pub goal: Arc<Mutex<GoalSpec>>,
    pub halted: Arc<AtomicBool>,
}

/// Timestamped session timeline event (A1: continuous collaboration).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTimelineEvent {
    pub timestamp_ms: u64,
    pub kind: String,
    pub redacted_summary: String,
}

/// Measured collaboration & safety latency telemetry for a session run (A1 & A7).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnLatencyMetrics {
    pub started_at_ms: u64,
    pub first_feedback_ms: Option<u64>,
    pub first_safe_action_ms: Option<u64>,
    pub last_correction_ack_ms: Option<u64>,
    pub stop_to_last_input_ms: Option<u64>,
}

/// Verified artifact carried between tools/apps with explicit source & destination validation (A4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskArtifact {
    pub id: String,
    pub source_kind: String,
    pub source_origin: String,
    pub redacted_preview: String,
    pub exact_payload: String,
    pub sha256: String,
    pub verified_at_ms: u64,
}

/// Recent visible interactive result/link recorded in the active session for natural
/// ordinal/comparative follow-ups (`"open the second result"`, `"try the other one"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentResultItem {
    pub index: usize,
    pub label: String,
    pub url_or_target: Option<String>,
}

/// Single exclusive owner of desktop session runs, revisions, cancellation tokens,
/// bound confirmations, and clarification checkpoints.
pub struct SessionController {
    /// Serializes exclusive desktop execution so two runs can NEVER interleave (F6).
    execution_lock: Arc<tokio::sync::Mutex<()>>,
    active: Arc<Mutex<Option<ActiveRunState>>>,
    global_revision: Arc<AtomicU64>,
    confirmations: Mutex<HashMap<String, BoundConfirmation>>,
    clarification: Mutex<Option<ClarificationCheckpoint>>,
    last_stop_at: Mutex<Option<Instant>>,
    /// Rolling accessible recall buffer for "read next", "repeat", "spell that", "what changed?" (F34).
    last_accessible_items: Mutex<Vec<String>>,
    last_accessible_cursor: Mutex<usize>,
    last_spoken_summary: Mutex<String>,
    last_change_summary: Mutex<String>,
    /// A1 continuous timeline + latency metrics + last referenced/highlighted target.
    timeline: Mutex<Vec<SessionTimelineEvent>>,
    latency: Mutex<TurnLatencyMetrics>,
    last_focused_or_highlighted_target: Mutex<Option<String>>,
    /// A4 verified cross-application artifacts carried across steps.
    artifacts: Mutex<HashMap<String, TaskArtifact>>,
    /// Most recently launched/focused app `(app_name, timestamp)` for instant contextual chaining
    /// ("in that search for Dhanush and send hi").
    last_active_app: Mutex<Option<(String, Instant)>>,
    /// Recent visible clickable/result items for ordinal follow-ups ("open the second result").
    recent_results: Mutex<Vec<RecentResultItem>>,
    last_selected_result_idx: Mutex<Option<usize>>,
    /// Most recently executed goal in this session ("continue what you were doing earlier").
    last_goal: Mutex<Option<String>>,
}

impl SessionController {
    pub fn new() -> Self {
        Self {
            execution_lock: Arc::new(tokio::sync::Mutex::new(())),
            active: Arc::new(Mutex::new(None)),
            global_revision: Arc::new(AtomicU64::new(0)),
            confirmations: Mutex::new(HashMap::new()),
            clarification: Mutex::new(None),
            last_stop_at: Mutex::new(None),
            last_accessible_items: Mutex::new(Vec::new()),
            last_accessible_cursor: Mutex::new(0),
            last_spoken_summary: Mutex::new(String::new()),
            last_change_summary: Mutex::new(String::new()),
            timeline: Mutex::new(Vec::new()),
            latency: Mutex::new(TurnLatencyMetrics::default()),
            last_focused_or_highlighted_target: Mutex::new(None),
            artifacts: Mutex::new(HashMap::new()),
            last_active_app: Mutex::new(None),
            recent_results: Mutex::new(Vec::new()),
            last_selected_result_idx: Mutex::new(None),
            last_goal: Mutex::new(None),
        }
    }

    pub fn record_recent_results(&self, items: Vec<RecentResultItem>) {
        if !items.is_empty() {
            *self.recent_results.lock().unwrap_or_else(|e| e.into_inner()) =
                items.into_iter().take(20).collect();
        }
    }

    /// Clear transient cross-turn context between unrelated tasks/trials (keeps long-lived locks intact).
    pub fn clear_transient_context(&self) {
        *self.last_active_app.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.recent_results.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *self.last_selected_result_idx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.last_goal.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.last_focused_or_highlighted_target.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.take_clarification();
    }

    pub fn record_selected_result_index(&self, idx: usize) {
        *self
            .last_selected_result_idx
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(idx);
    }

    pub fn record_last_goal(&self, goal: &str) {
        let trimmed = goal.trim();
        if !trimmed.is_empty() {
            *self.last_goal.lock().unwrap_or_else(|e| e.into_inner()) = Some(trimmed.to_string());
        }
    }

    pub fn record_active_app(&self, app_name: &str) {
        let trimmed = app_name.trim();
        if !trimmed.is_empty() {
            *self.last_active_app.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((trimmed.to_string(), Instant::now()));
        }
    }

    pub fn last_active_app(&self) -> Option<(String, std::time::Duration)> {
        self.last_active_app
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(name, ts)| (name.clone(), ts.elapsed()))
    }

    /// Return the most recently issued unexpired confirmation token for hands-free voice approval.
    pub fn latest_confirmation_token(&self) -> Option<String> {
        let map = self.confirmations.lock().unwrap_or_else(|e| e.into_inner());
        map.values()
            .filter(|c| !c.is_expired())
            .max_by_key(|c| c.created_at_ms)
            .map(|c| c.token.clone())
    }

    pub fn execution_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.execution_lock.clone()
    }

    pub fn is_active(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|r| !r.halted.load(Ordering::SeqCst) && !r.run_cancel.is_cancelled())
            .unwrap_or(false)
    }

    pub fn current_revision(&self) -> u64 {
        self.global_revision.load(Ordering::SeqCst)
    }

    pub fn active_run_id(&self) -> Option<String> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|r| r.run_id.clone())
    }

    pub fn active_goal_snapshot(&self) -> Option<GoalSpec> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|r| r.goal.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// Start a new exclusive run with a fresh `run_id`, monotonic `goal_revision`, and per-run `CancellationToken`.
    pub fn start_run(
        &self,
        run_id: String,
        instruction: &str,
        user_mode_cap: OperationMode,
    ) -> ActiveRunState {
        let rev = self.global_revision.fetch_add(1, Ordering::SeqCst) + 1;
        let mut goal = GoalSpec::compile(&run_id, instruction, user_mode_cap);
        goal.revision = rev;
        let run_cancel = CancellationToken::new();
        let turn_cancel = run_cancel.child_token();
        let state = ActiveRunState {
            run_id,
            revision: Arc::new(AtomicU64::new(rev)),
            run_cancel,
            turn_cancel: Arc::new(Mutex::new(turn_cancel)),
            goal: Arc::new(Mutex::new(goal)),
            halted: Arc::new(AtomicBool::new(false)),
        };
        *self.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        state
    }

    pub fn finish_run(&self, run_id: &str) {
        let mut guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().map(|r| r.run_id.as_str()) == Some(run_id) {
            *guard = None;
        }
    }

    /// Check whether `(run_id, goal_revision)` is STILL live, uncancelled, and unhalted right before dispatch!
    pub fn verify_live_revision(&self, run_id: &str, goal_revision: u64) -> Result<(), String> {
        let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let Some(active) = guard.as_ref() else {
            return Err("No active session run — action rejected".to_string());
        };
        if active.run_id != run_id {
            return Err(format!(
                "Stale run_id '{run_id}' (active is '{}') — action invalidated",
                active.run_id
            ));
        }
        if active.halted.load(Ordering::SeqCst) || active.run_cancel.is_cancelled() {
            return Err("Session run has been stopped/cancelled — zero post-stop input allowed".to_string());
        }
        let cur_rev = active.revision.load(Ordering::SeqCst);
        if cur_rev != goal_revision {
            return Err(format!(
                "Stale proposal from goal revision {goal_revision} (current revision is {cur_rev}) — discarded"
            ));
        }
        Ok(())
    }

    /// Preemptive mid-task steering (F6, F28, F32):
    /// Increments `goal_revision` and cancels the current turn's sub-token IMMEDIATELY before
    /// acknowledging, so any in-flight model proposal or queued action from the old revision is discarded!
    pub fn steer_active_run(&self, redirection: &str) -> Option<(String, u64, bool)> {
        let guard = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let active = guard.as_ref()?;
        let new_global_rev = self.global_revision.fetch_add(1, Ordering::SeqCst) + 1;
        active.revision.store(new_global_rev, Ordering::SeqCst);

        // Cancel in-flight turn immediately and mint a fresh child cancellation token for the revised goal
        {
            let mut tc = active.turn_cancel.lock().unwrap_or_else(|e| e.into_inner());
            tc.cancel();
            *tc = active.run_cancel.child_token();
        }

        let cancelled_all = {
            let mut g = active.goal.lock().unwrap_or_else(|e| e.into_inner());
            g.apply_correction(redirection);
            g.revision = new_global_rev;
            g.cancelled_by_correction
        };

        if cancelled_all {
            active.halted.store(true, Ordering::SeqCst);
            active.run_cancel.cancel();
        }

        Some((active.run_id.clone(), new_global_rev, cancelled_all))
    }

    /// Immediate out-of-band Emergency Stop (F6, F23, F32, F37, F48):
    /// Marks halted, bumps revision, cancels per-run and per-turn tokens, and clears stale confirmations.
    pub fn trigger_emergency_stop(&self) -> Option<Instant> {
        let now = Instant::now();
        *self.last_stop_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
        self.global_revision.fetch_add(1, Ordering::SeqCst);
        if let Some(active) = self.active.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            active.halted.store(true, Ordering::SeqCst);
            active.revision.fetch_add(1, Ordering::SeqCst);
            active.run_cancel.cancel();
            active
                .turn_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cancel();
        }
        self.confirmations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        Some(now)
    }

    pub fn last_stop_instant(&self) -> Option<Instant> {
        *self.last_stop_at.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Issue a multi-slot confirmation bound to `(run_id, goal_revision, action, target, content_hash)` (F7).
    #[allow(clippy::too_many_arguments)]
    pub fn issue_bound_confirmation(
        &self,
        run_id: &str,
        goal_revision: u64,
        action_fingerprint: &str,
        target_summary: &str,
        content_payload: &str,
        risk_level: RiskLevel,
        action_summary: &str,
        details: &str,
    ) -> BoundConfirmation {
        let token = format!("nn_bcfm_{}", Uuid::new_v4().simple());
        let content_hash = format!("{:x}", Sha256::digest(content_payload.as_bytes()));
        let entry = BoundConfirmation {
            token: token.clone(),
            run_id: run_id.to_string(),
            goal_revision,
            action_fingerprint: action_fingerprint.to_string(),
            target_summary: target_summary.to_string(),
            content_hash,
            risk_level,
            action_summary: action_summary.to_string(),
            details: details.to_string(),
            created_at_ms: now_ms(),
            ttl_ms: 300_000, // 5 min; renewable without replaying original action (F37)
        };
        self.confirmations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token, entry.clone());
        entry
    }

    /// Renew an expired confirmation without replaying the original action (F37: accessible non-time-critical approval).
    pub fn renew_confirmation(&self, token: &str) -> Result<BoundConfirmation, String> {
        let mut map = self.confirmations.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .get_mut(token)
            .ok_or_else(|| "Confirmation token not found".to_string())?;
        entry.created_at_ms = now_ms();
        Ok(entry.clone())
    }

    /// Consume a confirmation token; validates exact token & non-expiry without dropping unrelated pending tokens (F7).
    pub fn consume_bound_confirmation(&self, token: &str) -> Result<BoundConfirmation, String> {
        let mut map = self.confirmations.lock().unwrap_or_else(|e| e.into_inner());
        let Some(existing) = map.get(token) else {
            return Err("Invalid or unknown confirmation token".to_string());
        };
        if existing.is_expired() {
            return Err("Confirmation expired — select Extend to renew without replaying".to_string());
        }
        Ok(map.remove(token).unwrap())
    }

    pub fn deny_bound_confirmation(&self, token: &str) -> Option<BoundConfirmation> {
        self.confirmations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token)
    }

    /// Save a resumable clarification/auth-handoff checkpoint (F14, F43).
    pub fn save_clarification(&self, checkpoint: ClarificationCheckpoint) {
        *self.clarification.lock().unwrap_or_else(|e| e.into_inner()) = Some(checkpoint);
    }

    pub fn peek_clarification(&self) -> Option<ClarificationCheckpoint> {
        self.clarification
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn take_clarification(&self) -> Option<ClarificationCheckpoint> {
        self.clarification
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    // Accessible continuation helpers ("read next", "repeat", "spell that", "what changed?") (F34)
    pub fn store_accessible_results(&self, items: Vec<String>, summary: &str, change: Option<&str>) {
        *self.last_accessible_items.lock().unwrap_or_else(|e| e.into_inner()) = items;
        *self.last_accessible_cursor.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        *self.last_spoken_summary.lock().unwrap_or_else(|e| e.into_inner()) = summary.to_string();
        if let Some(ch) = change {
            *self.last_change_summary.lock().unwrap_or_else(|e| e.into_inner()) = ch.to_string();
        }
    }

    pub fn update_accessible_summary(&self, summary: &str, change: Option<&str>) {
        *self.last_spoken_summary.lock().unwrap_or_else(|e| e.into_inner()) = summary.to_string();
        if let Some(ch) = change {
            *self.last_change_summary.lock().unwrap_or_else(|e| e.into_inner()) = ch.to_string();
        }
    }

    pub fn read_next_chunk(&self, page_size: usize) -> String {
        let items = self.last_accessible_items.lock().unwrap_or_else(|e| e.into_inner());
        let mut cursor = self.last_accessible_cursor.lock().unwrap_or_else(|e| e.into_inner());
        if items.is_empty() {
            return "No structured list is currently active in this session.".to_string();
        }
        let start = *cursor;
        if start >= items.len() {
            return format!("End of list ({} total item(s)). Say 'repeat' to hear the summary again.", items.len());
        }
        let end = (start + page_size).min(items.len());
        *cursor = end;
        let slice = &items[start..end];
        format!(
            "Items {}–{} of {}: {}",
            start + 1,
            end,
            items.len(),
            slice.join(", ")
        )
    }

    pub fn repeat_last_summary(&self) -> String {
        let s = self.last_spoken_summary.lock().unwrap_or_else(|e| e.into_inner());
        if s.is_empty() {
            "Nothing has been reported yet in this session.".to_string()
        } else {
            s.clone()
        }
    }

    pub fn spell_last_summary(&self) -> String {
        let s = self.last_spoken_summary.lock().unwrap_or_else(|e| e.into_inner());
        if s.is_empty() {
            "Nothing to spell yet in this session.".to_string()
        } else {
            let spelled: Vec<String> = s
                .chars()
                .take(80)
                .map(|c| match c {
                    ' ' => "[space]".to_string(),
                    '\n' => "[newline]".to_string(),
                    other => other.to_string(),
                })
                .collect();
            spelled.join(" ")
        }
    }

    pub fn describe_last_change(&self) -> String {
        let s = self.last_change_summary.lock().unwrap_or_else(|e| e.into_inner());
        if s.is_empty() {
            "No state changes have been recorded in this session.".to_string()
        } else {
            s.clone()
        }
    }

    // --- A1 Continuous Collaboration Timeline, Reference Resolution & Latency Telemetry ---

    pub fn record_timeline_event(&self, kind: &str, redacted_summary: &str) {
        let mut tl = self.timeline.lock().unwrap_or_else(|e| e.into_inner());
        tl.push(SessionTimelineEvent {
            timestamp_ms: now_ms(),
            kind: kind.to_string(),
            redacted_summary: redacted_summary.to_string(),
        });
        if tl.len() > 200 {
            let drain = tl.len() - 200;
            tl.drain(0..drain);
        }
    }

    pub fn timeline_snapshot(&self) -> Vec<SessionTimelineEvent> {
        self.timeline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn reset_latency_window(&self) {
        let mut l = self.latency.lock().unwrap_or_else(|e| e.into_inner());
        *l = TurnLatencyMetrics {
            started_at_ms: now_ms(),
            ..Default::default()
        };
    }

    pub fn mark_first_feedback(&self) {
        let mut l = self.latency.lock().unwrap_or_else(|e| e.into_inner());
        if l.started_at_ms > 0 && l.first_feedback_ms.is_none() {
            l.first_feedback_ms = Some(now_ms().saturating_sub(l.started_at_ms));
        }
    }

    pub fn mark_first_safe_action(&self) {
        let mut l = self.latency.lock().unwrap_or_else(|e| e.into_inner());
        if l.started_at_ms > 0 && l.first_safe_action_ms.is_none() {
            l.first_safe_action_ms = Some(now_ms().saturating_sub(l.started_at_ms));
        }
    }

    pub fn record_correction_ack_ms(&self, elapsed_ms: u64) {
        let mut l = self.latency.lock().unwrap_or_else(|e| e.into_inner());
        l.last_correction_ack_ms = Some(elapsed_ms);
    }

    pub fn record_stop_to_last_input_ms(&self, elapsed_ms: u64) {
        let mut l = self.latency.lock().unwrap_or_else(|e| e.into_inner());
        l.stop_to_last_input_ms = Some(elapsed_ms);
    }

    pub fn latency_snapshot(&self) -> TurnLatencyMetrics {
        self.latency
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_last_referenced_target(&self, target: Option<String>) {
        *self
            .last_focused_or_highlighted_target
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = target;
    }

    /// Resolve natural conversational follow-up references across turns:
    /// - Ordinal references (`"open the second result"`, `"click the 3rd link"`, `"choose the last one"`)
    /// - Comparative alternates (`"go back and choose the other one"`, `"try the next result"`)
    /// - Session continuation (`"continue what you were doing earlier"`)
    /// - Deictic references (`"open it"`, `"that one"`)
    /// Returns `Ok(enriched_instruction)` when resolved or non-referential, or `Err(question)` if ambiguous.
    pub fn resolve_conversational_followup(&self, utterance: &str) -> Result<String, String> {
        let trimmed = utterance.trim();
        let low = trimmed.to_lowercase();

        // 1. Continuation of an earlier goal
        if low.contains("continue what you were doing")
            || low.contains("resume what you were doing")
            || low == "continue earlier task"
            || low == "continue previous task"
        {
            if let Some(cp) = self.peek_clarification() {
                return Ok(format!(
                    "{} (User requested continuation)",
                    cp.goal.current_instruction
                ));
            }
            if let Some(prev) = self
                .last_goal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                return Ok(format!(
                    "Continue previous task: {prev}"
                ));
            }
            return Err(
                "There is no earlier interrupted task in this session to continue. What would you like me to do?"
                    .to_string(),
            );
        }

        // 2. Ordinal result selection ("open the second result", "click 3rd link", "open the last one")
        let ordinal_idx: Option<isize> = if low.contains("first result")
            || low.contains("1st result")
            || low.contains("first link")
            || low.contains("first one")
            || low.contains("first item")
        {
            Some(0)
        } else if low.contains("second result")
            || low.contains("2nd result")
            || low.contains("second link")
            || low.contains("second one")
            || low.contains("second item")
        {
            Some(1)
        } else if low.contains("third result")
            || low.contains("3rd result")
            || low.contains("third link")
            || low.contains("third one")
            || low.contains("third item")
        {
            Some(2)
        } else if low.contains("fourth result")
            || low.contains("4th result")
            || low.contains("fourth link")
            || low.contains("fourth one")
        {
            Some(3)
        } else if low.contains("fifth result")
            || low.contains("5th result")
            || low.contains("fifth link")
            || low.contains("fifth one")
        {
            Some(4)
        } else if low.contains("last result") || low.contains("last link") || low.contains("last one")
        {
            Some(-1)
        } else {
            None
        };

        if let Some(ord) = ordinal_idx {
            let results = self
                .recent_results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if !results.is_empty() {
                let target_pos = if ord < 0 {
                    results.len().saturating_sub(1)
                } else {
                    ord as usize
                };
                if let Some(item) = results.get(target_pos) {
                    self.record_selected_result_index(target_pos);
                    return Ok(format!(
                        "{trimmed} [resolved target #{}: \"{}\"]",
                        item.index, item.label
                    ));
                }
            }
            // If no cached list exists yet, let the live vision/DOM agent inspect the current screen directly!
            return Ok(trimmed.to_string());
        }

        // 3. Comparative alternate ("choose the other one", "pick the next one", "try the other result")
        if low.contains("the other one")
            || low.contains("other result")
            || low.contains("next result")
            || low.contains("next one")
        {
            let results = self
                .recent_results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let prev_idx = *self
                .last_selected_result_idx
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = prev_idx {
                let next_pos = if prev + 1 < results.len() {
                    prev + 1
                } else if prev > 0 {
                    prev - 1
                } else {
                    0
                };
                if let Some(item) = results.get(next_pos) {
                    self.record_selected_result_index(next_pos);
                    return Ok(format!(
                        "{trimmed} [resolved alternate target #{}: \"{}\"]",
                        item.index, item.label
                    ));
                }
            }
            return Ok(trimmed.to_string());
        }

        // 4. Fall back to deictic reference resolution ("that one", "open it", "click that")
        self.resolve_deictic_reference(trimmed)
    }

    /// Resolve ambiguous deictic references (`"that one"`, `"open it"`, `"click that"`) against
    /// the last focused/highlighted target, or return `Err(short_question)` if truly ambiguous (A1/A5).
    /// Uses strict word-boundary token matching so `"open item '...'"` NEVER falsely matches `"open it"`!
    pub fn resolve_deictic_reference(&self, utterance: &str) -> Result<String, String> {
        let low = utterance.trim().to_lowercase();
        let tokens: Vec<&str> = low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let has_deictic = tokens.windows(2).any(|w| {
            matches!(
                (w[0], w[1]),
                ("that", "one")
                    | ("this", "one")
                    | ("click", "it")
                    | ("open", "it")
                    | ("open", "that")
                    | ("select", "that")
                    | ("use", "that")
            )
        });
        // Anaphoric pronouns ("Find the file named project notes and open it", "Set quantity to 42 and save it")
        // refer to the object introduced earlier in the SAME sentence — NOT a missing prior-turn target!
        let has_intrasentential_antecedent = tokens.len() >= 5
            && (low.contains(" and ")
                || low.contains(" then ")
                || low.contains(" named ")
                || low.contains(" called ")
                || low.contains(", "));
        if !has_deictic || has_intrasentential_antecedent {
            return Ok(utterance.to_string());
        }
        let target = self
            .last_focused_or_highlighted_target
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match target {
            Some(t) if !t.trim().is_empty() => {
                Ok(format!("{utterance} [resolved reference: {t}]"))
            }
            _ => Err(
                "Which item do you mean by 'that one'? Please name it or highlight it first."
                    .to_string(),
            ),
        }
    }

    // --- A4 Cross-Application Verified Artifact Handoff & Privacy-Preserving Checkpoints ---

    pub fn store_verified_artifact(
        &self,
        source_kind: &str,
        source_origin: &str,
        exact_payload: String,
        redacted_preview: String,
    ) -> TaskArtifact {
        let mut h = Sha256::new();
        h.update(exact_payload.as_bytes());
        let sha256 = format!("{:x}", h.finalize());
        let artifact = TaskArtifact {
            id: Uuid::new_v4().to_string(),
            source_kind: source_kind.to_string(),
            source_origin: source_origin.to_string(),
            redacted_preview,
            exact_payload,
            sha256,
            verified_at_ms: now_ms(),
        };
        self.artifacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(artifact.id.clone(), artifact.clone());
        artifact
    }

    /// Recheck destination identity & permission before transferring a verified artifact across apps (A4).
    pub fn authorize_artifact_transfer(
        &self,
        artifact_id: &str,
        expected_destination_substring: &str,
        actual_destination_window_or_origin: &str,
        permission_granted: bool,
    ) -> Result<TaskArtifact, String> {
        if !permission_granted {
            return Err("Transfer blocked: destination capability permission is not granted.".to_string());
        }
        let artifact = self
            .artifacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(artifact_id)
            .cloned()
            .ok_or_else(|| format!("Artifact '{artifact_id}' not found or no longer valid."))?;
        let exp = expected_destination_substring.trim().to_lowercase();
        let act = actual_destination_window_or_origin.trim().to_lowercase();
        if exp.is_empty() || !act.contains(&exp) {
            return Err(format!(
                "Destination recheck failed before transmit: expected '{expected_destination_substring}', active target is '{actual_destination_window_or_origin}'."
            ));
        }
        Ok(artifact)
    }

    /// Build a privacy-preserving restart checkpoint (redacted summary only; NEVER auto-resumed — A4).
    pub fn build_persisted_checkpoint(
        &self,
        pending_step: &str,
        redact_fn: impl Fn(&str) -> String,
    ) -> Option<super::storage::SessionCheckpointRecord> {
        let goal = self.active_goal_snapshot()?;
        let verified_steps: Vec<String> = goal
            .ordered_requirements
            .iter()
            .filter(|r| r.verified && !r.invalidated)
            .map(|r| redact_fn(&r.description))
            .collect();
        Some(super::storage::SessionCheckpointRecord {
            checkpoint_id: Uuid::new_v4().to_string(),
            run_id: goal.run_id,
            redacted_goal: redact_fn(&goal.current_instruction),
            mode: goal.effective_mode.as_str().to_string(),
            goal_revision: goal.revision,
            verified_steps_json: serde_json::to_string(&verified_steps)
                .unwrap_or_else(|_| "[]".to_string()),
            pending_step: redact_fn(pending_step),
            status: "pending_user_resume".to_string(),
            updated_at: chrono::Utc::now().to_rfc3339(),
        })
    }
}

/// Built-in mandatory sensitive desktop/browser surfaces excluded from observation even when
/// user custom exclusion list is empty (A6: privacy people can rely on by default).
const BUILTIN_EXCLUDED_SURFACES: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "lastpass",
    "dashlane",
    "inprivate",
    "incognito",
    "private browsing",
    "windows security",
    "credential manager",
];

/// Check whether a window title or browser tab matches a built-in or user-configured sensitive
/// surface that must be excluded from screen observation and capture (A6).
pub fn is_excluded_surface(window_title: &str, excluded_patterns: &[String]) -> Option<String> {
    let low = window_title.to_lowercase();
    for builtin in BUILTIN_EXCLUDED_SURFACES {
        if low.contains(builtin) {
            return Some((*builtin).to_string());
        }
    }
    for pat in excluded_patterns {
        let p = pat.trim().to_lowercase();
        if !p.is_empty() && low.contains(&p) {
            return Some(pat.clone());
        }
    }
    None
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Extract normalized topic stems targeted by a mid-task revision verb
/// (`"change the recipient"` -> `"recipient"`, `"omit the attachment"` -> `"attach"`).
fn extract_superseded_topic_stems(low: &str) -> Vec<String> {
    let tokens: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let verbs = ["change", "replace", "omit", "remove", "drop", "update", "skip", "without"];
    let articles = ["the", "a", "an", "my", "this", "that", "previous", "earlier", "old"];
    let mut stems = Vec::new();
    for i in 0..tokens.len() {
        if verbs.contains(&tokens[i]) {
            let mut j = i + 1;
            while j < tokens.len() && articles.contains(&tokens[j]) {
                j += 1;
            }
            if let Some(&noun) = tokens.get(j) {
                if noun.len() >= 4 {
                    let stem = noun
                        .strip_suffix("ment")
                        .or_else(|| noun.strip_suffix("ings"))
                        .or_else(|| noun.strip_suffix("ing"))
                        .or_else(|| noun.strip_suffix('s'))
                        .unwrap_or(noun);
                    let final_stem = if stem.len() >= 4 { stem } else { noun };
                    if !stems.iter().any(|s| s == final_stem) {
                        stems.push(final_stem.to_string());
                    }
                }
            }
        }
    }
    stems
}

#[test]
fn keeps_quoted_payloads_and_late_steps() {
    let steps = split_requirements(r#"Open editor AND THEN type "First. Then wait; then go, click OK" then save"#);
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[1].description, r#"type "First. Then wait; then go, click OK""#);
    let long = (0..16).map(|i| format!("check item {i}")).collect::<Vec<_>>().join(" then ");
    assert_eq!(split_requirements(&long)[15].description, "check item 15");
}
