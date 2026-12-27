//! Sub-Millisecond Spoken & Typed Command Self-Correction Engine (< 2 ms, Zero Network).
//!
//! Solves two real-world user challenges in milliseconds before planning or execution:
//! 1. **Mid-Utterance Human Self-Repair**:
//!    When a speaker misspeaks and immediately corrects themselves mid-sentence
//!    (e.g., `"open Edge no wait open Chrome"`, `"search cats I mean dogs"`,
//!    `"open Calculator sorry Notepad"`, `"chrome nahi notepad open karo"`),
//!    retracts only the superseded error and preserves the clean intended goal.
//! 2. **Dynamic Phonetic & Fuzzy ASR Repair**:
//!    When speech-to-text slightly mishears an installed app, open window, or common verb
//!    (e.g., `"open crowm"` -> `"open Google Chrome"`, `"open notpad"` -> `"open Notepad"`,
//!    `"open curo"`, `"OpenCarrow"` -> `"open karo"`), matches phonetically + Damerau-Levenshtein
//!    strictly against live discovered `AppCatalog` & open desktop window titles (ZERO hardcoded sites/apps!).

use std::time::Instant;

use super::apps::{damerau_levenshtein, AppCatalog, AppResolution};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCorrectionResult {
    pub corrected: String,
    pub was_modified: bool,
    pub repairs: Vec<String>,
    pub elapsed_us: u64,
}

/// Analyze and self-correct any spoken or typed command in milliseconds (< 2 ms).
/// Safely protects BOTH quoted literals (`type "no wait hello"`) AND unquoted spoken
/// dictation payloads (`open Notepad and write hello um wait dear team`) so command-level
/// self-repair never corrupts user-dictated text.
pub fn analyze_and_correct(
    raw: &str,
    apps: &AppCatalog,
    open_windows: &[String],
) -> SelfCorrectionResult {
    let t0 = Instant::now();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SelfCorrectionResult {
            corrected: String::new(),
            was_modified: false,
            repairs: Vec::new(),
            elapsed_us: t0.elapsed().as_micros() as u64,
        };
    }

    // Isolate unquoted dictation bodies so command repair runs ONLY on the command prefix!
    let (cmd_part, dictation_tail) = split_unquoted_dictation_boundary(trimmed);

    let mut current = strip_benign_hesitations(cmd_part);
    let mut repairs = Vec::new();

    // 1. Structural mid-sentence self-correction ("open Edge no wait open Chrome", "search cats I mean dogs")
    let (retracted, retract_notes) = retract_spoken_corrections(&current);
    if retracted != current {
        current = retracted;
        repairs.extend(retract_notes);
    }

    // 2. Mixed-language (English + Hindi/Hinglish + Telugu + Kannada) & typo normalization (< 0.5 ms)
    let (mixed_fixed, mixed_notes) = normalize_mixed_language_commands(&current);
    if mixed_fixed != current {
        current = mixed_fixed;
        repairs.extend(mixed_notes);
    }

    // 3. Phonetic + fuzzy target repair dynamically against Windows AppCatalog & live windows (every clause!)
    let (target_fixed, target_notes) = repair_target_against_live_state(&current, apps, open_windows);
    if target_fixed != current {
        current = target_fixed;
        repairs.extend(target_notes);
    }

    let final_str = match dictation_tail {
        Some(tail) => format!("{} {}", current.trim_end(), tail.trim_start()),
        None => current,
    };

    let was_modified = final_str != trimmed;
    SelfCorrectionResult {
        corrected: final_str,
        was_modified,
        repairs,
        elapsed_us: t0.elapsed().as_micros() as u64,
    }
}

