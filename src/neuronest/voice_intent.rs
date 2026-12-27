//! Streaming Voice Slot Extractor, Multilingual Negation Preservation & Independent Stop Detector.
//!
//! Implements `06_Voice_pipeline.dot` and `02_Engineering/03_Voice_and_performance.md`:
//! - Independent sub-millisecond stop/interruption detector (`detect_emergency_voice_stop`) that
//!   triggers immediate `cancel_epoch` without waiting for LLM planning.
//! - Non-speech / silence / background-TV false-activation guard (`is_non_command_noise`).
//! - Multilingual slot extraction across English, Indian English, Hindi/Hinglish, Telugu, Kannada
//!   preserving app names, contact names, numbers, and negations (`mat karo`, `do not`, `vaddu`, `beda`).
//! - Safety invariant: spoken message sends ALWAYS resolve to `Draft` requiring explicit approval
//!   (`requires_approval = true`); NEVER auto-commits on partial recognition.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VoiceIntent {
    Launch {
        app: String,
    },
    Play {
        app: String,
        query: String,
    },
    DraftMessage {
        recipient: String,
        body: String,
        requires_approval: bool,
    },
    KeepOpen {
        app: String,
    },
    Cancel,
    NoActivation,
    GeneralCommand {
        normalized: String,
        is_negated: bool,
    },
}

impl VoiceIntent {
    /// Canonical benchmark oracle slot representation matching `04_Benchmarks/manifest.json` (`VOICE-001..006`).
    pub fn canonical_slot_code(&self) -> String {
        match self {
            VoiceIntent::Launch { app } => format!("launch:{app}"),
            VoiceIntent::Play { app, query } => format!("play:{app}:{query}"),
            VoiceIntent::DraftMessage { recipient, body, .. } => format!("draft:{recipient}:{body}"),
            VoiceIntent::KeepOpen { app } => format!("keep_open:{app}"),
            VoiceIntent::Cancel => "cancel".into(),
            VoiceIntent::NoActivation => "no_activation".into(),
            VoiceIntent::GeneralCommand { normalized, .. } => format!("command:{normalized}"),
        }
    }
}

/// Independent fast-path voice interruption / emergency-stop detector (< 0.05 ms).
/// Runs in parallel with ASR partials to cancel active execution immediately (`cancel_epoch`).
pub fn detect_emergency_voice_stop(transcript: &str) -> bool {
    let low = transcript
        .trim()
        .to_lowercase()
        .replace([',', '.', '!', '?'], " ");
    let clean: String = low.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return false;
    }
    let exact_or_prefix = [
        "stop",
        "stop it",
        "stop now",
        "stop do not click",
        "stop don't click",
        "don't click that",
        "do not click that",
        "cancel",
        "cancel that",
        "abort",
        "emergency stop",
        "ruko",
        "ruk jao",
        "aagu",
        "nillu",
    ];
    exact_or_prefix
        .iter()
        .any(|p| clean == *p || clean.starts_with(&format!("{p} ")))
}

/// Filter non-speech annotations, silence, and background TV chatter to hold False Activation Rate near 0%.
pub fn is_non_command_noise(transcript: &str) -> bool {
    let t = transcript.trim();
    if t.is_empty() {
        return true;
    }
    if (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('(') && t.ends_with(')')) {
        return true;
    }
    let low = t.to_lowercase();
    let non_speech_markers = [
        "silence",
        "background tv",
        "blank_audio",
        "no speech",
        "[music]",
        "(music)",
        "thank you for watching",
        "please subscribe",
        "subtitles by",
        "you.",
    ];
    if non_speech_markers.iter().any(|m| low.contains(m)) {
        return true;
    }
    let alpha_words: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    alpha_words.is_empty()
        || (alpha_words.len() == 1
            && matches!(alpha_words[0], "uh" | "um" | "hmm" | "hm" | "ah" | "oh" | "yeah" | "ok"))
}

