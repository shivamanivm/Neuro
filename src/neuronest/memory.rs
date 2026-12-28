//! Persistent SQLite Long-Term Memory & Working-Context Compaction Engine.
//!
//! Zero hardcoded workflows — NeuroNest learns dynamically from completed tasks and saves
//! rolling task scratchpads to SQLite whenever multi-step runs grow long, so small local
//! context windows (4096 tokens) never forget earlier findings or completed milestones.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::redact_sensitive_text;
use super::storage::LocalStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLayer {
    Immediate,
    Working,
    Episodic,
    Semantic,
    Procedural,
    Personalized,
}

impl MemoryLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Working => "working",
            Self::Episodic => "episodic",
            Self::Semantic => "semantic",
            Self::Procedural => "procedural",
            Self::Personalized => "personalized",
        }
    }

    pub fn from_kind(kind: &str) -> Self {
        match kind.trim().to_ascii_lowercase().as_str() {
            "immediate" => Self::Immediate,
            "working" | "scratchpad" => Self::Working,
            "semantic" | "fact" | "knowledge" => Self::Semantic,
            "procedural" | "workflow" | "skill" => Self::Procedural,
            "personalized" | "preference" | "user_pref" => Self::Personalized,
            _ => Self::Episodic,
        }
    }

    pub fn retrieval_weight(self) -> f32 {
        match self {
            Self::Immediate => 1.40,
            Self::Working => 1.30,
            Self::Personalized => 1.25,
            Self::Procedural => 1.20,
            Self::Semantic => 1.10,
            Self::Episodic => 1.00,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LongTermMemoryItem {
    pub id: String,
    pub kind: String,
    pub topic: String,
    pub content: String,
    pub keywords: String,
    pub success_count: i64,
    pub updated_at: String,
}

/// Rolling per-task working memory compacted as turns progress so long workflows stay concise.
#[derive(Debug, Clone, Default)]
pub struct WorkingScratchpad {
    pub task_id: String,
    pub goal: String,
    pub completed_milestones: Vec<String>,
    pub findings: Vec<String>,
    pub compacted_up_to: usize,
}

impl WorkingScratchpad {
    pub fn new(task_id: &str, goal: &str) -> Self {
        Self {
            task_id: task_id.to_string(),
            goal: goal.to_string(),
            completed_milestones: Vec::new(),
            findings: Vec::new(),
            compacted_up_to: 0,
        }
    }

    pub fn add_finding(&mut self, store: &LocalStore, note: impl Into<String>) {
        let clean = redact_sensitive_text(&note.into());
        let trimmed: String = clean.trim().chars().take(240).collect();
        if !trimmed.is_empty() && !self.findings.contains(&trimmed) {
            self.findings.push(trimmed);
            if self.findings.len() > 6 {
                self.findings.remove(0);
            }
            self.persist(store);
        }
    }

    /// Compact older step-log lines whenever `step_log.len() > 4` (and filter noisy retry/invalid
    /// bloat) so the prompt ALWAYS fits comfortably inside a small 2B–7B local context budget!
    pub fn format_compacted_history(&mut self, store: &LocalStore, step_log: &[String]) -> String {
        const KEEP_RECENT: usize = 4;
        if step_log.len() > KEEP_RECENT {
            let new_cutoff = step_log.len() - KEEP_RECENT;
            if new_cutoff > self.compacted_up_to {
                for line in &step_log[self.compacted_up_to..new_cutoff] {
                    // Never carry stale invalid-proposal or retry noise into long-term progress
                    if line.contains("INVALID PROPOSAL") || line.contains("BLOCKED repeated") {
                        continue;
                    }
                    let short: String = line.chars().take(90).collect();
                    if !short.trim().is_empty() {
                        self.completed_milestones.push(short);
                    }
                }
                if self.completed_milestones.len() > 6 {
                    let drain = self.completed_milestones.len() - 6;
                    self.completed_milestones.drain(0..drain);
                }
                self.compacted_up_to = new_cutoff;
                self.persist(store);
            }
        }

        let mut blocks = Vec::new();
        if !self.completed_milestones.is_empty() {
            blocks.push(format!(
                "SAVED PROGRESS ({}):\n- {}",
                self.completed_milestones.len(),
                self.completed_milestones.join("\n- ")
            ));
        }
        if !self.findings.is_empty() {
            blocks.push(format!("SAVED FINDINGS:\n- {}", self.findings.join("\n- ")));
        }
        let recent = if step_log.is_empty() {
            "(none)".to_string()
        } else {
            let start = step_log.len().saturating_sub(KEEP_RECENT);
            step_log[start..]
                .iter()
                .map(|l| l.chars().take(130).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        blocks.push(format!("RECENT STEPS:\n{recent}"));
        blocks.join("\n")
    }

    pub fn persist(&self, store: &LocalStore) {
        let _ = store.save_task_scratchpad(
            &self.task_id,
            &redact_sensitive_text(&self.goal),
            &self.completed_milestones.join(" | "),
            &self.findings.join(" | "),
        );
    }
}

/// Extract normalized searchable keywords across English, Telugu, and Kannada (filters filler words).
pub fn extract_keywords(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "into", "then", "please", "make",
        "open", "go", "to", "in", "on", "of", "as", "a", "an", "is", "it", "my", "me", "do",
    ];
    let stop_set: HashSet<&str> = STOP.iter().copied().collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in text.split(|c: char| !c.is_alphanumeric()) {
        let tok = raw.trim().to_lowercase();
        if tok.chars().count() < 2 || stop_set.contains(tok.as_str()) {
            continue;
        }
        if seen.insert(tok.clone()) {
            out.push(tok);
        }
    }
    out
}

/// Persist a verified task outcome & learned UI path into SQLite long-term memory (redacted for privacy).
/// Refuses secrets/credentials/tokens so sensitive data NEVER enters reusable memory (`Section 3`).
pub fn record_task_learning(
    store: &LocalStore,
    kind: &str,
    goal: &str,
    summary: &str,
    step_log: &[String],
) {
    if super::intelligence::contains_secret_or_token(goal)
        || super::intelligence::contains_secret_or_token(summary)
    {
        return;
    }
    let clean_goal = redact_sensitive_text(goal);
    let clean_summary = redact_sensitive_text(summary);
    let kws = extract_keywords(&format!("{clean_goal} {clean_summary}"));
    if kws.is_empty() {
        return;
    }
    let topic: String = clean_goal.chars().take(90).collect();

    // Semantic near-duplicate compaction: if an existing memory of the same `kind` shares >= 72%
    // Jaccard keyword overlap, merge into its ID (bumping `success_count`) instead of proliferating duplicates!
    let new_kw_set: HashSet<&str> = kws.iter().map(String::as_str).collect();
    let existing_match_id = store
        .list_long_term_memories(150)
        .ok()
        .and_then(|existing| {
            existing.into_iter().find_map(|(eid, ekind, _etopic, _econtent, ekws, _, _)| {
                if ekind != kind {
                    return None;
                }
                let e_set: HashSet<&str> = ekws.split_whitespace().collect();
                if e_set.is_empty() {
                    return None;
                }
                let inter = new_kw_set.intersection(&e_set).count();
                let union = new_kw_set.union(&e_set).count();
                if union > 0 && (inter as f32 / union as f32) >= 0.72 {
                    Some(eid)
                } else {
                    None
                }
            })
        });

    let id = existing_match_id.unwrap_or_else(|| {
        let mut h = Sha256::new();
        h.update(kind.as_bytes());
        h.update(b":");
        h.update(
            kws.iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join(" ")
                .as_bytes(),
        );
        format!("mem_{}", &format!("{:x}", h.finalize())[..16])
    });

    let trail: String = step_log
        .iter()
        .filter(|l| {
            !l.contains("INVALID PROPOSAL")
                && !l.contains("DISPATCH REJECTED")
                && !l.contains("NO VISUAL CHANGE")
                && !l.contains(": observed ")
        })
        .take(8)
        .map(|l| {
            let core = l.split(" -> ").next().unwrap_or(l);
            let stripped = core
                .split_once(": ")
                .map(|(_, rest)| rest)
                .unwrap_or(core)
                .trim();
            stripped.chars().take(52).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" -> ");
    let content = if trail.is_empty() {
        format!("Goal: {topic} | Outcome: {}", clean_summary.chars().take(180).collect::<String>())
    } else {
        format!(
            "Goal: {topic} | Steps: {} | Outcome: {}",
            trail.chars().take(340).collect::<String>(),
            clean_summary.chars().take(160).collect::<String>()
        )
    };

    let _ = store.upsert_long_term_memory(&id, kind, &topic, &content, &kws.join(" "));
}

/// List stored long-term memories for user inspection & privacy control in Settings.
pub fn list_memories_for_ui(store: &LocalStore, limit: usize) -> Vec<LongTermMemoryItem> {
    store
        .list_long_term_memories(limit.clamp(1, 200))
        .unwrap_or_default()
        .into_iter()
        .map(
            |(id, kind, topic, content, keywords, success_count, updated_at)| LongTermMemoryItem {
                id,
                kind,
                topic,
                content,
                keywords,
                success_count,
                updated_at,
            },
        )
        .collect()
}

pub fn delete_memory(store: &LocalStore, id: &str) -> Result<bool, String> {
    store.delete_long_term_memory(id).map_err(|e| e.to_string())
}

pub fn clear_all_memories(store: &LocalStore) -> Result<usize, String> {
    store.clear_long_term_memories().map_err(|e| e.to_string())
}

/// Record a typed six-layer memory entry respecting `private_session_mode`, secret refusal,
/// and near-duplicate consolidation (`Section 3`).
pub fn record_layered_memory(
    store: &LocalStore,
    layer: MemoryLayer,
    topic: &str,
    content: &str,
    private_session_mode: bool,
) -> Result<bool, String> {
    if private_session_mode {
        return Ok(false);
    }
    if super::intelligence::contains_secret_or_token(topic)
        || super::intelligence::contains_secret_or_token(content)
    {
        return Err("Refused storing secret/credential inside reusable memory".to_string());
    }
    let clean_topic = redact_sensitive_text(topic);
    let clean_content = redact_sensitive_text(content);
    let kws = extract_keywords(&format!("{clean_topic} {clean_content}"));
    if kws.is_empty() {
        return Ok(false);
    }
    let mut h = Sha256::new();
    h.update(layer.as_str().as_bytes());
    h.update(b":");
    h.update(kws.iter().take(6).cloned().collect::<Vec<_>>().join(" ").as_bytes());
    let id = format!("mem_{}", &format!("{:x}", h.finalize())[..16]);
    store
        .upsert_long_term_memory(&id, layer.as_str(), &clean_topic, &clean_content, &kws.join(" "))
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Selective forgetting by memory layer (`Section 3`), returning count removed.
pub fn forget_memories_in_layer(store: &LocalStore, layer: MemoryLayer) -> Result<usize, String> {
    let items = list_memories_for_ui(store, 200);
    let mut removed = 0usize;
    for item in items {
        if MemoryLayer::from_kind(&item.kind) == layer && delete_memory(store, &item.id).unwrap_or(false) {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Recall top `limit` relevant long-term memories across layers (< 1 ms) using layer-weighted
/// token overlap, recency decay, and verified usage count (`Section 3`).
pub fn recall_relevant_memories(
    store: &LocalStore,
    query: &str,
    limit: usize,
) -> Vec<LongTermMemoryItem> {
    let q_tokens: HashSet<String> = extract_keywords(query).into_iter().collect();
    if q_tokens.is_empty() {
        return Vec::new();
    }
    let Ok(all) = store.list_long_term_memories(200) else {
        return Vec::new();
    };
    let now = chrono::Utc::now();
    let mut scored: Vec<(i64, LongTermMemoryItem)> = all
        .into_iter()
        .filter_map(|(id, kind, topic, content, keywords, success_count, updated_at)| {
            let mem_tokens: HashSet<&str> = keywords.split_whitespace().collect();
            let hits = q_tokens
                .iter()
                .filter(|qt| mem_tokens.contains(qt.as_str()))
                .count() as f32;
            if hits <= 0.0 {
                return None;
            }
            let age_days = chrono::DateTime::parse_from_rfc3339(&updated_at)
                .ok()
                .map(|dt| now.signed_duration_since(dt.with_timezone(&chrono::Utc)).num_days().max(0) as f32)
                .unwrap_or(30.0);
            let recency = 1.0 / (1.0 + age_days / 90.0);
            let layer_w = MemoryLayer::from_kind(&kind).retrieval_weight();
            let raw_score = (hits * 10.0 + (success_count.min(5) as f32)) * layer_w * (0.75 + 0.25 * recency);
            Some((
                (raw_score * 100.0) as i64,
                LongTermMemoryItem {
                    id,
                    kind,
                    topic,
                    content,
                    keywords,
                    success_count,
                    updated_at,
                },
            ))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().take(limit).map(|(_, m)| m).collect()
}

pub fn format_recalled_memories_block(store: &LocalStore, query: &str) -> String {
    let items = recall_relevant_memories(store, query, 3);
    if items.is_empty() {
        String::new()
    } else {
        // Show only past workflow hints (strip final "Outcome:" confirmation strings so a small
        // VLM never confuses an earlier session's completion with the CURRENT live screen state!).
        let lines: Vec<String> = items
            .iter()
            .map(|m| {
                let hint = m.content.split(" | Outcome:").next().unwrap_or(&m.content);
                format!("- {hint}")
            })
            .collect();
        format!(
            "PAST SESSION HINTS (for guidance only — NEVER assume done from past sessions; always verify on the LIVE screenshot):\n{}\n",
            lines.join("\n")
        )
    }
}