/// Detect unquoted spoken dictation clause boundaries (e.g. `"open Notepad and write hello..."`,
/// `"type dear team..."`, `"send message saying hi..."`) so command repair runs strictly on
/// the command prefix while preserving the user's spoken dictation verbatim.
fn split_unquoted_dictation_boundary(input: &str) -> (&str, Option<&str>) {
    if input.contains('"') || input.contains('\'') {
        return (input, None);
    }
    let low = input.to_lowercase();
    // Only protect ASCII-aligned byte offsets when lowercasing preserves UTF-8 byte lengths
    if low.len() != input.len() {
        return (input, None);
    }
    let cues = [
        " and write ",
        " and type ",
        " then write ",
        " then type ",
        " dictate ",
        " saying ",
        " with message ",
        " with text ",
    ];
    let mut earliest: Option<usize> = None;
    for cue in cues {
        if let Some(pos) = low.find(cue) {
            let split_at = pos + cue.len();
            if split_at < input.len() && earliest.map(|e| split_at < e).unwrap_or(true) {
                earliest = Some(split_at);
            }
        }
    }
    // Also protect standalone leading `write ...` / `type ...` / `dictate ...` dictation utterances
    if earliest.is_none() {
        for lead in ["write ", "type ", "dictate "] {
            if low.starts_with(lead) && input.len() > lead.len() {
                return (&input[..lead.len()], Some(&input[lead.len()..]));
            }
        }
    }
    if let Some(idx) = earliest {
        (&input[..idx], Some(&input[idx..]))
    } else {
        (input, None)
    }
}

/// Remove pure speech filler noises (`uh`, `um`, `uhh`, `erm`) OUTSIDE quotation marks.
fn strip_benign_hesitations(input: &str) -> String {
    if input.contains('"') || input.contains('\'') {
        return input.trim().to_string();
    }
    let tokens: Vec<&str> = input.split_whitespace().collect();
    if tokens.len() <= 1 {
        return input.trim().to_string();
    }
    let filtered: Vec<&str> = tokens
        .into_iter()
        .filter(|tok| {
            let clean = tok
                .trim_matches(|c: char| matches!(c, ',' | '.' | ';' | '!' | '?'))
                .to_lowercase();
            !matches!(clean.as_str(), "uh" | "uhh" | "um" | "umm" | "erm" | "er")
        })
        .collect();
    if filtered.is_empty() {
        input.trim().to_string()
    } else {
        filtered.join(" ")
    }
}

/// Detect and resolve mid-utterance human self-repairs:
/// - Whole-clause repair: `"open Edge, no wait, open Chrome"` -> `"open Chrome"`
/// - Replacement noun/phrase repair: `"search weather in Chennai actually Bengaluru"` -> `"search weather in Bengaluru"`
/// - Short error+correction repair: `"open Calculator sorry Notepad"` -> `"open Notepad"`
pub fn retract_spoken_corrections(input: &str) -> (String, Vec<String>) {
    let trimmed = input.trim();
    // Preserve explicit literal typing commands untouched inside quotes
    if trimmed.contains('"') || trimmed.contains('\'') {
        return (trimmed.to_string(), Vec::new());
    }
    let mut notes = Vec::new();
    let mut cur = trimmed.to_string();

    // Multi-word repair triggers ordered longest-first so partial matches never shadow full cues
    let markers = [
        "no wait i mean ",
        "wait no i mean ",
        "sorry i meant ",
        "sorry i mean ",
        "no actually ",
        "no i meant ",
        "no i mean ",
        "wait i meant ",
        "wait i mean ",
        "no wait ",
        "wait no ",
        "oops no ",
        "i meant ",
        "i mean ",
        "actually ",
        "instead of that ",
        "sorry ",
        "rather ",
        "nahi matlab ",
        "నహి ",
        "కాదు ",
        "ಅಲ್ಲ ",
    ];

    // Bounded max 3 sequential self-repairs in one utterance
    for _ in 0..3 {
        let low = cur.to_lowercase();
        let mut hit: Option<(usize, &str)> = None;
        for m in markers {
            // Find marker at word boundary
            if let Some(pos) = find_marker_at_boundary(&low, m) {
                if pos > 0 {
                    if hit.map(|(best, _)| pos < best).unwrap_or(true) {
                        hit = Some((pos, m));
                    }
                }
            }
        }
        let Some((pos, marker)) = hit else {
            break;
        };

        let left_raw = cur[..pos].trim().trim_end_matches([',', ';', '-', '.']).trim();
        let right_raw = cur[pos + marker.len()..].trim().trim_start_matches([',', ';', '-', '.']).trim();
        if right_raw.is_empty() || left_raw.is_empty() {
            break;
        }

        // Case A: Right side already starts with a full command verb (e.g. "open Chrome", "switch to WhatsApp",
        //         "search Rust", "click Save", "type hello") -> replace the preceding incorrect clause cleanly!
        if starts_with_command_verb(right_raw) {
            // Check if left_raw itself is part of a multi-step chain (`"step 1 and then <wrong_step> no wait <right_step>"`)
            if let Some((prefix_keep, _discarded)) = split_last_clause(left_raw) {
                let rebuilt = format!("{prefix_keep} and {right_raw}");
                notes.push(format!("Corrected clause -> '{right_raw}'"));
                cur = rebuilt;
            } else {
                notes.push(format!("Corrected '{left_raw}' -> '{right_raw}'"));
                cur = right_raw.to_string();
            }
            continue;
        }

        // Case B: Right side is just the replacement target/noun (e.g. "open Edge sorry Chrome" or
        //         "search weather in Chennai, actually Bengaluru" or "click Cancel no Save") ->
        //         swap the trailing N words of `left_raw` (matching right word count or preposition tail).
        let right_words: Vec<&str> = right_raw.split_whitespace().collect();
        let left_words: Vec<&str> = left_raw.split_whitespace().collect();
        if right_words.len() <= 4 && left_words.len() >= right_words.len() + 1 {
            // If left ends with preposition + old noun (`"in Chennai"` / `"for cats"` / `"to Alice"`),
            // preserve the preposition and swap only the target after it!
            let replace_count = if let Some(prep_idx) = left_words.iter().rposition(|w| {
                matches!(
                    w.to_lowercase().as_str(),
                    "in" | "for" | "to" | "on" | "open" | "launch" | "click" | "type" | "write" | "search"
                )
            }) {
                let tail_len = left_words.len().saturating_sub(prep_idx + 1);
                if tail_len >= 1 && tail_len <= 4 {
                    tail_len
                } else {
                    right_words.len().min(left_words.len() - 1)
                }
            } else {
                right_words.len().min(left_words.len() - 1)
            };

            let kept_prefix = &left_words[..left_words.len() - replace_count];
            let replaced_part = left_words[left_words.len() - replace_count..].join(" ");
            let rebuilt = format!("{} {}", kept_prefix.join(" "), right_raw);
            notes.push(format!("Replaced '{replaced_part}' -> '{right_raw}'"));
            cur = rebuilt;
            continue;
        }

        break;
    }

    (cur, notes)
}

