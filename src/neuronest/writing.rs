//! General-Purpose Writing Destination Selection, Control Semantic Compatibility,
//! Outline-Driven Long-Form Content Generation, and Independent Anti-Filler Validation.
//!
//! Strictly 100% generic: zero hardcoded application or website scripts. Resolves named
//! applications dynamically against `AppCatalog` and evaluates control roles/labels from
//! live UI Automation and DOM metadata.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agent::strip_think_blocks;
use super::apps::{AppCatalog, AppResolution};
use super::dispatcher::TargetIdentity;

/// Where the user intends generated or dictated text to go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WritingDestination {
    /// Display the answer/composition directly inside Neuro's reply panel.
    InlineNeuroReply,
    /// Open/focus a specifically named installed desktop application (e.g. Notepad, Word, DraftPad).
    NamedApp { app_name: String },
    /// Write to a specifically named file path inside an approved folder.
    NamedFile { path_hint: String },
    /// Explicitly requested writing into the currently open document/editor (still requires
    /// verified `DocumentEditor` control compatibility — never a search bar!).
    ActiveDocument,
    /// No destination was specified by the user -> MUST fail closed and ask instead of
    /// assuming the current foreground window or focused editable control is appropriate.
    Unspecified,
}

/// Requested length unit for long-form writing, measured honestly rather than faked with filler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LengthUnit {
    NewlineLines,
    Sentences,
    Paragraphs,
    Words,
}

impl LengthUnit {
    pub fn label(&self) -> &'static str {
        match self {
            LengthUnit::NewlineLines => "lines",
            LengthUnit::Sentences => "sentences",
            LengthUnit::Paragraphs => "paragraphs",
            LengthUnit::Words => "words",
        }
    }
}

/// Distinguishes original substantive writing from explicit repeated-line / template requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ContentMode {
    /// Original substantive content (essay, article, report, story, letter, notes, summary).
    /// `repeat_lines` and placeholder repetition are STRICTLY FORBIDDEN!
    OriginalLongForm {
        topic: String,
        style_kind: String,
        requested_count: Option<usize>,
        unit: LengthUnit,
    },
    /// Explicit user request to repeat a literal string or generate numbered test lines
    /// (e.g. `"write 1000 numbered lines with text 'Line {n}: ...'"`, `"repeat hello 50 times"`).
    ExplicitRepetition {
        count: usize,
        template_hint: Option<String>,
    },
}

/// Complete persistent specification for a writing/composition task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritingSpec {
    pub destination: WritingDestination,
    pub content_mode: ContentMode,
    /// Whether the user explicitly clarified or defined the line unit (or count is small enough
    /// that newline-separated substantive lines are unambiguous).
    pub unit_confirmed: bool,
}

/// Generic semantic role classification for any Windows UIA or Browser DOM editable control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSemanticKind {
    SearchOrFilter,
    AddressBar,
    MessageComposer,
    DocumentEditor,
    GenericFormInput,
}

/// Honest quantitative & anti-filler quality metrics for any generated text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentMetrics {
    pub non_empty_lines: usize,
    pub unique_lines: usize,
    pub words: usize,
    pub sentences: usize,
    pub paragraphs: usize,
    pub unique_line_ratio: f32,
    pub max_consecutive_repeats: usize,
    pub duplicate_trigram_ratio: f32,
    pub placeholder_hits: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContentQualityVerdict {
    Valid(ContentMetrics),
    RejectedFiller {
        reason: String,
        metrics: ContentMetrics,
    },
}

/// Tracks generated content separately from content actually written into a destination,
/// enabling safe partial reporting and interruption recovery without duplication.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LongFormProgress {
    pub outline_sections: Vec<String>,
    pub generated_sections: Vec<(String, String)>,
    pub written_section_count: usize,
    pub generated_lines: usize,
    pub written_lines: usize,
    pub generated_words: usize,
    pub written_words: usize,
    pub requested_count: Option<usize>,
    pub unit: Option<LengthUnit>,
    pub destination_label: String,
}

impl LongFormProgress {
    pub fn record_generated(&mut self, heading: String, body: String) {
        let m = measure_content_metrics(&body);
        self.generated_lines += m.non_empty_lines;
        self.generated_words += m.words;
        self.generated_sections.push((heading, body));
    }

    pub fn record_written_section(&mut self, body: &str) {
        let m = measure_content_metrics(body);
        self.written_section_count += 1;
        self.written_lines += m.non_empty_lines;
        self.written_words += m.words;
    }

    pub fn meets_requested_target(&self) -> bool {
        let Some(req) = self.requested_count else {
            return !self.outline_sections.is_empty()
                && self.written_section_count >= self.outline_sections.len();
        };
        let actual = match self.unit.unwrap_or(LengthUnit::NewlineLines) {
            LengthUnit::NewlineLines => self.written_lines.max(self.generated_lines),
            LengthUnit::Words => self.written_words.max(self.generated_words),
            LengthUnit::Paragraphs => self
                .generated_sections
                .iter()
                .map(|(_, b)| measure_content_metrics(b).paragraphs)
                .sum(),
            LengthUnit::Sentences => self
                .generated_sections
                .iter()
                .map(|(_, b)| measure_content_metrics(b).sentences)
                .sum(),
        };
        // Allow a tight 90% threshold for prose targets (e.g. "20 lines" -> >=18 substantive lines)
        actual * 10 >= req * 9
    }
}

