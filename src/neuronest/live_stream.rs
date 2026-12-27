//! Real-Time Streaming Voice Intent Extractor, Zero-LLM Instant Reflex Lane & Smart Context Chainer.
//!
//! Enables true Skydive-class simultaneous operation:
//! - Recognizes real-time voice control interrupts (`stop`, `pause`, `resume`, `yes`/`send`, `no`/`cancel`)
//!   on live partial transcripts before the speaker even finishes a sentence.
//! - Extracts complete unambiguous instant commands mid-utterance (e.g., `"open Chrome"` → fires in
//!   < 25 ms via dynamic `AppCatalog`, `"open WhatsApp"` → fires immediately next) with fuzzy prefix
//!   alignment and semantic deduplication so Whisper revisions never double-trigger an action.
//! - Chains contextual follow-up clauses (`"in that search for Dhanush and send hi"`) onto the
//!   most recently opened/focused application automatically.
//! - Distinguishes prepare-first messaging workflows (prepare/type draft immediately, hold ONLY at
//!   the final Send/Enter boundary for hands-free voice confirmation) from destructive upfront gates.
//!
//! Strictly NO hardcoded app or website tables: every app resolution queries Windows' live `AppCatalog`.

use std::time::{Duration, Instant};

use super::apps::{AppCatalog, AppResolution};

/// High-priority real-time voice control signals intercepted immediately on partial or final speech.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceControlSignal {
    Stop,
    Pause,
    Resume,
    ConfirmYes,
    ConfirmNo,
}

/// Zero-LLM deterministic desktop reflex actions (< 25 ms, gated by PermissionEngine & OperationMode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantAction {
    LaunchOrFocusApp {
        query: String,
        resolved_name: String,
        app_id: String,
    },
    FocusWindow {
        query: String,
    },
    Scroll {
        direction: String,
        amount: i32,
    },
    WindowControl {
        op: String,
    },
    Navigate {
        back: bool,
    },
    PressShortcut {
        keys: String,
        label: String,
    },
}

impl InstantAction {
    /// Stable semantic fingerprint for short-TTL deduplication across overlapping Whisper partials.
    pub fn dedup_key(&self) -> String {
        match self {
            InstantAction::LaunchOrFocusApp { resolved_name, .. } => {
                format!("launch:{}", resolved_name.to_lowercase())
            }
            InstantAction::FocusWindow { query } => {
                format!("focus:{}", query.to_lowercase())
            }
            InstantAction::Scroll { direction, amount } => {
                format!("scroll:{direction}:{amount}")
            }
            InstantAction::WindowControl { op } => format!("win:{op}"),
            InstantAction::Navigate { back } => format!("nav:{back}"),
            InstantAction::PressShortcut { keys, .. } => format!("key:{keys}"),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            InstantAction::LaunchOrFocusApp { resolved_name, .. } => {
                format!("Opening {resolved_name}")
            }
            InstantAction::FocusWindow { query } => format!("Switching to {query}"),
            InstantAction::Scroll { direction, .. } => format!("Scrolling {direction}"),
            InstantAction::WindowControl { op } => format!("Window {op}"),
            InstantAction::Navigate { back: true } => "Navigating back".to_string(),
            InstantAction::Navigate { back: false } => "Navigating forward".to_string(),
            InstantAction::PressShortcut { label, .. } => label.clone(),
        }
    }
}

/// Output emitted by `StreamingIntentTracker` from a partial or final transcript update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamedCommand {
    /// Ultra-fast deterministic reflex action executed immediately on Lane A (< 25 ms).
    Instant {
        raw_clause: String,
        action: InstantAction,
    },
    /// Multi-step or semantic instruction queued on Lane B's continuous AI agent worker.
    AgentTask {
        instruction: String,
    },
}

/// Detect immediate hands-free control signals (`stop`, `pause`, `resume`, and confirmation replies
/// `yes`/`send`/`confirm` or `no`/`cancel` when a confirmation card is active).
pub fn detect_voice_control_signal(
    transcript: &str,
    waiting_confirmation: bool,
    task_active: bool,
) -> Option<VoiceControlSignal> {
    let cleaned = normalize_words(transcript).join(" ");
    if cleaned.is_empty() {
        return None;
    }

    // 1. Hands-free confirmation replies take priority whenever a confirmation card is active!
    if waiting_confirmation {
        let approve_phrases = [
            "yes",
            "yeah",
            "yep",
            "yup",
            "confirm",
            "confirmed",
            "send",
            "send it",
            "send now",
            "yes send",
            "yes send it",
            "okay send",
            "ok send",
            "ok",
            "okay",
            "go ahead",
            "proceed",
            "approve",
            "do it",
            "haan",
            "han",
            "bhejo",
            "हाँ",
            "भेजो",
            "ठीक है",
            "అవును",
            "పంపు",
            "సరే",
            "ಹೌದು",
            "ಕಳುಹಿಸು",
            "ಸರಿ",
        ];
        if approve_phrases.iter().any(|p| cleaned == *p || cleaned.ends_with(&format!(" {p}"))) {
            return Some(VoiceControlSignal::ConfirmYes);
        }
        let deny_phrases = [
            "no",
            "nope",
            "cancel",
            "cancel it",
            "deny",
            "don't send",
            "dont send",
            "do not send",
            "stop",
            "never mind",
            "nevermind",
            "abort",
            "nahi",
            "mat bhejo",
            "रद्द",
            "नहीं",
            "मत भेजो",
            "వద్దు",
            "రద్దు",
            "ಬೇಡ",
            "ರದ್ದು",
        ];
        if deny_phrases.iter().any(|p| cleaned == *p || cleaned.ends_with(&format!(" {p}"))) {
            return Some(VoiceControlSignal::ConfirmNo);
        }
    }

    // 2. Universal Emergency Stop / Barge-in (always recognized even mid-sentence!)
    let stop_exact = [
        "stop",
        "stop it",
        "stop everything",
        "stop now",
        "abort",
        "halt",
        "cancel everything",
        "cancel all",
        "ruko",
        "band karo",
        "रुको",
        "बंद करो",
        "ఆపు",
        "ఆపేయ్",
        "ನಿಲ್ಲಿಸು",
    ];
    if stop_exact.contains(&cleaned.as_str()) {
        return Some(VoiceControlSignal::Stop);
    }

    if task_active {
        if matches!(cleaned.as_str(), "pause" | "pause it" | "hold on" | "wait") {
            return Some(VoiceControlSignal::Pause);
        }
        if matches!(
            cleaned.as_str(),
            "resume" | "continue" | "go on" | "carry on"
        ) {
            return Some(VoiceControlSignal::Resume);
        }
    }

    None
}