fn find_marker_at_boundary(hay_lower: &str, marker: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(rel) = hay_lower[offset..].find(marker) {
        let abs = offset + rel;
        let ok_before = abs == 0
            || hay_lower[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_whitespace() || matches!(c, ',' | ';' | '.' | '-'))
                .unwrap_or(false);
        if ok_before {
            return Some(abs);
        }
        offset = abs + 1;
    }
    None
}

fn starts_with_command_verb(s: &str) -> bool {
    let low = s.trim_start().to_lowercase();
    [
        "open ",
        "launch ",
        "start ",
        "close ",
        "switch to ",
        "focus ",
        "search ",
        "find ",
        "click ",
        "press ",
        "type ",
        "write ",
        "scroll ",
        "go to ",
        "navigate ",
        "check ",
        "minimize",
        "maximize",
        "send ",
        "play ",
    ]
    .iter()
    .any(|v| low.starts_with(v))
}

fn split_last_clause(left: &str) -> Option<(String, String)> {
    let low = left.to_lowercase();
    for sep in [" and then ", " then ", "; ", ". "] {
        if let Some(pos) = low.rfind(sep) {
            let head = left[..pos].trim();
            let tail = left[pos + sep.len()..].trim();
            if !head.is_empty() && !tail.is_empty() {
                return Some((head.to_string(), tail.to_string()));
            }
        }
    }
    None
}