/// Detect whether an instruction is a writing/composition request and build its `WritingSpec`.
/// Returns `None` for non-writing instructions (e.g. app launch, search, messaging, playback).
pub fn analyze_writing_request(
    instruction: &str,
    apps: &AppCatalog,
    explicit_app: Option<&str>,
) -> Option<WritingSpec> {
    let trimmed = instruction.trim();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_lowercase();
    let padded = format!(" {low} ");

    // Do NOT hijack messaging requests ("send hi to Ganesh", "message Alice")
    let is_messaging_cue = (padded.contains(" send ") || padded.contains(" dm ") || padded.contains(" reply "))
        && padded.contains(" to ")
        && !padded.contains(" save to ")
        && !padded.contains(" write to ");
    if is_messaging_cue {
        return None;
    }

    // 1. Check explicit repetition / numbered test-line request FIRST
    let parsed_count = parse_requested_length(&low);
    let is_explicit_repeat = looks_like_explicit_repetition_request(&low);
    if is_explicit_repeat {
        if let Some((count, LengthUnit::NewlineLines)) = parsed_count {
            if count >= 2 {
                let destination = resolve_writing_destination(trimmed, apps, explicit_app);
                let template_hint = extract_quoted_snippet(trimmed);
                return Some(WritingSpec {
                    destination,
                    content_mode: ContentMode::ExplicitRepetition {
                        count: count.min(5000),
                        template_hint,
                    },
                    unit_confirmed: true,
                });
            }
        }
    }

    // 2. Check original long-form / substantive composition request
    let long_form_nouns = [
        "essay",
        "article",
        "report",
        "story",
        "biography",
        "speech",
        "composition",
        "blog post",
        "blog",
        "summary",
        "overview",
        "guide",
        "poem",
        "paragraph",
        "paragraphs",
        "letter",
        "document",
        "notes on",
        "paper on",
        "research on",
    ];
    let has_write_verb = padded.contains(" write ")
        || padded.contains(" compose ")
        || padded.contains(" draft ")
        || padded.contains(" generate ")
        || padded.contains(" create ");
    let matched_style = long_form_nouns
        .iter()
        .find(|n| padded.contains(&format!(" {n} ")) || low.ends_with(&format!(" {n}")) || low.starts_with(&format!("{n} ")))
        .copied();

    let is_long_line_request = parsed_count
        .map(|(n, unit)| match unit {
            LengthUnit::NewlineLines | LengthUnit::Sentences => n >= 10,
            LengthUnit::Paragraphs => n >= 2,
            LengthUnit::Words => n >= 80,
        })
        .unwrap_or(false);

    if !has_write_verb || (matched_style.is_none() && !is_long_line_request) {
        return None;
    }

    // Guard: short literal typing commands like `write "hello world"` or `write hello` (no essay/report/large count)
    if matched_style.is_none() && extract_quoted_snippet(trimmed).is_some() && !is_long_line_request {
        return None;
    }

    let destination = resolve_writing_destination(trimmed, apps, explicit_app);
    let (requested_count, unit) = parsed_count
        .map(|(n, u)| (Some(n), u))
        .unwrap_or((None, LengthUnit::Paragraphs));
    let topic = extract_writing_topic(trimmed);
    let style_kind = matched_style.unwrap_or("document").to_string();

    // If user answered a clarification checkpoint mentioning a unit or destination, treat unit as confirmed
    let resumed_answer = low.contains("(user answered '");
    let unit_explicit = resumed_answer
        || low.contains("newline")
        || low.contains("sentence")
        || low.contains("paragraph")
        || low.contains("word")
        || requested_count.map(|n| n < 100).unwrap_or(true);

    Some(WritingSpec {
        destination,
        content_mode: ContentMode::OriginalLongForm {
            topic,
            style_kind,
            requested_count,
            unit,
        },
        unit_confirmed: unit_explicit,
    })
}

/// Returns true ONLY when the user explicitly asks to repeat text or produce numbered/test lines.
/// Never returns true for an original essay, article, story, report, or substantive writing request!
pub fn looks_like_explicit_repetition_request(low: &str) -> bool {
    let original_cues = [
        "essay",
        "article",
        "story",
        "report",
        "biography",
        "speech",
        "composition",
        "poem",
        "summary",
        "guide",
        "history",
        "about ",
        " on ",
    ];
    let repeat_cues = [
        "numbered line",
        "numbered lines",
        "repeat ",
        "repeated line",
        "repeated lines",
        "with text ",
        "bulk writing test",
        "test lines",
        "test rows",
        "{n}",
        "{i}",
        "same line",
        "times",
    ];
    let has_repeat = repeat_cues.iter().any(|c| low.contains(c));
    if !has_repeat {
        return false;
    }
    // Even if `" on "` appears inside `"write 1000 numbered lines on notepad"`, explicit `"numbered lines"`
    // or `"{n}"` or `"repeat "` without `"essay"/"article"/"story"/"report"` is genuine repetition.
    let strongly_original = ["essay", "article", "story", "report", "biography", "composition", "speech"]
        .iter()
        .any(|c| low.contains(c));
    if strongly_original {
        return false;
    }
    let _ = original_cues;
    true
}

/// Parse requested numeric length with support for comma-formatted numbers (`1,000`, `2,000`)
/// and hyphenated modifiers (`1,000-line`, `2,000-line`, `500-word`, `10-paragraph`).
pub fn parse_requested_length(low: &str) -> Option<(usize, LengthUnit)> {
    // Normalize commas inside numbers (`1,000` -> `1000`, `2,500` -> `2500`) and hyphens (`1000-line` -> `1000 line`)
    let mut normalized = String::with_capacity(low.len());
    let chars: Vec<char> = low.chars().collect();
    for i in 0..chars.len() {
        let c = chars[i];
        if c == ','
            && i > 0
            && i + 1 < chars.len()
            && chars[i - 1].is_ascii_digit()
            && chars[i + 1].is_ascii_digit()
        {
            continue;
        }
        if c == '-' || c == '–' || c == '—' {
            normalized.push(' ');
        } else {
            normalized.push(c);
        }
    }

    let tokens: Vec<&str> = normalized
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();

    for i in 0..tokens.len() {
        if let Ok(n) = tokens[i].parse::<usize>() {
            if n == 0 || n > 100_000 {
                continue;
            }
            let end = (i + 4).min(tokens.len());
            for tok in &tokens[i + 1..end] {
                match *tok {
                    "line" | "lines" | "row" | "rows" => {
                        return Some((n, LengthUnit::NewlineLines));
                    }
                    "sentence" | "sentences" => return Some((n, LengthUnit::Sentences)),
                    "paragraph" | "paragraphs" => return Some((n, LengthUnit::Paragraphs)),
                    "word" | "words" => return Some((n, LengthUnit::Words)),
                    _ => {}
                }
            }
        }
    }
    None
}

