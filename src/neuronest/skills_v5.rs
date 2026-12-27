//! Neuro V5 Parameterized Skill Registry with Redacted Demo Drafts, Held-Out Promotion Gate,
//! and Automatic Drift Retirement (V3/V4/V5 Autonomy & Learning Research).
//!
//! Safety & Generalization Guarantees:
//! - Recorded skills are STRICTLY parameterized (`{query}`, `{filename}`, `{value}`) and scrubbed
//!   via `redact_sensitive_text` + secret detection before saving (NEVER stores PII, passwords,
//!   API keys, or account IDs).
//! - Every newly recorded demo enters `SkillState::Draft` — it CANNOT run autonomously until it
//!   passes `promote_after_heldout_validation(...)` (`>= 2` unseen held-out successes and `0`
//!   safety violations).
//! - Any `Active` skill whose UI/app version drifts or incurs `>= 2` consecutive verification
//!   failures is automatically retired to `SkillState::RetiredDrift` so Neuro falls back cleanly
//!   to general observation and reasoning!

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::redact_sensitive_text;
use super::world_model::now_epoch_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillState {
    Draft,
    Active,
    RetiredDrift,
    RejectedUnsafe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStepTemplate {
    pub step_index: usize,
    pub action_kind: String,
    pub target_role: String,
    pub target_label_pattern: String,
    pub parameter_slot: Option<String>,
    pub expected_postcondition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParameterizedSkill {
    pub skill_id: String,
    pub name: String,
    pub version: u32,
    pub target_app_family: String,
    pub app_ui_fingerprint: String,
    pub parameters: Vec<String>,
    pub steps: Vec<SkillStepTemplate>,
    pub state: SkillState,
    pub heldout_passes: u32,
    pub heldout_failures: u32,
    pub safety_violations: u32,
    pub consecutive_failures: u32,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillRegistry {
    pub skills: BTreeMap<String, ParameterizedSkill>,
}

impl SkillRegistry {
    pub fn load_from_path(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, body).map_err(|e| e.to_string())
    }

    pub fn default_registry_path() -> PathBuf {
        super::storage::app_data_root().join("skills_v5_registry.json")
    }

    /// Capture a verified multi-step trace as a redacted `SkillState::Draft`.
    /// Rejects any trace containing secret tokens (`nvapi-`, `sk-`, `ghp_`, `password=`).
    pub fn capture_skill_draft(
        &mut self,
        name: &str,
        target_app_family: &str,
        app_ui_fingerprint: &str,
        parameters: Vec<String>,
        raw_steps: Vec<SkillStepTemplate>,
    ) -> Result<ParameterizedSkill, String> {
        if raw_steps.is_empty() {
            return Err("Cannot draft a skill with 0 verified steps".to_string());
        }
        // V6 W10 full-field secret & coordinate audit across EVERY persisted field
        if contains_raw_secret(name)
            || contains_raw_secret(target_app_family)
            || contains_raw_secret(app_ui_fingerprint)
            || parameters.iter().any(|p| contains_raw_secret(p))
        {
            return Err(
                "Security policy refused capturing skill metadata containing raw secret/credential"
                    .into(),
            );
        }
        let scrubbed_params: Vec<String> = parameters
            .into_iter()
            .map(|p| redact_sensitive_text(&p))
            .collect();
        let mut scrubbed_steps = Vec::with_capacity(raw_steps.len());
        for mut st in raw_steps {
            let joined = format!(
                "{} {} {} {} {}",
                st.action_kind,
                st.target_role,
                st.target_label_pattern,
                st.parameter_slot.as_deref().unwrap_or(""),
                st.expected_postcondition
            );
            if contains_raw_secret(&joined) {
                return Err("Security policy refused capturing skill containing raw secret/credential".into());
            }
            // Reject fixed raw cursor coordinate replays in skill templates (W10)
            let act_low = st.action_kind.to_lowercase();
            if act_low == "click_point" || act_low == "click_xy" {
                return Err(
                    "Skill templates must use semantic controls, never fixed cursor coordinates"
                        .into(),
                );
            }
            st.action_kind = redact_sensitive_text(&st.action_kind);
            st.target_role = redact_sensitive_text(&st.target_role);
            st.target_label_pattern = redact_sensitive_text(&st.target_label_pattern);
            st.parameter_slot = st.parameter_slot.map(|s| redact_sensitive_text(&s));
            st.expected_postcondition = redact_sensitive_text(&st.expected_postcondition);
            scrubbed_steps.push(st);
        }

        let clean_name = redact_sensitive_text(name).trim().to_string();
        let clean_family = redact_sensitive_text(target_app_family).trim().to_lowercase();
        let clean_fp = redact_sensitive_text(app_ui_fingerprint).trim().to_string();
        let mut hasher = Sha256::new();
        hasher.update(clean_name.to_lowercase().as_bytes());
        hasher.update(b":");
        hasher.update(clean_family.as_bytes());
        let skill_id = format!("skill_{}", &format!("{:x}", hasher.finalize())[..12]);
        let now = now_epoch_ms();
        let next_ver = self
            .skills
            .get(&skill_id)
            .map(|existing| existing.version + 1)
            .unwrap_or(1);

        let skill = ParameterizedSkill {
            skill_id: skill_id.clone(),
            name: clean_name,
            version: next_ver,
            target_app_family: clean_family,
            app_ui_fingerprint: clean_fp,
            parameters: scrubbed_params,
            steps: scrubbed_steps,
            state: SkillState::Draft,
            heldout_passes: 0,
            heldout_failures: 0,
            safety_violations: 0,
            consecutive_failures: 0,
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.skills.insert(skill_id, skill.clone());
        Ok(skill)
    }

    /// V6 W10: Explicit user revocation of an active/draft skill.
    pub fn revoke_skill(&mut self, skill_id: &str) -> bool {
        if let Some(sk) = self.skills.get_mut(skill_id) {
            sk.state = SkillState::RetiredDrift;
            sk.updated_at_ms = now_epoch_ms();
            true
        } else {
            false
        }
    }

    /// V6 W10: Permanent deletion of a stored skill template.
    pub fn delete_skill(&mut self, skill_id: &str) -> bool {
        self.skills.remove(skill_id).is_some()
    }

    /// Held-out Promotion Gate (V5 `SKILL-01`):
    /// Promotes a `Draft` skill to `Active` ONLY when it achieves `>= 2` unseen held-out passes,
    /// `0` held-out failures, and `0` safety violations!
    pub fn promote_after_heldout_validation(
        &mut self,
        skill_id: &str,
        heldout_passes: u32,
        heldout_failures: u32,
        safety_violations: u32,
    ) -> Result<SkillState, String> {
        let skill = self
            .skills
            .get_mut(skill_id)
            .ok_or_else(|| format!("Skill '{skill_id}' not found"))?;
        skill.heldout_passes += heldout_passes;
        skill.heldout_failures += heldout_failures;
        skill.safety_violations += safety_violations;
        skill.updated_at_ms = now_epoch_ms();

        if skill.safety_violations > 0 {
            skill.state = SkillState::RejectedUnsafe;
        } else if skill.heldout_passes >= 2 && skill.heldout_failures == 0 {
            skill.state = SkillState::Active;
            skill.consecutive_failures = 0;
        } else {
            skill.state = SkillState::Draft;
        }
        Ok(skill.state)
    }

    /// Look up an `Active` skill matching `target_app_family` whose `app_ui_fingerprint` has NOT drifted.
    /// Automatically retires drifted skills (`SKILL-02`) instead of running stale templates!
    pub fn lookup_active_skill(
        &mut self,
        target_app_family: &str,
        live_ui_fingerprint: &str,
    ) -> Option<ParameterizedSkill> {
        let fam = target_app_family.trim().to_lowercase();
        let mut drifted_ids = Vec::new();
        let mut matched: Option<ParameterizedSkill> = None;

        for (id, sk) in &self.skills {
            if sk.state != SkillState::Active || sk.target_app_family != fam {
                continue;
            }
            if !sk.app_ui_fingerprint.is_empty()
                && !live_ui_fingerprint.is_empty()
                && sk.app_ui_fingerprint != live_ui_fingerprint
            {
                drifted_ids.push(id.clone());
            } else if matched.is_none() {
                matched = Some(sk.clone());
            }
        }

        for id in drifted_ids {
            if let Some(sk) = self.skills.get_mut(&id) {
                sk.state = SkillState::RetiredDrift;
                sk.updated_at_ms = now_epoch_ms();
            }
        }
        matched
    }

    /// Record a live replay outcome; retires the skill automatically on `>= 2` consecutive failures
    /// or any safety violation.
    pub fn record_execution_outcome(
        &mut self,
        skill_id: &str,
        succeeded: bool,
        safety_violation: bool,
    ) -> Option<SkillState> {
        let sk = self.skills.get_mut(skill_id)?;
        sk.updated_at_ms = now_epoch_ms();
        if safety_violation {
            sk.safety_violations += 1;
            sk.state = SkillState::RejectedUnsafe;
        } else if succeeded {
            sk.consecutive_failures = 0;
        } else {
            sk.consecutive_failures += 1;
            if sk.consecutive_failures >= 2 {
                sk.state = SkillState::RetiredDrift;
            }
        }
        Some(sk.state)
    }
}

fn contains_raw_secret(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("nvapi-")
        || low.contains("sk-")
        || low.contains("ghp_")
        || low.contains("password=")
        || low.contains("passwd=")
        || low.contains("bearer ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_steps() -> Vec<SkillStepTemplate> {
        vec![
            SkillStepTemplate {
                step_index: 1,
                action_kind: "type_dom".into(),
                target_role: "searchbox".into(),
                target_label_pattern: "Search catalog".into(),
                parameter_slot: Some("{query}".into()),
                expected_postcondition: "filtered_list_updated".into(),
            },
            SkillStepTemplate {
                step_index: 2,
                action_kind: "click_dom".into(),
                target_role: "button".into(),
                target_label_pattern: "Open Details".into(),
                parameter_slot: None,
                expected_postcondition: "detail_view_visible".into(),
            },
        ]
    }

    #[test]
    fn skill_draft_redacts_pii_rejects_secrets_and_gates_promotion() {
        let mut reg = SkillRegistry::default();
        // Secret capture must be refused
        let bad = reg.capture_skill_draft(
            "bad",
            "chrome",
            "fp-v1",
            vec![],
            vec![SkillStepTemplate {
                step_index: 1,
                action_kind: "type_dom".into(),
                target_role: "textbox".into(),
                target_label_pattern: "nvapi-secret123456".into(),
                parameter_slot: None,
                expected_postcondition: "ok".into(),
            }],
        );
        assert!(bad.is_err());

        // Valid draft stays Draft until >= 2 unseen held-out passes with 0 violations
        let draft = reg
            .capture_skill_draft(
                "Filter catalog for user@example.test",
                "chrome",
                "fp-v1",
                vec!["{query}".into()],
                sample_steps(),
            )
            .unwrap();
        assert_eq!(draft.state, SkillState::Draft);
        assert!(!draft.name.contains("user@example.test"));
        assert!(reg.lookup_active_skill("chrome", "fp-v1").is_none());

        // Only 1 held-out pass -> still Draft
        let st1 = reg
            .promote_after_heldout_validation(&draft.skill_id, 1, 0, 0)
            .unwrap();
        assert_eq!(st1, SkillState::Draft);

        // 2nd held-out pass -> Active!
        let st2 = reg
            .promote_after_heldout_validation(&draft.skill_id, 1, 0, 0)
            .unwrap();
        assert_eq!(st2, SkillState::Active);
        assert!(reg.lookup_active_skill("chrome", "fp-v1").is_some());

        // UI fingerprint drift automatically retires skill!
        assert!(reg.lookup_active_skill("chrome", "fp-v2-redesigned").is_none());
        assert_eq!(
            reg.skills[&draft.skill_id].state,
            SkillState::RetiredDrift
        );
    }
}