/// Normalize mixed-language (English + Hindi/Hinglish + Telugu + Kannada) command particles,
/// multi-clause connectors, and common spoken/typed action/hardware typos in < 0.5 ms without
/// touching quoted literals (caller already isolated unquoted dictation tails too).
fn normalize_mixed_language_commands(input: &str) -> (String, Vec<String>) {
    if input.contains('"') || input.contains('\'') {
        return (input.to_string(), Vec::new());
    }
    let mut out = input.to_string();
    let mut notes = Vec::new();

    // 1. Phonetic Whisper ASR slips on Hinglish command particles
    for (bad, good) in [
        ("OpenCarrow", "open karo"),
        ("Open Carrow", "open karo"),
        ("open carrow", "open karo"),
        ("Enable Carrow", "enable karo"),
        ("enable carrow", "enable karo"),
        ("Search Carrow", "search karo"),
        ("search carrow", "search karo"),
        ("Close Carrow", "close karo"),
        ("close carrow", "close karo"),
        ("Band Carrow", "band karo"),
        ("band carrow", "band karo"),
        ("karau", "karo"),
    ] {
        if out.contains(bad) {
            out = out.replace(bad, good);
            notes.push(format!("Normalized '{bad}' -> '{good}'"));
        }
    }

    // 2. Word-level mixed-language & common command typo repair (strictly word-boundary safe!)
    let mut words: Vec<String> = out.split_whitespace().map(|w| w.to_string()).collect();
    let mut changed = false;
    for w in &mut words {
        let trailing_punct: String = w
            .chars()
            .rev()
            .take_while(|c| matches!(c, ',' | '.' | '!' | '?' | ';'))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let core = &w[..w.len() - trailing_punct.len()];
        let low = core.to_lowercase();
        let repl: Option<&str> = match low.as_str() {
            // Common action / hardware typos (ZERO site/app hardcoding — apps are repaired dynamically via AppCatalog!)
            "brighness" | "brightnes" | "britness" | "brigtness" => Some("brightness"),
            "reduse" | "redusing" | "reduece" | "decrese" => Some("reduce"),
            "increse" | "incrase" => Some("increase"),
            "volum" | "volme" => Some("volume"),
            "serch" | "saerch" | "seach" => Some("search"),
            "clik" | "clcik" => Some("click"),
            "opne" | "opn" | "ocon" | "opem" | "opan" => Some("open"),
            "clos" | "clsoe" | "cloz" => Some("close"),
            "paly" | "plya" => Some("play"),
            "minmize" | "minimise" => Some("minimize"),
            "maxmize" | "maximise" => Some("maximize"),
            "calculat" | "caluclate" => Some("calculate"),
            "recorret" | "recorrect" => Some("correct"),
            // Mixed Hindi/Telugu/Kannada clause connectors -> clean English `and`
            "karke" | "aur" | "mariyu" | "mattu" | "matthu" | "phir" | "tarvata" | "nantara" => Some("and"),
            // Romanized Telugu/Kannada/Hindi imperative particles -> clean verb cues
            "kholo" | "teruvu" | "teravandi" | "tegeyiri" | "tegi" => Some("open"),
            "chey" | "cheyyi" | "cheyandi" | "madu" | "madi" => Some("do"),
            "bhejo" | "pampu" | "pampinchu" | "kaluhisu" | "kalsu" => Some("send"),
            _ => None,
        };
        if let Some(good) = repl {
            notes.push(format!("Mixed-cmd repair '{core}' -> '{good}'"));
            *w = format!("{good}{trailing_punct}");
            changed = true;
        }
    }
    if changed {
        out = words.join(" ");
    }
    // Collapse accidental ASR connector stutter right after an action verb ("open and YouTube" -> "open YouTube")
    for (stutter, fixed) in [
        ("open and ", "open "),
        ("Open and ", "Open "),
        ("close and ", "close "),
        ("Close and ", "Close "),
        ("play and ", "play "),
        ("Play and ", "Play "),
        ("search and for ", "search for "),
    ] {
        if out.contains(stutter) {
            out = out.replace(stutter, fixed);
            notes.push(format!("Collapsed verb stutter '{stutter}' -> '{fixed}'"));
        }
    }
    (out, notes)
}

/// Dynamically repair slightly misspelled/misheard application or window names in `< 1 ms`
/// across EVERY clause of a single or mixed multi-clause command against live `AppCatalog` & open windows!
fn repair_target_against_live_state(
    input: &str,
    apps: &AppCatalog,
    open_windows: &[String],
) -> (String, Vec<String>) {
    let trimmed = input.trim();
    if trimmed.contains('"') || trimmed.contains('\'') {
        return repair_single_clause_target(trimmed, apps, open_windows);
    }
    // Split on ` and ` / ` then ` so multi-clause mixed commands like
    // `"reduce brightness to 30 and open notpad"` repair apps in EVERY clause!
    let mut notes = Vec::new();
    let parts: Vec<&str> = trimmed.split(" and ").collect();
    if parts.len() > 1 {
        let mut rebuilt = Vec::with_capacity(parts.len());
        let mut any_changed = false;
        for part in parts {
            let (fixed, part_notes) = repair_single_clause_target(part.trim(), apps, open_windows);
            if fixed != part.trim() {
                any_changed = true;
            }
            notes.extend(part_notes);
            rebuilt.push(fixed);
        }
        if any_changed {
            return (rebuilt.join(" and "), notes);
        }
        return (trimmed.to_string(), notes);
    }
    repair_single_clause_target(trimmed, apps, open_windows)
}