/// Resolve the intended writing destination strictly from the user's explicit instruction
/// (or resumed clarification answer) and dynamic `AppCatalog`. Never assumes an arbitrary
/// unrelated foreground window is a valid writing destination!
pub fn resolve_writing_destination(
    instruction: &str,
    apps: &AppCatalog,
    explicit_app: Option<&str>,
) -> WritingDestination {
    let low = instruction.to_lowercase();

    // Check resumed clarification tail first so user's answer takes priority!
    let answer_tail = if let Some(pos) = instruction.rfind("': ") {
        if instruction.ends_with(')') && instruction[..pos].contains("(User answered '") {
            Some(instruction[pos + 3..instruction.len() - 1].trim())
        } else {
            None
        }
    } else {
        None
    };

    if let Some(ans) = answer_tail {
        let ans_low = ans.to_lowercase();
        if ans_low.contains("neuro")
            || ans_low.contains("here")
            || ans_low.contains("chat")
            || ans_low.contains("reply")
            || ans_low.contains("show it")
            || ans_low.contains("inline")
        {
            return WritingDestination::InlineNeuroReply;
        }
        if ans_low.contains("current document")
            || ans_low.contains("open document")
            || ans_low.contains("this document")
            || ans_low.contains("active editor")
        {
            return WritingDestination::ActiveDocument;
        }
        // Try resolving any named installed app in the user's answer dynamically via AppCatalog
        for word in ans.split(|c: char| !c.is_alphanumeric() && c != ' ') {
            let cand = word.trim();
            if cand.len() >= 3 {
                if let AppResolution::Exact(app) = apps.resolve_with_confidence(cand) {
                    return WritingDestination::NamedApp { app_name: app.name };
                }
            }
        }
        for tok in ans.split_whitespace() {
            let clean = tok.trim_matches(|c: char| !c.is_alphanumeric());
            if clean.len() >= 3 {
                if let AppResolution::Exact(app) = apps.resolve_with_confidence(clean) {
                    return WritingDestination::NamedApp { app_name: app.name };
                }
            }
        }
    }

    // 1. Explicit file path / filename (`.txt`, `.md`, `.docx`, `save to ...`)
    for tok in instruction.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | '"' | '\'' | '(' | ')'));
        let cl = clean.to_lowercase();
        if (cl.ends_with(".txt") || cl.ends_with(".md") || cl.ends_with(".rtf")) && cl.len() >= 5 {
            return WritingDestination::NamedFile {
                path_hint: clean.to_string(),
            };
        }
    }

    // 2. Explicit inline Neuro reply cues ("show me here", "reply here", "in neuro", "in chat")
    if low.contains("in neuro")
        || low.contains("inside neuro")
        || low.contains("reply here")
        || low.contains("show it here")
        || low.contains("in this chat")
        || low.contains("answer here")
    {
        return WritingDestination::InlineNeuroReply;
    }

    // 3. Explicitly named installed application (from `AppCatalog` — zero hardcoded app list!)
    if let Some(app) = explicit_app {
        return WritingDestination::NamedApp {
            app_name: app.to_string(),
        };
    }

    // 4. Explicit active document reference ("in this document", "into the open document", "in the current editor")
    if low.contains("in this document")
        || low.contains("into this document")
        || low.contains("in the open document")
        || low.contains("into the open document")
        || low.contains("in the current document")
        || low.contains("in the active editor")
        || low.contains("in this editor")
    {
        return WritingDestination::ActiveDocument;
    }

    // 5. Destination was NOT specified -> fail closed!
    WritingDestination::Unspecified
}

/// Build a concise clarification question when a writing task lacks a destination (and optionally
/// clarify line-unit expectations for very large line counts like 1,000 or 2,000 lines).
pub fn build_writing_destination_question(spec: &WritingSpec) -> Option<String> {
    if spec.destination != WritingDestination::Unspecified {
        return None;
    }
    match &spec.content_mode {
        ContentMode::OriginalLongForm {
            topic,
            style_kind,
            requested_count,
            unit,
        } => {
            let subject_phrase = if topic.is_empty() {
                format!("your {style_kind}")
            } else {
                format!("your {style_kind} on {topic}")
            };
            let unit_note = match (*requested_count, *unit, spec.unit_confirmed) {
                (Some(n), LengthUnit::NewlineLines, false) if n >= 100 => format!(
                    " Also, because {n} substantive lines is very long, please confirm whether you mean {n} newline-separated lines (generated in sections) or a shorter multi-section {style_kind}."
                ),
                _ => String::new(),
            };
            Some(format!(
                "Where should I write {subject_phrase} — show it inside Neuro, or open a new document in an editor (such as Notepad)?{unit_note}"
            ))
        }
        ContentMode::ExplicitRepetition { count, .. } => Some(format!(
            "Where should I write the {count} repeated lines — inside a new document (such as Notepad), or show a preview inside Neuro?"
        )),
    }
}