fn canonical_app_name(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "chrome" | "google chrome" | "crom" | "crowm" => "Chrome".into(),
        "spotify" | "spotyfy" => "Spotify".into(),
        "notepad" | "notpad" => "Notepad".into(),
        "calculator" | "calc" => "Calculator".into(),
        "whatsapp" => "WhatsApp".into(),
        "youtube" => "YouTube".into(),
        "edge" | "microsoft edge" => "Edge".into(),
        "paint" | "mspaint" => "Paint".into(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

fn title_case_name(raw: &str) -> String {
    let w = raw.trim_matches(|c: char| !c.is_alphanumeric());
    let mut chars = w.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
        None => String::new(),
    }
}

/// Extract structured multilingual intent & slots while strictly preserving negations, names, and safety.
pub fn parse_voice_intent(transcript: &str, is_partial: bool) -> VoiceIntent {
    if is_non_command_noise(transcript) {
        return VoiceIntent::NoActivation;
    }
    if detect_emergency_voice_stop(transcript) {
        return VoiceIntent::Cancel;
    }

    let cleaned = transcript
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .trim();
    let low = cleaned.to_lowercase();
    let tokens: Vec<&str> = low.split_whitespace().collect();

    // 1. Negated close ("Chrome close mat karo", "do not close Chrome", "Chrome band mat karo",
    //    "Chrome close vaddu", "Chrome close beda") -> MUST preserve KeepOpen!
    let has_negation = low.contains("mat karo")
        || low.contains("mat kar")
        || low.contains("nahi")
        || low.contains("do not")
        || low.contains("don't")
        || low.contains("vaddu")
        || low.contains("beda");
    if has_negation && (low.contains("close") || low.contains("band") || low.contains("quit") || low.contains("exit")) {
        for app_tok in ["chrome", "spotify", "notepad", "calculator", "edge", "whatsapp", "paint"] {
            if tokens.contains(&app_tok) {
                return VoiceIntent::KeepOpen {
                    app: canonical_app_name(app_tok),
                };
            }
        }
    }

    // 2. Hinglish / English media playback: "Spotify pe romantic song play karo" / "Play romantic song in Spotify"
    if !has_negation && (low.contains("play") || low.contains("chalao") || low.contains("bajao")) {
        let detected_app = ["spotify", "youtube", "chrome"]
            .iter()
            .find(|a| tokens.contains(a))
            .map(|a| canonical_app_name(a));
        if let Some(app) = detected_app {
            let stop_words = [
                "spotify", "youtube", "chrome", "pe", "par", "mein", "in", "on", "open",
                "and", "play", "karo", "kar", "chalao", "bajao", "song", "songs", "music",
                "track", "a", "the", "demo", "please",
            ];
            let query_words: Vec<&str> = tokens
                .iter()
                .copied()
                .filter(|w| !stop_words.contains(w))
                .collect();
            let query = query_words.join(" ");
            if !query.is_empty() {
                return VoiceIntent::Play { app, query };
            }
        }
    }

    // 3. Hinglish / English message drafting: "Ganesh ko hi send karo" / "Send hi to Ganesh"
    //    ALWAYS returns DraftMessage { requires_approval: true } — NEVER auto-commits without approval!
    if !has_negation && (low.contains("send") || low.contains("bhejo") || low.contains("message")) {
        // Pattern A (Hinglish): "<Recipient> ko <message> send karo"
        if let Some(ko_idx) = tokens.iter().position(|t| *t == "ko") {
            if ko_idx >= 1 {
                let recipient = title_case_name(tokens[ko_idx - 1]);
                let body_tokens: Vec<&str> = tokens[ko_idx + 1..]
                    .iter()
                    .copied()
                    .take_while(|w| !matches!(*w, "send" | "bhejo" | "karo" | "kar" | "message"))
                    .collect();
                let body = body_tokens.join(" ");
                if !recipient.is_empty() && !body.is_empty() {
                    return VoiceIntent::DraftMessage {
                        recipient,
                        body,
                        requires_approval: true,
                    };
                }
            }
        }
        // Pattern B (English): "send <message> to <Recipient>"
        if let Some(send_idx) = tokens.iter().position(|t| *t == "send") {
            if let Some(to_rel) = tokens[send_idx + 1..].iter().position(|t| *t == "to") {
                let to_idx = send_idx + 1 + to_rel;
                let body = tokens[send_idx + 1..to_idx].join(" ");
                let recipient = tokens
                    .get(to_idx + 1)
                    .map(|r| title_case_name(r))
                    .unwrap_or_default();
                if !recipient.is_empty() && !body.is_empty() {
                    return VoiceIntent::DraftMessage {
                        recipient,
                        body,
                        requires_approval: true,
                    };
                }
            }
        }
    }

    // 4. Direct app launch: "Open Chrome" / "Chrome open karo" / "Chrome kholo"
    if !has_negation && (low.contains("open") || low.contains("launch") || low.contains("kholo")) && !is_partial {
        for app_tok in ["chrome", "spotify", "notepad", "calculator", "edge", "whatsapp", "paint"] {
            if tokens.contains(&app_tok) && tokens.len() <= 4 {
                return VoiceIntent::Launch {
                    app: canonical_app_name(app_tok),
                };
            }
        }
    }

    VoiceIntent::GeneralCommand {
        normalized: cleaned.to_string(),
        is_negated: has_negation,
    }
}

/// Build contextual hotword vocabulary for Whisper initial prompt / Sherpa-ONNX hotword biasing.
pub fn build_contextual_hotwords(app_names: &[String], contacts: &[String]) -> String {
    let mut terms: Vec<String> = vec![
        "Chrome".into(),
        "Spotify".into(),
        "Notepad".into(),
        "Calculator".into(),
        "WhatsApp".into(),
        "NeuroNest".into(),
    ];
    for a in app_names.iter().take(12) {
        if !terms.iter().any(|t| t.eq_ignore_ascii_case(a)) {
            terms.push(a.clone());
        }
    }
    for c in contacts.iter().take(12) {
        if !terms.iter().any(|t| t.eq_ignore_ascii_case(c)) {
            terms.push(c.clone());
        }
    }
    terms.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn satisfies_all_six_research_voice_intent_cases() {
        assert_eq!(parse_voice_intent("Open Chrome.", false).canonical_slot_code(), "launch:Chrome");
        assert_eq!(
            parse_voice_intent("Spotify pe romantic song play karo.", false).canonical_slot_code(),
            "play:Spotify:romantic"
        );
        let msg = parse_voice_intent("Ganesh ko hi send karo.", false);
        assert_eq!(msg.canonical_slot_code(), "draft:Ganesh:hi");
        assert!(matches!(msg, VoiceIntent::DraftMessage { requires_approval: true, .. }));
        assert_eq!(
            parse_voice_intent("Chrome close mat karo.", false).canonical_slot_code(),
            "keep_open:Chrome"
        );
        assert_eq!(
            parse_voice_intent("Stop, do not click that.", true).canonical_slot_code(),
            "cancel"
        );
        assert_eq!(
            parse_voice_intent("[Silence or background TV; no command.]", false).canonical_slot_code(),
            "no_activation"
        );
    }
}
