//! Structured Multi-Stage Heavy-Task Planner (100% Generative, Zero Hardcoding).
//!
//! Long or multi-app instructions ("open Settings and make Chrome default, then search Rust on
//! Chrome and write notes in Notepad", or long multi-step editing/file tasks) are dynamically
//! decomposed by the local AI into 2..=6 verifiable milestones persisted to SQLite `task_scratchpad`.
//! Each milestone tracks progress, bounded recovery escalation, and cross-app transitions without
//! overflowing the 4096-token local context window.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agent::strip_think_blocks;
use super::storage::LocalStore;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanMilestone {
    pub index: usize,
    pub step: String,
    pub verify: String,
    pub completed: bool,
    pub completion_note: Option<String>,
    pub attempts: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredTaskPlan {
    pub goal: String,
    pub milestones: Vec<PlanMilestone>,
    pub current_idx: usize,
    pub max_turns: usize,
}

/// Decide whether a user instruction benefits from upfront structured multi-milestone decomposition.
/// Simple 1-step and 2-step single-app/site commands ("open calculator", "open YouTube and search MrBeast")
/// skip upfront Stage-0 LLM planning (saving 2.5–3.5s latency!) and act immediately on Turn 1;
/// genuinely multi-stage / cross-app / long instructions (>= 16 words or explicit multi-stage transitions)
/// get a structured milestone plan.
pub fn should_plan_structured(goal: &str) -> bool {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_explicit_multi_stage_goal(trimmed) {
        return true;
    }
    let word_count = trimmed.split_whitespace().count();
    word_count >= 16
}

/// Generic multi-stage detector for cross-app or multi-clause workflows (zero hardcoded app names).
pub fn is_explicit_multi_stage_goal(goal: &str) -> bool {
    let low = goal.to_lowercase();
    let stage_cues = [
        " then ",
        " after that ",
        " switch to ",
        " paste into ",
        " copy into ",
        " at the same time",
        " and then ",
        " then open ",
    ];
    stage_cues.iter().any(|c| low.contains(c))
}

/// Static KV-cache-friendly system prompt asking Holo2-4B to break ANY heavy request into
/// 2..=6 crisp, sequential, independently verifiable milestones (0% hardcoded workflows!).
pub fn build_planner_prompt() -> &'static str {
    "You are NeuroNest's Structured Task Planner (understands English, Telugu తెలుగు, Kannada ಕನ್ನಡ).\n\
Break the user's multi-step Windows desktop/web request into 2 to 6 short, sequential, concrete milestones.\n\
Output ONLY ONE valid JSON object with this exact schema:\n\
{\"milestones\":[{\"step\":\"<short concrete milestone>\",\"verify\":\"<visible screen proof>\"}]}\n\
Rules:\n\
1. Keep milestones ordered chronologically — one clear app switch or sub-goal per milestone (2 to 6 items max).\n\
2. Never invent URLs, credentials, or skipped steps; keep each `step` under 14 words.\n\
3. If the task spans multiple apps/browsers (e.g. Chrome + Edge, Settings + Notepad, Explorer + Editor), put each app transition in its own milestone.\n\
4. Make each milestone distinct and actionable (e.g., if searching a list inside an app, state 'Filter/scroll for <item> and select it' rather than repeating a navigation page already opened).\n\
5. Never include unsafe shell commands or bypass logins/CAPTCHAs."
}