/// Classify a live UIA or Browser DOM control into a generic semantic role.
/// Works across unfamiliar Windows apps and websites using standard accessibility & DOM cues.
pub fn classify_control_semantics(
    control_role: Option<&str>,
    control_name: Option<&str>,
    window_title: &str,
    process_name: &str,
) -> ControlSemanticKind {
    let role = control_role.unwrap_or("").trim().to_lowercase();
    let name = control_name.unwrap_or("").trim().to_lowercase();
    let win = window_title.trim().to_lowercase();
    let proc_l = process_name.trim().to_lowercase();

    // 1. Address bar / omnibox (never a document editor or chat composer!)
    if name.contains("address and search")
        || name.contains("address bar")
        || name.contains("omnibox")
        || name.contains("location bar")
        || name == "url"
        || name.starts_with("url ")
        || name.contains("enter web address")
    {
        return ControlSemanticKind::AddressBar;
    }

    // 2. Search / Filter / Find / Contact-Search fields (CRITICAL: never write essays or message bodies here!)
    if role == "searchbox"
        || role == "search"
        || name == "search"
        || name.starts_with("search ")
        || name.contains("search or start")
        || name.contains("search chats")
        || name.contains("search contacts")
        || name.contains("search messages")
        || name.contains("search box")
        || name.contains("search input")
        || name.contains("search bar")
        || name.contains("search for")
        || name.contains("filter")
        || name.starts_with("find ")
        || name == "find"
        || name.contains("find a chat")
        || name.contains("lookup")
    {
        return ControlSemanticKind::SearchOrFilter;
    }

    // 3. Message composer / chat input (appropriate for Messaging, NOT for essays/documents!)
    if name.contains("type a message")
        || name.contains("write a message")
        || name.contains("message input")
        || name.contains("chat input")
        || name.contains("send a message")
        || name.starts_with("message ")
        || name == "message"
        || name.starts_with("reply to")
        || name == "reply"
    {
        return ControlSemanticKind::MessageComposer;
    }

    // 4. Document / multi-line text editor
    if role == "document"
        || role == "textarea"
        || role == "richedit"
        || name.contains("text editor")
        || name.contains("document editor")
        || name.contains("rich text")
        || name.contains("editor")
        || name.contains("body")
        || name.contains("notes")
        || proc_l.contains("notepad")
        || proc_l.contains("winword")
        || proc_l.contains("wordpad")
        || proc_l.contains("soffice")
        || win.contains("notepad")
        || win.contains("document")
        || win.contains("editor")
    {
        return ControlSemanticKind::DocumentEditor;
    }

    // If the window itself is clearly a chat/messaging window and the control isn't a DocumentEditor,
    // classify generic edit/textbox controls conservatively as MessageComposer (never DocumentEditor).
    if win.contains("chat")
        || win.contains("messenger")
        || win.contains("messages")
        || win.contains("whatsapp")
        || win.contains("telegram")
        || win.contains("discord")
        || win.contains("slack")
        || win.contains("teams")
    {
        return ControlSemanticKind::MessageComposer;
    }

    ControlSemanticKind::GenericFormInput
}

/// Independent pre-write compatibility gate enforced across native typing, UIA, CDP/DOM typing,
/// clipboard paste, and fast paths (Section 12).
///
/// Returns `Err(reason)` whenever the focused target control is incompatible with the write:
/// - NEVER writes an essay or substantial multi-line text into a `SearchOrFilter`, `AddressBar`,
///   or unrelated `MessageComposer`.
/// - NEVER writes a message payload into a `SearchOrFilter` or `AddressBar`.
pub fn validate_writing_target_compatibility(
    target: &TargetIdentity,
    text_to_write: &str,
    is_long_form_task: bool,
    is_messaging_task: bool,
    messaging_payload: Option<&str>,
    expected_app: Option<&str>,
) -> Result<ControlSemanticKind, String> {
    let sem = classify_control_semantics(
        target.control_role.as_deref(),
        target.control_name.as_deref(),
        &target.window_title,
        &target.process_name,
    );
    let line_count = text_to_write.lines().count();
    let is_substantial_write = is_long_form_task || line_count >= 4 || text_to_write.chars().count() >= 180;

    // 1. Substantial / long-form writes MUST NEVER land in search bars, address bars, or chat composers!
    if is_substantial_write {
        match sem {
            ControlSemanticKind::SearchOrFilter => {
                return Err(format!(
                    "Refused writing substantial text ({line_count} line(s)) into search/filter field '{}' in '{}' — select or open a valid document editor first.",
                    target.control_name.as_deref().unwrap_or("search"),
                    target.window_title
                ));
            }
            ControlSemanticKind::AddressBar => {
                return Err(format!(
                    "Refused writing document content into browser address bar '{}' — open a valid document destination first.",
                    target.control_name.as_deref().unwrap_or("address bar")
                ));
            }
            ControlSemanticKind::MessageComposer if !is_messaging_task => {
                return Err(format!(
                    "Refused writing document/essay content into unrelated messaging composer '{}' in '{}' — open the intended document editor instead.",
                    target.control_name.as_deref().unwrap_or("composer"),
                    target.window_title
                ));
            }
            _ => {}
        }
        // If a specific destination app was requested, require foreground window/process match!
        if let Some(app) = expected_app {
            if (!target.window_title.is_empty() || !target.process_name.is_empty())
                && !super::automation::window_matches_app_identity(
                    &target.process_name,
                    &target.window_title,
                    app,
                )
            {
                return Err(format!(
                    "Refused writing into unrelated window '{}' (proc='{}'); expected destination app '{app}'.",
                    target.window_title, target.process_name
                ));
            }
        }
    }

    // 2. Messaging payload MUST NEVER be typed into a search/filter box or address bar!
    //    (Typing a contact name into a search box to find the recipient IS allowed!)
    if is_messaging_task {
        if let Some(payload) = messaging_payload {
            let p_clean = payload.trim().to_lowercase();
            let t_clean = text_to_write.trim().to_lowercase();
            if !p_clean.is_empty()
                && t_clean == p_clean
                && matches!(
                    sem,
                    ControlSemanticKind::SearchOrFilter | ControlSemanticKind::AddressBar
                )
            {
                return Err(format!(
                    "Refused typing message payload into search/address field '{}' — select the conversation and focus the message composer first.",
                    target.control_name.as_deref().unwrap_or("search")
                ));
            }
        }
    }

    Ok(sem)
}

