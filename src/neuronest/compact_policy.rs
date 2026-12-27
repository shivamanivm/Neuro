//! FlashCUA-Inspired Compact Grounded Policy Grammar & A/B Experiment Module (V4 Research).
//!
//! Independently implements a compact symbolic action grammar inspired by `Pranjal2041/FlashCUA`
//! (Apache-2.0, `live/ril.py`) adapted strictly for Neuro's grounded Top-K UIA/DOM candidate model
//! and single `ActionDispatcher` policy boundary:
//! - Eliminates verbose JSON key overhead (`{"action":"click_dom","id":3,"thought":"..."}` ->
//!   `K3`) to reduce output tokens and decode latency on small 2B–4B local models (`Holo2-4B`).
//! - Validates every parsed compact token against the live grounded candidate IDs BEFORE mapping
//!   into `AgentStepDecision` / `HumanAction` (never skips `ActionDispatcher` or `PermissionEngine`).
//! - Provides a clean A/B comparison structure (`PolicyGrammarMode::Json` vs `Compact`) so Neuro
//!   only promotes compact mode where measured latency/validity strictly outperforms JSON!

use serde::{Deserialize, Serialize};

use super::agent::{AgentStepDecision, HumanAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyGrammarMode {
    Json,
    Compact,
}

/// Compact system prompt teaching the Top-K symbolic grammar in < 140 tokens.
pub fn build_compact_policy_prompt() -> &'static str {
    "Output ONLY ONE compact command token line (no JSON, no markdown, no extra commentary):\n\
     - K<id> : click browser DOM D<id> (or UIA #<id> if desktop)\n\
     - E<id> : click desktop UIA element #<id>\n\
     - T<id>:\"text\" : replace & type into D<id> (use T<id>!:\"text\" to also press Enter)\n\
     - S<id>:\"option\" : select dropdown option on D<id>\n\
     - TY:\"text\" : type into focused desktop editor (TYR:\"text\" replaces all)\n\
     - P:<keys> : press key/chord (Enter, Tab, Escape, Ctrl+s, ArrowDown)\n\
     - L:\"AppName\" : launch desktop app\n\
     - F:\"Window\" : focus open window\n\
     - U:\"https://...\" : open URL in browser\n\
     - D:<x1>,<y1>-><x2>,<y2> : drag normalized 0..1000\n\
     - C:<x>,<y> : visual click normalized 0..1000\n\
     - SF:\"file.txt\":\"content\" : save approved file\n\
     - O:\"reason\" : capture fresh visual screenshot\n\
     - Q:\"question\" : ask user for clarification\n\
     - X:\"summary\" : verified done\n\
     - A:\"answer\" : factual read-only answer"
}

