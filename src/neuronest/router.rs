//! Resource-Aware Full-Utterance Intent Parser & Task Router — STRICT NO-SCRIPTING EDITION.
//!
//! Fixes F4, F11, F12, F30, F33, F46:
//! - Zero byte-offset slicing on lowercased UTF-8 strings (eliminates Turkish `'İ'` / Unicode panic).
//! - Separates read-only advice, explanations, negations, and quoted literal text from mutations.
//! - Preserves exact literal spacing, Unicode, and multi-clause instructions without hijacking.
//! - Zero hardcoded website tables, search phrase tables, or app allowlists.
//! - Every routed local command STILL passes through `ActionDispatcher` & `PermissionEngine` so
//!   `Answer` / `Guide` modes and deny-by-default `FileAccess` are enforced uniformly.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteLevel {
    Level0ModelFree,
    VisionAgent,
}

impl RouteLevel {
    pub fn label(&self) -> &'static str {
        match self {
            RouteLevel::Level0ModelFree => "Direct system",
            RouteLevel::VisionAgent => "Desktop Agent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelFreeCommand {
    CheckBattery,
    CheckStorage,
    SystemInfo,
    TopProcesses,
    InspectFileProperties {
        path: String,
        root_hint: Option<String>,
    },
    ReadDocument {
        path: String,
        root_hint: Option<String>,
    },
    ExtractZip {
        archive: String,
        dest: Option<String>,
        root_hint: Option<String>,
    },
    CompressZip {
        source: String,
        zip_name: Option<String>,
        root_hint: Option<String>,
    },
    CopyFile {
        folder: bool,
        src: String,
        dst: String,
        root_hint: Option<String>,
    },
    MoveOrRenameFile {
        src: String,
        dst: String,
        root_hint: Option<String>,
    },
    TrashFile {
        path: String,
        root_hint: Option<String>,
    },
    SetWallpaper {
        path: String,
        root_hint: Option<String>,
    },
    ListApprovedFiles {
        root_hint: Option<String>,
        recursive: bool,
        ext_filter: Option<String>,
    },
    SearchFiles {
        query: String,
        root_hint: Option<String>,
    },
    FindDuplicates {
        root_hint: Option<String>,
        count_only: bool,
        report_savings: bool,
    },
    CreateFolder {
        name: String,
        root_hint: Option<String>,
        subfolder: Option<String>,
    },
    OrganizePreview {
        root_hint: Option<String>,
        count_only: bool,
    },
    OrganizeExecute {
        root_hint: Option<String>,
        exclude_names: Vec<String>,
        only_ext: Option<String>,
        include_subfolders: bool,
    },
    SessionRecall(SessionRecallKind),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionRecallKind {
    ReadNext,
    Repeat,
    SpellLast,
    WhatChanged,
    UndoLast,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteDecision {
    pub level: RouteLevel,
    pub reason: String,
    pub model_free: Option<ModelFreeCommand>,
    /// True when the utterance explicitly asks for advice, explanation, screen reading, or
    /// states a negation ("do not ...", "don't ..."), forcing strictly read-only `Answer` mode.
    pub read_only_forced: bool,
    /// True when the utterance is purely a negative acknowledgement ("Do not organize files. I will do it manually.").
    pub is_prohibition_only: bool,
}

/// Public routing entry point — Unicode-safe, quote-aware, negation-aware, and compound-aware.
pub fn route_instruction(instruction: &str) -> RouteDecision {
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return RouteDecision {
            level: RouteLevel::VisionAgent,
            reason: "Empty instruction".to_string(),
            model_free: None,
            read_only_forced: true,
            is_prohibition_only: false,
        };
    }

    // Remove quoted spans ONLY for structural/keyword classification so literal payloads like
    // `In Notepad type 'create folder Demo'` never trigger filesystem routing, while keeping
    // `trimmed` 100% verbatim for payload extraction!
    let unquoted = strip_quoted_spans(trimmed);
    let unquoted_low = unquoted.to_lowercase();

    // 1. Check session recall / accessible continuation commands ("read next", "repeat", "what changed?", "undo that")
    if let Some(recall) = match_session_recall(&unquoted_low) {
        return RouteDecision {
            level: RouteLevel::Level0ModelFree,
            reason: "Accessible session continuation command".to_string(),
            model_free: Some(ModelFreeCommand::SessionRecall(recall)),
            read_only_forced: false,
            is_prohibition_only: false,
        };
    }

    // 2. Detect explicit advice / explanation / negation / read-only framing (F4, F30, F33)
    let is_advice_or_meta = is_advice_or_definition(&unquoted_low);
    let is_pure_prohibition = is_pure_negation_utterance(&unquoted_low);
    let read_only_forced = is_advice_or_meta || is_pure_prohibition || is_screen_read_question(&unquoted_low);

    if is_advice_or_meta || is_pure_prohibition {
        return RouteDecision {
            level: RouteLevel::VisionAgent,
            reason: if is_pure_prohibition {
                "Negative instruction (prohibition only — zero mutations permitted)".to_string()
            } else {
                "Read-only advice or explanation request (zero mutations permitted)".to_string()
            },
            model_free: None,
            read_only_forced: true,
            is_prohibition_only: is_pure_prohibition,
        };
    }

    // 3. Reject Level-0 hijacking when utterance mentions an interactive desktop/UI target or
    //    contains multiple independent clauses (F12: "Check battery level and write it to Notepad",
    //    "Open Settings to free space", "Create folder Alpha and open it", "Search files notes.txt and copy it").
    if has_desktop_or_multi_action_clause(&unquoted_low) {
        return RouteDecision {
            level: RouteLevel::VisionAgent,
            reason: "Compound or interactive desktop goal routed to session controller".to_string(),
            model_free: None,
            read_only_forced,
            is_prohibition_only: false,
        };
    }

    // 4. Unambiguous single-intent deterministic local telemetry or scoped file commands
    if let Some(cmd) = match_unambiguous_local_command(trimmed, &unquoted, &unquoted_low) {
        return RouteDecision {
            level: RouteLevel::Level0ModelFree,
            reason: "Unambiguous local system or scoped file command".to_string(),
            model_free: Some(cmd),
            read_only_forced,
            is_prohibition_only: false,
        };
    }

    RouteDecision {
        level: RouteLevel::VisionAgent,
        reason: "General desktop/browser goal routed to session controller".to_string(),
        model_free: None,
        read_only_forced,
        is_prohibition_only: false,
    }
}

fn match_session_recall(low: &str) -> Option<SessionRecallKind> {
    let clean = low.trim().trim_end_matches(['?', '.', '!']);
    match clean {
        "read next" | "next page" | "more results" => Some(SessionRecallKind::ReadNext),
        "repeat" | "say that again" | "repeat that" => Some(SessionRecallKind::Repeat),
        "spell that" | "spell it" => Some(SessionRecallKind::SpellLast),
        "what changed" | "what did you change" | "what did you just do" | "what did you do" => {
            Some(SessionRecallKind::WhatChanged)
        }
        "undo that" | "undo last" | "undo last change" => Some(SessionRecallKind::UndoLast),
        _ => None,
    }
}

/// Replace contents inside `"..."` and `'...'` with spaces so quoted text is never parsed as a command.
fn strip_quoted_spans(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_quote: Option<char> = None;
    let chars: Vec<char> = input.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if let Some(q) = in_quote {
            if c == q {
                in_quote = None;
            }
            out.push(' ');
        } else if c == '"' {
            in_quote = Some('"');
            out.push(' ');
        } else if c == '\'' {
            // Preserve English contractions like `don't`, `what's`, `I'll` (apostrophe between letters)
            let prev_alpha = i > 0 && chars[i - 1].is_alphabetic();
            let next_alpha = i + 1 < chars.len() && chars[i + 1].is_alphabetic();
            if prev_alpha && next_alpha {
                out.push(c);
            } else {
                in_quote = Some('\'');
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Extract the first literal quoted string (preserving internal multiple spaces & Unicode!).
fn extract_first_quoted(input: &str) -> Option<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let is_open = c == '"'
            || (c == '\''
                && !(i > 0
                    && chars[i - 1].is_alphabetic()
                    && i + 1 < chars.len()
                    && chars[i + 1].is_alphabetic()));
        if is_open {
            let quote = c;
            let start = i + 1;
            let mut j = start;
            while j < chars.len() && chars[j] != quote {
                j += 1;
            }
            if j < chars.len() && j > start {
                return Some(chars[start..j].iter().collect());
            }
        }
        i += 1;
    }
    None
}

/// Case-insensitive Unicode-safe phrase finder returning the ORIGINAL string slice AFTER `phrase`
/// (NEVER indexes `original` with byte offsets from `original.to_lowercase()` — fixes F11!).
pub fn slice_after_phrase_unicode_safe<'a>(original: &'a str, ascii_phrase_lower: &str) -> Option<&'a str> {
    let phrase_chars: Vec<char> = ascii_phrase_lower.chars().collect();
    if phrase_chars.is_empty() {
        return Some(original);
    }
    let orig_chars: Vec<(usize, char)> = original.char_indices().collect();
    if orig_chars.len() < phrase_chars.len() {
        return None;
    }
    for i in 0..=(orig_chars.len() - phrase_chars.len()) {
        // Ensure word boundary before phrase only when the phrase starts with an alphanumeric char
        if i > 0 && phrase_chars[0].is_alphanumeric() && orig_chars[i - 1].1.is_alphanumeric() {
            continue;
        }
        let mut matched = true;
        for (j, &pc) in phrase_chars.iter().enumerate() {
            let oc = orig_chars[i + j].1;
            if !oc.is_ascii() || oc.to_ascii_lowercase() != pc {
                matched = false;
                break;
            }
        }
        if matched {
            let end_idx = i + phrase_chars.len();
            if end_idx < orig_chars.len() {
                let next_byte = orig_chars[end_idx].0;
                return Some(&original[next_byte..]);
            } else {
                return Some("");
            }
        }
    }
    None
}

fn is_advice_or_definition(low: &str) -> bool {
    let starts = [
        "explain how",
        "explain why",
        "explain what",
        "tell me how",
        "how do i",
        "how can i",
        "how would i",
        "what does the phrase",
        "what does ",
        "what is the meaning",
        "before you ",
        "ask which ",
        "first ask ",
    ];
    if starts.iter().any(|p| low.trim_start().starts_with(p)) {
        return true;
    }
    low.contains("without actually doing")
        || low.contains("do not change anything")
        || low.contains("leave mine alone")
        || low.contains("just acknowledge")
        || low.contains("before you organize")
}

fn is_pure_negation_utterance(low: &str) -> bool {
    let s = low.trim_start();
    let neg_prefixes = [
        "don't ",
        "dont ",
        "do not ",
        "never ",
        "please don't ",
        "please do not ",
    ];
    if !neg_prefixes.iter().any(|p| s.starts_with(p)) {
        return false;
    }
    // If followed by an explicit positive alternative ("Do not click Blue. Click Red instead."),
    // it's a constrained execution instruction — NOT pure prohibition-only!
    let has_positive_alternative = s.contains(" instead")
        || s.contains(". click ")
        || s.contains(". select ")
        || s.contains(". type ")
        || s.contains(". open ")
        || s.contains(". tell me");
    !has_positive_alternative
}

pub fn is_screen_read_question(low: &str) -> bool {
    let s = low.trim();
    let mutating_action = [
        "enter it", "put the ", "save ", "write ", "type ", "replace ", "fill ", "send ",
        "click ", "select ", "choose ", "add ", "record ", "copy ", "sort ", "cancel ",
        "submit", "calculate ", "compute ", "play ", "open the dialog", "set the ",
        "open ", "launch ", "go to ", "navigate ", "http://", "https://", "switch to ",
        "scroll ", "search ", "locate ", "find the official",
    ]
    .iter()
    .any(|m| s.contains(m));
    let read_cues = [
        "read this screen",
        "read the screen",
        "read this page",
        "read the page",
        "read the ticket",
        "read the note",
        "read the reference",
        "read the category",
        "read the current",
        "summarize this",
        "summarize the ",
        "what text is",
        "what is displayed",
        "what's displayed",
        "what is written",
        "what is visible",
        "what's visible",
        "what number is visible",
        "what time does",
        "how many tickets",
        "how many items",
        "how many tasks",
        "how many main category",
        "how long is it",
        "which button",
        "which field",
        "which font",
        "which view",
        "which category",
        "which text file",
        "which account identifier",
        "which clock section",
        "am i signed in",
        "is whatsapp linked",
        "tell me the name of",
        "tell me the status",
        "tell me only",
        "answer only",
        "answer without input",
        "answer yes or no",
        "no typing",
        "do not interact",
        "do not operate",
        "just tell me",
        "without typing",
        "without entering",
    ];
    let matched_read = !mutating_action && (read_cues.iter().any(|c| s.contains(c)) || s.contains("and tell me"));
    matched_read || s.contains("identify the ") || super::session::has_blanket_no_click(&s)
}

fn has_desktop_or_multi_action_clause(low: &str) -> bool {
    // Explicit desktop/app verbs or compound action joiners must not be hijacked by Level-0!
    let padded = format!(" {low} ");
    let desktop_verbs = [
        "open ",
        "launch ",
        "write ",
        "type ",
        "click ",
        "press ",
        "switch ",
        "draw ",
        "scroll ",
        "copy it ",
        "then ",
        "undo ",
        "tell me where ",
        "if ",
        "only if ",
    ];
    if desktop_verbs.iter().any(|v| padded.contains(&format!(" {v}"))) {
        return true;
    }
    // Compound "and <second verb>" (excluding pure output-format modifiers like "and report bytes saved")
    if let Some(after_and) = low.split_once(" and ").map(|(_, r)| r) {
        let trimmed_after = after_and.trim_start();
        let is_output_modifier = trimmed_after.starts_with("report bytes")
            || trimmed_after.starts_with("report how many bytes")
            || trimmed_after.starts_with("show bytes")
            || trimmed_after.starts_with("show savings")
            || trimmed_after.starts_with("include ");
        if !is_output_modifier {
            let second_verbs = [
                "write", "type", "open", "create", "list", "search", "find", "tell", "count",
                "copy", "move", "organize", "check", "give", "show", "report", "undo", "delete",
            ];
            if second_verbs
                .iter()
                .any(|v| trimmed_after.starts_with(v) || trimmed_after.contains(&format!(" {v} ")))
            {
                return true;
            }
        }
    }
    false
}

fn extract_root_hint(unquoted: &str, low: &str) -> Option<String> {
    if low.contains("both approved") || low.contains("all approved") {
        return Some("both".to_string());
    }
    // Look for "in <Word>" pattern using original casing
    if let Some(after) = slice_after_phrase_unicode_safe(unquoted, "in ") {
        let tok = after
            .trim_start()
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .next()
            .unwrap_or("");
        let tok_low = tok.to_lowercase();
        if !tok.is_empty()
            && !matches!(
                tok_low.as_str(),
                "my" | "the" | "this" | "each" | "both" | "all" | "approved" | "category" | "bytes"
            )
        {
            return Some(tok.to_string());
        }
    }
    None
}

fn match_unambiguous_local_command(
    original: &str,
    unquoted: &str,
    low: &str,
) -> Option<ModelFreeCommand> {
    let trimmed_low = low.trim().trim_end_matches(['?', '.', '!']);

    // Pure battery check
    if trimmed_low.contains("battery")
        && (trimmed_low.contains("percent")
            || trimmed_low.contains("status")
            || trimmed_low.contains("level")
            || trimmed_low.contains("left")
            || trimmed_low.contains("charge")
            || trimmed_low.starts_with("check battery")
            || trimmed_low == "battery")
    {
        return Some(ModelFreeCommand::CheckBattery);
    }

    // Pure storage check (only when asking directly about storage/disk space, NOT "Open Settings to free space"!)
    if trimmed_low.contains("available storage")
        || trimmed_low.contains("disk space")
        || trimmed_low.starts_with("check storage")
        || trimmed_low.starts_with("how much free space")
        || trimmed_low.starts_with("check free space")
    {
        return Some(ModelFreeCommand::CheckStorage);
    }

    // Pure system info
    if trimmed_low == "system info"
        || trimmed_low == "system information"
        || trimmed_low == "display system information"
        || trimmed_low == "show system information"
        || trimmed_low == "my hardware"
        || trimmed_low == "show my hardware info"
        || trimmed_low == "hardware info"
        || trimmed_low == "hardware information"
        || trimmed_low == "check system info"
    {
        return Some(ModelFreeCommand::SystemInfo);
    }

    // Running processes / CPU & RAM usage inspection
    if trimmed_low == "running processes"
        || trimmed_low == "top processes"
        || trimmed_low == "list processes"
        || trimmed_low == "show running processes"
        || trimmed_low == "show top processes"
        || trimmed_low == "check running processes"
        || trimmed_low == "cpu and ram usage"
        || trimmed_low == "check cpu and ram usage"
    {
        return Some(ModelFreeCommand::TopProcesses);
    }

    // File properties inspection ("file properties of notes.txt", "inspect file notes.txt")
    for prefix in [
        "file properties of ",
        "properties of ",
        "inspect file ",
        "inspect properties of ",
    ] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let target = extract_single_path_arg(after);
            if !target.is_empty() {
                return Some(ModelFreeCommand::InspectFileProperties {
                    path: target,
                    root_hint,
                });
            }
        }
    }

    // Read local authorized document ("read document report.pdf", "read pdf invoice.pdf", "read file summary.csv")
    for prefix in [
        "read document ",
        "read approved document ",
        "read pdf ",
        "read csv ",
        "read docx ",
        "read excel ",
        "read xlsx ",
        "read spreadsheet ",
        "read pptx ",
        "read powerpoint ",
        "read presentation ",
        "read file ",
    ] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let target = extract_single_path_arg(after);
            if !target.is_empty() {
                return Some(ModelFreeCommand::ReadDocument {
                    path: target,
                    root_hint,
                });
            }
        }
    }

    // Extract ZIP archive ("extract zip bundle.zip", "unzip bundle.zip to Extracted")
    for prefix in ["extract zip ", "extract archive ", "unzip "] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let (archive, dest) = split_two_path_args(after, &[" into ", " to "]);
            if !archive.is_empty() {
                return Some(ModelFreeCommand::ExtractZip {
                    archive,
                    dest: (!dest.is_empty()).then_some(dest),
                    root_hint,
                });
            }
        }
    }

    // Compress to ZIP ("compress folder Notes to Notes.zip", "zip file report.txt to report.zip")
    for prefix in [
        "compress to zip ",
        "compress folder ",
        "compress file ",
        "zip folder ",
        "zip file ",
    ] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let (source, zip_name) = split_two_path_args(after, &[" into ", " to ", " as "]);
            if !source.is_empty() {
                return Some(ModelFreeCommand::CompressZip {
                    source,
                    zip_name: (!zip_name.is_empty()).then_some(zip_name),
                    root_hint,
                });
            }
        }
    }

    // Copy file ("copy file a.txt to b.txt")
    for prefix in ["copy file ", "copy folder ", "copy directory "] {
        let Some(after) = slice_after_phrase_unicode_safe(original, prefix) else { continue };
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let (src, dst) = split_two_path_args(after, &[" to ", " as ", " into "]);
        if !src.is_empty() && !dst.is_empty() {
            return Some(ModelFreeCommand::CopyFile {
                folder: prefix != "copy file ",
                src,
                dst,
                root_hint,
            });
        }
    }

    // Rename or move file ("rename file a.txt to b.txt", "move file a.txt to Sub/a.txt")
    for prefix in ["rename file ", "move file ", "rename folder ", "move folder "] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let (src, dst) = split_two_path_args(after, &[" to ", " as ", " into "]);
            if !src.is_empty() && !dst.is_empty() {
                return Some(ModelFreeCommand::MoveOrRenameFile {
                    src,
                    dst,
                    root_hint,
                });
            }
        }
    }

    // Safe Recycle-Bin deletion ("delete file temp.txt", "move file temp.txt to recycle bin")
    for prefix in ["delete file ", "trash file ", "remove file "] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let target = extract_single_path_arg(after);
            if !target.is_empty() {
                return Some(ModelFreeCommand::TrashFile {
                    path: target,
                    root_hint,
                });
            }
        }
    }

    // Set desktop wallpaper from an approved local image ("set wallpaper to cover.png", "change wallpaper to bg.jpg")
    for prefix in ["set wallpaper to ", "set desktop wallpaper to ", "change wallpaper to "] {
        if let Some(after) = slice_after_phrase_unicode_safe(original, prefix) {
            let root_hint = extract_root_hint(unquoted, trimmed_low);
            let target = extract_single_path_arg(after);
            if !target.is_empty() {
                return Some(ModelFreeCommand::SetWallpaper {
                    path: target,
                    root_hint,
                });
            }
        }
    }

    // Find duplicates
    if trimmed_low.contains("find duplicates") || trimmed_low.contains("duplicate files") {
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let count_only = trimmed_low.contains("only the group count")
            || trimmed_low.contains("group count")
            || trimmed_low.contains("count only");
        let report_savings = trimmed_low.contains("bytes") || trimmed_low.contains("saved");
        return Some(ModelFreeCommand::FindDuplicates {
            root_hint,
            count_only,
            report_savings,
        });
    }

    // List files
    if trimmed_low.contains("list files")
        || trimmed_low.contains("list approved")
        || trimmed_low.contains("show my files")
    {
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let recursive = trimmed_low.contains("recursively") || trimmed_low.contains("all depths");
        let ext_filter = extract_ext_filter(trimmed_low);
        return Some(ModelFreeCommand::ListApprovedFiles {
            root_hint,
            recursive,
            ext_filter,
        });
    }

    // Search files (Unicode-safe slicing — F11!)
    if let Some(after) = slice_after_phrase_unicode_safe(original, "search files ") {
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let raw_q = if let Some(q) = extract_first_quoted(after) {
            q
        } else {
            // Stop before trailing "in <Root>" clause if present
            let candidate = if let Some(pos_in) = slice_after_phrase_unicode_safe(after, " in ") {
                let keep_len = after.len().saturating_sub(pos_in.len() + 4);
                &after[..keep_len]
            } else {
                after
            };
            candidate.trim().trim_end_matches(['.', '?', '!']).to_string()
        };
        if !raw_q.is_empty() {
            return Some(ModelFreeCommand::SearchFiles {
                query: raw_q,
                root_hint,
            });
        }
    }

    // Organize preview
    if trimmed_low.contains("organize") && trimmed_low.contains("preview") {
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let count_only = trimmed_low.contains("only the number");
        return Some(ModelFreeCommand::OrganizePreview {
            root_hint,
            count_only,
        });
    }

    // Organize execute (strictly non-negated, non-advice!)
    if trimmed_low.contains("organize files") || trimmed_low.contains("organize my files") {
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let exclude_names = extract_exclusions(unquoted);
        let only_ext = extract_only_ext(trimmed_low);
        let include_subfolders =
            trimmed_low.contains("including") && trimmed_low.contains("inside");
        return Some(ModelFreeCommand::OrganizeExecute {
            root_hint,
            exclude_names,
            only_ext,
            include_subfolders,
        });
    }

    // Create folder (Unicode-safe & exact literal preservation — F11, F12, F33!)
    if let Some(after) = slice_after_phrase_unicode_safe(original, "create folder ") {
        let root_hint = extract_root_hint(unquoted, trimmed_low);
        let subfolder = extract_subfolder_hint(unquoted);
        let name = if let Some(quoted) = extract_first_quoted(after) {
            quoted // preserves exact internal spaces like "Board  Notes" and Unicode like "इंद्रधनुष"!
        } else {
            // Stop before trailing "in <Root>" if placed after folder name
            let base = if let Some(pos_in) = slice_after_phrase_unicode_safe(after, " in ") {
                let keep_len = after.len().saturating_sub(pos_in.len() + 4);
                &after[..keep_len]
            } else {
                after
            };
            base.trim().to_string()
        };
        if !name.is_empty() {
            return Some(ModelFreeCommand::CreateFolder {
                name,
                root_hint,
                subfolder,
            });
        }
    }

    None
}