/// Measure exact content units & repetition/placeholder quality metrics.
pub fn measure_content_metrics(text: &str) -> ContentMetrics {
    let non_empty: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let non_empty_lines = non_empty.len();

    let mut normalized_seen: HashSet<String> = HashSet::new();
    let mut max_consec = 0usize;
    let mut cur_consec = 0usize;
    let mut prev_norm = String::new();
    let mut placeholder_hits = 0usize;

    for line in &non_empty {
        let norm = normalize_line_for_dedup(line);
        if !norm.is_empty() {
            normalized_seen.insert(norm.clone());
            if norm == prev_norm {
                cur_consec += 1;
                max_consec = max_consec.max(cur_consec);
            } else {
                cur_consec = 1;
                max_consec = max_consec.max(1);
                prev_norm = norm;
            }
        }
        if line_looks_like_placeholder_filler(line) {
            placeholder_hits += 1;
        }
    }

    let unique_lines = normalized_seen.len();
    let unique_line_ratio = if non_empty_lines == 0 {
        0.0
    } else {
        unique_lines as f32 / non_empty_lines as f32
    };

    // Word, sentence, and paragraph counts
    let words_vec: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let words = words_vec.len();

    let sentences = text
        .split(|c: char| matches!(c, '.' | '!' | '?'))
        .filter(|s| s.split_whitespace().count() >= 3)
        .count();

    let paragraphs = text
        .split("\n\n")
        .filter(|p| p.trim().split_whitespace().count() >= 4)
        .count()
        .max(usize::from(words >= 8));

    // Word 5-gram repetition ratio catches subtle multi-line copy-paste loops!
    let duplicate_trigram_ratio = if words_vec.len() >= 15 {
        let mut counts: HashMap<(&str, &str, &str, &str), usize> = HashMap::new();
        let total = words_vec.len() - 3;
        let mut dup_hits = 0usize;
        for win in words_vec.windows(4) {
            let key = (win[0].as_str(), win[1].as_str(), win[2].as_str(), win[3].as_str());
            let c = counts.entry(key).or_insert(0);
            *c += 1;
            if *c > 1 {
                dup_hits += 1;
            }
        }
        dup_hits as f32 / total as f32
    } else {
        0.0
    };

    ContentMetrics {
        non_empty_lines,
        unique_lines,
        words,
        sentences,
        paragraphs,
        unique_line_ratio,
        max_consecutive_repeats: max_consec,
        duplicate_trigram_ratio,
        placeholder_hits,
    }
}

/// Independently validate original generated content so placeholder/repetitive filler is ALWAYS
/// rejected before writing or marking a long-form writing task complete (Section 13).
pub fn validate_generated_content(
    text: &str,
    topic: &str,
    allow_explicit_repetition: bool,
) -> ContentQualityVerdict {
    let metrics = measure_content_metrics(text);
    if allow_explicit_repetition {
        if metrics.non_empty_lines == 0 {
            return ContentQualityVerdict::RejectedFiller {
                reason: "Generated output is empty.".to_string(),
                metrics,
            };
        }
        return ContentQualityVerdict::Valid(metrics);
    }

    if metrics.non_empty_lines == 0 || metrics.words < 12 {
        return ContentQualityVerdict::RejectedFiller {
            reason: format!(
                "Generated content is too short ({} words, {} non-empty lines) to be substantive.",
                metrics.words, metrics.non_empty_lines
            ),
            metrics,
        };
    }

    // Reject placeholder lines ("Line 1: ...", "TODO", "[insert ...]", "{n}", "Lorem ipsum")
    if metrics.placeholder_hits >= 2
        || (metrics.non_empty_lines > 0
            && (metrics.placeholder_hits as f32 / metrics.non_empty_lines as f32) >= 0.20)
    {
        return ContentQualityVerdict::RejectedFiller {
            reason: format!(
                "Rejected placeholder/template filler ({} placeholder line(s) out of {}).",
                metrics.placeholder_hits, metrics.non_empty_lines
            ),
            metrics,
        };
    }

    // Reject consecutive identical/near-identical lines (e.g. `repeat_lines` disguised with numbers!)
    if metrics.max_consecutive_repeats >= 3 {
        return ContentQualityVerdict::RejectedFiller {
            reason: format!(
                "Rejected degenerate repetitive filler ({} consecutive repeated lines).",
                metrics.max_consecutive_repeats
            ),
            metrics,
        };
    }

    // Reject low line-uniqueness ratio when multi-line output repeats the same lines
    if metrics.non_empty_lines >= 4 && metrics.unique_line_ratio < 0.72 {
        return ContentQualityVerdict::RejectedFiller {
            reason: format!(
                "Rejected repetitive output (only {}/{} unique lines = {:.0}%).",
                metrics.unique_lines,
                metrics.non_empty_lines,
                metrics.unique_line_ratio * 100.0
            ),
            metrics,
        };
    }

    // Reject high 4-gram repetition ratio (copy-pasted paragraphs/clauses)
    if metrics.words >= 40 && metrics.duplicate_trigram_ratio > 0.35 {
        return ContentQualityVerdict::RejectedFiller {
            reason: format!(
                "Rejected repetitive prose ({:.0}% repeated phrases).",
                metrics.duplicate_trigram_ratio * 100.0
            ),
            metrics,
        };
    }

    // Topic relevance check when a clear multi-char topic is present (pass empty topic for
    // interior sections whose heading/document context already anchors the subject, so natural
    // prose covering regional subtopics isn't falsely rejected for not repeating the title word!)
    let topic_keywords: Vec<String> = topic
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 4 && !matches!(*w, "essay" | "article" | "report" | "write" | "about" | "lines"))
        .map(str::to_string)
        .collect();
    if !topic_keywords.is_empty() {
        let body_low = text.to_lowercase();
        let any_topic_hit = topic_keywords.iter().any(|kw| body_low.contains(kw.as_str()));
        if !any_topic_hit {
            return ContentQualityVerdict::RejectedFiller {
                reason: format!(
                    "Generated content does not reference the requested subject ('{topic}')."
                ),
                metrics,
            };
        }
    }

    ContentQualityVerdict::Valid(metrics)
}