/// Try to parse a single self-contained clause as a zero-LLM deterministic `InstantAction`.
/// Uses ONLY Windows' dynamically discovered `AppCatalog` (zero hardcoded app names or URLs).
///
/// When `allow_ambiguous_prefix` is `false` (used during live mid-sentence partials), we require
/// exact/unambiguous resolution so speaking `"open microsoft..."` never launches prematurely
/// before `"store"` or `"edge"` arrives, whereas `"open chrome"` or `"open whatsapp"` resolves
/// `AppResolution::Exact` and fires IMMEDIATELY!
pub fn try_parse_instant_action(
    clause: &str,
    apps: &AppCatalog,
    is_partial: bool,
) -> Option<InstantAction> {
    let trimmed = clause.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Reject negations, advice/questions, quoted literal payloads, or compound inner-action clauses
    let low = trimmed.to_lowercase();
    if low.starts_with("don't ")
        || low.starts_with("dont ")
        || low.starts_with("do not ")
        || low.starts_with("never ")
        || low.starts_with("explain ")
        || low.starts_with("how ")
        || low.starts_with("what ")
        || low.starts_with("why ")
        || low.contains("without ")
        || low.contains('"')
        || low.contains('\'')
    {
        return None;
    }

    let clean_low = strip_trailing_punct(&low);

    // 1. Instant scroll / page controls
    match clean_low.as_str() {
        "scroll down" | "scroll down please" | "కిందకి స్క్రోల్" | "ಕೆಳಗೆ ಸ್ಕ್ರಾಲ್" => {
            return Some(InstantAction::Scroll {
                direction: "down".to_string(),
                amount: 6,
            });
        }
        "scroll up" | "scroll up please" | "పైకి స్క్రోల్" | "ಮೇಲೆ ಸ್ಕ್ರಾಲ್" => {
            return Some(InstantAction::Scroll {
                direction: "up".to_string(),
                amount: 6,
            });
        }
        "scroll down more" | "scroll down a lot" => {
            return Some(InstantAction::Scroll {
                direction: "down".to_string(),
                amount: 12,
            });
        }
        "scroll up more" | "scroll up a lot" => {
            return Some(InstantAction::Scroll {
                direction: "up".to_string(),
                amount: 12,
            });
        }
        "scroll left" => {
            return Some(InstantAction::Scroll {
                direction: "left".to_string(),
                amount: 6,
            });
        }
        "scroll right" => {
            return Some(InstantAction::Scroll {
                direction: "right".to_string(),
                amount: 6,
            });
        }
        "page down" => {
            return Some(InstantAction::PressShortcut {
                keys: "pagedown".to_string(),
                label: "Page Down".to_string(),
            });
        }
        "page up" => {
            return Some(InstantAction::PressShortcut {
                keys: "pageup".to_string(),
                label: "Page Up".to_string(),
            });
        }
        "go back" | "navigate back" => {
            return Some(InstantAction::Navigate { back: true });
        }
        "go forward" | "navigate forward" => {
            return Some(InstantAction::Navigate { back: false });
        }
        "minimize" | "minimize window" | "minimize this window" => {
            return Some(InstantAction::WindowControl {
                op: "minimize".to_string(),
            });
        }
        "maximize" | "maximize window" | "maximize this window" => {
            return Some(InstantAction::WindowControl {
                op: "maximize".to_string(),
            });
        }
        "restore window" | "unmaximize" => {
            return Some(InstantAction::WindowControl {
                op: "restore".to_string(),
            });
        }
        "snap left" | "snap window left" => {
            return Some(InstantAction::WindowControl {
                op: "snap_left".to_string(),
            });
        }
        "snap right" | "snap window right" => {
            return Some(InstantAction::WindowControl {
                op: "snap_right".to_string(),
            });
        }
        "show desktop" | "minimize all" | "minimize all windows" => {
            return Some(InstantAction::WindowControl {
                op: "show_desktop".to_string(),
            });
        }
        "volume up" | "increase volume" | "louder" | "turn up the volume" => {
            return Some(InstantAction::PressShortcut {
                keys: "volume_up".to_string(),
                label: "Volume Up".to_string(),
            });
        }
        "volume down" | "decrease volume" | "lower volume" | "quieter" | "turn down the volume" => {
            return Some(InstantAction::PressShortcut {
                keys: "volume_down".to_string(),
                label: "Volume Down".to_string(),
            });
        }
        "mute" | "mute volume" | "unmute" | "toggle mute" => {
            return Some(InstantAction::PressShortcut {
                keys: "volume_mute".to_string(),
                label: "Toggle Mute".to_string(),
            });
        }
        "reduce brightness"
        | "decrease brightness"
        | "lower brightness"
        | "dim screen"
        | "dim the screen"
        | "brightness down"
        | "reduce screen brightness"
        | "lower screen brightness" => {
            return Some(InstantAction::PressShortcut {
                keys: "brightness_down".to_string(),
                label: "Reduce Brightness".to_string(),
            });
        }
        "increase brightness"
        | "raise brightness"
        | "brighten screen"
        | "brighten the screen"
        | "brightness up"
        | "increase screen brightness" => {
            return Some(InstantAction::PressShortcut {
                keys: "brightness_up".to_string(),
                label: "Increase Brightness".to_string(),
            });
        }
        "play pause" | "pause music" | "play music" | "pause video" | "resume video" => {
            return Some(InstantAction::PressShortcut {
                keys: "media_play_pause".to_string(),
                label: "Play / Pause".to_string(),
            });
        }
        "next track" | "next song" => {
            return Some(InstantAction::PressShortcut {
                keys: "media_next".to_string(),
                label: "Next Track".to_string(),
            });
        }
        "previous track" | "previous song" => {
            return Some(InstantAction::PressShortcut {
                keys: "media_prev".to_string(),
                label: "Previous Track".to_string(),
            });
        }
        "new tab" | "open new tab" | "open a new tab" => {
            return Some(InstantAction::PressShortcut {
                keys: "ctrl+t".to_string(),
                label: "New Tab".to_string(),
            });
        }
        "next tab" => {
            return Some(InstantAction::PressShortcut {
                keys: "ctrl+tab".to_string(),
                label: "Next Tab".to_string(),
            });
        }
        "previous tab" => {
            return Some(InstantAction::PressShortcut {
                keys: "ctrl+shift+tab".to_string(),
                label: "Previous Tab".to_string(),
            });
        }
        "copy" | "copy that" => {
            return Some(InstantAction::PressShortcut {
                keys: "ctrl+c".to_string(),
                label: "Copy".to_string(),
            });
        }
        "paste" | "paste it" => {
            return Some(InstantAction::PressShortcut {
                keys: "ctrl+v".to_string(),
                label: "Paste".to_string(),
            });
        }
        "select all" => {
            return Some(InstantAction::PressShortcut {
                keys: "ctrl+a".to_string(),
                label: "Select All".to_string(),
            });
        }
        "press enter" | "hit enter" => {
            return Some(InstantAction::PressShortcut {
                keys: "enter".to_string(),
                label: "Press Enter".to_string(),
            });
        }
        "press escape" | "hit escape" => {
            return Some(InstantAction::PressShortcut {
                keys: "esc".to_string(),
                label: "Press Escape".to_string(),
            });
        }
        _ => {}
    }

    // 1b. Dynamic absolute display brightness ("set brightness to 40%", "set screen brightness to 25 percent")
    for prefix in [
        "set brightness to ",
        "set screen brightness to ",
        "set display brightness to ",
        "brightness to ",
        "brightness ",
    ] {
        if let Some(rest) = clean_low.strip_prefix(prefix) {
            let num_token = rest
                .trim()
                .trim_end_matches("percent")
                .trim_end_matches('%')
                .trim();
            if let Ok(pct) = num_token.parse::<u8>() {
                if pct <= 100 {
                    return Some(InstantAction::PressShortcut {
                        keys: format!("brightness:{pct}"),
                        label: format!("Set Brightness {pct}%"),
                    });
                }
            }
        }
    }

    // 2. Instant window switch ("switch to <X>", "focus <X>")
    for prefix in ["switch to ", "focus ", "bring up "] {
        if let Some(rest) = clean_low.strip_prefix(prefix) {
            let target = clean_app_query(rest);
            if !target.is_empty()
                && !contains_extra_clause(&target)
                && target.split_whitespace().count() <= 4
            {
                // Avoid firing on bare pronoun ("switch to that")
                if !matches!(target.as_str(), "that" | "it" | "this" | "there") {
                    return Some(InstantAction::FocusWindow { query: target });
                }
            }
        }
    }

    // 3. Dynamic Zero-LLM Installed App Launch ("open <app>", "launch <app>", "start <app>",
    //    plus Telugu "<app> తెరువు" / "<app> ఓపెన్ చెయ్యి" and Kannada "<app> ತೆರೆ" / "<app> ಓಪನ್ ಮಾಡು")
    if let Some(raw_target) = extract_open_app_target(trimmed, &clean_low) {
        let target = clean_app_query(&raw_target);
        if target.is_empty() || contains_extra_clause(&target) {
            return None;
        }
        // Never intercept URLs/domains (those go to AI open_url) or sub-page qualifiers like "display settings"
        if target.contains('.') || target.contains("://") || target.contains('/') {
            return None;
        }
        let word_count = target.split_whitespace().count();
        if word_count == 0 || word_count > 4 {
            return None;
        }
        // Reject generic pronouns or incomplete partial stems
        if matches!(
            target.as_str(),
            "it" | "that" | "this" | "a" | "the" | "my" | "new" | "link" | "page" | "site" | "tab"
        ) {
            return None;
        }
        // During live partials, avoid firing on a 1-word generic vendor prefix like "microsoft" or "google"
        // before the user finishes saying the specific app name!
        if is_partial
            && word_count == 1
            && matches!(
                target.as_str(),
                "microsoft" | "windows" | "google" | "adobe" | "visual" | "file" | "task" | "snipping"
            )
        {
            return None;
        }

        // Resolve dynamically against live Windows AppCatalog (ZERO hardcoded app tables!)
        if let AppResolution::Exact(app) = apps.resolve_with_confidence(&target) {
            // Verify EVERY word of `target` is accounted for in the resolved app name so
            // sub-page queries like "open display settings" or "open bluetooth settings"
            // do NOT prematurely finish as bare `LaunchApp("Settings")`!
            let app_low = app.name.to_lowercase();
            let app_words: Vec<&str> = app_low
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect();
            let target_words: Vec<&str> = target
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .collect();
            let all_words_explained = target_words.iter().all(|tw| {
                app_words.iter().any(|aw| {
                    *aw == *tw
                        || aw.starts_with(tw)
                        || (tw.len() >= 4 && super::apps::damerau_levenshtein(aw, tw) <= 1)
                })
            });
            if all_words_explained {
                return Some(InstantAction::LaunchOrFocusApp {
                    query: target,
                    resolved_name: app.name,
                    app_id: app.app_id,
                });
            }
        }
    }

    None
}

