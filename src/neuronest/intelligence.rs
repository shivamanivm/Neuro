//! Pure-Rust Hybrid Intelligence, Safety Boundary, LoopGuard, Memory Quarantine, and Routing Primitives.
//!
//! Clean-room Rust implementation inspired by verified architectural mechanisms from:
//! - OpenJarvis (Apache-2.0, Copyright 2025 The OpenJarvis Authors): 5-signal zero-LLM query complexity
//!   scoring, warn-before-block LoopGuard (period-2/3 ping-pong + SHA-256 repeat counter), fail-closed
//!   memory provenance quarantine + 50/50 fact-vs-RAG budget split with top-result rescue, outbound
//!   BoundaryGuard secret/PII taint redaction, UCB1/Thompson adaptive routing, and n-gram workflow mining.
//! - OpenUltron (Apache-2.0, Copyright 2026 Nitish): stateful streaming `<think>` stripper, exact-match
//!   UI control highlighting, password-screen secret detection, and Luhn payment-card redaction.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// ─────────────────────────────────────────────────────────────────────────────
// 1. ZERO-LLM 5-SIGNAL QUERY COMPLEXITY SCORER & DYNAMIC TOKEN BUDGETS
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComplexityTier {
    Trivial,
    Simple,
    Moderate,
    Complex,
    VeryComplex,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryComplexity {
    pub score: f32,
    pub tier: ComplexityTier,
    pub recommended_max_tokens: u32,
    pub has_code: bool,
    pub has_math: bool,
    pub has_reasoning: bool,
    pub has_multi_step: bool,
    pub prefer_thinking_round0: bool,
}

/// Zero-LLM 5-signal structural query complexity scorer (`[0.0, 1.0]`).
/// Keeps trivial/simple desktop commands on minimal latency while giving complex multi-step
/// or analytical workflows higher token budgets and selective Turn-0 reasoning.
pub fn score_complexity(query: &str) -> QueryComplexity {
    let trimmed = query.trim();
    let low = trimmed.to_lowercase();
    let len = trimmed.chars().count();

    // Signal 1: Length (weight 0.20)
    let s_len: f32 = if len < 20 {
        0.0
    } else if len < 100 {
        0.3
    } else if len < 300 {
        0.6
    } else if len < 800 {
        0.8
    } else {
        1.0
    };

    // Signal 2: Technical Domain — Code & Math (weight 0.25)
    let has_code = low.contains("```")
        || [
            "function ",
            "refactor",
            "compile",
            "debug",
            "stack trace",
            "regex",
            "sql ",
            "python",
            "rust ",
            "typescript",
            "javascript",
            "api ",
            "json",
            "git ",
        ]
        .iter()
        .any(|k| low.contains(k));
    let has_math = [
        "calculate",
        "equation",
        "integral",
        "derivative",
        "matrix",
        "probability",
        "percentage",
        "formula",
        "algebra",
        "statistics",
    ]
    .iter()
    .any(|k| low.contains(k))
        || (low.chars().any(|c| c.is_ascii_digit())
            && (low.contains(" + ")
                || low.contains(" - ")
                || low.contains(" * ")
                || low.contains(" / ")
                || low.contains(" = ")));
    let s_domain: f32 = match (has_code, has_math) {
        (true, true) => 1.0,
        (false, true) => 0.8,
        (true, false) => 0.7,
        (false, false) => 0.0,
    };

    // Signal 3: Reasoning & Multi-Step Sequencing (weight 0.25)
    let has_reasoning = [
        "compare",
        "analyze",
        "analyse",
        "explain why",
        "trade-off",
        "tradeoff",
        "architecture",
        "diagnose",
        "investigate",
        "optimize",
        "verify",
        "step by step",
        "prove",
    ]
    .iter()
    .any(|k| low.contains(k));
    let has_multi_step = [
        " and then ",
        " then ",
        " after that ",
        " followed by ",
        " before ",
        " first ",
        " finally ",
    ]
    .iter()
    .any(|k| low.contains(k))
        || low.matches(" and ").count() >= 2;
    let s_reasoning: f32 = match (has_reasoning, has_multi_step) {
        (true, true) => 1.0,
        (false, true) => 0.8,
        (true, false) => 0.6,
        (false, false) => 0.0,
    };

    // Signal 4: Multi-part structure (weight 0.15)
    let parts = trimmed.matches('?').count()
        + trimmed.matches('\n').filter(|_| len > 40).count().min(4)
        + trimmed.matches(';').count();
    let s_multi: f32 = if parts <= 1 {
        0.0
    } else if parts <= 3 {
        0.5
    } else {
        1.0
    };

    // Signal 5: Creative / Long-Form generation (weight 0.15)
    let s_creative: f32 = if [
        "write an essay",
        "write a report",
        "write a story",
        "draft an email",
        "compose",
        "summarize",
        "design a ",
        "create a document",
        "article",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        0.7
    } else {
        0.0
    };

    let score = (0.20 * s_len
        + 0.25 * s_domain
        + 0.25 * s_reasoning
        + 0.15 * s_multi
        + 0.15 * s_creative)
        .clamp(0.0, 1.0);

    let (tier, base_tokens) = if score < 0.15 {
        (ComplexityTier::Trivial, 512)
    } else if score < 0.30 {
        (ComplexityTier::Simple, 768)
    } else if score < 0.55 {
        (ComplexityTier::Moderate, 1280)
    } else if score < 0.80 {
        (ComplexityTier::Complex, 2048)
    } else {
        (ComplexityTier::VeryComplex, 3072)
    };

    QueryComplexity {
        score,
        tier,
        recommended_max_tokens: base_tokens,
        has_code,
        has_math,
        has_reasoning,
        has_multi_step,
        prefer_thinking_round0: score >= 0.45 || (has_multi_step && len >= 60),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. WARN-BEFORE-BLOCK LOOP GUARD (REPEAT + PERIOD-2 / PERIOD-3 PING-PONG)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopVerdict {
    Allow,
    Warn(String),
    Block(String),
}

/// Deterministic loop & oscillation detector for autonomous agent turns.
/// Tracks exact `(action, args)` SHA-256 repeat counts AND period-2 (`A-B-A-B`) /
/// period-3 (`A-B-C-A-B-C`) ping-pong cycles, warning once before blocking.
#[derive(Debug, Clone)]
pub struct LoopGuard {
    max_identical: usize,
    counts: HashMap<[u8; 32], usize>,
    recent: VecDeque<[u8; 32]>,
    warned_cycles: HashSet<String>,
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::new(3)
    }
}

impl LoopGuard {
    pub fn new(max_identical: usize) -> Self {
        Self {
            max_identical: max_identical.max(2),
            counts: HashMap::new(),
            recent: VecDeque::with_capacity(16),
            warned_cycles: HashSet::new(),
        }
    }

    /// Record a proposed `(action_kind, target_or_args)` fingerprint and evaluate whether
    /// the agent is repeating or oscillating.
    pub fn check_and_record(&mut self, action_kind: &str, args_fingerprint: &str) -> LoopVerdict {
        let norm_kind = action_kind.trim().to_ascii_lowercase();
        let norm_args = args_fingerprint.trim().to_ascii_lowercase();
        let mut hasher = Sha256::new();
        hasher.update(norm_kind.as_bytes());
        hasher.update(b"::");
        hasher.update(norm_args.as_bytes());
        let digest: [u8; 32] = hasher.finalize().into();

        let count = {
            let entry = self.counts.entry(digest).or_insert(0);
            *entry += 1;
            *entry
        };

        self.recent.push_back(digest);
        if self.recent.len() > 16 {
            self.recent.pop_front();
        }

        // 1. Exact identical repetition check (warn at max_identical - 1, block at max_identical)
        if count >= self.max_identical {
            return LoopVerdict::Block(format!(
                "LoopGuard blocked repeated action '{norm_kind}' ({count}x with identical target) to prevent an infinite loop."
            ));
        }
        if count == self.max_identical.saturating_sub(1) && self.max_identical >= 3 {
            let key = format!("rep:{norm_kind}:{norm_args}");
            if self.warned_cycles.insert(key) {
                return LoopVerdict::Warn(format!(
                    "LOOP WARNING: You already ran '{norm_kind}' with the same target ({count}x). Do NOT repeat it again — try a different control, keyboard shortcut, or verify if the goal is already complete."
                ));
            }
        }

        // 2. Period-2 ping-pong detection: A -> B -> A -> B
        let n = self.recent.len();
        if n >= 4
            && self.recent[n - 1] == self.recent[n - 3]
            && self.recent[n - 2] == self.recent[n - 4]
            && self.recent[n - 1] != self.recent[n - 2]
        {
            let cycle_key = format!("p2:{:x?}:{:x?}", &self.recent[n - 2][..4], &self.recent[n - 1][..4]);
            if self.warned_cycles.insert(cycle_key) {
                return LoopVerdict::Warn(
                    "LOOP WARNING: Period-2 oscillation (A -> B -> A -> B) detected. Break the cycle by choosing a different control, scrolling, or verifying completion."
                        .to_string(),
                );
            }
            return LoopVerdict::Block(
                "LoopGuard stopped period-2 ping-pong oscillation (A -> B -> A -> B) after prior warning."
                    .to_string(),
            );
        }

        // 3. Period-3 cycle detection: A -> B -> C -> A -> B -> C
        if n >= 6
            && self.recent[n - 1] == self.recent[n - 4]
            && self.recent[n - 2] == self.recent[n - 5]
            && self.recent[n - 3] == self.recent[n - 6]
            && (self.recent[n - 1] != self.recent[n - 2] || self.recent[n - 2] != self.recent[n - 3])
        {
            let cycle_key = format!(
                "p3:{:x?}:{:x?}:{:x?}",
                &self.recent[n - 3][..3],
                &self.recent[n - 2][..3],
                &self.recent[n - 1][..3]
            );
            if self.warned_cycles.insert(cycle_key) {
                return LoopVerdict::Warn(
                    "LOOP WARNING: Period-3 action cycle (A -> B -> C -> A -> B -> C) detected. Change strategy instead of repeating the same 3 steps."
                        .to_string(),
                );
            }
            return LoopVerdict::Block(
                "LoopGuard stopped period-3 action cycle after prior warning.".to_string(),
            );
        }

        LoopVerdict::Allow
    }

    pub fn reset(&mut self) {
        self.counts.clear();
        self.recent.clear();
        self.warned_cycles.clear();
    }

    /// Clear identical-repeat counters whenever an action genuinely advanced the screen, DOM,
    /// focus, or canvas state so legitimate repeated keys (`Enter`, `Tab`, `ArrowDown`) across
    /// distinct steps are never falsely blocked, while still catching ping-pong oscillations.
    pub fn on_screen_progress(&mut self) {
        self.counts.clear();
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. OUTBOUND BOUNDARY GUARD (TAINT TRACKING + SECRET / LUHN / PII REDACTION)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaintSet {
    pub pii: bool,
    pub secret: bool,
    pub user_private: bool,
    pub external: bool,
}

impl TaintSet {
    pub fn is_clean(&self) -> bool {
        !self.pii && !self.secret && !self.user_private && !self.external
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            pii: self.pii || other.pii,
            secret: self.secret || other.secret,
            user_private: self.user_private || other.user_private,
            external: self.external || other.external,
        }
    }
}

/// Luhn checksum validation for 13–19 digit payment card numbers (avoids false positives on order IDs).
pub fn is_luhn_valid_card(digits: &str) -> bool {
    if digits.len() < 13 || digits.len() > 19 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for b in digits.bytes().rev() {
        let mut d = (b - b'0') as u32;
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

/// Outbound cloud boundary sanitizer: redacts API keys, Bearer tokens, PEM private keys,
/// Luhn-verified payment card numbers, and US SSNs before any prompt leaves the PC to cloud LLMs.
pub fn redact_outbound_cloud_text(input: &str) -> (String, TaintSet) {
    let mut out = input.to_string();
    let mut taint = TaintSet::default();

    // 1. PEM private key blocks
    while let Some(start) = out.find("-----BEGIN ") {
        if let Some(rel_end) = out[start..].find("PRIVATE KEY-----") {
            let block_end = out[start + rel_end..]
                .find("-----END ")
                .and_then(|e| {
                    let tail = &out[start + rel_end + e..];
                    tail.find("-----").and_then(|first| {
                        tail[first + 5..].find("-----").map(|second| start + rel_end + e + first + 5 + second + 5)
                    })
                })
                .unwrap_or_else(|| (start + rel_end + 16).min(out.len()));
            out.replace_range(start..block_end, "[REDACTED-PRIVATE-KEY]");
            taint.secret = true;
        } else {
            break;
        }
    }

    // 2. Known token/key prefixes (`nvapi-`, `sk-`, `ghp_`, `gho_`, `glpat-`, `AKIA`)
    const PREFIXES: &[&str] = &[
        "nvapi-",
        "sk-proj-",
        "sk-ant-",
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "AIzaSy",
        "AKIA",
    ];
    for prefix in PREFIXES {
        let mut search_from = 0usize;
        while let Some(rel) = out[search_from..].find(prefix) {
            let start = search_from + rel;
            let end = out[start..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}'))
                .map(|i| start + i)
                .unwrap_or(out.len());
            let token_len = end - start;
            let min_len = if *prefix == "AKIA" { 20 } else { 14 };
            if token_len >= min_len {
                out.replace_range(start..end, "[REDACTED-SECRET]");
                taint.secret = true;
                search_from = start + "[REDACTED-SECRET]".len();
            } else {
                search_from = end;
            }
        }
    }

    // 3. Bearer tokens (`Authorization: Bearer <long_token>`)
    let lower_snapshot = out.to_ascii_lowercase();
    if lower_snapshot.contains("bearer ") {
        let mut rebuilt = String::with_capacity(out.len());
        let mut cursor = 0usize;
        let bytes = out.as_bytes();
        while cursor < bytes.len() {
            if out[cursor..].len() >= 7 && out[cursor..cursor + 7].eq_ignore_ascii_case("bearer ") {
                rebuilt.push_str(&out[cursor..cursor + 7]);
                let tok_start = cursor + 7;
                let tok_end = out[tok_start..]
                    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')'))
                    .map(|i| tok_start + i)
                    .unwrap_or(out.len());
                if tok_end - tok_start >= 16 {
                    rebuilt.push_str("[REDACTED-TOKEN]");
                    taint.secret = true;
                } else {
                    rebuilt.push_str(&out[tok_start..tok_end]);
                }
                cursor = tok_end;
            } else {
                let ch = out[cursor..].chars().next().unwrap();
                rebuilt.push(ch);
                cursor += ch.len_utf8();
            }
        }
        out = rebuilt;
    }

    // 4. Luhn-validated payment card numbers (13-19 digits, optionally grouped by spaces/hyphens)
    let mut card_rebuilt = String::with_capacity(out.len());
    let chars: Vec<(usize, char)> = out.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_pos, ch) = chars[i];
        if ch.is_ascii_digit() {
            let mut j = i;
            let mut digits = String::new();
            while j < chars.len() {
                let c = chars[j].1;
                if c.is_ascii_digit() {
                    digits.push(c);
                    j += 1;
                } else if (c == ' ' || c == '-')
                    && j + 1 < chars.len()
                    && chars[j + 1].1.is_ascii_digit()
                {
                    j += 1;
                } else {
                    break;
                }
            }
            let end_byte = if j < chars.len() { chars[j].0 } else { out.len() };
            let span = &out[byte_pos..end_byte];
            if is_luhn_valid_card(&digits) {
                card_rebuilt.push_str("[REDACTED-CARD]");
                taint.pii = true;
                i = j;
                continue;
            }
            // Check US SSN format `###-##-####`
            if span.len() == 11
                && digits.len() == 9
                && span.as_bytes()[3] == b'-'
                && span.as_bytes()[6] == b'-'
            {
                card_rebuilt.push_str("[REDACTED-SSN]");
                taint.pii = true;
                i = j;
                continue;
            }
            card_rebuilt.push_str(span);
            i = j;
        } else {
            card_rebuilt.push(ch);
            i += 1;
        }
    }

    (card_rebuilt, taint)
}

/// Detect whether visible screen/control text indicates a password/PIN/CVV entry screen
/// (inspired by OpenUltron `desktop_control.py` password-screen refusal).
pub fn screen_has_password_secret(labels: &[&str]) -> bool {
    const SECRET_LABELS: &[&str] = &[
        "password",
        "passcode",
        "enter pin",
        "cvv",
        "cvc",
        "security code",
        "one-time password",
        "authenticator code",
        "पासवर्ड",
    ];
    labels.iter().any(|lbl| {
        let low = lbl.to_lowercase();
        SECRET_LABELS.iter().any(|k| low.contains(k))
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. FAIL-CLOSED MEMORY PROVENANCE QUARANTINE + 50/50 BUDGET + TOP-RESULT RESCUE
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTrustTier {
    Trusted,
    Auto,
    Untrusted,
}

impl MemoryTrustTier {
    pub fn from_str_fail_closed(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "trusted" => Self::Trusted,
            "" | "auto" => Self::Auto,
            _ => Self::Untrusted,
        }
    }

    pub fn is_recallable(self) -> bool {
        matches!(self, Self::Trusted | Self::Auto)
    }
}

#[derive(Debug, Clone)]
pub struct BudgetedMemoryItem {
    pub text: String,
    pub trust: MemoryTrustTier,
}

/// OpenJarvis-inspired budgeted context injection:
/// 1. Drops quarantined (`Untrusted`) facts and retrieval hits BEFORE budgeting.
/// 2. Caps durable facts at 50% of `max_chars` when RAG hits exist (newest facts first).
/// 3. Top-Result Rescue: if the #1 retrieval hit doesn't fit only because facts took space
///    (yet fits alone in `max_chars`), evicts facts to preserve the top hit.
pub fn budget_context_items(
    facts_newest_first: &[BudgetedMemoryItem],
    rag_hits_ranked: &[BudgetedMemoryItem],
    max_chars: usize,
) -> (Vec<String>, Vec<String>) {
    let trusted_facts: Vec<&str> = facts_newest_first
        .iter()
        .filter(|f| f.trust.is_recallable() && !f.text.trim().is_empty())
        .map(|f| f.text.trim())
        .collect();
    let trusted_hits: Vec<&str> = rag_hits_ranked
        .iter()
        .filter(|h| h.trust.is_recallable() && !h.text.trim().is_empty())
        .map(|h| h.text.trim())
        .collect();

    if max_chars == 0 {
        return (Vec::new(), Vec::new());
    }

    let fact_cap = if trusted_hits.is_empty() {
        max_chars
    } else {
        max_chars / 2
    };

    let mut chosen_facts: Vec<String> = Vec::new();
    let mut fact_used = 0usize;
    for f in &trusted_facts {
        if fact_used + f.len() <= fact_cap {
            chosen_facts.push((*f).to_string());
            fact_used += f.len();
        }
    }

    let mut chosen_hits: Vec<String> = Vec::new();
    let mut hit_used = 0usize;
    let remaining = max_chars.saturating_sub(fact_used);
    for h in &trusted_hits {
        if hit_used + h.len() <= remaining {
            chosen_hits.push((*h).to_string());
            hit_used += h.len();
        }
    }

    // Top-result rescue: if #1 hit was excluded solely due to facts, evict facts until it fits
    if chosen_hits.is_empty() {
        if let Some(&top_hit) = trusted_hits.first() {
            if top_hit.len() <= max_chars {
                while !chosen_facts.is_empty() && fact_used + top_hit.len() > max_chars {
                    if let Some(evicted) = chosen_facts.pop() {
                        fact_used = fact_used.saturating_sub(evicted.len());
                    }
                }
                if fact_used + top_hit.len() <= max_chars {
                    chosen_hits.push(top_hit.to_string());
                }
            }
        }
    }

    (chosen_facts, chosen_hits)
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. PURE-RUST ONLINE UCB1 ADAPTIVE MODEL ROUTER
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelArmStats {
    pub pulls: u64,
    pub reward_sum: f64,
    pub latency_ms_ema: f64,
}

impl ModelArmStats {
    pub fn avg_reward(&self) -> f64 {
        if self.pulls == 0 {
            0.5
        } else {
            self.reward_sum / self.pulls as f64
        }
    }
}

/// Lightweight online UCB1 bandit router tracking real task outcomes & latency per model arm.
#[derive(Debug, Default)]
pub struct AdaptiveBanditRouter {
    arms: Mutex<HashMap<String, ModelArmStats>>,
}

impl AdaptiveBanditRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record an observed outcome (`reward` in `[0.0, 1.0]`, e.g. `1.0` verified success,
    /// `0.5` partial, `0.0` failure) and measured latency for `model_id`.
    pub fn record_outcome(&self, model_id: &str, reward: f64, latency_ms: u64) {
        let mut guard = self.arms.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.entry(model_id.to_string()).or_default();
        st.pulls += 1;
        st.reward_sum += reward.clamp(0.0, 1.0);
        let lat = latency_ms as f64;
        st.latency_ms_ema = if st.pulls == 1 {
            lat
        } else {
            0.75 * st.latency_ms_ema + 0.25 * lat
        };
    }

    /// Select the highest-scoring candidate via UCB1 with mild latency tie-breaking.
    pub fn select_best<'a>(&self, candidates: &'a [&'a str]) -> Option<&'a str> {
        if candidates.is_empty() {
            return None;
        }
        let guard = self.arms.lock().unwrap_or_else(|e| e.into_inner());
        let total_pulls: u64 = candidates
            .iter()
            .map(|c| guard.get(*c).map(|s| s.pulls).unwrap_or(0))
            .sum();

        // Explore any unpulled arm first
        for &c in candidates {
            if guard.get(c).map(|s| s.pulls).unwrap_or(0) == 0 {
                return Some(c);
            }
        }

        let ln_total = (total_pulls.max(1) as f64).ln();
        let mut best_arm = candidates[0];
        let mut best_score = f64::NEG_INFINITY;
        for &c in candidates {
            let st = guard.get(c).unwrap();
            let explore = (2.0 * ln_total / st.pulls as f64).sqrt();
            // Mild latency penalty (up to -0.08 at >= 8s) so faster equally-accurate models win
            let lat_penalty = (st.latency_ms_ema / 100_000.0).min(0.08);
            let score = st.avg_reward() + 0.35 * explore - lat_penalty;
            if score > best_score {
                best_score = score;
                best_arm = c;
            }
        }
        Some(best_arm)
    }

    pub fn snapshot(&self) -> HashMap<String, ModelArmStats> {
        self.arms.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. PROACTIVE EXACT-MATCH UI CONTROL HIGHLIGHTING (OPENULTRON)
// ─────────────────────────────────────────────────────────────────────────────

/// Highlight visible UIA/DOM controls whose label exactly matches a meaningful token or phrase
/// in the user's goal, helping both small 4B models and fast cloud models pick the exact target.
pub fn exact_ui_matches_for_goal(goal: &str, controls: &[(String, String)]) -> Vec<String> {
    let goal_low = goal.to_lowercase();
    let goal_words: HashSet<&str> = goal_low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .collect();
    if goal_words.is_empty() {
        return Vec::new();
    }

    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for (id_tag, label) in controls {
        let lbl_trim = label.trim();
        if lbl_trim.len() < 2 || lbl_trim.len() > 64 {
            continue;
        }
        let lbl_low = lbl_trim.to_lowercase();
        let is_exact_phrase = lbl_low.len() >= 4 && goal_low.contains(&lbl_low);
        let is_exact_word = !lbl_low.contains(' ') && goal_words.contains(lbl_low.as_str());
        if (is_exact_phrase || is_exact_word) && seen.insert(lbl_low) {
            matches.push(format!("{id_tag} \"{lbl_trim}\""));
            if matches.len() >= 6 {
                break;
            }
        }
    }
    matches
}

// ─────────────────────────────────────────────────────────────────────────────
// 7. CONTIGUOUS N-GRAM WORKFLOW SKILL DISCOVERY (OPENJARVIS)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredWorkflowPattern {
    pub sequence: Vec<String>,
    pub frequency: usize,
    pub avg_outcome: f64,
    pub rank_score: f64,
}

/// Mine contiguous action-sequence n-grams (`len 2..=4`) appearing at least `min_freq` times
/// across execution traces with `avg_outcome >= min_outcome`, ranked by `frequency * avg_outcome`.
pub fn mine_workflow_ngrams(
    traces: &[(Vec<String>, f64)],
    min_freq: usize,
    min_outcome: f64,
) -> Vec<DiscoveredWorkflowPattern> {
    let mut stats: HashMap<Vec<String>, (usize, f64)> = HashMap::new();
    for (actions, outcome) in traces {
        for n in 2..=4 {
            if actions.len() < n {
                continue;
            }
            for win in actions.windows(n) {
                let entry = stats.entry(win.to_vec()).or_insert((0, 0.0));
                entry.0 += 1;
                entry.1 += outcome.clamp(0.0, 1.0);
            }
        }
    }
    let mut patterns: Vec<DiscoveredWorkflowPattern> = stats
        .into_iter()
        .filter_map(|(sequence, (freq, sum))| {
            let avg = sum / freq as f64;
            if freq >= min_freq && avg >= min_outcome {
                Some(DiscoveredWorkflowPattern {
                    sequence,
                    frequency: freq,
                    avg_outcome: avg,
                    rank_score: freq as f64 * avg,
                })
            } else {
                None
            }
        })
        .collect();
    patterns.sort_by(|a, b| {
        b.rank_score
            .partial_cmp(&a.rank_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.sequence.len().cmp(&a.sequence.len()))
    });
    patterns
}

// ─────────────────────────────────────────────────────────────────────────────
// 8. STATEFUL STREAMING `<think>...</think>` STRIPPER (OPENULTRON)
// ─────────────────────────────────────────────────────────────────────────────

/// Stateful streaming chunk parser that strips `<think>...</think>` blocks across chunk boundaries
/// by holding back partial tag prefixes until resolved.
#[derive(Debug, Default)]
pub struct StreamingThinkStripper {
    in_think: bool,
    pending: String,
}

impl StreamingThinkStripper {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut emitted = String::new();
        loop {
            if self.in_think {
                if let Some(end_idx) = self.pending.find("</think>") {
                    self.pending.drain(..end_idx + "</think>".len());
                    self.in_think = false;
                } else {
                    // Keep only last 7 chars in case `</think>` spans chunks
                    let keep = 7.min(self.pending.len());
                    let mut drain_to = self.pending.len().saturating_sub(keep);
                    while drain_to > 0 && !self.pending.is_char_boundary(drain_to) {
                        drain_to -= 1;
                    }
                    self.pending.drain(..drain_to);
                    break;
                }
            } else if let Some(start_idx) = self.pending.find("<think>") {
                emitted.push_str(&self.pending[..start_idx]);
                self.pending.drain(..start_idx + "<think>".len());
                self.in_think = true;
            } else {
                // Hold back up to 6 trailing chars if they could be the start of `<think>`
                let hold = trailing_prefix_match(&self.pending, "<think>");
                let emit_end = self.pending.len().saturating_sub(hold);
                if emit_end > 0 {
                    emitted.push_str(&self.pending[..emit_end]);
                    self.pending.drain(..emit_end);
                }
                break;
            }
        }
        emitted
    }

    pub fn finish(&mut self) -> String {
        if self.in_think {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

fn trailing_prefix_match(text: &str, tag: &str) -> usize {
    let max_k = (tag.len().saturating_sub(1)).min(text.len());
    for k in (1..=max_k).rev() {
        let start = text.len() - k;
        if text.is_char_boundary(start) && tag.starts_with(&text[start..]) {
            return k;
        }
    }
    0
}

// ─────────────────────────────────────────────────────────────────────────────
// 9. ADAPTIVE 4-LEVEL REASONING DEPTH, CONTRADICTION CHECK & SECRET GUARD
// ─────────────────────────────────────────────────────────────────────────────

/// Adaptive computational depth tier allocating minimal latency for routine commands and
/// deeper planning, retrieval, and verification for complex or failing tasks (`Section 1 & 10`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveReasoningDepth {
    Level1Deterministic,
    Level2Contextual,
    Level3Complex,
    Level4Intensive,
}

impl AdaptiveReasoningDepth {
    pub fn recommended_max_turns(self) -> usize {
        match self {
            Self::Level1Deterministic => 8,
            Self::Level2Contextual => 18,
            Self::Level3Complex => 32,
            Self::Level4Intensive => 48,
        }
    }

    pub fn enable_rag_and_memory(self) -> bool {
        !matches!(self, Self::Level1Deterministic)
    }

    pub fn enable_structured_plan(self) -> bool {
        matches!(self, Self::Level3Complex | Self::Level4Intensive)
    }
}

/// Select optimal reasoning depth from query complexity, prior failures, unfamiliarity,
/// and hardware memory pressure (never over-thinking routine commands!).
pub fn select_reasoning_depth(
    query: &str,
    prior_failures: u32,
    unfamiliar_app: bool,
    low_memory_pressure: bool,
) -> AdaptiveReasoningDepth {
    let cx = score_complexity(query);
    let low_q = query.to_ascii_lowercase();
    let has_and_clause = low_q.contains(" and ") || low_q.contains(" then ") || low_q.contains(',');
    if prior_failures == 0 && !unfamiliar_app && cx.score < 0.18 && !cx.has_multi_step && !has_and_clause {
        return AdaptiveReasoningDepth::Level1Deterministic;
    }
    let mut eff = cx.score;
    if prior_failures >= 2 {
        eff += 0.30;
    }
    if unfamiliar_app {
        eff += 0.20;
    }
    if low_memory_pressure && prior_failures == 0 {
        eff = (eff - 0.15).max(0.0);
    }
    if eff >= 0.72 {
        AdaptiveReasoningDepth::Level4Intensive
    } else if eff >= 0.42 || cx.has_multi_step {
        AdaptiveReasoningDepth::Level3Complex
    } else {
        AdaptiveReasoningDepth::Level2Contextual
    }
}

/// Detect direct logical contradictions inside a single user instruction (e.g.,
/// `"send the email and do not send it"`, `"open Chrome without opening Chrome"`),
/// strictly outside quotation marks so literal dictated text never triggers false positives!
pub fn detect_instruction_contradictions(input: &str) -> Vec<String> {
    let mut unquoted = String::with_capacity(input.len());
    let mut in_q = false;
    for ch in input.chars() {
        if ch == '"' {
            in_q = !in_q;
            unquoted.push(' ');
        } else if !in_q {
            unquoted.push(ch);
        }
    }
    let low = unquoted.to_ascii_lowercase();
    let mut found = Vec::new();
    let pairs: &[(&[&str], &[&str], &str)] = &[
        (&["send ", "email "], &["do not send", "don't send", "never send", "without sending"], "Requested both sending and not sending"),
        (&["save "], &["do not save", "don't save", "without saving"], "Requested both saving and not saving"),
        (&["delete ", "remove "], &["do not delete", "don't delete", "without deleting", "keep all"], "Requested both deleting and preserving"),
        (&["click "], &["do not click", "without clicking", "no clicking"], "Requested both clicking and no clicking"),
        (&["type ", "write "], &["do not type", "without typing", "no typing"], "Requested both typing and no typing"),
        (&["mute"], &["unmute"], "Requested both mute and unmute in one step"),
        (&["maximize"], &["minimize"], "Requested both maximize and minimize simultaneously"),
    ];
    // Only flag mute+unmute or maximize+minimize as contradictions when NOT separated by sequential `then`/`and then`
    let has_seq = low.contains(" then ") || low.contains(" and then ") || low.contains(" after ");
    for (pos_cues, neg_cues, desc) in pairs {
        if has_seq && (*desc == "Requested both mute and unmute in one step" || *desc == "Requested both maximize and minimize simultaneously") {
            continue;
        }
        let has_pos = pos_cues.iter().any(|p| low.contains(p));
        let has_neg = neg_cues.iter().any(|n| low.contains(n));
        if has_pos && has_neg {
            // Note: `"draft an email ... do not send"` is NOT contradictory!
            if desc.contains("sending") && (low.contains("draft") || low.contains("compose") || low.contains("prepare")) {
                continue;
            }
            // Note: `"don't click"` alone contains `"click"` as substring — check positive verb outside negative phrase!
            if neg_cues.iter().any(|n| low.contains(n)) {
                let mut scrubbed = low.clone();
                for n in *neg_cues {
                    scrubbed = scrubbed.replace(n, " ");
                }
                if pos_cues.iter().any(|p| scrubbed.contains(p)) {
                    found.push((*desc).to_string());
                }
            }
        }
    }
    found
}

/// Detect likely API keys, bearer tokens, passwords, or private keys so they NEVER enter
/// RAG indices, episodic/procedural memory, or training exports (`Section 3 & 14`).
pub fn contains_secret_or_token(raw: &str) -> bool {
    let low = raw.to_ascii_lowercase();
    low.contains("nvapi-")
        || low.contains("sk-")
        || low.contains("ghp_")
        || low.contains("glpat-")
        || low.contains("akia")
        || low.contains("begin private key")
        || low.contains("begin rsa private key")
        || low.contains("password=")
        || low.contains("password:")
        || low.contains("api_key=")
        || low.contains("api-key:")
        || low.contains("access_token=")
        || low.contains("bearer ")
}

/// Epistemic claim tag separating observed facts, retrieved data, verified results,
/// inferred assumptions, uncertain predictions, and unknowns (`Section 11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicClaimTag {
    Observed,
    Retrieved,
    Verified,
    Inferred,
    Uncertain,
    Unknown,
}
