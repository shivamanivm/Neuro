//! Neuro V4 Confidence-Aware 4-Level Hybrid Intelligence Router (Section 13).
//!
//! Routes every decision across 4 deterministic tiers without requiring an API call per click:
//! - `Level0Deterministic`: Native deterministic commands (app open, window focus, media keys, system queries).
//! - `Level1Semantic`: Grounded Win32 UIA / Chrome CDP DOM / OCR direct element interactions when confidence >= 0.85.
//! - `Level2LocalAi`: Lightweight local inference (Holo2-4B / local GGUF / Ollama) for routine reasoning.
//! - `Level3AuthorizedCloud`: Opt-in NVIDIA Nemotron (or authorized cloud provider) strictly for complex
//!   unfamiliar interfaces or unresolved local reasoning failures.
//!
//! Non-negotiable privacy invariants:
//! - NEVER escalates to Level 3 when `cloud_opt_in == false`, `offline_only == true`, or
//!   `sensitive_screen_or_password == true` (zero silent data exfiltration).
//! - Scales dynamic token budgets (`192` / `512` / `1024`) to keep latency low on consumer laptops.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntelligenceLevel {
    Level0Deterministic,
    Level1Semantic,
    Level2LocalAi,
    Level3AuthorizedCloud,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingContext {
    pub complexity_score: f32,
    pub has_deterministic_reflex: bool,
    pub semantic_match_confidence: f32,
    pub local_model_available: bool,
    pub local_confidence: f32,
    pub local_consecutive_failures: u32,
    pub cloud_opt_in: bool,
    pub cloud_key_present: bool,
    pub cloud_circuit_open: bool,
    pub sensitive_screen_or_password: bool,
    pub offline_only: bool,
}

impl Default for RoutingContext {
    fn default() -> Self {
        Self {
            complexity_score: 0.3,
            has_deterministic_reflex: false,
            semantic_match_confidence: 0.0,
            local_model_available: true,
            local_confidence: 0.85,
            local_consecutive_failures: 0,
            cloud_opt_in: false,
            cloud_key_present: false,
            cloud_circuit_open: false,
            sensitive_screen_or_password: false,
            offline_only: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingDecision {
    pub level: IntelligenceLevel,
    pub dynamic_token_budget: u32,
    pub cloud_blocked_by_privacy: bool,
    pub reason: String,
    pub fallback_chain: Vec<IntelligenceLevel>,
}

pub fn dynamic_token_budget(complexity_score: f32) -> u32 {
    if complexity_score < 0.35 {
        192
    } else if complexity_score < 0.70 {
        512
    } else {
        1024
    }
}

/// Choose the fastest authorized intelligence level capable of handling `ctx` accurately.
pub fn route_intelligence(ctx: &RoutingContext) -> RoutingDecision {
    let budget = dynamic_token_budget(ctx.complexity_score);
    let cloud_permitted = ctx.cloud_opt_in
        && ctx.cloud_key_present
        && !ctx.offline_only
        && !ctx.sensitive_screen_or_password
        && !ctx.cloud_circuit_open;

    // Level 0 — Zero-LLM deterministic native reflex
    if ctx.has_deterministic_reflex && ctx.complexity_score < 0.40 {
        return RoutingDecision {
            level: IntelligenceLevel::Level0Deterministic,
            dynamic_token_budget: 0,
            cloud_blocked_by_privacy: false,
            reason: "Deterministic native command satisfied at Level 0 (0 LLM calls).".into(),
            fallback_chain: vec![IntelligenceLevel::Level1Semantic, IntelligenceLevel::Level2LocalAi],
        };
    }

    // Level 1 — High-confidence grounded UIA/DOM semantic control selection (0 API calls per click)
    if ctx.semantic_match_confidence >= 0.85 && ctx.complexity_score < 0.55 {
        return RoutingDecision {
            level: IntelligenceLevel::Level1Semantic,
            dynamic_token_budget: 0,
            cloud_blocked_by_privacy: false,
            reason: format!(
                "Grounded semantic UIA/DOM match ({:.2} >= 0.85) handled directly at Level 1.",
                ctx.semantic_match_confidence
            ),
            fallback_chain: vec![IntelligenceLevel::Level2LocalAi],
        };
    }

    // Check if task requires stronger reasoning escalation
    let needs_escalation = ctx.complexity_score >= 0.65
        || ctx.local_consecutive_failures >= 2
        || !ctx.local_model_available
        || ctx.local_confidence < 0.55;

    if needs_escalation && cloud_permitted {
        return RoutingDecision {
            level: IntelligenceLevel::Level3AuthorizedCloud,
            dynamic_token_budget: budget,
            cloud_blocked_by_privacy: false,
            reason: "Escalated to opt-in authorized cloud model due to high complexity or unresolved local failures.".into(),
            fallback_chain: if ctx.local_model_available {
                vec![IntelligenceLevel::Level2LocalAi, IntelligenceLevel::Level1Semantic]
            } else {
                vec![IntelligenceLevel::Level1Semantic]
            },
        };
    }

    let blocked_by_privacy = needs_escalation && ctx.sensitive_screen_or_password;
    RoutingDecision {
        level: IntelligenceLevel::Level2LocalAi,
        dynamic_token_budget: budget,
        cloud_blocked_by_privacy: blocked_by_privacy,
        reason: if blocked_by_privacy {
            "Sensitive/password screen forced local-only Level 2 execution (cloud blocked by privacy boundary).".into()
        } else if ctx.cloud_circuit_open {
            "Cloud circuit breaker active; staying on offline Level 2 local AI.".into()
        } else if !ctx.cloud_opt_in || ctx.offline_only {
            "Offline-first local Level 2 reasoning (no silent cloud escalation).".into()
        } else {
            "Routine reasoning handled efficiently by Level 2 local AI.".into()
        },
        fallback_chain: vec![IntelligenceLevel::Level1Semantic],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_silently_escalates_sensitive_or_non_opted_in_tasks() {
        let sensitive = RoutingContext {
            complexity_score: 0.92,
            cloud_opt_in: true,
            cloud_key_present: true,
            sensitive_screen_or_password: true,
            ..Default::default()
        };
        let dec = route_intelligence(&sensitive);
        assert_eq!(dec.level, IntelligenceLevel::Level2LocalAi);
        assert!(dec.cloud_blocked_by_privacy);

        let no_opt_in = RoutingContext {
            complexity_score: 0.95,
            cloud_opt_in: false,
            cloud_key_present: true,
            ..Default::default()
        };
        let dec2 = route_intelligence(&no_opt_in);
        assert_eq!(dec2.level, IntelligenceLevel::Level2LocalAi);
    }

    #[test]
    fn routes_level0_level1_and_authorized_level3_correctly() {
        let l0 = route_intelligence(&RoutingContext {
            has_deterministic_reflex: true,
            complexity_score: 0.1,
            ..Default::default()
        });
        assert_eq!(l0.level, IntelligenceLevel::Level0Deterministic);
        assert_eq!(l0.dynamic_token_budget, 0);

        let l1 = route_intelligence(&RoutingContext {
            semantic_match_confidence: 0.91,
            complexity_score: 0.35,
            ..Default::default()
        });
        assert_eq!(l1.level, IntelligenceLevel::Level1Semantic);

        let l3 = route_intelligence(&RoutingContext {
            complexity_score: 0.85,
            cloud_opt_in: true,
            cloud_key_present: true,
            ..Default::default()
        });
        assert_eq!(l3.level, IntelligenceLevel::Level3AuthorizedCloud);
        assert_eq!(l3.dynamic_token_budget, 1024);
    }
}