/// Remove any lines from `new_section` that duplicate already-accepted normalized lines in `prior_seen`,
/// updating `prior_seen` in place so multi-section generation & resume NEVER duplicate content.
pub fn deduplicate_section_against_prior(
    new_section: &str,
    prior_seen: &mut HashSet<String>,
) -> String {
    let mut kept = Vec::new();
    for raw_line in new_section.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !kept.last().map(|l: &String| l.is_empty()).unwrap_or(true) {
                kept.push(String::new());
            }
            continue;
        }
        let norm = normalize_line_for_dedup(trimmed);
        if norm.len() >= 12 {
            if !prior_seen.insert(norm) {
                continue;
            }
        }
        kept.push(trimmed.to_string());
    }
    kept.join("\n").trim().to_string()
}

/// Normalize a line by stripping leading numbers/bullets (`"1. "`, `"Line 42: "`, `"- "`) so
/// numbered clones like `"1. Karnataka is great"` / `"2. Karnataka is great"` are caught immediately!
fn normalize_line_for_dedup(line: &str) -> String {
    let low = line.trim().to_lowercase();
    let stripped = low
        .strip_prefix("line ")
        .or_else(|| low.strip_prefix("row "))
        .or_else(|| low.strip_prefix("item "))
        .unwrap_or(&low);
    let after_digits = stripped
        .trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ':' | ')' | '-' | '*' | '•' | ' '));
    after_digits
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn line_looks_like_placeholder_filler(line: &str) -> bool {
    let low = line.trim().to_lowercase();
    if low.is_empty() {
        return false;
    }
    low.contains("{n}")
        || low.contains("{i}")
        || low.contains("lorem ipsum")
        || low.contains("[insert ")
        || low.contains("placeholder")
        || low.contains("todo:")
        || low.contains("tbd")
        || low.contains("content goes here")
        || low.contains("repeat this line")
        || (low.starts_with("line ") && low.contains(':') && {
            let after_line = &low[5..];
            after_line
                .split(':')
                .next()
                .map(|n| n.trim().chars().all(|c| c.is_ascii_digit()))
                .unwrap_or(false)
        })
}

/// Static prompt for Step 1 of long-form generation: build a crisp thematic outline.
pub fn build_outline_prompt() -> &'static str {
    "You are NeuroNest's Long-Form Outline Planner.\n\
Given a writing topic and style, create a structured, distinct thematic outline of 4 to 8 sections.\n\
Output ONLY valid JSON: {\"sections\":[\"Section 1 Title\",\"Section 2 Title\",...]}\n\
Rules:\n\
1. Each section must cover a distinct angle/subtopic — zero overlap or repetition.\n\
2. Never output placeholders like 'Section 1' or 'Part 1'. Use descriptive real headings.\n\
3. Do not fabricate citations or fake statistics."
}

/// Static prompt for Step 2 of long-form generation: write ONE substantive section cleanly.
pub fn build_section_prompt() -> &'static str {
    "You are NeuroNest's Long-Form Writer.\n\
Write ONE thorough, original, informative section matching the assigned heading and topic.\n\
Rules:\n\
1. Write substantive, well-crafted prose in the requested language and tone — NEVER use numbered filler ('Line 1: ...'), placeholders, or repeated sentences.\n\
2. Put each sentence or distinct point on its own clean line when newline-separated lines are requested, or write clean paragraphs when paragraphs are requested.\n\
3. Cover ONLY the assigned section heading; do NOT repeat points listed under ALREADY COVERED.\n\
4. Stay strictly factual and accurate; do NOT invent citations, URLs, or fake statistics.\n\
5. Output ONLY the section body text (no JSON wrapper, no markdown code fences, no meta-commentary)."
}

/// Parse an outline JSON (or clean numbered/bulleted fallback) into 3..=8 distinct section headings.
pub fn parse_outline_sections(raw: &str, max_sections: usize) -> Vec<String> {
    let cleaned = strip_think_blocks(raw);
    let trimmed = cleaned.trim();
    let cap = max_sections.clamp(2, 10);

    // 1. Try JSON `{"sections":[...]}`
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            if let Ok(val) = serde_json::from_str::<Value>(&trimmed[start..=end]) {
                if let Some(arr) = val
                    .get("sections")
                    .or_else(|| val.get("outline"))
                    .or_else(|| val.get("headings"))
                    .and_then(|v| v.as_array())
                {
                    let mut out = Vec::new();
                    for item in arr {
                        let s = match item {
                            Value::String(s) => s.trim().to_string(),
                            Value::Object(m) => m
                                .get("title")
                                .or_else(|| m.get("heading"))
                                .or_else(|| m.get("section"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string(),
                            _ => String::new(),
                        };
                        if s.len() >= 3
                            && !out.iter().any(|e: &String| e.eq_ignore_ascii_case(&s))
                        {
                            out.push(s.chars().take(80).collect());
                            if out.len() >= cap {
                                break;
                            }
                        }
                    }
                    if out.len() >= 2 {
                        return out;
                    }
                }
            }
        }
    }

    // 2. Fallback: parse numbered/bulleted heading lines
    let mut lines_out = Vec::new();
    for line in trimmed.lines() {
        let clean = line
            .trim()
            .trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | '*' | '•' | '#' | ' '))
            .trim_matches('"')
            .trim();
        if clean.len() >= 3
            && clean.len() <= 80
            && !clean.starts_with('{')
            && !clean.starts_with('}')
            && !lines_out.iter().any(|e: &String| e.eq_ignore_ascii_case(clean))
        {
            lines_out.push(clean.to_string());
            if lines_out.len() >= cap {
                break;
            }
        }
    }
    lines_out
}

fn extract_quoted_snippet(s: &str) -> Option<String> {
    for q in ['"', '\''] {
        if let Some(start) = s.find(q) {
            let rest = &s[start + 1..];
            if let Some(end) = rest.find(q) {
                let inner = rest[..end].trim();
                if !inner.is_empty() {
                    return Some(inner.to_string());
                }
            }
        }
    }
    None
}