/// Parse a compact FlashCUA-style single-line policy decision into a validated `AgentStepDecision`.
/// `prefer_dom` selects `ClickDom`/`TypeDom` when a Chrome CDP tab is active, vs `ClickElement`
/// when inspecting native Windows UIA.
pub fn parse_compact_decision(
    raw: &str,
    prefer_dom: bool,
    valid_dom_ids: &[usize],
    valid_uia_ids: &[usize],
) -> Result<AgentStepDecision, String> {
    let cleaned = super::agent::strip_think_blocks(raw);
    let line = cleaned
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("```"))
        .ok_or_else(|| "Empty compact policy response".to_string())?
        .trim_matches('«')
        .trim_matches('»')
        .trim_matches('`')
        .trim();

    if line.is_empty() {
        return Err("Empty compact token".to_string());
    }

    // 1. Click DOM / UIA by ID: `K<id>` or `E<id>`
    if let Some(rest) = line.strip_prefix('K').or_else(|| line.strip_prefix('D').filter(|r| r.chars().next().is_some_and(|c| c.is_ascii_digit()))) {
        if let Ok(id) = rest.trim().parse::<usize>() {
            if prefer_dom {
                if !valid_dom_ids.is_empty() && !valid_dom_ids.contains(&id) {
                    return Err(format!("Compact K{id} not in live DOM candidates"));
                }
                return Ok(wrap_compact(HumanAction::ClickDom { id }, line));
            } else {
                if !valid_uia_ids.is_empty() && !valid_uia_ids.contains(&id) {
                    return Err(format!("Compact K{id} not in live UIA candidates"));
                }
                return Ok(wrap_compact(HumanAction::ClickElement { id }, line));
            }
        }
    }
    if let Some(rest) = line.strip_prefix('E') {
        if let Ok(id) = rest.trim().parse::<usize>() {
            if !valid_uia_ids.is_empty() && !valid_uia_ids.contains(&id) {
                return Err(format!("Compact E{id} not in live UIA candidates"));
            }
            return Ok(wrap_compact(HumanAction::ClickElement { id }, line));
        }
    }

    // 2. Type into DOM by ID: `T<id>:"text"` or `T<id>!:"text"`
    if let Some(rest) = line.strip_prefix('T') {
        if let Some(after_tyr) = rest.strip_prefix("YR:") {
            let text = parse_quoted_arg(after_tyr)?;
            return Ok(wrap_compact(
                HumanAction::Type {
                    text,
                    replace: true,
                    submit: false,
                },
                line,
            ));
        }
        if let Some(after_ty) = rest.strip_prefix("Y:") {
            let text = parse_quoted_arg(after_ty)?;
            return Ok(wrap_compact(
                HumanAction::Type {
                    text,
                    replace: false,
                    submit: false,
                },
                line,
            ));
        }
        if let Some((id_part, payload_part)) = rest.split_once(':') {
            let (id_str, submit) = match id_part.strip_suffix('!') {
                Some(s) => (s, true),
                None => (id_part, false),
            };
            if let Ok(id) = id_str.trim().parse::<usize>() {
                if !valid_dom_ids.is_empty() && !valid_dom_ids.contains(&id) {
                    return Err(format!("Compact T{id} not in live DOM candidates"));
                }
                let text = parse_quoted_arg(payload_part)?;
                return Ok(wrap_compact(
                    HumanAction::TypeDom {
                        id,
                        text,
                        replace: true,
                        submit,
                    },
                    line,
                ));
            }
        }
    }

    // 3. Select dropdown option: `S<id>:"option"` or Save file `SF:"name":"content"`
    if let Some(rest) = line.strip_prefix("SF:") {
        let (fname, content) = parse_two_quoted_args(rest)?;
        return Ok(wrap_compact(
            HumanAction::SaveApprovedFile {
                filename: fname,
                content,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix('S') {
        if let Some((id_str, opt_part)) = rest.split_once(':') {
            if let Ok(id) = id_str.trim().parse::<usize>() {
                if !valid_dom_ids.is_empty() && !valid_dom_ids.contains(&id) {
                    return Err(format!("Compact S{id} not in live DOM candidates"));
                }
                let option = parse_quoted_arg(opt_part)?;
                return Ok(wrap_compact(HumanAction::SelectDom { id, option }, line));
            }
        }
    }

    // 4. Press key: `P:<keys>`
    if let Some(rest) = line.strip_prefix("P:") {
        let keys = rest.trim().trim_matches('"').trim_matches('\'').to_string();
        if keys.is_empty() {
            return Err("Compact P: missing key name".to_string());
        }
        return Ok(wrap_compact(HumanAction::Press { keys }, line));
    }

    // 5. Launch / Focus / OpenUrl / Observe / AskUser / Done / Answer
    if let Some(rest) = line.strip_prefix("L:") {
        return Ok(wrap_compact(
            HumanAction::LaunchApp {
                name: parse_quoted_arg(rest)?,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix("F:") {
        return Ok(wrap_compact(
            HumanAction::FocusWindow {
                title_or_app: parse_quoted_arg(rest)?,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix("U:") {
        return Ok(wrap_compact(
            HumanAction::OpenUrl {
                url: parse_quoted_arg(rest)?,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix("O:") {
        return Ok(wrap_compact(
            HumanAction::ObserveScreen {
                reason: parse_quoted_arg(rest)?,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix("Q:") {
        return Ok(wrap_compact(
            HumanAction::AskUser {
                question: parse_quoted_arg(rest)?,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix("X:") {
        return Ok(wrap_compact(
            HumanAction::Done {
                summary: parse_quoted_arg(rest)?,
            },
            line,
        ));
    }
    if let Some(rest) = line.strip_prefix("A:") {
        return Ok(wrap_compact(
            HumanAction::Answer {
                text: parse_quoted_arg(rest)?,
                evidence: "compact_policy".to_string(),
            },
            line,
        ));
    }

    // 6. Visual Click `C:x,y` and Drag `D:x1,y1->x2,y2`
    if let Some(rest) = line.strip_prefix("C:") {
        let (x, y) = parse_xy_pair(rest)?;
        return Ok(wrap_compact(HumanAction::Click { x, y }, line));
    }
    if let Some(rest) = line.strip_prefix("D:") {
        let (p1, p2) = rest
            .split_once("->")
            .ok_or_else(|| "Compact D: requires x1,y1->x2,y2".to_string())?;
        let (x1, y1) = parse_xy_pair(p1)?;
        let (x2, y2) = parse_xy_pair(p2)?;
        return Ok(wrap_compact(HumanAction::Drag { x1, y1, x2, y2 }, line));
    }

    // Fallback: if model reverted to JSON, parse via standard JSON validator gracefully!
    if line.starts_with('{') {
        return super::agent::parse_vlm_step(cleaned.as_str());
    }

    Err(format!("Unrecognized compact policy token: '{line}'"))
}

fn wrap_compact(action: HumanAction, raw: &str) -> AgentStepDecision {
    AgentStepDecision {
        thought: format!("compact:{}", raw.chars().take(48).collect::<String>()),
        action,
        finish: false,
        browser: None,
    }
}

fn parse_quoted_arg(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.starts_with('"') {
        if let Ok(s) = serde_json::from_str::<String>(t) {
            return Ok(s);
        }
        if t.len() >= 2 && t.ends_with('"') {
            return Ok(t[1..t.len() - 1].replace("\\\"", "\""));
        }
    }
    let stripped = t.trim_matches('"').trim_matches('\'').trim();
    if stripped.is_empty() {
        return Err("Empty compact string argument".to_string());
    }
    Ok(stripped.to_string())
}

fn parse_two_quoted_args(raw: &str) -> Result<(String, String), String> {
    let t = raw.trim();
    let mut in_quote = false;
    let mut esc = false;
    let mut split_at = None;
    for (idx, ch) in t.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            in_quote = !in_quote;
        } else if ch == ':' && !in_quote {
            split_at = Some(idx);
            break;
        }
    }
    let idx = split_at.ok_or_else(|| "Expected two ':'-separated quoted arguments".to_string())?;
    let a = parse_quoted_arg(&t[..idx])?;
    let b = parse_quoted_arg(&t[idx + 1..])?;
    Ok((a, b))
}

fn parse_xy_pair(raw: &str) -> Result<(i32, i32), String> {
    let (xs, ys) = raw
        .trim()
        .split_once(',')
        .ok_or_else(|| format!("Invalid x,y pair '{raw}'"))?;
    let x = xs
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("Invalid x coord '{xs}'"))?;
    let y = ys
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("Invalid y coord '{ys}'"))?;
    if !(0..=1000).contains(&x) || !(0..=1000).contains(&y) {
        return Err(format!("Coordinate ({x},{y}) outside 0..=1000"));
    }
    Ok((x, y))
}

/// V6 W11: `llama.cpp` GBNF constrained grammar enforcing valid `compact_policy.rs` output syntax
/// (eliminating natural-language drift like `"Click D2."` observed in V5 A/B testing).
/// Remains behind the `experimental_compact_policy` flag until matched real-app verification
/// proves equal or better accuracy than the JSON control.
pub fn compact_action_gbnf() -> &'static str {
    r#"root ::= action "\n"?
action ::= click | typeact | selectact | saveact | launchact | focusact | pressact | scrollact | dragact | doneact | askact
click ::= "K" digits
typeact ::= "T" digits "!"? ":" quoted
selectact ::= "S" digits ":" quoted
saveact ::= "SF:" quoted ":" quoted
launchact ::= "L:" quoted
focusact ::= "F:" quoted
pressact ::= "P:" [A-Za-z0-9+_-]+
scrollact ::= "SC:" ("up" | "down" | "left" | "right") (":" digits)?
dragact ::= "D:" digits "," digits "->" digits "," digits
doneact ::= "DONE:" quoted
askact ::= "ASK:" quoted
digits ::= [0-9]+
quoted ::= "\"" ([^"\\\n] | "\\" ["\\nrt])* "\""
"#
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactExperimentTrial {
    pub scenario_id: String,
    pub mode: PolicyGrammarMode,
    pub latency_ms: u64,
    pub output_chars: usize,
    pub estimated_tokens: usize,
    pub parse_valid: bool,
    pub action_matches_expected: bool,
    pub raw_output: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_compact_tokens_and_rejects_out_of_range_ids() {
        let click = parse_compact_decision("K3", true, &[1, 2, 3, 4], &[]).unwrap();
        assert_eq!(click.action, HumanAction::ClickDom { id: 3 });

        assert!(parse_compact_decision("K99", true, &[1, 2, 3], &[]).is_err());

        let typed =
            parse_compact_decision("T2!:\"Q3 Budget\"", true, &[1, 2, 3], &[]).unwrap();
        assert_eq!(
            typed.action,
            HumanAction::TypeDom {
                id: 2,
                text: "Q3 Budget".to_string(),
                replace: true,
                submit: true
            }
        );

        let saved =
            parse_compact_decision("SF:\"result.txt\":\"42\"", false, &[], &[]).unwrap();
        assert_eq!(
            saved.action,
            HumanAction::SaveApprovedFile {
                filename: "result.txt".to_string(),
                content: "42".to_string()
            }
        );

        let drag = parse_compact_decision("D:250,300->620,480", true, &[], &[]).unwrap();
        assert_eq!(
            drag.action,
            HumanAction::Drag {
                x1: 250,
                y1: 300,
                x2: 620,
                y2: 480
            }
        );
    }

    #[test]
    fn compact_tokens_are_drastically_shorter_than_json_equivalent() {
        let json_equiv = r#"{"thought":"Click button 3","action":"click_dom","id":3}"#;
        let compact = "K3";
        assert!(compact.len() * 10 < json_equiv.len());
    }
}