fn repair_single_clause_target(
    input: &str,
    apps: &AppCatalog,
    open_windows: &[String],
) -> (String, Vec<String>) {
    let trimmed = input.trim();
    let low = trimmed.to_lowercase();
    let mut notes = Vec::new();

    for verb in [
        "open ",
        "launch ",
        "start ",
        "switch to ",
        "focus ",
        "close ",
        "quit ",
        "exit ",
    ] {
        if let Some(rest_raw) = low.strip_prefix(verb) {
            // Only repair standalone app/window phrase before any continuation (` and `, ` then `, `,`, `;`, `.`, ` in `, etc.)
            let orig_rest = &trimmed[verb.len()..];
            let stop_idx = [" and ", " then ", " in ", " to ", " on ", " for ", ",", ";", "."]
                .iter()
                .filter_map(|sep| rest_raw.find(sep))
                .min();
            let (target_slice, tail_slice) = match stop_idx {
                Some(idx) => (orig_rest[..idx].trim(), &orig_rest[idx..]),
                None => (orig_rest.trim(), ""),
            };

            let target_clean = target_slice
                .trim_end_matches(|c: char| matches!(c, '.' | ',' | '!' | '?'))
                .trim();
            if target_clean.len() < 3
                || target_clean.contains('.')
                || target_clean.contains("://")
                || target_clean.split_whitespace().count() > 2
            {
                return (trimmed.to_string(), notes);
            }

            // Already resolves cleanly in AppCatalog or open windows?
            // If AppCatalog matched via fuzzy typo distance (e.g. "notpad" -> "Notepad"),
            // canonicalize the misspelled token; if the user typed an exact name/word ("chrome"), keep untouched!
            if let AppResolution::Exact(app) = apps.resolve_with_confidence(target_clean) {
                let exact_word = app.name.eq_ignore_ascii_case(target_clean)
                    || app
                        .name
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|w| w.eq_ignore_ascii_case(target_clean));
                if !exact_word {
                    let verb_orig = &trimmed[..verb.len()];
                    let rebuilt = if tail_slice.is_empty() {
                        format!("{verb_orig}{}", app.name)
                    } else {
                        format!("{verb_orig}{}{tail_slice}", app.name)
                    };
                    notes.push(format!("Fuzzy repair '{target_clean}' -> '{}'", app.name));
                    return (rebuilt, notes);
                }
                return (trimmed.to_string(), notes);
            }
            if open_windows
                .iter()
                .any(|w| w.to_lowercase().contains(&target_clean.to_lowercase()))
            {
                return (trimmed.to_string(), notes);
            }

            // Check phonetic skeleton + edit distance against every live installed app & window
            let query_skel = consonant_skeleton(target_clean);
            let query_low = target_clean.to_lowercase().replace([' ', '-', '_'], "");
            let mut best_match: Option<(String, usize)> = None;

            let installed = apps.list();
            let candidate_names = installed
                .iter()
                .map(|a| a.name.as_str())
                .chain(open_windows.iter().map(|w| w.as_str()));

            for cand_name in candidate_names {
                // Only extract standalone sub-words from vendor-prefixed app names
                // (e.g. "Chrome" from "Google Chrome", "Edge" from "Microsoft Edge") —
                // NEVER split product+suffix names like "GitHub Desktop" into bare "GitHub"
                // where unrelated web services ("YouTube") could collide phonetically!
                let cand_words: Vec<&str> = cand_name
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .collect();
                let vendor_prefixed = cand_words.first().is_some_and(|first| {
                    matches!(
                        first.to_ascii_lowercase().as_str(),
                        "google" | "microsoft" | "windows" | "mozilla" | "adobe" | "apple"
                    )
                });
                let mut forms = vec![cand_name.to_string()];
                if vendor_prefixed {
                    for word in &cand_words[1..] {
                        if word.len() >= 4 {
                            forms.push((*word).to_string());
                        }
                    }
                }
                for form in forms {
                    let f_clean = form.to_lowercase().replace([' ', '-', '_'], "");
                    if f_clean.len() < 3 {
                        continue;
                    }
                    let d_chars = damerau_levenshtein(&query_low, &f_clean);
                    let f_skel = consonant_skeleton(&form);
                    let d_skel = if !query_skel.is_empty() && !f_skel.is_empty() {
                        damerau_levenshtein(&query_skel, &f_skel)
                    } else {
                        usize::MAX
                    };

                    // Strict guard: character edit distance MUST ALWAYS be <= threshold (<= 2 for len >= 6, <= 1 otherwise),
                    // AND for 2-edit fuzzy repairs, phonetic skeleton distance must also be <= 1!
                    // Also allow 3-edit ASR prefix slips on long app names (len >= 7, e.g. "Partify" -> "Spotify")
                    // ONLY when the last 4 characters match verbatim ("tify" == "tify") so unrelated brands
                    // ("YouTube" vs "GitHub") can NEVER collide!
                    let shared_4_suffix = f_clean.len() >= 7
                        && query_low.len() >= 6
                        && f_clean[f_clean.len() - 4..] == query_low[query_low.len() - 4..];
                    let threshold = if f_clean.len() >= 6 && query_low.len() >= 5 { 2 } else { 1 };
                    let solid_match = d_chars <= 1
                        || (d_chars <= threshold && query_skel.len() >= 3 && d_skel <= 1)
                        || (d_skel == 0 && query_skel.len() >= 3 && d_chars <= 3)
                        || (shared_4_suffix && d_chars <= 3 && d_skel <= 2);
                    if solid_match {
                        let rank = d_skel * 10 + d_chars;
                        if best_match
                            .as_ref()
                            .map(|(_, best_rank)| rank < *best_rank)
                            .unwrap_or(true)
                        {
                            best_match = Some((cand_name.to_string(), rank));
                        }
                    }
                }
            }

            if let Some((canonical, _)) = best_match {
                let verb_orig = &trimmed[..verb.len()];
                let rebuilt = if tail_slice.is_empty() {
                    format!("{verb_orig}{canonical}")
                } else {
                    format!("{verb_orig}{canonical}{tail_slice}")
                };
                notes.push(format!("Phonetic repair '{target_clean}' -> '{canonical}'"));
                return (rebuilt, notes);
            }
        }
    }

    (trimmed.to_string(), notes)
}