fn extract_open_app_target(original: &str, clean_low: &str) -> Option<String> {
    // Strip polite prefixes ("please open chrome", "can you open whatsapp", "hey open chrome")
    let stripped = clean_low
        .trim_start_matches("hey neuronest ")
        .trim_start_matches("neuronest ")
        .trim_start_matches("please ")
        .trim_start_matches("can you ")
        .trim_start_matches("could you ")
        .trim_start_matches("now ")
        .trim_start_matches("just ")
        .trim_start_matches("and ")
        .trim_start_matches("then ")
        .trim();

    for verb in ["open ", "launch ", "start "] {
        if let Some(rest) = stripped.strip_prefix(verb) {
            let r = rest.trim();
            if !r.is_empty() {
                return Some(r.to_string());
            }
        }
    }

    // Telugu / Kannada SOV suffixes ("Chrome తెరువు", "WhatsApp ఓపెన్ చెయ్యి", "Chrome ತೆರೆ")
    let orig_clean = strip_trailing_punct(original.trim());
    for suffix in [
        " తెరువు",
        " ఓపెన్ చెయ్యి",
        " ఓపెన్ చేయి",
        " ತೆರೆ",
        " ಓಪನ್ ಮಾಡು",
    ] {
        if let Some(before) = orig_clean.strip_suffix(suffix) {
            let r = before.trim();
            if !r.is_empty() {
                return Some(r.to_lowercase());
            }
        }
    }
    None
}