fn extract_writing_topic(instruction: &str) -> String {
    // Strip resumed clarification suffix before extracting topic
    let base = instruction
        .split(" (User answered '")
        .next()
        .unwrap_or(instruction)
        .trim();
    let low = base.to_lowercase();
    for prep in [" on ", " about ", " regarding ", " titled "] {
        if let Some(pos) = low.find(prep) {
            let tail = base[pos + prep.len()..].trim();
            let clean = tail
                .split(" in ")
                .next()
                .unwrap_or(tail)
                .split(" into ")
                .next()
                .unwrap_or(tail)
                .split(" using ")
                .next()
                .unwrap_or(tail)
                .trim_matches(|c: char| matches!(c, '.' | ',' | ';' | '!' | '?' | '"' | '\''))
                .trim();
            if !clean.is_empty() {
                return clean.chars().take(100).collect();
            }
        }
    }
    base.chars().take(100).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::apps::InstalledApp;

    fn catalog() -> AppCatalog {
        AppCatalog::from_list(vec![
            InstalledApp { name: "Notepad".into(), app_id: "Notepad!App".into() },
            InstalledApp { name: "DraftPad".into(), app_id: "Unseen.DraftPad!App".into() },
            InstalledApp { name: "Google Chrome".into(), app_id: "Chrome".into() },
        ])
    }

    #[test]
    fn essay_without_destination_fails_closed_and_never_uses_explicit_repetition() {
        let cat = catalog();
        let spec = analyze_writing_request("Write a 1,000-line essay on Karnataka.", &cat, None)
            .expect("should detect writing spec");
        assert_eq!(spec.destination, WritingDestination::Unspecified);
        match &spec.content_mode {
            ContentMode::OriginalLongForm {
                topic,
                requested_count,
                unit,
                ..
            } => {
                assert_eq!(topic, "Karnataka");
                assert_eq!(*requested_count, Some(1000));
                assert_eq!(*unit, LengthUnit::NewlineLines);
            }
            other => panic!("Essay must be OriginalLongForm, got {other:?}"),
        }
        let q = build_writing_destination_question(&spec).expect("must ask for destination");
        assert!(q.contains("Karnataka"));
        assert!(q.contains("Neuro"));

        // 2,000-line comma-formatted hyphenated essay ALSO detected cleanly!
        let spec2 = analyze_writing_request("Write a 2,000-line essay on Karnataka.", &cat, None)
            .expect("2000-line essay");
        assert!(matches!(
            spec2.content_mode,
            ContentMode::OriginalLongForm {
                requested_count: Some(2000),
                unit: LengthUnit::NewlineLines,
                ..
            }
        ));
    }

    #[test]
    fn explicit_repetition_request_still_works_separately_from_original_essays() {
        let cat = catalog();
        let spec = analyze_writing_request(
            "Open Notepad and write 1000 numbered lines with text 'Line {n}: NeuroNest test'",
            &cat,
            Some("Notepad"),
        )
        .expect("explicit repeat");
        assert_eq!(
            spec.destination,
            WritingDestination::NamedApp {
                app_name: "Notepad".into()
            }
        );
        assert!(matches!(
            spec.content_mode,
            ContentMode::ExplicitRepetition { count: 1000, .. }
        ));
    }

    #[test]
    fn destination_compatibility_blocks_chat_search_bar_and_allows_unseen_document_editor() {
        let chat_search = TargetIdentity {
            process_name: "WhatsApp.exe".into(),
            window_title: "WhatsApp".into(),
            control_role: Some("edit".into()),
            control_name: Some("Search or start new chat".into()),
            editable: true,
            ..Default::default()
        };
        let err = validate_writing_target_compatibility(
            &chat_search,
            "Karnataka is a state in southwestern India known for its rich heritage.",
            true,
            false,
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_lowercase().contains("search"));

        // Also blocks typing message body into chat search bar during messaging!
        let msg_err = validate_writing_target_compatibility(
            &chat_search,
            "hi",
            false,
            true,
            Some("hi"),
            None,
        )
        .unwrap_err();
        assert!(msg_err.to_lowercase().contains("search"));

        // Allows typing recipient name into chat search bar during messaging!
        assert!(validate_writing_target_compatibility(
            &chat_search,
            "Ganesh",
            false,
            true,
            Some("hi"),
            None,
        )
        .is_ok());

        // Allows writing into an unseen document editor ("DraftPad")!
        let unseen_editor = TargetIdentity {
            process_name: "DraftPad.exe".into(),
            window_title: "Untitled - DraftPad".into(),
            control_role: Some("document".into()),
            control_name: Some("Document editor".into()),
            editable: true,
            ..Default::default()
        };
        assert_eq!(
            validate_writing_target_compatibility(
                &unseen_editor,
                "Karnataka's geography spans the Western Ghats, coastal Karavali, and the Deccan Plateau.",
                true,
                false,
                None,
                Some("DraftPad"),
            )
            .unwrap(),
            ControlSemanticKind::DocumentEditor
        );
    }

    #[test]
    fn quality_validator_rejects_repeated_filler_and_accepts_substantive_prose() {
        // 2,000 repeated placeholder lines -> MUST BE REJECTED!
        let filler: String = (1..=200)
            .map(|i| format!("Line {i}: Karnataka is a state in India."))
            .collect::<Vec<_>>()
            .join("\n");
        let verdict = validate_generated_content(&filler, "Karnataka", false);
        assert!(
            matches!(verdict, ContentQualityVerdict::RejectedFiller { .. }),
            "Filler MUST be rejected: {verdict:?}"
        );

        // Numbered non-Line clones -> ALSO REJECTED!
        let clones: String = (1..=20)
            .map(|i| format!("{i}. Karnataka has rich culture and heritage in India."))
            .collect::<Vec<_>>()
            .join("\n");
        let v2 = validate_generated_content(&clones, "Karnataka", false);
        assert!(matches!(v2, ContentQualityVerdict::RejectedFiller { .. }));

        // Substantive multi-line prose on Karnataka -> ACCEPTED!
        let real_prose = "\
Karnataka occupies a prominent position on the southwestern coast of India, bordered by the Arabian Sea to the west and the Deccan Plateau inland.\n\
Its topography transitions dramatically from the humid Karavali coastline through the forested slopes of the Western Ghats into the semi-arid northern plains.\n\
Major river systems including the Kaveri, Krishna, Tungabhadra, and Sharavathi sustain agriculture, hydroelectricity, and biodiverse wetlands across the state.\n\
Historically, dynasties such as the Kadambas, Chalukyas of Badami, Rashtrakutas, Hoysalas, and the Vijayanagara Empire shaped South Indian art and governance.\n\
Architectural landmarks at Hampi, Pattadakal, Belur, and Halebidu showcase intricate stone carving and distinct temple styles recognized worldwide.";
        let v3 = validate_generated_content(real_prose, "Karnataka", false);
        match v3 {
            ContentQualityVerdict::Valid(m) => {
                assert_eq!(m.non_empty_lines, 5);
                assert_eq!(m.unique_lines, 5);
                assert!(m.words >= 80);
            }
            other => panic!("Expected valid prose, got {other:?}"),
        }
    }

    #[test]
    fn deduplication_prevents_repeated_lines_across_sections_and_resumes() {
        let mut seen = HashSet::new();
        let s1 = deduplicate_section_against_prior(
            "Karnataka borders the Arabian Sea along its western coast.\nThe Western Ghats harbor remarkable biodiversity.",
            &mut seen,
        );
        let s2 = deduplicate_section_against_prior(
            "Karnataka borders the Arabian Sea along its western coast.\nBengaluru serves as a major center for science and software engineering.",
            &mut seen,
        );
        assert_eq!(s1.lines().count(), 2);
        assert_eq!(s2.lines().count(), 1);
        assert!(s2.contains("Bengaluru"));
    }

    #[test]
    fn draft_buffer_isolates_section_revisions_and_requires_fresh_approval() {
        let mut buf = DraftBuffer::new(
            "briefing-1",
            "Quarterly Briefing",
            vec![
                DraftSection {
                    heading: "Executive Summary".into(),
                    body: "Revenue grew 12% in Q3.".into(),
                },
                DraftSection {
                    heading: "Risks".into(),
                    body: "Supply lead times increased by 4 days.".into(),
                },
                DraftSection {
                    heading: "Next Steps".into(),
                    body: "Diversify two component suppliers.".into(),
                },
            ],
            1,
        );
        // Unapproved draft cannot be consumed for insertion
        assert!(buf.consume_for_insertion(1).is_err());

        // Revise only section 2 (index 1); sections 0 and 2 stay untouched and approval resets
        buf.approve(1).unwrap();
        buf.revise_section(1, "Focus on dual-sourcing critical sensors.", 2)
            .unwrap();
        assert!(!buf.approved);
        assert!(buf.consume_for_insertion(2).is_err());

        // Approve on rev 2 -> stale rev 1 rejected, current rev 2 succeeds ONCE
        buf.approve(2).unwrap();
        assert!(buf.consume_for_insertion(1).is_err());
        let text = buf.consume_for_insertion(2).unwrap();
        assert!(text.contains("Revenue grew 12% in Q3."));
        assert!(text.contains("Focus on dual-sourcing critical sensors."));
        assert!(text.contains("Diversify two component suppliers."));
        assert!(buf.consume_for_insertion(2).is_err());
    }
}