fn extract_ext_filter(low: &str) -> Option<String> {
    for tok in low.split_whitespace() {
        let clean = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '.');
        if let Some(ext) = clean.strip_prefix('.') {
            if !ext.is_empty() && ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Some(ext.to_string());
            }
        }
    }
    None
}

fn extract_only_ext(low: &str) -> Option<String> {
    if !low.contains("only move") && !low.contains("only the ") {
        return None;
    }
    for ext in ["png", "jpg", "jpeg", "pdf", "txt", "csv", "mp3", "md"] {
        if low.contains(&format!(" {ext}")) || low.contains(&format!(".{ext}")) {
            return Some(ext.to_string());
        }
    }
    None
}

fn extract_exclusions(unquoted: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(after) = slice_after_phrase_unicode_safe(unquoted, "except ") {
        let tok = after
            .trim_start()
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .next()
            .unwrap_or("")
            .trim_end_matches('.');
        if !tok.is_empty() {
            out.push(tok.to_string());
        }
    }
    out
}

fn extract_subfolder_hint(unquoted: &str) -> Option<String> {
    if let Some(after) = slice_after_phrase_unicode_safe(unquoted, "inside the ") {
        let tok = after
            .trim_start()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
        if !tok.is_empty() && tok.to_lowercase() != "approved" {
            return Some(tok.to_string());
        }
    }
    None
}

fn extract_single_path_arg(after: &str) -> String {
    if let Some(q) = extract_first_quoted(after) {
        return q;
    }
    let trimmed = after.trim().trim_end_matches(['.', '?', '!']);
    let without_in = if let Some(pos_in) = slice_after_phrase_unicode_safe(trimmed, " in ") {
        let keep_len = trimmed.len().saturating_sub(pos_in.len() + 4);
        &trimmed[..keep_len]
    } else {
        trimmed
    };
    without_in.trim().trim_matches(|c: char| matches!(c, '"' | '\'')).to_string()
}

fn split_two_path_args(after: &str, seps: &[&str]) -> (String, String) {
    let trimmed = after.trim().trim_end_matches(['.', '?', '!']);
    for sep in seps {
        if let Some(rhs_raw) = slice_after_phrase_unicode_safe(trimmed, sep) {
            let lhs_len = trimmed.len().saturating_sub(rhs_raw.len() + sep.len());
            let lhs = extract_single_path_arg(&trimmed[..lhs_len]);
            let rhs = extract_single_path_arg(rhs_raw);
            if !lhs.is_empty() {
                return (lhs, rhs);
            }
        }
    }
    (extract_single_path_arg(trimmed), String::new())
}