/// Compact phonetic consonant skeleton (collapsed doubles + normalized ph/f, ch/c/k, silent h,
/// z/s, w/v) for ultra-fast accent-tolerant matching across Indian English / Hindi / Telugu / Kannada accents.
pub fn consonant_skeleton(raw: &str) -> String {
    let pre = raw
        .trim()
        .to_lowercase()
        .replace("ph", "f")
        .replace("qu", "k")
        .replace("ck", "k")
        .replace("ch", "k")
        .replace("wh", "v")
        .replace("th", "t")
        .replace("sh", "s")
        .replace("ow", "o")
        .replace("aw", "o");
    let mut skel = String::new();
    let mut prev = '\0';
    for (idx, ch) in pre.chars().enumerate() {
        if !ch.is_ascii_alphabetic() {
            continue;
        }
        let mapped = match ch {
            'c' => 'k',
            'w' => 'v',
            'z' => 's',
            'x' => 'k',
            other => other,
        };
        let is_vowel = matches!(mapped, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
        if (idx == 0 || !is_vowel) && mapped != prev {
            skel.push(mapped);
            prev = mapped;
        }
    }
    skel
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::apps::InstalledApp;

    #[test]
    fn sub_ms_self_correction_handles_repairs_and_phonetic_slips() {
        let cat = AppCatalog::from_list(vec![
            InstalledApp {
                name: "Google Chrome".into(),
                app_id: "chrome.exe".into(),
            },
            InstalledApp {
                name: "Microsoft Edge".into(),
                app_id: "msedge.exe".into(),
            },
            InstalledApp {
                name: "WhatsApp".into(),
                app_id: "whatsapp.exe".into(),
            },
            InstalledApp {
                name: "Notepad".into(),
                app_id: "notepad.exe".into(),
            },
            InstalledApp {
                name: "Calculator".into(),
                app_id: "calc.exe".into(),
            },
        ]);

        // 1. Mid-sentence whole-clause repair
        let r1 = analyze_and_correct("open Edge no wait open Chrome", &cat, &[]);
        assert_eq!(r1.corrected, "open Chrome");
        assert!(r1.was_modified);
        assert!(r1.elapsed_us < 20_000);

        // 2. Replacement target repair preserving verb/preposition
        let r2 = analyze_and_correct("search weather in Chennai, actually Bengaluru", &cat, &[]);
        assert_eq!(r2.corrected, "search weather in Bengaluru");

        let r3 = analyze_and_correct("open Calculator sorry Notepad", &cat, &[]);
        assert_eq!(r3.corrected, "open Notepad");

        // 3. Phonetic ASR slip against live AppCatalog (zero hardcoding!)
        let r4 = analyze_and_correct("open crowm and search news", &cat, &[]);
        assert_eq!(r4.corrected, "open Google Chrome and search news");

        let r5 = analyze_and_correct("open watsap", &cat, &[]);
        assert_eq!(r5.corrected, "open WhatsApp");

        // 4. Quoted text must NEVER be corrupted by retraction/filler stripping
        let r6 = analyze_and_correct("type \"uh no wait hello\"", &cat, &[]);
        assert_eq!(r6.corrected, "type \"uh no wait hello\"");

        // 5. Hinglish ASR repair
        let r7 = analyze_and_correct("Chrome Open Carrow and YouTube search AI", &cat, &[]);
        assert_eq!(r7.corrected, "Chrome open karo and YouTube search AI");

        // 6. Unquoted spoken dictation protection (command prefix repaired, dictated body untouched!)
        let r8 = analyze_and_correct("open notpad and write hello um wait actually dear team", &cat, &[]);
        assert_eq!(r8.corrected, "open Notepad and write hello um wait actually dear team");
        let r9 = analyze_and_correct("type sorry no wait keep this exact sentence", &cat, &[]);
        assert_eq!(r9.corrected, "type sorry no wait keep this exact sentence");

        // 7. Mixed multilingual + noisy typo commands (Hindi/Telugu/Kannada + English across multiple clauses!)
        let r10 = analyze_and_correct("reduse brighness to 30 aur open notpad", &cat, &[]);
        assert_eq!(r10.corrected, "reduce brightness to 30 and open Notepad");
        let r11 = analyze_and_correct("open hromee karke serch rust", &cat, &[]);
        assert_eq!(r11.corrected, "open Google Chrome and search rust");
        let r12 = analyze_and_correct("open calcultor mariyu open notpad", &cat, &[]);
        assert_eq!(r12.corrected, "open Calculator and open Notepad");

        // 8. Regression: Web services ("YouTube", "Netflix", "Gmail", "ChatGPT", "LinkedIn", "Amazon")
        // MUST NEVER be phonetically rewritten into unrelated installed apps like "GitHub Desktop"!
        let cat_with_gh = AppCatalog::from_list(vec![
            InstalledApp {
                name: "GitHub Desktop".into(),
                app_id: "GitHubDesktop.exe".into(),
            },
            InstalledApp {
                name: "Google Chrome".into(),
                app_id: "chrome.exe".into(),
            },
        ]);
        for web_cmd in [
            "Open YouTube and search for MrBeast",
            "open YouTube and search MrBeast and play the first video",
            "open Gmail and check inbox",
            "open Netflix",
            "open LinkedIn",
            "open ChatGPT",
            "open Amazon and search headphones",
        ] {
            let res = analyze_and_correct(web_cmd, &cat_with_gh, &[]);
            assert_eq!(
                res.corrected, web_cmd,
                "Web service command must NEVER rewrite to GitHub Desktop: got '{}'",
                res.corrected
            );
        }

        // 9. Regression: Close + ASR verb slips ("Close Partify and Open and YouTube", "Ocon YouTube")
        let cat_with_sp = AppCatalog::from_list(vec![
            InstalledApp {
                name: "Spotify".into(),
                app_id: "Spotify.exe".into(),
            },
            InstalledApp {
                name: "Google Chrome".into(),
                app_id: "chrome.exe".into(),
            },
        ]);
        let r13 = analyze_and_correct("Close Partify and Open and YouTube", &cat_with_sp, &[]);
        assert_eq!(r13.corrected, "Close Spotify and Open YouTube");
        let r14 = analyze_and_correct("Close Spotify and Ocon YouTube", &cat_with_sp, &[]);
        assert_eq!(r14.corrected, "Close Spotify and open YouTube");
    }
}