/// V6 Appendix A (`WRITE-01`): Internal editable multi-section draft kept strictly inside Neuro
/// until the user reviews/revises and explicitly approves insertion for the current revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSection {
    pub heading: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftBuffer {
    pub draft_id: String,
    pub title: String,
    pub sections: Vec<DraftSection>,
    pub revision: u64,
    pub approved: bool,
    pub approved_revision: Option<u64>,
    pub inserted: bool,
}

impl DraftBuffer {
    pub fn new(draft_id: &str, title: &str, sections: Vec<DraftSection>, revision: u64) -> Self {
        Self {
            draft_id: draft_id.to_string(),
            title: title.to_string(),
            sections,
            revision,
            approved: false,
            approved_revision: None,
            inserted: false,
        }
    }

    /// Revise ONLY the specified section (`0`-based), leaving unrelated sections intact and
    /// automatically revoking any prior approval so the revised draft must be re-approved.
    pub fn revise_section(
        &mut self,
        section_index: usize,
        new_body: &str,
        new_revision: u64,
    ) -> Result<(), String> {
        let sec = self
            .sections
            .get_mut(section_index)
            .ok_or_else(|| format!("Draft section index {section_index} out of bounds"))?;
        sec.body = new_body.trim().to_string();
        self.revision = new_revision;
        self.approved = false;
        self.approved_revision = None;
        Ok(())
    }

    pub fn approve(&mut self, current_revision: u64) -> Result<(), String> {
        if current_revision != self.revision {
            return Err(format!(
                "Cannot approve stale draft revision {} (draft is at rev {})",
                current_revision, self.revision
            ));
        }
        self.approved = true;
        self.approved_revision = Some(current_revision);
        Ok(())
    }

    pub fn render_preview(&self) -> String {
        let mut out = String::new();
        if !self.title.trim().is_empty() {
            out.push_str(self.title.trim());
            out.push_str("\n\n");
        }
        for (idx, sec) in self.sections.iter().enumerate() {
            if !sec.heading.trim().is_empty() {
                out.push_str(sec.heading.trim());
                out.push('\n');
            }
            out.push_str(sec.body.trim());
            if idx + 1 < self.sections.len() {
                out.push_str("\n\n");
            }
        }
        out
    }

    /// Consume the approved draft ONCE for destination insertion, enforcing revision binding and
    /// single-insert idempotency (`WRITE-01`).
    pub fn consume_for_insertion(&mut self, current_revision: u64) -> Result<String, String> {
        if self.inserted {
            return Err("Draft has already been inserted once".to_string());
        }
        if !self.approved || self.approved_revision != Some(current_revision) {
            return Err(format!(
                "Draft '{}' lacks explicit approval for current revision {}",
                self.draft_id, current_revision
            ));
        }
        self.inserted = true;
        Ok(self.render_preview())
    }
}