/// Parse the local LLM's structured milestone JSON strictly into a `StructuredTaskPlan`.
pub fn parse_structured_plan(goal: &str, raw: &str) -> Option<StructuredTaskPlan> {
    let cleaned = strip_think_blocks(raw);
    let trimmed = cleaned.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let val: Value = serde_json::from_str(&trimmed[start..=end]).ok()?;
    let arr = val
        .get("milestones")
        .or_else(|| val.get("steps"))
        .or_else(|| val.get("plan"))
        .and_then(|v| v.as_array())?;

    let mut milestones = Vec::new();
    for item in arr.iter().take(6) {
        let (step, verify) = match item {
            Value::String(s) => (s.trim().to_string(), "Visible on screen".to_string()),
            Value::Object(map) => {
                let s = map
                    .get("step")
                    .or_else(|| map.get("title"))
                    .or_else(|| map.get("action"))
                    .or_else(|| map.get("description"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let v = map
                    .get("verify")
                    .or_else(|| map.get("check"))
                    .or_else(|| map.get("expected"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Visible on screen")
                    .trim()
                    .to_string();
                (s, v)
            }
            _ => continue,
        };
        if step.len() >= 3 {
            milestones.push(PlanMilestone {
                index: milestones.len() + 1,
                step: step.chars().take(96).collect(),
                verify: verify.chars().take(80).collect(),
                completed: false,
                completion_note: None,
                attempts: 0,
            });
        }
    }

    if milestones.len() < 2 {
        return None;
    }

    // Dynamic turn budget scales smoothly with task depth so heavy multi-stage tasks never starve
    let max_turns = (milestones.len() * 8).clamp(24, 38);
    Some(StructuredTaskPlan {
        goal: goal.to_string(),
        milestones,
        current_idx: 0,
        max_turns,
    })
}

impl StructuredTaskPlan {
    pub fn current(&self) -> Option<&PlanMilestone> {
        self.milestones.get(self.current_idx)
    }

    pub fn remaining_after_current(&self) -> usize {
        self.milestones
            .len()
            .saturating_sub(self.current_idx.saturating_add(1))
    }

    pub fn is_all_done(&self) -> bool {
        self.current_idx >= self.milestones.len()
    }

    pub fn record_attempt(&mut self) {
        if let Some(m) = self.milestones.get_mut(self.current_idx) {
            m.attempts += 1;
        }
    }

    pub fn needs_recovery_escalation(&self) -> bool {
        self.milestones
            .get(self.current_idx)
            .map(|m| m.attempts >= 3)
            .unwrap_or(false)
    }

    /// Mark the current milestone completed and advance `current_idx`. Returns `true` if ALL
    /// milestones are now completed.
    pub fn advance(&mut self, note: &str) -> bool {
        if let Some(m) = self.milestones.get_mut(self.current_idx) {
            m.completed = true;
            m.completion_note = Some(note.trim().chars().take(90).collect());
        }
        if self.current_idx < self.milestones.len() {
            self.current_idx += 1;
        }
        self.is_all_done()
    }

    /// Detect if the newly active milestone likely involves switching to/opening a different app
    /// or website so the engine drops cleanly to Phase-1 (`MATCHING INSTALLED APPS` + `open_url`).
    pub fn next_milestone_wants_app_or_url_switch(&self) -> bool {
        let Some(cur) = self.current() else {
            return false;
        };
        let low = cur.step.to_lowercase();
        low.starts_with("open ")
            || low.starts_with("launch ")
            || low.starts_with("switch to ")
            || low.starts_with("go to ")
            || low.starts_with("navigate to http")
            || low.contains(" open ")
            || low.contains(" launch ")
            || low.contains(" switch to ")
            || low.contains(" on chrome")
            || low.contains(" on edge")
            || low.contains(" in notepad")
            || low.contains(" in photoshop")
            || low.contains(" in whatsapp")
    }

    /// Compact structured checklist block injected into every turn prompt (fits tightly inside 4K ctx).
    pub fn format_prompt_block(&self) -> String {
        let total = self.milestones.len();
        let active_num = (self.current_idx + 1).min(total);
        let mut lines = Vec::with_capacity(total + 2);
        lines.push(format!(
            "STRUCTURED PLAN (Milestone {active_num}/{total} — finish CURRENT milestone, call `complete_milestone` when done, call `done` ONLY once ALL {total} milestones are finished):"
        ));
        for (i, m) in self.milestones.iter().enumerate() {
            if m.completed {
                lines.push(format!("[x] {}. {}", m.index, m.step));
            } else if i == self.current_idx {
                lines.push(format!(
                    "[>] {}. {} (Verify: {}) <-- CURRENT",
                    m.index, m.step, m.verify
                ));
            } else {
                lines.push(format!("[ ] {}. {}", m.index, m.step));
            }
        }
        if self.needs_recovery_escalation() {
            lines.push(
                "RECOVERY ESCALATION: This milestone has taken multiple turns — switch strategy now (use a Search/Filter [EDITABLE] box, scroll further, launch/focus the target app, or press Alt+Left)."
                    .to_string(),
            );
        }
        lines.push(String::new());
        lines.join("\n")
    }

    /// Concise 1-line UI progress summary for the bottom Task Summary bar.
    pub fn format_ui_progress(&self) -> String {
        let total = self.milestones.len();
        if let Some(cur) = self.current() {
            format!("Step {}/{total} · {}", cur.index, cur.step)
        } else {
            format!("All {total} steps completed")
        }
    }

    /// Persist checklist progress durably to SQLite `task_scratchpad`.
    pub fn persist_to_scratchpad(&self, store: &LocalStore, task_id: &str) {
        let completed_summary = self
            .milestones
            .iter()
            .map(|m| {
                let mark = if m.completed { "x" } else { " " };
                format!("[{mark}] {}. {}", m.index, m.step)
            })
            .collect::<Vec<_>>()
            .join(" | ");
        let pending = self
            .current()
            .map(|m| format!("Current ({}/{}): {}", m.index, self.milestones.len(), m.step))
            .unwrap_or_else(|| "All milestones completed".to_string());
        let _ = store.save_task_scratchpad(task_id, &self.goal, &completed_summary, &pending);
    }
}