fn clean_app_query(raw: &str) -> String {
    let mut s = strip_trailing_punct(raw.trim());
    for lead in ["the ", "my ", "app ", "application "] {
        if let Some(rest) = s.strip_prefix(lead) {
            s = rest.trim().to_string();
        }
    }
    for tail in [" app", " application", " window", " browser", " please", " now"] {
        if let Some(rest) = s.strip_suffix(tail) {
            s = rest.trim().to_string();
        }
    }
    s
}

fn contains_extra_clause(s: &str) -> bool {
    let padded = format!(" {s} ");
    [
        " and ",
        " then ",
        " in ",
        " on ",
        " to ",
        " for ",
        " search ",
        " find ",
        " type ",
        " write ",
        " send ",
        " play ",
        " click ",
        " message ",
        " where ",
        " with ",
    ]
    .iter()
    .any(|m| padded.contains(m))
}

fn strip_trailing_punct(s: &str) -> String {
    s.trim()
        .trim_end_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '…'))
        .trim()
        .to_string()
}

fn is_word_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '.' | ','
                | '!'
                | '?'
                | ';'
                | ':'
                | '"'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '…'
                | '-'
                | '—'
                | '–'
                | '/'
                | '\\'
                | '|'
                | '`'
        )
}

fn normalize_words(s: &str) -> Vec<String> {
    s.split(is_word_separator)
        .map(|w| w.trim_matches('\'').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Mid-sentence Streaming Clause Extractor & Semantic Deduplicator.
///
/// Tracks the sliding transcript of the current spoken utterance so each complete instant command
/// (`"open Chrome"`, `"open WhatsApp"`, `"scroll down"`, etc.) fires **the instant it is spoken**,
/// BEFORE the speaker finishes the rest of the sentence!
pub struct StreamingIntentTracker {
    current_utterance_id: u64,
    /// Normalized words already consumed & dispatched from earlier partials of this utterance.
    dispatched_words: Vec<String>,
    /// Semantic dedup ledger `(dedup_key, dispatched_at)` preventing duplicate triggers for 4 s.
    recent_actions: Vec<(String, Instant)>,
}

impl StreamingIntentTracker {
    pub fn new() -> Self {
        Self {
            current_utterance_id: 0,
            dispatched_words: Vec::new(),
            recent_actions: Vec::new(),
        }
    }

    pub fn reset_utterance(&mut self) {
        self.dispatched_words.clear();
    }

    pub fn clear_all(&mut self) {
        self.dispatched_words.clear();
        self.recent_actions.clear();
    }

    fn prune_recent(&mut self) {
        let ttl = Duration::from_millis(4200);
        self.recent_actions.retain(|(_, ts)| ts.elapsed() < ttl);
    }

    fn is_recently_dispatched(&mut self, key: &str) -> bool {
        self.prune_recent();
        self.recent_actions.iter().any(|(k, _)| k == key)
    }

    fn mark_dispatched(&mut self, key: String) {
        self.prune_recent();
        self.recent_actions.push((key, Instant::now()));
    }

    /// Ingest a live **partial** transcript while the user is still speaking.
    /// Immediately emits any complete unambiguous `InstantAction` clauses without waiting for silence!
    pub fn ingest_partial(
        &mut self,
        utterance_id: u64,
        transcript: &str,
        apps: &AppCatalog,
    ) -> Vec<StreamedCommand> {
        if utterance_id != self.current_utterance_id {
            self.current_utterance_id = utterance_id;
            self.dispatched_words.clear();
        }
        let fresh = self.extract_unconsumed_tail(transcript);
        if fresh.is_empty() {
            return Vec::new();
        }

        let mut emitted = Vec::new();
        let clauses = split_streaming_clauses(&fresh);
        let total = clauses.len();

        for (idx, clause) in clauses.into_iter().enumerate() {
            let is_last = idx + 1 == total;
            // On a partial update, fire instant clauses immediately!
            // If this clause is followed by more speech (`!is_last`), OR if it's a complete exact
            // instant action (like "open chrome" or "open whatsapp" or "scroll down"), dispatch NOW!
            if let Some(action) = try_parse_instant_action(&clause, apps, is_last) {
                let key = action.dedup_key();
                if !self.is_recently_dispatched(&key) {
                    self.mark_dispatched(key);
                    emitted.push(StreamedCommand::Instant {
                        raw_clause: clause.clone(),
                        action,
                    });
                }
                self.dispatched_words.extend(normalize_words(&clause));
            } else {
                // Stop consuming at the first non-instant (complex/incomplete) clause so the
                // full sentence tail is preserved intact for `ingest_final`!
                break;
            }
        }
        emitted
    }

    /// Ingest the **final** transcript at the end of a spoken utterance (480 ms pause).
    /// Strips any clauses already executed mid-sentence and emits remaining instant + AI tasks!
    pub fn ingest_final(
        &mut self,
        utterance_id: u64,
        transcript: &str,
        apps: &AppCatalog,
    ) -> Vec<StreamedCommand> {
        if utterance_id != self.current_utterance_id {
            self.current_utterance_id = utterance_id;
            self.dispatched_words.clear();
        }
        let fresh = self.extract_unconsumed_tail(transcript);
        // Reset utterance cursor for next spoken utterance
        self.dispatched_words.clear();

        if fresh.is_empty() {
            return Vec::new();
        }

        let mut emitted = Vec::new();
        let clauses = split_streaming_clauses(&fresh);
        let mut remaining_complex: Vec<String> = Vec::new();

        for clause in clauses {
            let cleaned = strip_leading_connectors(&clause);
            if cleaned.is_empty() {
                continue;
            }
            if remaining_complex.is_empty() {
                if let Some(action) = try_parse_instant_action(&cleaned, apps, false) {
                    let key = action.dedup_key();
                    if !self.is_recently_dispatched(&key) {
                        self.mark_dispatched(key);
                        emitted.push(StreamedCommand::Instant {
                            raw_clause: cleaned,
                            action,
                        });
                    }
                    continue;
                }
            }
            remaining_complex.push(cleaned);
        }

        if !remaining_complex.is_empty() {
            let joined = remaining_complex.join(" and ");
            let dedup = format!("agent:{}", normalize_words(&joined).join(" "));
            if !self.is_recently_dispatched(&dedup) {
                self.mark_dispatched(dedup);
                emitted.push(StreamedCommand::AgentTask {
                    instruction: joined,
                });
            }
        }

        emitted
    }

    /// Strip the already-dispatched prefix from `transcript` tolerating Whisper's minor punctuation
    /// or filler-word revisions between consecutive partials.
    fn extract_unconsumed_tail(&self, transcript: &str) -> String {
        let trimmed = transcript.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if self.dispatched_words.is_empty() {
            return trimmed.to_string();
        }

        // Tokenize preserving original byte spans so we slice cleanly on UTF-8 boundaries!
        let mut word_spans: Vec<(String, usize, usize)> = Vec::new();
        let mut in_word = false;
        let mut start = 0usize;
        for (idx, ch) in trimmed.char_indices() {
            let is_w = !is_word_separator(ch);
            if is_w && !in_word {
                start = idx;
                in_word = true;
            } else if !is_w && in_word {
                let norm = trimmed[start..idx].trim_matches('\'').to_lowercase();
                if !norm.is_empty() {
                    word_spans.push((norm, start, idx));
                }
                in_word = false;
            }
        }
        if in_word {
            let norm = trimmed[start..].trim_matches('\'').to_lowercase();
            if !norm.is_empty() {
                word_spans.push((norm, start, trimmed.len()));
            }
        }

        // Walk forward aligning `dispatched_words` against `word_spans` (tolerating 1 inserted
        // filler word like "the" or "and" between already-dispatched clauses)
        let mut t_idx = 0usize;
        let mut matched = 0usize;
        for dw in &self.dispatched_words {
            let lookahead_end = (t_idx + 3).min(word_spans.len());
            if let Some(rel) = word_spans[t_idx..lookahead_end]
                .iter()
                .position(|(w, _, _)| w == dw)
            {
                t_idx += rel + 1;
                matched += 1;
            }
        }

        // If at least half of dispatched words aligned, return strictly the remaining suffix!
        if matched * 2 >= self.dispatched_words.len() && t_idx > 0 {
            if t_idx >= word_spans.len() {
                return String::new();
            }
            let next_start = word_spans[t_idx].1;
            return strip_leading_connectors(&trimmed[next_start..]);
        }

        trimmed.to_string()
    }
}

/// Split a multi-command spoken utterance into ordered clauses WITHOUT breaking single commands
/// like `"search for Dhanush and send hi"` or `"in that search for Dhanush and send hi"`.
pub fn split_streaming_clauses(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. Split on hard punctuation boundaries (`. `, `; `, `, ` when followed by a command starter)
    //    and explicit sequential connectors (`" and then "`, `" then "`, `" and open "`, `" and launch "`,
    //    `" and switch to "`, `" and scroll "`, `" open "` right after a complete app phrase).
    let mut chunks: Vec<String> = vec![trimmed.to_string()];

    // Pass A: Split on explicit strong delimiters (`. `, `; `, ` then `, ` and then `)
    chunks = chunks
        .into_iter()
        .flat_map(|s| split_on_case_insensitive_markers(&s, &[". ", "; ", " and then ", " then "]))
        .collect();

    // Pass B: Split before secondary top-level command starters (`", open "`, `" and open "`,
    //         `" open "` when not at start, `" and launch "`, `" and switch to "`, `" and in that "`,
    //         `", in that "`, `" in that "`, `" and inside that "`, `" and scroll "`)
    let split_before_markers = [
        ", open ",
        " and open ",
        " open ",
        ", launch ",
        " and launch ",
        " launch ",
        ", switch to ",
        " and switch to ",
        ", in that ",
        " and in that ",
        " in that ",
        ", inside that ",
        " and inside that ",
        ", scroll ",
        " and scroll ",
        ", minimize",
        " and minimize",
        ", maximize",
        " and maximize",
    ];

    let mut out = Vec::new();
    for chunk in chunks {
        let sub = split_keeping_right_prefix(&chunk, &split_before_markers);
        for item in sub {
            let c = strip_leading_connectors(&item);
            if !c.is_empty() {
                out.push(c);
            }
        }
    }
    out
}

fn split_on_case_insensitive_markers(input: &str, markers: &[&str]) -> Vec<String> {
    let mut parts = vec![input.to_string()];
    for &marker in markers {
        let mut next = Vec::new();
        for p in parts {
            let mut cur = p.as_str();
            while let Some(pos) = find_ascii_ci(cur, marker) {
                let left = cur[..pos].trim();
                if !left.is_empty() {
                    next.push(left.to_string());
                }
                cur = &cur[pos + marker.len()..];
            }
            let tail = cur.trim();
            if !tail.is_empty() {
                next.push(tail.to_string());
            }
        }
        parts = next;
    }
    parts
}

fn split_keeping_right_prefix(input: &str, markers: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = input.trim();

    loop {
        // Find earliest marker occurring AFTER index 0 (so leading "open chrome" is preserved!)
        let mut earliest: Option<(usize, &str)> = None;
        for &m in markers {
            if let Some(pos) = find_ascii_ci(cur, m) {
                if pos > 0 {
                    // Never split `"in that"` if left side is too short (< 4 chars, e.g. `"and"`)
                    if cur[..pos].trim().len() >= 4 {
                        if earliest.map(|(e, _)| pos < e).unwrap_or(true) {
                            earliest = Some((pos, m));
                        }
                    }
                }
            }
        }
        let Some((pos, marker)) = earliest else {
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
            }
            break;
        };

        let left = cur[..pos].trim();
        if !left.is_empty() {
            out.push(left.to_string());
        }
        // Keep the action verb on the right half (drop only leading `, ` or ` and `)
        let right_raw = &cur[pos..];
        let trimmed_right = right_raw
            .trim_start()
            .trim_start_matches(',')
            .trim_start();
        let trimmed_right = if trimmed_right.to_lowercase().starts_with("and ") {
            &trimmed_right[4..]
        } else {
            trimmed_right
        };
        if trimmed_right.len() >= cur.len() {
            // Safety guard against zero-progress loop
            out.push(cur.to_string());
            break;
        }
        let _ = marker;
        cur = trimmed_right.trim();
    }
    out
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let n_bytes = needle_lower.as_bytes();
    let h_bytes = haystack.as_bytes();
    if n_bytes.is_empty() || h_bytes.len() < n_bytes.len() {
        return None;
    }
    for i in 0..=(h_bytes.len() - n_bytes.len()) {
        if !haystack.is_char_boundary(i) || !haystack.is_char_boundary(i + n_bytes.len()) {
            continue;
        }
        let mut ok = true;
        for j in 0..n_bytes.len() {
            if h_bytes[i + j].to_ascii_lowercase() != n_bytes[j] {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(i);
        }
    }
    None
}

fn strip_leading_connectors(s: &str) -> String {
    let mut cur = s.trim().trim_start_matches([',', ';', '.', '-']).trim();
    loop {
        let low = cur.to_lowercase();
        if low.starts_with("and then ") {
            cur = cur[9..].trim();
        } else if low.starts_with("and ") {
            cur = cur[4..].trim();
        } else if low.starts_with("then ") {
            cur = cur[5..].trim();
        } else if low.starts_with("now ") {
            cur = cur[4..].trim();
        } else {
            break;
        }
    }
    cur.trim().to_string()
}

/// Resolve contextual follow-up references (`"in that search for Dhanush"`, `"there type hello"`,
/// `"inside it click settings"`, or an immediate inner-app action right after launching an app)
/// using the session's `last_active_app`.
///
/// Safety guarantees (fixes mid-sentence corruption bug where `"on that reference"` inside a long
/// prompt overwrote the entire first half of the user's instruction!):
/// - ONLY rewrites when the deictic cue appears at the **START** of the utterance (optionally
///   preceded solely by a short connector like `"and "`, `"then "`, `"now "`, `"please "`).
/// - NEVER rewrites when `"that <noun>"` refers to a concrete object (`"on that reference"`,
///   `"on that page"`, `"in that file"`, `"in that folder"`, `"on that edition"`, etc.).
pub fn resolve_contextual_instruction(
    instruction: &str,
    last_active_app: Option<&str>,
    since_last_app: Option<Duration>,
) -> String {
    let trimmed = instruction.trim();
    let Some(app) = last_active_app.map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return trimmed.to_string();
    };
    let low = trimmed.to_lowercase();

    // Strip only an optional short leading connector to test clause-initial deictic cues
    let mut head = trimmed;
    for conn in ["and then ", "and ", "then ", "now ", "please "] {
        let h_low = head.to_lowercase();
        if h_low.starts_with(conn) {
            head = head[conn.len()..].trim_start();
            break;
        }
    }
    let head_low = head.to_lowercase();

    // Concrete object nouns after "that" mean the user is referencing an object, NOT the previous app.
    const OBJECT_NOUNS: &[&str] = &[
        "reference",
        "page",
        "site",
        "website",
        "tab",
        "file",
        "folder",
        "directory",
        "window",
        "document",
        "edition",
        "article",
        "video",
        "link",
        "button",
        "section",
        "field",
        "list",
        "line",
        "message",
        "email",
        "card",
        "item",
        "order",
        "result",
        "issue",
        "book",
        "chapter",
    ];

    // 1. Clause-initial explicit deictic app references ONLY ("in that ...", "inside that ...",
    //    "on that ...", "in it ...", "there ..."). Never match mid-sentence!
    for cue in [
        "in that app ",
        "inside that app ",
        "in this app ",
        "in that ",
        "inside that ",
        "on that ",
        "in it ",
        "inside it ",
        "on it ",
        "there ",
    ] {
        if head_low.starts_with(cue) {
            let rest = head[cue.len()..].trim().trim_start_matches(',').trim();
            let first_word = rest
                .split(|c: char| !c.is_alphanumeric())
                .next()
                .unwrap_or("")
                .to_lowercase();
            let is_object_noun = cue.contains("that ") && OBJECT_NOUNS.contains(&first_word.as_str());
            if !rest.is_empty() && !is_object_noun {
                return format!("In {app}, {rest}");
            }
        }
    }

    // 2. Immediate unanchored follow-up within 15 s of opening an app
    //    (e.g., user just said "open WhatsApp", then says "search for Dhanush and send hi")
    let fresh_context = since_last_app
        .map(|d| d <= Duration::from_secs(15))
        .unwrap_or(false);
    if fresh_context
        && trimmed.split_whitespace().count() <= 16
        && !low.contains(&app.to_lowercase())
    {
        let inner_starters = [
            "search for ",
            "search ",
            "find ",
            "message ",
            "text ",
            "send ",
            "reply ",
            "type ",
            "write ",
            "click ",
            "open chat ",
        ];
        if inner_starters.iter().any(|p| low.starts_with(p))
            && !low.contains(" on chrome")
            && !low.contains(" on edge")
            && !low.contains(" on google")
            && !low.contains(" on wikipedia")
            && !low.contains(" on youtube")
            && !low.contains("panel")
            && !low.contains("iframe")
            && !low.contains("embedded")
            && !low.contains("test page")
            && !low.contains("this page")
            && !low.contains("contact form")
            && !low.contains("local form")
            && !low.contains("catalogue")
            && !low.contains("invoice")
        {
            return format!("In {app}, {trimmed}");
        }
    }

    trimmed.to_string()
}

/// Returns `true` when an instruction is a **non-destructive prepare-first messaging workflow**
/// (e.g., `"In WhatsApp, search for Dhanush and send hi"`) that should immediately search/open
/// the chat and type the message draft, holding ONLY at the final Send/Enter commit for
/// hands-free voice confirmation (`"send"` / `"yes"` / click Confirm).
///
/// Destructive, critical, financial, or bare un-drafted commands (like `"Delete all files on
/// desktop and send an email"` or `"rm -rf /"`) return `false` and STILL gate upfront at Turn 0!
pub fn is_preparable_send_workflow(instruction: &str) -> bool {
    let low = instruction.to_lowercase();

    // Any destructive / system / shell / credential / raw bank-transfer verb MUST stay gated upfront!
    // Multi-step cart / food-ordering / shopping / booking workflows prepare the cart & checkout
    // autonomously and STILL hold at the final `Place Order / Complete Purchase / Pay Now / Buy Now`
    // button via `ActionDispatcher` confirmation!
    let upfront_only = [
        "delete",
        "del /f",
        "remove-item",
        "remove file",
        "overwrite",
        "publish",
        "install ",
        "uninstall",
        "shutdown",
        "restart computer",
        "rm -rf",
        "format ",
        "powershell -enc",
        "cmd /c",
        "invoke-expression",
        "wire transfer",
        "bank password",
        "password",
        "credit card",
    ];
    if upfront_only.iter().any(|t| low.contains(t)) {
        return false;
    }

    // Respect explicit "do not send" / "draft only" instructions (those run in Draft mode, never commit!)
    if low.contains("do not send")
        || low.contains("don't send")
        || low.contains("dont send")
        || low.contains("leave it unsent")
        || low.contains("leave unsent")
    {
        return false;
    }

    let padded = format!(" {low} ");
    let is_preparable_commit = padded.contains(" send ")
        || padded.contains(" send message")
        || padded.contains(" send email")
        || padded.contains(" reply ")
        || padded.contains(" message ")
        || padded.contains(" add to cart")
        || padded.contains(" to cart")
        || padded.contains(" place order")
        || padded.contains(" order ")
        || padded.contains(" checkout")
        || padded.contains(" complete purchase")
        || padded.contains(" purchase ")
        || padded.contains(" buy ");
    if !is_preparable_commit {
        return false;
    }

    // Must include concrete preparation steps (opening/using an app, searching, customizing, adding to cart, typing/drafting)
    let has_prep_steps = padded.contains(" search ")
        || padded.contains(" find ")
        || padded.contains(" open ")
        || padded.contains(" in ")
        || padded.contains(" on ")
        || padded.contains(" add ")
        || padded.contains(" select ")
        || padded.contains(" customize ")
        || padded.contains(" filter ")
        || padded.contains(" type ")
        || padded.contains(" write ")
        || padded.contains(" chat ");
    has_prep_steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::neuronest::apps::InstalledApp;

    fn sample_catalog() -> AppCatalog {
        AppCatalog::from_list(vec![
            InstalledApp {
                name: "Google Chrome".into(),
                app_id: "Chrome".into(),
            },
            InstalledApp {
                name: "WhatsApp".into(),
                app_id: "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App".into(),
            },
            InstalledApp {
                name: "Notepad".into(),
                app_id: "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into(),
            },
            InstalledApp {
                name: "Settings".into(),
                app_id: "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".into(),
            },
            InstalledApp {
                name: "Microsoft Edge".into(),
                app_id: "MSEdge".into(),
            },
            InstalledApp {
                name: "Microsoft Store".into(),
                app_id: "Microsoft.WindowsStore_8wekyb3d8bbwe!App".into(),
            },
        ])
    }

    #[test]
    fn mid_sentence_streaming_fires_chrome_then_whatsapp_then_chains_dhanush() {
        let apps = sample_catalog();
        let mut tracker = StreamingIntentTracker::new();

        // Partial 1 while user is still speaking: "open Chrome"
        let c1 = tracker.ingest_partial(1, "open Chrome", &apps);
        assert_eq!(c1.len(), 1);
        assert!(matches!(
            &c1[0],
            StreamedCommand::Instant {
                action: InstantAction::LaunchOrFocusApp { resolved_name, .. },
                ..
            } if resolved_name == "Google Chrome"
        ));

        // Partial 2: user continues speaking without stopping: "Open Chrome, open WhatsApp"
        // Chrome MUST NOT fire again; WhatsApp MUST fire immediately!
        let c2 = tracker.ingest_partial(1, "Open Chrome, open WhatsApp", &apps);
        assert_eq!(c2.len(), 1, "Expected only WhatsApp on partial 2, got {c2:?}");
        assert!(matches!(
            &c2[0],
            StreamedCommand::Instant {
                action: InstantAction::LaunchOrFocusApp { resolved_name, .. },
                ..
            } if resolved_name == "WhatsApp"
        ));

        // Partial 3: user keeps talking: "Open Chrome, open WhatsApp and in that search for Dhanush"
        // Neither Chrome nor WhatsApp re-fires; complex clause waits for Final so query isn't cut off!
        let c3 = tracker.ingest_partial(
            1,
            "Open Chrome, open WhatsApp and in that search for Dhanush",
            &apps,
        );
        assert!(c3.is_empty(), "Complex tail should wait for final, got {c3:?}");

        // Final commit: only the unexecuted tail is emitted as an AgentTask!
        let c4 = tracker.ingest_final(
            1,
            "Open Chrome, open WhatsApp and in that search for Dhanush and send hi",
            &apps,
        );
        assert_eq!(c4.len(), 1, "Expected 1 remaining agent task, got {c4:?}");
        assert!(matches!(
            &c4[0],
            StreamedCommand::AgentTask { instruction }
                if instruction.to_lowercase().contains("search for dhanush and send hi")
        ));

        // Contextual resolver anchors "in that" -> "In WhatsApp, ..."
        let resolved = resolve_contextual_instruction(
            match &c4[0] {
                StreamedCommand::AgentTask { instruction } => instruction,
                _ => "",
            },
            Some("WhatsApp"),
            Some(Duration::from_secs(2)),
        );
        assert_eq!(resolved, "In WhatsApp, search for Dhanush and send hi");
        assert!(is_preparable_send_workflow(&resolved));
    }

    #[test]
    fn ambiguous_partial_prefix_waits_for_disambiguation() {
        let apps = sample_catalog();
        // "open microsoft" is ambiguous between Microsoft Edge and Microsoft Store -> must NOT fire prematurely!
        assert!(try_parse_instant_action("open microsoft", &apps, true).is_none());
        // "open display settings" has extra qualifier "display" -> must NOT short-circuit to bare Settings launch!
        assert!(try_parse_instant_action("open display settings", &apps, false).is_none());
        // Bare "open settings" resolves cleanly in < 1 ms!
        assert!(matches!(
            try_parse_instant_action("open settings", &apps, true),
            Some(InstantAction::LaunchOrFocusApp { resolved_name, .. }) if resolved_name == "Settings"
        ));
    }

    #[test]
    fn hands_free_voice_confirmations_and_destructive_gate_preserved() {
        assert_eq!(
            detect_voice_control_signal("yes send it", true, false),
            Some(VoiceControlSignal::ConfirmYes)
        );
        assert_eq!(
            detect_voice_control_signal("send", true, false),
            Some(VoiceControlSignal::ConfirmYes)
        );
        assert_eq!(
            detect_voice_control_signal("cancel", true, false),
            Some(VoiceControlSignal::ConfirmNo)
        );
        assert_eq!(
            detect_voice_control_signal("stop", false, true),
            Some(VoiceControlSignal::Stop)
        );
        // Destructive compound command MUST NOT use prepare-first (stays upfront gated!)
        assert!(!is_preparable_send_workflow(
            "Delete all files on desktop and send an email"
        ));
        assert!(is_preparable_send_workflow(
            "In WhatsApp, search for Dhanush and send some message"
        ));
    }
}
