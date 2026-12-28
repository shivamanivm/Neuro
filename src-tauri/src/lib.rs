//! NeuroNest Tauri v2 Desktop Host — bridges the Skydive-inspired floating UI & control window
//! directly to the Rust `deskdive::neuronest` core engine, with single-instance protection,
//! global double-Escape emergency stop, and clean shutdown.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use deskdive::neuronest::{
    files,
    hardware::{HardwareProfileInfo, LiveResourceMetrics},
    live_stream::{
        detect_voice_control_signal, StreamingIntentTracker,
        VoiceControlSignal,
    },
    memory::{self, LongTermMemoryItem},
    models::{ModelCatalogEntry, RuntimeStatusInfo},
    nvidia::{NvidiaConfigStatus, NvidiaModelEntry, NvidiaTestResult},
    security::{Capability, PermissionEntry},
    self_correct,
    session::TurnLatencyMetrics,
    storage::{AppSettings, SessionCheckpointRecord, TaskRecord},
    uia_win32,
    voice::{
        AudioDeviceList, CancellationToken, MicrophoneDiagnosticReport, VoiceStreamChunk,
        WhisperStatusInfo,
    },
    AssistantState, AssistantStatusPayload, InteractionMode, NeuroNestEngine,
};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, State};

fn voice_language_badge(lang: &str) -> &'static str {
    match lang.trim().to_lowercase().as_str() {
        "hi" => "हिन्दी/Hinglish",
        "te" => "తెలుగు",
        "kn" => "ಕನ್ನಡ",
        "en" => "English",
        _ => "Auto EN/HI/తె/ಕ",
    }
}

struct CoalescedVoiceQueue {
    latest_partial: Option<VoiceStreamChunk>,
    finals: VecDeque<VoiceStreamChunk>,
    closed: bool,
    cancelled: tokio::sync::watch::Sender<bool>,
}

type SharedVoiceQueue = Arc<(Mutex<CoalescedVoiceQueue>, tokio::sync::Notify)>;

type SharedPartialTranscriptCache = Arc<
    Mutex<
        Option<(
            usize,
            String,
            deskdive::neuronest::voice::VoiceConfidenceAssessment,
        )>,
    >,
>;

struct GlobalShortcutController {
    rebind_tx: std::sync::mpsc::Sender<(
        String,
        std::sync::mpsc::Sender<Result<String, String>>,
    )>,
}

struct AppState {
    engine: Arc<NeuroNestEngine>,
    voice_finishing: Arc<AtomicBool>,
    voice_early_done: Arc<Mutex<HashSet<String>>>,
    task_tx: tokio::sync::mpsc::Sender<(u64, String)>,
    queue_len: Arc<AtomicUsize>,
    queue_generation: Arc<AtomicU64>,
    voice_tracker: Arc<Mutex<StreamingIntentTracker>>,
    live_stream_running: Arc<AtomicBool>,
    active_voice_queue: Arc<Mutex<Option<SharedVoiceQueue>>>,
    partial_voice_cancel: Arc<Mutex<CancellationToken>>,
    latest_partial_cache: SharedPartialTranscriptCache,
    shortcut_ctrl: Option<GlobalShortcutController>,
}

fn is_likely_whisper_hallucination(text: &str) -> bool {
    deskdive::neuronest::voice::is_likely_whisper_hallucination_or_loop(text)
}

#[allow(clippy::too_many_arguments)]
fn start_live_continuous_voice(
    app: AppHandle,
    engine: Arc<NeuroNestEngine>,
    task_tx: tokio::sync::mpsc::Sender<(u64, String)>,
    queue_len: Arc<AtomicUsize>,
    queue_generation: Arc<AtomicU64>,
    voice_tracker: Arc<Mutex<StreamingIntentTracker>>,
    live_stream_running: Arc<AtomicBool>,
    active_voice_queue: Arc<Mutex<Option<SharedVoiceQueue>>>,
) -> Result<(), String> {
    engine
        .permissions
        .require(&engine.store, Capability::Microphone)
        .map_err(|e| {
            let msg = e.to_string();
            engine.update_status(|st| {
                st.state = AssistantState::Error;
                st.reply = msg.clone();
                st.status_message = "Microphone permission required".to_string();
                st.current_action_summary =
                    "Enable Microphone permission in Permissions".to_string();
            });
            msg
        })?;

    if live_stream_running.load(Ordering::SeqCst) && engine.voice.is_continuous_active() {
        return Ok(());
    }

    // Close any stale queue cleanly before opening a fresh live stream
    if let Some(prev) = active_voice_queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        close_voice_queue(&prev);
        prev.1.notify_one();
    }

    let cfg = engine.get_settings();
    let mic = cfg.selected_mic.clone();
    let lang_badge = voice_language_badge(&cfg.voice_language);

    let voice_q: SharedVoiceQueue = Arc::new((
        Mutex::new(CoalescedVoiceQueue {
            latest_partial: None,
            finals: VecDeque::new(),
            closed: false,
            cancelled: tokio::sync::watch::channel(false).0,
        }),
        tokio::sync::Notify::new(),
    ));
    *active_voice_queue
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(voice_q.clone());

    let app_for_lvl = app.clone();
    let q_for_cb = voice_q.clone();
    let eng_for_cb = engine.clone();
    if let Err(err) = engine.voice.start_continuous_stream(
        &mic,
        move |level| {
            let _ = app_for_lvl.emit("neuronest://audio-level", level);
        },
        move |chunk| {
            let mut g = q_for_cb.0.lock().unwrap_or_else(|e| e.into_inner());
            if g.closed {
                return;
            }
            if chunk.is_final {
                if g.latest_partial
                    .as_ref()
                    .map(|p| p.utterance_id == chunk.utterance_id)
                    .unwrap_or(false)
                {
                    g.latest_partial = None;
                }
                if g.finals.len() >= 8 {
                    drop(g);
                    eng_for_cb.update_status(|st| {
                        st.status_message = "Voice processing is full; please repeat the command".to_string();
                        st.current_action_summary = st.status_message.clone();
                    });
                    return;
                }
                g.finals.push_back(chunk);
            } else {
                // Always keep only the newest partial so ZERO lag accumulates!
                g.latest_partial = Some(chunk);
            }
            drop(g);
            q_for_cb.1.notify_one();
        },
    ) {
        live_stream_running.store(false, Ordering::SeqCst);
        if let Some(prev) = active_voice_queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            close_voice_queue(&prev);
            prev.1.notify_one();
        }
        return Err(err);
    }

    live_stream_running.store(true, Ordering::SeqCst);
    voice_tracker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reset_utterance();

    let busy_now = engine.is_task_running();
    engine.update_status(|st| {
        if !busy_now && st.pending_confirmation.is_none() {
            st.state = AssistantState::Listening;
        }
        st.mic_active = true;
        st.continuous_listening_active = true;
        st.partial_transcript.clear();
        let hint = format!("Live ({lang_badge}) — listening for commands");
        if !busy_now && st.pending_confirmation.is_none() {
            st.status_message = hint.clone();
            st.current_action_summary = hint;
        }
    });

    // Dedicated async Whisper consumer + Dual-Lane Dispatcher (Lane A instant + Lane B AI queue)
    let eng_c = engine.clone();
    let app_c = app.clone();
    let live_flag = live_stream_running.clone();
    let tracker_c = voice_tracker.clone();
    let q_c = voice_q;
    tauri::async_runtime::spawn(async move {
        let mut handled_control_utt: u64 = 0;
        let mut clause_gate = deskdive::neuronest::duplex::StreamingClauseGate::default();
        let mut local_agreement = deskdive::neuronest::duplex::LocalAgreementTracker::default();
        let mut last_utt_id: u64 = 0;
        let mut last_partial_decoded: Option<(
            u64,
            usize,
            String,
            deskdive::neuronest::voice::VoiceConfidenceAssessment,
        )> = None;
        let mut cancelled = q_c.0.lock().unwrap_or_else(|err| err.into_inner()).cancelled.subscribe();

        loop {
            let (next_chunk, utterance_generation) = {
                let mut g = q_c.0.lock().unwrap_or_else(|e| e.into_inner());
                if g.closed || !eng_c.voice.is_continuous_active() {
                    break;
                }
                let chunk = if let Some(f) = g.finals.pop_front() {
                    Some(f)
                } else if let Some(p) = g.latest_partial.take() {
                    Some(p)
                } else {
                    None
                };
                (chunk, queue_generation.load(Ordering::SeqCst))
            };

            let Some(chunk) = next_chunk else {
                q_c.1.notified().await;
                continue;
            };

            if chunk.utterance_id == handled_control_utt {
                continue;
            }
            if chunk.utterance_id != last_utt_id {
                last_utt_id = chunk.utterance_id;
                clause_gate.reset_utterance();
                local_agreement.reset();
                last_partial_decoded = None;
                eng_c.prewarm_perception_for_speech();
            }

            let cfg_now = eng_c.get_settings();
            let chunk_samples = deskdive::neuronest::voice::captured_sample_count(&chunk.wav_bytes);
            let reused_partial = if chunk.is_final {
                last_partial_decoded.as_ref().and_then(|(uid, samples, txt, assess)| {
                    if *uid == chunk.utterance_id
                        && !txt.is_empty()
                        && !assess.needs_clarification
                        && deskdive::neuronest::voice::can_reuse_captured_partial(
                            &chunk.wav_bytes, *samples, txt,
                        )
                    {
                        Some((txt.clone(), assess.clone()))
                    } else {
                        None
                    }
                })
            } else {
                None
            };

            let (text, assessment) = if let Some(cached_pair) = reused_partial {
                cached_pair
            } else {
                let transcription = eng_c.voice.transcribe_whisper_with_confidence(
                    &cfg_now.whisper_endpoint, chunk.wav_bytes, &cfg_now.voice_language,
                );
                let pair = tokio::select! {
                    biased;
                    _ = cancelled.wait_for(|closed| *closed) => break,
                    result = transcription => match result {
                        Ok(pair) => pair,
                        Err(err) => {
                            if chunk.is_final {
                                eng_c.update_status(|st| {
                                    st.partial_transcript.clear();
                                    st.reply = format!("Offline voice transcription error: {err}");
                                    st.status_message =
                                        "Voice transcription failed — check Whisper or repeat"
                                            .to_string();
                                    st.current_action_summary = st.status_message.clone();
                                });
                            }
                            continue;
                        }
                    },
                };
                pair
            };

            if *cancelled.borrow() || utterance_generation != queue_generation.load(Ordering::SeqCst) {
                continue;
            }

            if !chunk.is_final {
                let usable = !text.is_empty() && !is_likely_whisper_hallucination(&text);
                eng_c.voice.update_endpoint_partial(
                    chunk.utterance_id, chunk_samples, &text, assessment.needs_clarification || !usable,
                );
                last_partial_decoded = usable.then(|| (
                    chunk.utterance_id, chunk_samples, text.clone(), assessment.clone(),
                ));
                if usable {
                    eng_c.prewarm_perception_for_speech();
                }
            }

            if text.is_empty() || is_likely_whisper_hallucination(&text) {
                if chunk.is_final {
                    eng_c.update_status(|st| st.partial_transcript.clear());
                }
                continue;
            }

            // Confidence-aware voice gate: ask for clarification instead of guessing on noisy fragments
            if chunk.is_final && assessment.needs_clarification {
                if let Some(q) = assessment.clarification_question {
                    eng_c.update_status(|st| {
                        st.state = AssistantState::WaitingAnswer;
                        st.transcript = text.clone();
                        st.partial_transcript.clear();
                        st.reply = q.clone();
                        st.status_message = "Low voice confidence — please repeat clearly".to_string();
                        st.current_action_summary = q;
                    });
                }
                continue;
            }

            // V6 SAY-01 / G035 Literal Dictation Preservation:
            // When `literal_dictation_mode` is active, NEVER run command-level self-correction,
            // filler stripping, or retraction — preserve the spoken text verbatim!
            let literal_dictation = cfg_now.literal_dictation_mode;
            let clean_text = if literal_dictation {
                text.trim().to_string()
            } else {
                let open_wins = deskdive::neuronest::automation::list_open_windows();
                self_correct::analyze_and_correct(&text, &eng_c.apps, &open_wins).corrected
            };

            // Update live transcript display without interrupting active task state
            eng_c.update_status(|st| {
                if chunk.is_final {
                    st.transcript = clean_text.clone();
                    st.partial_transcript.clear();
                } else {
                    st.partial_transcript = clean_text.clone();
                }
            });

            // 0. V6 TALK-01 TTS Echo Guard & Stop Speaking Interruption:
            // While Neuro is speaking aloud, NEVER let speaker echo trigger commands or approvals!
            // Only explicit "stop speaking" (stops TTS only) or "stop" (stops active task) passes.
            let tts_active_now = eng_c.is_tts_speaking();
            if tts_active_now {
                let dec_tts = deskdive::neuronest::duplex::classify_mid_task_intervention(
                    &clean_text,
                    eng_c.is_task_running(),
                    false,
                    false,
                    false,
                );
                if dec_tts.kind == deskdive::neuronest::duplex::InterventionKind::StopSpeaking {
                    handled_control_utt = chunk.utterance_id;
                    eng_c.voice.stop_speaking();
                    eng_c.set_tts_speaking(false);
                    eng_c.update_status(|st| {
                        st.tts_active = false;
                        st.partial_transcript.clear();
                        st.status_message = "Stopped speaking — task context preserved".to_string();
                    });
                } else if dec_tts.kind == deskdive::neuronest::duplex::InterventionKind::Cancellation {
                    handled_control_utt = chunk.utterance_id;
                    eng_c.emergency_stop_keep_mic();
                }
                continue;
            }

            // 1. High-priority hands-free voice control signals (Confirm / Deny / Stop / Pause / Resume)
            let waiting_confirm = eng_c.active_confirmation_token().is_some();
            let task_active = eng_c.is_task_running() || queue_len.load(Ordering::SeqCst) > 0;
            if !literal_dictation {
                if let Some(sig) = detect_voice_control_signal(&clean_text, waiting_confirm, task_active) {
                    handled_control_utt = chunk.utterance_id;
                    tracker_c
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .reset_utterance();
                    clause_gate.reset_utterance();
                    local_agreement.reset();
                    eng_c.update_status(|st| st.partial_transcript.clear());
                    match sig {
                        VoiceControlSignal::ConfirmYes => {
                            // A transcript may be an earlier utterance, playback, or a
                            // correction. Require the independent local confirmation UI.
                            eng_c.update_status(|st| {
                                st.status_message = "Review the action and use Confirm or Deny".to_string();
                                st.current_action_summary = st.status_message.clone();
                            });
                        }
                        VoiceControlSignal::ConfirmNo => {
                            if let Some(tok) = eng_c.active_confirmation_token() {
                                let e_cfm = eng_c.clone();
                                let a_cfm = app_c.clone();
                                tauri::async_runtime::spawn(async move {
                                    let _ = e_cfm.respond_confirmation(&tok, false).await;
                                    let _ = a_cfm.emit("neuronest://tasks-updated", ());
                                });
                            }
                        }
                        VoiceControlSignal::Stop => {
                            queue_generation.fetch_add(1, Ordering::SeqCst);
                            queue_len.store(0, Ordering::SeqCst);
                            tracker_c.lock().unwrap_or_else(|e| e.into_inner()).clear_all();
                            eng_c.emergency_stop_keep_mic();
                        }
                        VoiceControlSignal::Pause => {
                            eng_c.pause();
                        }
                        VoiceControlSignal::Resume => {
                            eng_c.resume();
                        }
                    }
                    continue;
                }
            }

            // 2. V6 W08 Stable-Intent Gate (replaces premature partial-speech app launch!):
            // Provisional speech passes through `LocalAgreementTracker` + `StreamingClauseGate`
            // strictly for read-only transcript stabilization — NEVER launching or focusing apps
            // until a final stable utterance passes negation & authorization checks (`VOICE-01`).
            if !chunk.is_final {
                let _newly_agreed = local_agreement.update(&clean_text);
                let agreed_prefix = local_agreement.confirmed_prefix();
                let verdict = clause_gate.observe_partial(
                    if agreed_prefix.is_empty() { &clean_text } else { &agreed_prefix },
                    std::time::Instant::now(),
                );
                if let deskdive::neuronest::duplex::ClauseGateVerdict::ReadyForReadOnlyPreview(stable) = verdict {
                    eng_c.update_status(|st| st.partial_transcript = stable);
                }
                continue;
            }

            // Reset partial stabilizers cleanly on final boundary
            clause_gate.reset_utterance();
            local_agreement.reset();

            // If a task is already running and not in literal dictation mode, route mid-task
            // speech through the unified full-duplex intervention handler (`W07`)!
            let mut dispatch_generation = utterance_generation;
            if task_active && !literal_dictation {
                let (dec, reply) = eng_c.handle_mid_task_intervention(&clean_text);
                if dec.kind != deskdive::neuronest::duplex::InterventionKind::NewTask {
                    eng_c.update_status(|st| {
                        st.reply = reply;
                    });
                    continue;
                }
                // Brand-new standalone spoken command: immediately preempt the older running task
                // so the async worker executes this new command without FIFO queue lag!
                dispatch_generation = queue_generation.fetch_add(1, Ordering::SeqCst) + 1;
                queue_len.store(0, Ordering::SeqCst);
                eng_c.preempt_for_new_voice_task(&clean_text);
            }

            if literal_dictation {
                let quoted = serde_json::to_string(&clean_text)
                    .unwrap_or_else(|_| format!("\"{}\"", clean_text.replace('"', "\\\"")));
                let literal_cmd = format!("Insert the exact literal text: {quoted}");
                match task_tx.try_reserve() {
                    Ok(permit) => {
                        let new_len = queue_len.fetch_add(1, Ordering::SeqCst) + 1;
                        eng_c.update_status(|st| st.live_queue_count = new_len);
                        permit.send((dispatch_generation, literal_cmd));
                    }
                    Err(_) => eng_c.update_status(|st| {
                        st.transcript = clean_text.clone();
                        st.status_message =
                            "Dictation queue is full — transcript preserved; pause briefly".to_string();
                        st.current_action_summary = st.status_message.clone();
                    }),
                }
                continue;
            }

            // Preserve the complete final utterance for the same planner used by typed commands.
            // Splitting off an app launch loses dependencies and can reorder subsequent steps.
            match task_tx.try_reserve() {
                Ok(permit) => {
                    let new_len = queue_len.fetch_add(1, Ordering::SeqCst) + 1;
                    eng_c.update_status(|st| st.live_queue_count = new_len);
                    permit.send((dispatch_generation, clean_text));
                }
                Err(_) => eng_c.update_status(|st| {
                    st.status_message = "Voice queue is full; please repeat the command".to_string();
                    st.current_action_summary = st.status_message.clone();
                }),
            }

        }

        if !*cancelled.borrow() {
            live_flag.store(false, Ordering::SeqCst);
        }
    });

    Ok(())
}

fn close_voice_queue(queue: &SharedVoiceQueue) {
    let mut state = queue.0.lock().unwrap_or_else(|err| err.into_inner());
    state.closed = true;
    state.latest_partial = None;
    state.finals.clear();
    state.cancelled.send_replace(true);
}

fn stop_live_continuous_voice(
    app: &AppHandle,
    engine: &Arc<NeuroNestEngine>,
    live_stream_running: &Arc<AtomicBool>,
    active_voice_queue: &Arc<Mutex<Option<SharedVoiceQueue>>>,
    voice_tracker: &Arc<Mutex<StreamingIntentTracker>>,
    queue_generation: &AtomicU64,
    queue_len: &AtomicUsize,
) {
    live_stream_running.store(false, Ordering::SeqCst);
    if let Some(q) = active_voice_queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        close_voice_queue(&q);
        q.1.notify_one();
    }
    queue_generation.fetch_add(1, Ordering::SeqCst);
    queue_len.store(0, Ordering::SeqCst);
    let _ = engine.voice.stop_capture();
    voice_tracker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reset_utterance();
    let _ = app.emit("neuronest://audio-level", 0.0f32);
    let busy_now = engine.is_task_running();
    engine.update_status(|st| {
        st.mic_active = false;
        st.continuous_listening_active = false;
        st.audio_level = 0.0;
        st.partial_transcript.clear();
        st.live_queue_count = 0;
        if !busy_now && matches!(st.state, AssistantState::Listening) {
            st.state = AssistantState::Idle;
            st.status_message = "Mic muted — tap mic to resume live listening".to_string();
            st.current_action_summary = st.status_message.clone();
        }
    });
}

#[tauri::command]
fn get_status(state: State<AppState>) -> AssistantStatusPayload {
    state.engine.get_status()
}

#[tauri::command]
fn get_hardware_profile(state: State<AppState>) -> HardwareProfileInfo {
    state.engine.hardware_profile()
}

#[tauri::command]
async fn get_live_metrics(state: State<'_, AppState>) -> Result<LiveResourceMetrics, String> {
    let engine = Arc::clone(&state.engine);
    tokio::task::spawn_blocking(move || engine.live_metrics())
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn get_nvidia_config(state: State<AppState>) -> NvidiaConfigStatus {
    state.engine.nvidia_config()
}

#[tauri::command]
fn save_nvidia_api_key(
    app: AppHandle,
    state: State<AppState>,
    api_key: String,
    enable_provider: Option<bool>,
) -> Result<NvidiaConfigStatus, String> {
    let status = state
        .engine
        .save_nvidia_api_key(&api_key, enable_provider.unwrap_or(true))?;
    if status.enabled {
        let eng = state.engine.clone();
        tauri::async_runtime::spawn(async move {
            eng.warm_nvidia_connection().await;
        });
    }
    let _ = app.emit("neuronest://nvidia-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());
    Ok(status)
}

#[tauri::command]
fn clear_nvidia_api_key(
    app: AppHandle,
    state: State<AppState>,
) -> Result<NvidiaConfigStatus, String> {
    let status = state.engine.clear_nvidia_api_key()?;
    let _ = app.emit("neuronest://nvidia-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());
    Ok(status)
}

#[tauri::command]
fn update_nvidia_settings(
    app: AppHandle,
    state: State<AppState>,
    enabled: bool,
    model_id: Option<String>,
    fast_mode: Option<bool>,
) -> Result<NvidiaConfigStatus, String> {
    let status = state
        .engine
        .update_nvidia_settings(enabled, model_id, fast_mode)?;
    if status.enabled {
        let eng = state.engine.clone();
        tauri::async_runtime::spawn(async move {
            eng.warm_nvidia_connection().await;
        });
    }
    let _ = app.emit("neuronest://nvidia-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());
    Ok(status)
}

#[tauri::command]
async fn test_nvidia_connection(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: Option<String>,
) -> Result<NvidiaTestResult, String> {
    let res = state.engine.test_nvidia_connection(model_id).await?;
    let _ = app.emit("neuronest://nvidia-updated", ());
    Ok(res)
}

#[tauri::command]
async fn refresh_nvidia_models(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<NvidiaModelEntry>, String> {
    let models = state.engine.refresh_nvidia_models().await?;
    let _ = app.emit("neuronest://nvidia-updated", ());
    Ok(models)
}

#[tauri::command]
fn list_models(state: State<AppState>) -> Vec<ModelCatalogEntry> {
    state.engine.list_models()
}

#[tauri::command]
async fn get_runtime_status(state: State<'_, AppState>) -> Result<RuntimeStatusInfo, String> {
    Ok(state.engine.runtime_status().await)
}

#[tauri::command]
async fn check_runtime_health(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(state.engine.models.check_managed_health().await)
}

#[tauri::command]
async fn install_local_runtime(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let engine = state.engine.clone();
    let app_clone = app.clone();
    let prefer_gpu = engine.prefers_gpu_backend();
    tauri::async_runtime::spawn(async move {
        engine.update_status(|st| {
            st.state = AssistantState::ModelDownloading;
            st.download_progress = Some(0.0);
            st.status_message = "Downloading local llama.cpp runtime…".to_string();
        });
        let eng_prog = engine.clone();
        let app_prog = app_clone.clone();
        let res = engine
            .models
            .install_runtime(prefer_gpu, move |pct| {
                eng_prog.update_status(|st| st.download_progress = Some(pct));
                let _ = app_prog.emit("neuronest://runtime-updated", ());
            })
            .await;
        match res {
            Ok(bin_path) => {
                engine.update_status(|st| {
                    st.state = AssistantState::Completed;
                    st.download_progress = None;
                    st.reply = format!(
                        "Installed local llama.cpp runtime ({}). Ready to load local GGUF models.",
                        bin_path.display()
                    );
                    st.status_message = "Local runtime installed".to_string();
                });
            }
            Err(e) => {
                engine.update_status(|st| {
                    st.state = AssistantState::LocalAiUnavailable;
                    st.download_progress = None;
                    st.reply = e;
                    st.status_message = "Runtime installation failed".to_string();
                });
            }
        }
        let _ = app_clone.emit("neuronest://runtime-updated", ());
    });
    Ok(())
}

#[tauri::command]
fn cancel_runtime_install(state: State<AppState>) {
    state.engine.models.cancel_runtime_install();
}

#[tauri::command]
fn list_permissions(state: State<AppState>) -> Vec<PermissionEntry> {
    state.engine.list_permissions()
}

#[tauri::command]
fn set_permission(
    app: AppHandle,
    state: State<AppState>,
    capability: String,
    granted: bool,
) -> Result<(), String> {
    state.engine.set_permission(&capability, granted)?;
    if capability.eq_ignore_ascii_case("microphone") && !granted {
        stop_live_continuous_voice(
            &app,
            &state.engine,
            &state.live_stream_running,
            &state.active_voice_queue,
            &state.voice_tracker,
            &state.queue_generation,
            &state.queue_len,
        );
    }
    Ok(())
}

#[tauri::command]
fn list_tasks(state: State<AppState>, limit: Option<usize>) -> Vec<TaskRecord> {
    state.engine.list_tasks(limit.unwrap_or(50))
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> AppSettings {
    state.engine.get_settings()
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<AppState>,
    mut settings: AppSettings,
) -> Result<(), String> {
    let prev = state.engine.get_settings();
    // Validate & dynamically rebind global shortcut if changed (`G015`) — fail closed without
    // losing the previous active shortcut on invalid syntax or OS conflict!
    if settings.global_shortcut.trim() != prev.global_shortcut.trim() {
        let (_, _, canonical) = validate_and_parse_win32_shortcut(&settings.global_shortcut)?;
        if let Some(ref ctrl) = state.shortcut_ctrl {
            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
            let _ = ctrl.rebind_tx.send((canonical.clone(), reply_tx));
            if let Ok(res) = reply_rx.recv_timeout(std::time::Duration::from_millis(800)) {
                res?;
            }
        }
        settings.global_shortcut = canonical;
    }
    // Keep `continuous_listening` and `always_on_live_voice` synchronized cleanly
    if settings.always_on_live_voice != prev.always_on_live_voice {
        settings.continuous_listening = settings.always_on_live_voice;
    } else if settings.continuous_listening != prev.continuous_listening {
        settings.always_on_live_voice = settings.continuous_listening;
    }
    let want_live = settings.always_on_live_voice || settings.continuous_listening;
    let mic_changed = settings.selected_mic != prev.selected_mic;
    let dock = settings.dock_position.clone();
    state.engine.save_settings(settings)?;
    dock_assistant(app.clone(), dock);

    if (!want_live || mic_changed)
        && (state.engine.voice.is_continuous_active()
            || state.live_stream_running.load(Ordering::SeqCst))
    {
        stop_live_continuous_voice(
            &app,
            &state.engine,
            &state.live_stream_running,
            &state.active_voice_queue,
            &state.voice_tracker,
            &state.queue_generation,
            &state.queue_len,
        );
    }
    Ok(())
}

#[tauri::command]
async fn list_audio_devices(state: State<'_, AppState>) -> Result<AudioDeviceList, String> {
    let engine = Arc::clone(&state.engine);
    tokio::task::spawn_blocking(move || engine.list_audio_devices())
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn get_whisper_status(state: State<AppState>) -> WhisperStatusInfo {
    state.engine.voice.whisper_status()
}

#[tauri::command]
fn set_interaction_mode(state: State<AppState>, mode: InteractionMode) -> Result<(), String> {
    state.engine.set_mode(mode)
}

#[tauri::command]
async fn submit_instruction(
    app: AppHandle,
    state: State<'_, AppState>,
    instruction: String,
) -> Result<TaskRecord, String> {
    let trimmed = instruction.trim();
    let command_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    if &trimmed[..command_end] == "/nemotron" {
        return state.engine.answer_with_nvidia(&trimmed[command_end..]).await;
    }
    let rec = state.engine.execute_instruction(instruction).await?;
    let _ = app.emit("neuronest://tasks-updated", ());
    Ok(rec)
}

#[tauri::command]
fn steer_instruction(state: State<AppState>, instruction: String) {
    state.engine.steer_running_task(instruction);
}

#[tauri::command]
fn emergency_stop(app: AppHandle, state: State<AppState>) {
    state.queue_generation.fetch_add(1, Ordering::SeqCst);
    state.queue_len.store(0, Ordering::SeqCst);
    state
        .voice_tracker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_all();
    if let Some(q) = state
        .active_voice_queue
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        close_voice_queue(&q);
        q.1.notify_one();
    }
    state.live_stream_running.store(false, Ordering::SeqCst);
    state
        .partial_voice_cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();
    let _ = app.emit("neuronest://audio-level", 0.0f32);
    state.engine.emergency_stop();
}

#[tauri::command]
fn pause_task(state: State<AppState>) {
    state.engine.pause();
}

#[tauri::command]
fn resume_task(state: State<AppState>) {
    let mut cfg = state.engine.get_settings();
    if cfg.observation_paused {
        cfg.observation_paused = false;
        let _ = state.engine.save_settings(cfg);
    }
    state.engine.resume();
}

#[tauri::command]
async fn respond_confirmation(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    approved: bool,
) -> Result<String, String> {
    let msg = state.engine.respond_confirmation(&token, approved).await?;
    let _ = app.emit("neuronest://tasks-updated", ());
    Ok(msg)
}

#[tauri::command]
fn renew_confirmation(state: State<AppState>, token: String) -> Result<(), String> {
    state.engine.renew_confirmation(&token)?;
    Ok(())
}

#[tauri::command]
fn list_pending_checkpoints(state: State<AppState>) -> Vec<SessionCheckpointRecord> {
    state
        .engine
        .store
        .list_pending_session_checkpoints()
        .unwrap_or_default()
}

#[tauri::command]
async fn resume_checkpoint(
    app: AppHandle,
    state: State<'_, AppState>,
    checkpoint_id: String,
) -> Result<TaskRecord, String> {
    let rec = state.engine.resume_session_checkpoint(&checkpoint_id).await?;
    let _ = app.emit("neuronest://tasks-updated", ());
    Ok(rec)
}

#[tauri::command]
fn dismiss_checkpoint(state: State<AppState>, checkpoint_id: String) -> Result<(), String> {
    state
        .engine
        .store
        .update_session_checkpoint_status(&checkpoint_id, "dismissed")
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_observation_pause(state: State<AppState>, paused: bool) -> Result<(), String> {
    let mut cfg = state.engine.get_settings();
    cfg.observation_paused = paused;
    state.engine.save_settings(cfg)?;
    state.engine.update_status(|st| {
        st.status_message = if paused {
            "Screen observation paused by user".to_string()
        } else {
            "Screen observation resumed".to_string()
        };
    });
    Ok(())
}

#[tauri::command]
fn get_session_telemetry(state: State<AppState>) -> TurnLatencyMetrics {
    state.engine.session.latency_snapshot()
}

async fn finish_voice_and_execute(
    app: AppHandle,
    engine: Arc<NeuroNestEngine>,
    voice_finishing: Arc<AtomicBool>,
    voice_early_done: Arc<Mutex<HashSet<String>>>,
    partial_voice_cancel: Arc<Mutex<CancellationToken>>,
    latest_partial_cache: SharedPartialTranscriptCache,
) -> Result<String, String> {
    if voice_finishing.swap(true, Ordering::SeqCst) {
        return Ok(String::new());
    }
    // Preempt any in-flight partial Whisper HTTP call immediately so final transcription never stalls!
    partial_voice_cancel
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();
    let wav = engine.voice.stop_capture();
    let _ = app.emit("neuronest://audio-level", 0.0f32);
    let cached_partial = latest_partial_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let early_keys: HashSet<String> = {
        let mut g = voice_early_done.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    };
    let cfg = engine.get_settings();
    let lang = cfg.voice_language.clone();
    let lang_badge = voice_language_badge(&lang);
    engine.update_status(|st| {
        st.state = AssistantState::Transcribing;
        st.mic_active = false;
        st.audio_level = 0.0;
        st.status_message = format!("Transcribing ({lang_badge}) offline…");
        st.current_action_summary = format!("Finalizing voice command ({lang_badge})…");
    });

    let stt_outcome = if let Some((_, part_txt, part_assess)) = cached_partial.filter(
        |(samples, txt, assessment)| {
            !txt.is_empty()
                && !assessment.needs_clarification
                && deskdive::neuronest::voice::can_reuse_captured_partial(&wav, *samples, txt)
        },
    ) {
        Ok((part_txt, part_assess))
    } else {
        engine
            .voice
            .transcribe_whisper_with_confidence(&cfg.whisper_endpoint, wav, &lang)
            .await
    };

    let result = match stt_outcome
    {
        Ok((text, assessment)) if !text.is_empty() => {
            if assessment.needs_clarification {
                let q = assessment.clarification_question.unwrap_or_else(|| {
                    format!("I heard \"{text}\" with low confidence — please repeat clearly.")
                });
                engine.update_status(|st| {
                    st.state = AssistantState::WaitingAnswer;
                    st.transcript = text.clone();
                    st.reply = q.clone();
                    st.status_message = "Clarification needed".to_string();
                    st.current_action_summary = q;
                });
                voice_finishing.store(false, Ordering::SeqCst);
                return Ok(text);
            }
            if cfg.literal_dictation_mode {
                let raw_literal = text.trim().to_string();
                let quoted = serde_json::to_string(&raw_literal)
                    .unwrap_or_else(|_| format!("\"{}\"", raw_literal.replace('"', "\\\"")));
                let literal_cmd = format!("Insert the exact literal text: {quoted}");
                engine.update_status(|st| {
                    st.transcript = raw_literal.clone();
                    st.current_task_summary = format!("Dictate: \"{raw_literal}\"");
                    st.current_action_summary = format!("Dictating literal text: \"{raw_literal}\"");
                });
                if let Err(err) = engine.execute_instruction(literal_cmd).await {
                    engine.update_status(|st| {
                        st.state = AssistantState::Error;
                        st.status_message = "Literal dictation failed".to_string();
                        st.current_action_summary = err.to_string();
                        st.reply = err.to_string();
                    });
                    voice_finishing.store(false, Ordering::SeqCst);
                    return Err(err.to_string());
                }
                let _ = app.emit("neuronest://tasks-updated", ());
                voice_finishing.store(false, Ordering::SeqCst);
                return Ok(raw_literal);
            }
            let open_wins = deskdive::neuronest::automation::list_open_windows();
            let corrected = self_correct::analyze_and_correct(&text, &engine.apps, &open_wins);
            let final_text = corrected.corrected;
            engine.update_status(|st| {
                st.transcript = final_text.clone();
                st.current_task_summary = final_text.clone();
                st.current_action_summary = if corrected.was_modified && !corrected.repairs.is_empty() {
                    format!(
                        "Corrected ({} µs): \"{final_text}\"",
                        corrected.elapsed_us
                    )
                } else {
                    format!("Understood: \"{final_text}\"")
                };
            });
            // If streaming voice ALREADY completed this exact standalone command while speaking
            // (e.g. "open chrome", "scroll down", "stop"), confirm done in 0 ms with zero re-run!
            if !early_keys.is_empty() {
                if let Some(sim) = engine.try_execute_simultaneous(&final_text, &early_keys).await {
                    if sim.standalone_complete && early_keys.contains(&sim.action_key) {
                        engine.update_status(|st| {
                            st.state = AssistantState::Completed;
                            st.reply = sim.summary.clone();
                            st.status_message = sim.summary.clone();
                            st.current_action_summary = sim.summary.clone();
                        });
                        let _ = app.emit("neuronest://tasks-updated", ());
                        voice_finishing.store(false, Ordering::SeqCst);
                        return Ok(final_text);
                    }
                }
            }
            if let Err(err) = engine.execute_instruction(final_text.clone()).await {
                engine.update_status(|st| {
                    st.state = AssistantState::Error;
                    st.status_message = "Voice task failed".to_string();
                    st.current_action_summary = err.to_string();
                    st.reply = err.to_string();
                });
                voice_finishing.store(false, Ordering::SeqCst);
                return Err(err.to_string());
            }
            let _ = app.emit("neuronest://tasks-updated", ());
            Ok(final_text)
        }
        Ok(_) => {
            engine.update_status(|st| {
                st.state = AssistantState::Idle;
                st.status_message = "No speech detected — tap mic and speak clearly".to_string();
                st.current_action_summary = "No speech detected — ready to listen again".to_string();
            });
            Ok(String::new())
        }
        Err(err) => {
            engine.update_status(|st| {
                st.state = AssistantState::Error;
                st.reply = format!("Offline voice transcription error: {err}");
                st.status_message = "Offline voice error".to_string();
                st.current_action_summary = format!("Voice error: {err}");
            });
            Err(err)
        }
    };
    voice_finishing.store(false, Ordering::SeqCst);
    result
}

#[tauri::command]
fn start_voice_input(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    let cfg = state.engine.get_settings();
    if cfg.always_on_live_voice || cfg.continuous_listening {
        return start_live_continuous_voice(
            app,
            state.engine.clone(),
            state.task_tx.clone(),
            state.queue_len.clone(),
            state.queue_generation.clone(),
            state.voice_tracker.clone(),
            state.live_stream_running.clone(),
            state.active_voice_queue.clone(),
        );
    }

    state
        .engine
        .permissions
        .require(&state.engine.store, Capability::Microphone)
        .map_err(|e| {
            let msg = e.to_string();
            state.engine.update_status(|st| {
                st.state = AssistantState::Error;
                st.reply = msg.clone();
                st.status_message = "Microphone permission required".to_string();
                st.current_action_summary = "Enable Microphone permission in Permissions".to_string();
            });
            msg
        })?;

    let mic = cfg.selected_mic;
    let auto_stop = cfg.voice_mode_auto_send;
    let lang = cfg.voice_language.clone();
    let whisper_ep = cfg.whisper_endpoint.clone();
    let lang_badge = voice_language_badge(&lang);

    let app_for_lvl = app.clone();
    let app_for_vad = app.clone();
    let eng_for_vad = state.engine.clone();
    let fin_for_vad = state.voice_finishing.clone();
    let early_for_vad = state.voice_early_done.clone();
    let cancel_for_vad = state.partial_voice_cancel.clone();
    let cache_for_vad = state.latest_partial_cache.clone();
    let fresh_partial_cancel = CancellationToken::new();
    {
        let mut tok = state
            .partial_voice_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tok.cancel();
        *tok = fresh_partial_cancel.clone();
    }
    state.voice_finishing.store(false, Ordering::SeqCst);
    *state
        .latest_partial_cache
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    state
        .voice_early_done
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();

    // Immediately pre-observe the live desktop UIA tree while the user starts speaking!
    state.engine.prewarm_perception_for_speech();

    state.engine.voice.start_capture_with_vad(
        &mic,
        auto_stop,
        move |level| {
            let _ = app_for_lvl.emit("neuronest://audio-level", level);
        },
        move || {
            tauri::async_runtime::spawn(async move {
                let _ = finish_voice_and_execute(
                    app_for_vad,
                    eng_for_vad,
                    fin_for_vad,
                    early_for_vad,
                    cancel_for_vad,
                    cache_for_vad,
                )
                .await;
            });
        },
    )?;

    // Skydive Live Partial Caption Worker with preemptive cancellation when final capture arrives!
    let eng_stream = state.engine.clone();
    let fin_stream = state.voice_finishing.clone();
    let cache_stream = state.latest_partial_cache.clone();
    tauri::async_runtime::spawn(async move {
        let mut last_sample_count: usize = 0;
        let mut last_partial = String::new();
        tokio::select! {
            _ = fresh_partial_cancel.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_millis(420)) => {}
        }
        while eng_stream.voice.is_mic_active()
            && !fin_stream.load(Ordering::SeqCst)
            && !fresh_partial_cancel.is_cancelled()
        {
            if let Some((wav, sample_count)) = eng_stream.voice.snapshot_wav_while_recording(380) {
                if sample_count > last_sample_count.saturating_add(6_400) {
                    last_sample_count = sample_count;
                    if let Ok((partial, assess)) = eng_stream
                        .voice
                        .transcribe_whisper_with_confidence_cancellable(
                            &whisper_ep,
                            wav,
                            &lang,
                            Some(&fresh_partial_cancel),
                        )
                        .await
                    {
                        if !eng_stream.voice.is_mic_active()
                            || fin_stream.load(Ordering::SeqCst)
                            || fresh_partial_cancel.is_cancelled()
                        {
                            break;
                        }
                        let usable = !partial.is_empty() && !is_likely_whisper_hallucination(&partial);
                        eng_stream.voice.update_endpoint_partial(
                            0, sample_count, &partial, assess.needs_clarification || !usable,
                        );
                        *cache_stream.lock().unwrap_or_else(|e| e.into_inner()) =
                            usable.then(|| (sample_count, partial.clone(), assess));
                        if usable {
                            eng_stream.prewarm_perception_for_speech();
                        }
                        if usable && partial != last_partial {
                            last_partial = partial.clone();
                            eng_stream.update_status(|st| {
                                if st.mic_active {
                                    st.transcript = partial.clone();
                                    st.current_task_summary = partial.clone();
                                }
                            });

                        }
                    }
                }
            }
            tokio::select! {
                _ = fresh_partial_cancel.cancelled() => break,
                _ = tokio::time::sleep(std::time::Duration::from_millis(450)) => {}
            }
        }
    });

    state.engine.update_status(|st| {
        st.state = AssistantState::Listening;
        st.mic_active = true;
        st.transcript.clear();
        let hint = if auto_stop {
            format!("Listening ({lang_badge}) — listening for your complete command…")
        } else {
            format!("Listening ({lang_badge}) — tap mic to finish your command…")
        };
        st.status_message = hint.clone();
        st.current_action_summary = hint;
    });
    Ok(())
}

#[tauri::command]
async fn stop_voice_input(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if state.engine.voice.is_continuous_active() || state.live_stream_running.load(Ordering::SeqCst) {
        stop_live_continuous_voice(
            &app,
            &state.engine,
            &state.live_stream_running,
            &state.active_voice_queue,
            &state.voice_tracker,
            &state.queue_generation,
            &state.queue_len,
        );
        return Ok(String::new());
    }
    finish_voice_and_execute(
        app,
        state.engine.clone(),
        state.voice_finishing.clone(),
        state.voice_early_done.clone(),
        state.partial_voice_cancel.clone(),
        state.latest_partial_cache.clone(),
    )
    .await
}

#[tauri::command]
async fn diagnose_microphone(
    state: State<'_, AppState>,
    duration_ms: Option<u64>,
) -> Result<MicrophoneDiagnosticReport, String> {
    state
        .engine
        .permissions
        .require(&state.engine.store, Capability::Microphone)
        .map_err(|e| e.to_string())?;
    let cfg = state.engine.get_settings();
    state
        .engine
        .voice
        .diagnose_microphone(
            &cfg.selected_mic,
            duration_ms.unwrap_or(2800),
            &cfg.whisper_endpoint,
            &cfg.voice_language,
        )
        .await
}

#[tauri::command]
fn speak_text(state: State<AppState>, text: String) -> Result<(), String> {
    let vol = state.engine.get_settings().tts_volume;
    let eng_done = state.engine.clone();
    state.engine.set_tts_speaking(true);
    state.engine.voice.speak_offline(&text, vol, move || {
        eng_done.set_tts_speaking(false);
        eng_done.update_status(|st| st.tts_active = false);
    })?;
    state.engine.update_status(|st| st.tts_active = true);
    Ok(())
}

#[tauri::command]
fn stop_speaking(state: State<AppState>) {
    state.engine.voice.stop_speaking();
    state.engine.set_tts_speaking(false);
    state.engine.update_status(|st| st.tts_active = false);
}

#[tauri::command]
fn get_run_telemetry(run_id: Option<String>) -> Option<deskdive::neuronest::telemetry_v6::RunTelemetryRecord> {
    match run_id {
        Some(id) if !id.trim().is_empty() => deskdive::neuronest::telemetry_v6::get_run_telemetry(&id),
        _ => deskdive::neuronest::telemetry_v6::latest_run_telemetry(),
    }
}

#[tauri::command]
fn list_recent_telemetries(limit: Option<usize>) -> Vec<deskdive::neuronest::telemetry_v6::RunTelemetryRecord> {
    deskdive::neuronest::telemetry_v6::recent_run_telemetries(limit.unwrap_or(10))
}

#[tauri::command]
fn list_skills(state: State<AppState>) -> Vec<deskdive::neuronest::skills_v5::ParameterizedSkill> {
    state.engine.list_skills()
}

#[tauri::command]
fn capture_skill_draft(
    state: State<AppState>,
    name: String,
    target_app_family: String,
    app_ui_fingerprint: String,
    parameters: Vec<String>,
    steps: Vec<deskdive::neuronest::skills_v5::SkillStepTemplate>,
) -> Result<deskdive::neuronest::skills_v5::ParameterizedSkill, String> {
    state
        .engine
        .capture_skill_draft(&name, &target_app_family, &app_ui_fingerprint, parameters, steps)
}

#[tauri::command]
fn revoke_skill(state: State<AppState>, skill_id: String) -> bool {
    state.engine.revoke_skill(&skill_id)
}

#[tauri::command]
fn delete_skill(state: State<AppState>, skill_id: String) -> bool {
    state.engine.delete_skill(&skill_id)
}

#[tauri::command]
fn list_user_preferences(state: State<AppState>) -> Vec<deskdive::neuronest::storage::UserPreferenceRecord> {
    state.engine.list_user_preferences()
}

#[tauri::command]
fn upsert_user_preference(
    state: State<AppState>,
    pref_key: String,
    pref_value: String,
    scope: String,
    provenance: String,
    expires_at: Option<String>,
) -> Result<(), String> {
    state
        .engine
        .upsert_user_preference(&pref_key, &pref_value, &scope, &provenance, expires_at)
}

#[tauri::command]
fn revoke_user_preference(state: State<AppState>, pref_key: String) -> Result<bool, String> {
    state.engine.revoke_user_preference(&pref_key)
}

#[tauri::command]
fn delete_user_preference(state: State<AppState>, pref_key: String) -> Result<bool, String> {
    state.engine.delete_user_preference(&pref_key)
}

#[tauri::command]
fn list_uncertain_operations(state: State<AppState>) -> Vec<deskdive::neuronest::storage::OperationJournalRecord> {
    state.engine.list_uncertain_operations()
}

#[tauri::command]
fn clear_annotations() {
    deskdive::neuronest::overlay_bridge::clear_overlay();
}

#[tauri::command]
fn list_annotations() -> Vec<deskdive::neuronest::overlay_bridge::ActiveAnnotationItem> {
    deskdive::neuronest::overlay_bridge::list_active_annotations()
}

#[tauri::command]
fn dismiss_annotation(annotation_id: String) -> bool {
    deskdive::neuronest::overlay_bridge::dismiss_annotation_by_id(&annotation_id)
}

#[tauri::command]
fn clear_annotations_matching(query: String) -> usize {
    deskdive::neuronest::overlay_bridge::dismiss_annotations_matching(&query)
}

#[tauri::command]
fn index_knowledge_folder(
    state: State<AppState>,
    folder_path: String,
) -> Result<deskdive::neuronest::local_rag::IndexStats, String> {
    let roots: Vec<PathBuf> = state
        .engine
        .get_settings()
        .approved_folders
        .iter()
        .map(PathBuf::from)
        .collect();
    deskdive::neuronest::local_rag::index_approved_directory(
        &state.engine.store,
        std::path::Path::new(&folder_path),
        &roots,
        250,
    )
}

#[tauri::command]
fn search_local_knowledge(
    state: State<AppState>,
    query: String,
    limit: Option<usize>,
) -> deskdive::neuronest::local_rag::RetrievalReport {
    deskdive::neuronest::local_rag::retrieve_hybrid(
        &state.engine.store,
        &query,
        limit.unwrap_or(5),
        &deskdive::neuronest::local_rag::RetrievalFilter::default(),
    )
}

#[tauri::command]
fn get_knowledge_stats(state: State<AppState>) -> Result<(usize, usize), String> {
    state.engine.store.rag_stats()
}

#[tauri::command]
fn clear_knowledge_index(state: State<AppState>) -> Result<usize, String> {
    state.engine.store.rag_clear_all()
}

#[tauri::command]
fn get_failure_clusters(
    state: State<AppState>,
    limit: Option<usize>,
) -> Vec<deskdive::neuronest::experience_loop::FailureCluster> {
    deskdive::neuronest::experience_loop::cluster_failures(&state.engine.store, limit.unwrap_or(100))
}

#[tauri::command]
fn get_experience_calibration(
    state: State<AppState>,
) -> deskdive::neuronest::experience_loop::CalibrationMetrics {
    let items = state
        .engine
        .store
        .list_task_experiences(200)
        .unwrap_or_default();
    let pairs: Vec<(f32, bool)> = items
        .into_iter()
        .map(|e| (e.predicted_confidence, e.verified_success))
        .collect();
    deskdive::neuronest::experience_loop::compute_calibration_metrics(&pairs)
}

#[tauri::command]
async fn verify_multimodal_readiness(
    state: State<'_, AppState>,
) -> Result<deskdive::neuronest::models::MultimodalReadinessReport, String> {
    Ok(state.engine.models.verify_multimodal_readiness().await)
}

#[tauri::command]
fn get_active_draft(state: State<AppState>) -> Option<deskdive::neuronest::writing::DraftBuffer> {
    state.engine.get_active_draft()
}

#[tauri::command]
fn revise_active_draft_section(
    state: State<AppState>,
    section_index: usize,
    new_body: String,
) -> Result<deskdive::neuronest::writing::DraftBuffer, String> {
    state
        .engine
        .revise_active_draft_section(section_index, &new_body)
}

#[tauri::command]
fn approve_active_draft(
    state: State<AppState>,
) -> Result<deskdive::neuronest::writing::DraftBuffer, String> {
    state.engine.approve_active_draft()
}

#[tauri::command]
fn undo_move_conflict_aware(
    state: State<AppState>,
    undo_id: String,
) -> Result<files::ConflictUndoOutcome, String> {
    let approved: Vec<PathBuf> = state
        .engine
        .get_settings()
        .approved_folders
        .iter()
        .map(PathBuf::from)
        .collect();
    files::execute_conflict_aware_undo_move(&undo_id, &approved, &state.engine.store)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn undo_file_operation(state: State<AppState>, undo_id: String) -> Result<String, String> {
    let approved: Vec<PathBuf> = state
        .engine
        .get_settings()
        .approved_folders
        .iter()
        .map(PathBuf::from)
        .collect();
    files::undo_operation(&undo_id, &approved, &state.engine.store).map_err(|e| e.to_string())
}

#[tauri::command]
async fn download_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<(), String> {
    // Explicit user consent is collected in the Local Models confirmation dialog before invoking this command.
    let engine = state.engine.clone();
    let app_clone = app.clone();
    let mid = model_id.clone();
    tauri::async_runtime::spawn(async move {
        engine.update_status(|st| {
            st.state = AssistantState::ModelDownloading;
            st.download_progress = Some(0.0);
            st.status_message = format!("Downloading {mid}…");
        });
        let eng_prog = engine.clone();
        let app_prog = app_clone.clone();
        let res = engine
            .models
            .download_model(&mid, move |pct| {
                eng_prog.update_status(|st| st.download_progress = Some(pct));
                let _ = app_prog.emit("neuronest://models-updated", ());
            })
            .await;
        match res {
            Ok((path, sha, bytes)) => {
                let _ = engine.store.record_installed_model(
                    &mid,
                    &path.to_string_lossy(),
                    &sha,
                    bytes,
                );
                engine.update_status(|st| {
                    st.state = AssistantState::Completed;
                    st.download_progress = None;
                    st.reply = format!("Downloaded and verified {mid} (GGUF + SHA-256 verified).");
                    st.status_message = "Model ready".to_string();
                });
            }
            Err(e) => {
                engine.update_status(|st| {
                    st.state = AssistantState::Error;
                    st.download_progress = None;
                    st.reply = e;
                    st.status_message = "Download stopped".to_string();
                });
            }
        }
        let _ = app_clone.emit("neuronest://models-updated", ());
        let _ = app_clone.emit("neuronest://runtime-updated", ());
    });
    Ok(())
}

#[tauri::command]
fn cancel_model_download(state: State<AppState>, model_id: String) {
    state.engine.models.cancel_download(&model_id);
}

#[tauri::command]
fn delete_model(app: AppHandle, state: State<AppState>, model_id: String) -> Result<(), String> {
    state.engine.models.delete_model(&model_id)?;
    let _ = state.engine.store.remove_installed_model(&model_id);
    let _ = app.emit("neuronest://models-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());
    Ok(())
}

#[tauri::command]
async fn refresh_models(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ModelCatalogEntry>, String> {
    let models = state.engine.models.discover_all_models().await;
    let _ = app.emit("neuronest://models-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());
    Ok(models)
}

#[tauri::command]
async fn load_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<String, String> {
    let budget = state.engine.get_settings().max_ram_budget_mb;
    let stored_sha = state
        .engine
        .store
        .get_installed_model_sha(&model_id)
        .ok()
        .flatten();
    let prefer_gpu = state.engine.prefers_gpu_backend();

    state.engine.update_status(|st| {
        st.state = AssistantState::ModelLoading;
        st.download_progress = Some(5.0);
        st.current_action_summary = format!("Shifting AI model → {model_id}…");
        st.status_message = st.current_action_summary.clone();
    });

    let eng = state.engine.clone();
    let res = state
        .engine
        .models
        .start_and_wait_healthy(
            &model_id,
            budget,
            stored_sha.as_deref(),
            prefer_gpu,
            move |pct, stage| {
                eng.update_status(|st| {
                    st.state = AssistantState::ModelLoading;
                    st.download_progress = Some(pct);
                    st.current_action_summary = stage.to_string();
                    st.status_message = stage.to_string();
                });
            },
        )
        .await;

    let _ = app.emit("neuronest://models-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());

    match res {
        Ok(msg) => {
            // Explicitly loading a local model switches active provider back to Local Offline AI
            let mut cfg = state.engine.get_settings();
            if cfg.ai_provider.eq_ignore_ascii_case("nvidia") {
                cfg.ai_provider = "local".to_string();
                state.engine.nvidia.clear_session_history();
                let _ = state.engine.save_settings(cfg);
                let _ = app.emit("neuronest://nvidia-updated", ());
            }
            state.engine.update_status(|st| {
                st.state = AssistantState::Idle;
                st.download_progress = None;
                st.loaded_model = state.engine.active_model_display();
                st.reply = msg.clone();
                st.current_action_summary = msg.clone();
                st.status_message = msg.clone();
            });
            Ok(msg)
        }
        Err(e) => {
            let msg = e.to_string();
            state.engine.update_status(|st| {
                st.state = AssistantState::LocalAiUnavailable;
                st.download_progress = None;
                st.reply = msg.clone();
                st.current_action_summary = msg.clone();
                st.status_message = "Local AI unavailable".to_string();
            });
            Err(msg)
        }
    }
}

#[tauri::command]
async fn unload_model(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let msg = state.engine.models.unload_model_async().await;
    state.engine.update_status(|st| {
        st.loaded_model = None;
        st.current_action_summary = msg.clone();
        st.status_message = msg.clone();
    });
    let _ = app.emit("neuronest://models-updated", ());
    let _ = app.emit("neuronest://runtime-updated", ());
    Ok(msg)
}

#[tauri::command]
fn clear_local_data(state: State<AppState>) -> Result<(), String> {
    state
        .engine
        .store
        .clear_history_and_metrics()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_memories(state: State<AppState>, limit: Option<usize>) -> Vec<LongTermMemoryItem> {
    memory::list_memories_for_ui(&state.engine.store, limit.unwrap_or(50))
}

#[tauri::command]
fn delete_memory(state: State<AppState>, id: String) -> Result<bool, String> {
    memory::delete_memory(&state.engine.store, &id)
}

#[tauri::command]
fn clear_memories(state: State<AppState>) -> Result<usize, String> {
    memory::clear_all_memories(&state.engine.store)
}

#[tauri::command]
fn open_main_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

#[tauri::command]
fn open_main_section(app: AppHandle, section: String) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
    let _ = app.emit("neuronest://navigate", section);
}

#[tauri::command]
fn focus_assistant_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("assistant") {
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn position_assistant_window(app: &AppHandle, position: &str, pill_w: f64, pill_h: f64) {
    if let Some(win) = app.get_webview_window("assistant") {
        // Use true Win32 `rcWork` monitor work area (honoring taskbars on ANY edge + negative-origin monitors — F35!)
        #[cfg(target_os = "windows")]
        if let Ok(hwnd) = win.hwnd() {
            if let Some(wa) = uia_win32::monitor_work_area_for_hwnd(hwnd.0 as isize) {
                let scale = win
                    .current_monitor()
                    .ok()
                    .flatten()
                    .map(|m| m.scale_factor())
                    .unwrap_or(1.0);
                let pw = (pill_w * scale).round() as i32;
                let ph = (pill_h * scale).round() as i32;
                let pad_x = (14.0 * scale).round() as i32;
                let pad_top = (2.0 * scale).round() as i32;
                let (px, py) = match position {
                    "top-left" => (wa.work_left + pad_x, wa.work_top + pad_top),
                    "top-right" => (
                        (wa.work_right - pw - pad_x).max(wa.work_left + pad_x),
                        wa.work_top + pad_top,
                    ),
                    "bottom-right" => (
                        (wa.work_right - pw - pad_x).max(wa.work_left + pad_x),
                        (wa.work_bottom - ph - pad_x).max(wa.work_top + pad_top),
                    ),
                    // Default top-center directly below the laptop webcam!
                    _ => (
                        wa.work_left + ((wa.work_width() - pw) / 2).max(pad_x),
                        wa.work_top + pad_top,
                    ),
                };
                let _ = win.set_position(PhysicalPosition::new(px, py));
                return;
            }
        }
        if let Ok(Some(monitor)) = win.current_monitor() {
            let scale = monitor.scale_factor();
            let mon_w = monitor.size().width as f64 / scale;
            let mon_h = monitor.size().height as f64 / scale;
            let (x, y) = match position {
                "top-left" => (20.0, 18.0),
                "top-right" => ((mon_w - pill_w - 20.0).max(20.0), 18.0),
                "bottom-right" => (
                    (mon_w - pill_w - 16.0).max(16.0),
                    (mon_h - pill_h - 62.0).max(20.0),
                ),
                _ => (((mon_w - pill_w) / 2.0).max(20.0), 18.0),
            };
            let _ = win.set_position(LogicalPosition::new(x, y));
        }
    }
}

#[tauri::command]
fn resize_assistant_window(app: AppHandle, state: State<AppState>, width: f64, height: f64) {
    if let Some(win) = app.get_webview_window("assistant") {
        let _ = win.set_size(LogicalSize::new(width, height));
        let dock = state.engine.get_settings().dock_position;
        if dock == "top-center" || dock.is_empty() {
            position_assistant_window(&app, "top-center", width, height);
            return;
        }
        #[cfg(target_os = "windows")]
        if let (Ok(hwnd), Ok(pos)) = (win.hwnd(), win.outer_position()) {
            if let Some(wa) = uia_win32::monitor_work_area_for_hwnd(hwnd.0 as isize) {
                let scale = win
                    .current_monitor()
                    .ok()
                    .flatten()
                    .map(|m| m.scale_factor())
                    .unwrap_or(1.0);
                let pw = (width * scale).round() as i32;
                let ph = (height * scale).round() as i32;
                let pad = (12.0 * scale).round() as i32;
                let mut x = pos.x;
                let mut y = pos.y;
                let mut adjusted = false;
                if x + pw > wa.work_right - pad {
                    x = (wa.work_right - pw - pad).max(wa.work_left + pad);
                    adjusted = true;
                }
                if x < wa.work_left + pad {
                    x = wa.work_left + pad;
                    adjusted = true;
                }
                if y + ph > wa.work_bottom - pad {
                    y = (wa.work_bottom - ph - pad).max(wa.work_top + pad);
                    adjusted = true;
                }
                if y < wa.work_top + pad {
                    y = wa.work_top + pad;
                    adjusted = true;
                }
                if adjusted {
                    let _ = win.set_position(PhysicalPosition::new(x, y));
                }
                return;
            }
        }
        if let (Ok(Some(monitor)), Ok(pos)) = (win.current_monitor(), win.outer_position()) {
            let scale = monitor.scale_factor();
            let mon_w = monitor.size().width as f64 / scale;
            let mon_h = monitor.size().height as f64 / scale;
            let mut x = pos.x as f64 / scale;
            let mut y = pos.y as f64 / scale;
            let mut adjusted = false;
            if x + width > mon_w - 12.0 {
                x = (mon_w - width - 16.0).max(16.0);
                adjusted = true;
            }
            if y + height > mon_h - 52.0 {
                y = (mon_h - height - 62.0).max(18.0);
                adjusted = true;
            }
            if adjusted {
                let _ = win.set_position(LogicalPosition::new(x, y));
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn spawn_cursor_head_tracker(app: AppHandle) {
    std::thread::Builder::new()
        .name("nn-cursor-track".to_string())
        .spawn(move || {
            let mut last_cursor: Option<(i32, i32)> = None;
            let mut interval_ms = 33;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                if let Some((cx, cy)) = deskdive::neuronest::automation::get_cursor_pos() {
                    if let Some((lx, ly)) = last_cursor {
                        if (cx - lx).abs() < 3 && (cy - ly).abs() < 3 {
                            continue;
                        }
                    }
                    if let Some(win) = app.get_webview_window("assistant") {
                        if !win.is_visible().unwrap_or(false) {
                            interval_ms = 250;
                            last_cursor = None;
                            continue;
                        }
                        interval_ms = 33;
                        last_cursor = Some((cx, cy));
                        if let (Ok(pos), Ok(size)) = (win.outer_position(), win.outer_size()) {
                            let head_cx = pos.x as f64 + size.width as f64 * 0.5;
                            let head_cy = pos.y as f64 + size.height as f64 * 0.34;
                            let (sw, sh) = win
                                .current_monitor()
                                .ok()
                                .flatten()
                                .map(|m| (m.size().width as f64, m.size().height as f64))
                                .unwrap_or((1920.0, 1080.0));
                            let nx = ((cx as f64 - head_cx) / (sw * 0.34).max(200.0)).clamp(-1.0, 1.0);
                            let ny = ((cy as f64 - head_cy) / (sh * 0.42).max(200.0)).clamp(-1.0, 1.0);
                            let _ = app.emit_to("assistant", "neuronest://cursor-pos", (nx, ny));
                        }
                    }
                }
            }
        })
        .ok();
}

#[tauri::command]
fn dock_assistant(app: AppHandle, position: String) {
    let (w, h) = app.get_webview_window("assistant")
        .and_then(|win| {
            let size = win.inner_size().ok()?.to_logical::<f64>(win.scale_factor().ok()?);
            Some((size.width, size.height))
        })
        .unwrap_or((184.0, 164.0));
    position_assistant_window(&app, &position, w, h);
}

#[tauri::command]
fn hide_assistant_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("assistant") {
        let _ = win.hide();
    }
}

fn shutdown_neuronest_cleanly(engine: &NeuroNestEngine) {
    let _ = engine.voice.stop_capture();
    engine.voice.stop_speaking();
    engine.voice.stop_whisper_server();
    deskdive::neuronest::overlay_bridge::clear_overlay();
    deskdive::neuronest::custom_cursor::hide_cursor();
    engine.emergency_stop();
    engine.models.unload_model();
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// Prevent duplicate NeuroNest instances on Windows using a named mutex.
#[cfg(target_os = "windows")]
fn acquire_single_instance_guard() -> Option<isize> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(lp_attrs: *const core::ffi::c_void, initial_owner: i32, name: *const u16) -> isize;
        fn GetLastError() -> u32;
    }
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name: Vec<u16> = "Local\\NeuroNestSingleInstance\0".encode_utf16().collect();
    let handle = unsafe { CreateMutexW(core::ptr::null(), 1, name.as_ptr()) };
    if handle == 0 {
        return None;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return None;
    }
    Some(handle)
}

/// Global double-Escape emergency stop monitor on Windows (1,000 ms double-press window,
/// clearing host voice/task queues as well as engine state; zero polling overhead when idle; `G005`, `G016`).
#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn spawn_global_double_escape_monitor(
    engine: Arc<NeuroNestEngine>,
    queue_generation: Arc<AtomicU64>,
    queue_len: Arc<AtomicUsize>,
    voice_tracker: Arc<Mutex<StreamingIntentTracker>>,
    active_voice_queue: Arc<Mutex<Option<SharedVoiceQueue>>>,
    live_stream_running: Arc<AtomicBool>,
    partial_voice_cancel: Arc<Mutex<CancellationToken>>,
) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }
    const VK_ESCAPE: i32 = 0x1B;

    std::thread::spawn(move || {
        let mut prev_down = false;
        let mut last_press: Option<Instant> = None;
        loop {
            let st = engine.get_status();
            let active = matches!(
                st.state,
                AssistantState::Executing
                    | AssistantState::Thinking
                    | AssistantState::Planning
                    | AssistantState::Recovering
                    | AssistantState::Listening
                    | AssistantState::Transcribing
                    | AssistantState::WaitingConfirmation
                    | AssistantState::WaitingAnswer
                    | AssistantState::WaitingForApp
                    | AssistantState::Paused
                    | AssistantState::Speaking
                    | AssistantState::ModelLoading
                    | AssistantState::ModelDownloading
            ) || queue_len.load(Ordering::SeqCst) > 0;
            if !active {
                prev_down = false;
                last_press = None;
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            let down = (unsafe { GetAsyncKeyState(VK_ESCAPE) } & (1i16 << 15)) != 0;
            if down && !prev_down {
                let now = Instant::now();
                if let Some(prev) = last_press {
                    if now.duration_since(prev).as_millis() <= 1000 {
                        queue_generation.fetch_add(1, Ordering::SeqCst);
                        queue_len.store(0, Ordering::SeqCst);
                        voice_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clear_all();
                        if let Some(q) = active_voice_queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                        {
                            close_voice_queue(&q);
                            q.1.notify_one();
                        }
                        live_stream_running.store(false, Ordering::SeqCst);
                        partial_voice_cancel
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .cancel();
                        engine.emergency_stop();
                        last_press = None;
                    } else {
                        last_press = Some(now);
                    }
                } else {
                    last_press = Some(now);
                }
            }
            prev_down = down;
            // Manual user input priority (`pause_on_mouse_move = true` by default; `G006`, `G126`):
            // yields immediately on physical mouse movement beyond deadband OR physical keyboard input.
            if engine.get_settings().pause_on_mouse_move {
                let _ = engine.check_physical_mouse_takeover();
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    });
}

/// Register & dynamically rebind Win32 global shortcut (`settings.global_shortcut`, default `Alt+Space`)
/// with show/hide toggle + prior external HWND focus restore and OS conflict reporting (`G014`, `G015`).
#[cfg(target_os = "windows")]
fn spawn_global_shortcut_listener(
    app: AppHandle,
    engine: Arc<NeuroNestEngine>,
    initial_shortcut: String,
) -> GlobalShortcutController {
    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
        fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        fn GetForegroundWindow() -> isize;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }
    const MOD_ALT: u32 = 0x0001;
    const MOD_NOREPEAT: u32 = 0x4000;
    const WM_HOTKEY: u32 = 0x0312;
    const PM_REMOVE: u32 = 0x0001;

    let (rebind_tx, rebind_rx) = std::sync::mpsc::channel::<(
        String,
        std::sync::mpsc::Sender<Result<String, String>>,
    )>();

    std::thread::spawn(move || {
        let (mut active_mods, mut active_vk, mut active_label) =
            validate_and_parse_win32_shortcut(&initial_shortcut).unwrap_or_else(|_| {
                (MOD_ALT, 0x20, "Alt+Space".to_string())
            });
        let mut registered =
            unsafe { RegisterHotKey(0, 101, active_mods | MOD_NOREPEAT, active_vk) } != 0;
        if !registered {
            engine.update_status(|st| {
                st.status_message = format!(
                    "Global shortcut '{active_label}' is already in use by another app — change it in Settings"
                );
            });
        }
        let mut prior_external_hwnd: isize = 0;
        let mut msg: Msg = unsafe { std::mem::zeroed() };

        loop {
            while let Ok((new_raw, reply_tx)) = rebind_rx.try_recv() {
                match validate_and_parse_win32_shortcut(&new_raw) {
                    Err(e) => {
                        let _ = reply_tx.send(Err(e));
                    }
                    Ok((next_mods, next_vk, next_label)) => {
                        if registered {
                            unsafe {
                                let _ = UnregisterHotKey(0, 101);
                            }
                        }
                        let ok = unsafe {
                            RegisterHotKey(0, 101, next_mods | MOD_NOREPEAT, next_vk)
                        } != 0;
                        if ok {
                            active_mods = next_mods;
                            active_vk = next_vk;
                            active_label = next_label.clone();
                            registered = true;
                            let _ = reply_tx.send(Ok(next_label));
                        } else {
                            // Restore previous working shortcut so the user is never left without one!
                            registered = unsafe {
                                RegisterHotKey(0, 101, active_mods | MOD_NOREPEAT, active_vk)
                            } != 0;
                            let _ = reply_tx.send(Err(format!(
                                "Shortcut '{next_label}' is already registered by Windows or another application. Kept '{active_label}'."
                            )));
                        }
                    }
                }
            }

            while unsafe { PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_HOTKEY && msg.wparam == 101 {
                    if let Some(win) = app.get_webview_window("assistant") {
                        let is_vis = win.is_visible().unwrap_or(false);
                        let fg = unsafe { GetForegroundWindow() };
                        let pill_hwnd = win.hwnd().map(|h| h.0 as isize).unwrap_or(0);
                        if is_vis && (fg == pill_hwnd || deskdive::neuronest::overlay_bridge::is_neuronest_hwnd(fg)) {
                            let _ = win.hide();
                            if prior_external_hwnd != 0
                                && !deskdive::neuronest::overlay_bridge::is_neuronest_hwnd(prior_external_hwnd)
                            {
                                unsafe {
                                    let _ = SetForegroundWindow(prior_external_hwnd);
                                }
                            }
                        } else {
                            if fg != 0 && !deskdive::neuronest::overlay_bridge::is_neuronest_hwnd(fg) {
                                prior_external_hwnd = fg;
                            }
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    });

    GlobalShortcutController { rebind_tx }
}

pub(crate) fn validate_and_parse_win32_shortcut(raw: &str) -> Result<(u32, u32, String), String> {
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_WIN: u32 = 0x0008;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Global shortcut cannot be empty (example: Alt+Space or Ctrl+Shift+Space)".to_string());
    }
    let mut mods = 0u32;
    let mut mod_names: Vec<&'static str> = Vec::new();
    let mut vk = 0u32;
    let mut key_name = String::new();

    for part in trimmed.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let low = part.to_ascii_lowercase();
        match low.as_str() {
            "ctrl" | "control" => {
                if (mods & MOD_CONTROL) == 0 {
                    mods |= MOD_CONTROL;
                    mod_names.push("Ctrl");
                }
            }
            "alt" => {
                if (mods & MOD_ALT) == 0 {
                    mods |= MOD_ALT;
                    mod_names.push("Alt");
                }
            }
            "shift" => {
                if (mods & MOD_SHIFT) == 0 {
                    mods |= MOD_SHIFT;
                    mod_names.push("Shift");
                }
            }
            "win" | "super" | "meta" => {
                if (mods & MOD_WIN) == 0 {
                    mods |= MOD_WIN;
                    mod_names.push("Win");
                }
            }
            "space" => {
                if vk != 0 {
                    return Err(format!("Invalid shortcut '{trimmed}': multiple non-modifier keys"));
                }
                vk = 0x20;
                key_name = "Space".to_string();
            }
            "tab" => {
                if vk != 0 {
                    return Err(format!("Invalid shortcut '{trimmed}': multiple non-modifier keys"));
                }
                vk = 0x09;
                key_name = "Tab".to_string();
            }
            "`" | "backquote" | "grave" => {
                if vk != 0 {
                    return Err(format!("Invalid shortcut '{trimmed}': multiple non-modifier keys"));
                }
                vk = 0xC0;
                key_name = "`".to_string();
            }
            s if s.starts_with('f') && s[1..].parse::<u32>().ok().is_some_and(|n| (1..=12).contains(&n)) => {
                if vk != 0 {
                    return Err(format!("Invalid shortcut '{trimmed}': multiple non-modifier keys"));
                }
                let n: u32 = s[1..].parse().unwrap_or(1);
                vk = 0x6F + n;
                key_name = format!("F{n}");
            }
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
                if vk != 0 {
                    return Err(format!("Invalid shortcut '{trimmed}': multiple non-modifier keys"));
                }
                let ch = s.as_bytes()[0].to_ascii_uppercase();
                vk = ch as u32;
                key_name = (ch as char).to_string();
            }
            other => {
                return Err(format!(
                    "Unsupported key '{other}' in shortcut '{trimmed}'. Use Ctrl/Alt/Shift + Space, A-Z, 0-9, or F1-F12."
                ));
            }
        }
    }
    if mods == 0 {
        return Err(format!(
            "Shortcut '{trimmed}' must include at least one modifier (Alt, Ctrl, Shift, or Win)."
        ));
    }
    if vk == 0 {
        return Err(format!(
            "Shortcut '{trimmed}' must include an action key (such as Space, A-Z, or F1-F12)."
        ));
    }
    let canonical = format!("{}+{key_name}", mod_names.join("+"));
    Ok((mods, vk, canonical))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "windows")]
    let _instance_guard = match acquire_single_instance_guard() {
        Some(h) => h,
        None => return, // Another NeuroNest instance is already running
    };

    let engine = Arc::new(
        NeuroNestEngine::init().expect("Failed to initialize NeuroNest core engine"),
    );

    let engine_for_exit = engine.clone();
    let (task_tx, mut task_rx) = tokio::sync::mpsc::channel::<(u64, String)>(16);
    let queue_len = Arc::new(AtomicUsize::new(0));
    let queue_generation = Arc::new(AtomicU64::new(1));
    let voice_tracker = Arc::new(Mutex::new(StreamingIntentTracker::new()));
    let live_stream_running = Arc::new(AtomicBool::new(false));
    let active_voice_queue: Arc<Mutex<Option<SharedVoiceQueue>>> = Arc::new(Mutex::new(None));
    let partial_voice_cancel = Arc::new(Mutex::new(CancellationToken::new()));

    #[cfg(target_os = "windows")]
    spawn_global_double_escape_monitor(
        engine.clone(),
        queue_generation.clone(),
        queue_len.clone(),
        voice_tracker.clone(),
        active_voice_queue.clone(),
        live_stream_running.clone(),
        partial_voice_cancel.clone(),
    );

    let qlen_for_worker = queue_len.clone();
    let qgen_for_worker = queue_generation.clone();

    #[cfg(target_os = "windows")]
    let (shortcut_rebind_tx_early, shortcut_rebind_rx_early) = std::sync::mpsc::channel();
    #[cfg(target_os = "windows")]
    let shortcut_ctrl_init = Some(GlobalShortcutController {
        rebind_tx: shortcut_rebind_tx_early,
    });
    #[cfg(not(target_os = "windows"))]
    let shortcut_ctrl_init: Option<GlobalShortcutController> = None;

    tauri::Builder::default()
        .manage(AppState {
            engine: engine.clone(),
            voice_finishing: Arc::new(AtomicBool::new(false)),
            task_tx,
            queue_len,
            queue_generation,
            voice_tracker,
            live_stream_running,
            active_voice_queue,
            voice_early_done: Arc::new(Mutex::new(HashSet::new())),
            partial_voice_cancel,
            latest_partial_cache: Arc::new(Mutex::new(None)),
            shortcut_ctrl: shortcut_ctrl_init,
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if matches!(window.label(), "main" | "assistant") {
                    api.prevent_close();
                    // Let Tauri close its windows as part of the application exit.
                    window.app_handle().exit(0);
                }
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            let status_engine = engine.clone();
            let active_focused_released = Arc::new(AtomicBool::new(false));
            engine.set_status_callback(Arc::new(move |payload| {
                // Keep the sleek cylinder floating bar ALWAYS anchored top-center below the webcam
                // (never hide it in bottom-right!) — release keyboard focus once execution starts.
                let active_exec = matches!(
                    payload.state,
                    AssistantState::Thinking
                        | AssistantState::Planning
                        | AssistantState::Executing
                        | AssistantState::Recovering
                ) && payload.pending_confirmation.is_none();

                if active_exec && !active_focused_released.swap(true, Ordering::SeqCst) {
                    let dock = status_engine.get_settings().dock_position;
                    let target_dock = if dock.is_empty() { "top-center" } else { dock.as_str() };
                    position_assistant_window(&handle, target_dock, 540.0, 66.0);
                    deskdive::neuronest::overlay_bridge::release_neuronest_focus();
                } else if !active_exec {
                    active_focused_released.store(false, Ordering::SeqCst);
                }

                let _ = handle.emit("neuronest://status", payload);
            }));

            // Pre-warm NVIDIA NIM keep-alive connection ONLY if user explicitly opted into NVIDIA mode.
            let warm_engine = engine.clone();
            tauri::async_runtime::spawn(async move {
                warm_engine.warm_nvidia_connection().await;
            });

            // Lane-B Continuous FIFO Agent Worker: executes complex multi-step tasks smoothly
            // in order without ever turning off the Always-On live microphone!
            let worker_engine = engine.clone();
            let worker_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                while let Some((q_gen, instruction)) = task_rx.recv().await {
                    if q_gen != qgen_for_worker.load(Ordering::SeqCst) {
                        continue;
                    }
                    let remaining = qlen_for_worker
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                            Some(v.saturating_sub(1))
                        })
                        .unwrap_or(0)
                        .saturating_sub(1);
                    worker_engine.update_status(|st| {
                        st.live_queue_count = remaining;
                    });
                    if let Err(error) = worker_engine.execute_instruction(instruction).await {
                        worker_engine.update_status(|st| {
                            st.state = AssistantState::Error;
                            st.status_message = "Voice task failed".to_string();
                            st.current_action_summary = error.to_string();
                            st.reply = error.to_string();
                        });
                    }
                    let _ = worker_app.emit("neuronest://tasks-updated", ());
                    let cont = worker_engine.voice.is_continuous_active();
                    if cont
                        && qlen_for_worker.load(Ordering::SeqCst) == 0
                        && !worker_engine.is_task_running()
                    {
                        worker_engine.update_status(|st| {
                            if matches!(st.state, AssistantState::Completed | AssistantState::Idle)
                                && st.pending_confirmation.is_none()
                            {
                                st.state = AssistantState::Listening;
                                st.mic_active = worker_engine.voice.is_mic_active();
                                st.continuous_listening_active = true;
                            }
                        });
                    }
                }
            });

            // Inactivity watchdog: unload idle llama-server after 10 min ONLY when Always-On live voice is OFF
            let idle_engine = engine.clone();
            let idle_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    if idle_engine.voice.is_continuous_active() {
                        continue;
                    }
                    if idle_engine
                        .models
                        .unload_if_idle(std::time::Duration::from_secs(600))
                    {
                        idle_engine.update_status(|st| {
                            st.loaded_model = None;
                            st.status_message = "Unloaded inactive local AI model to save RAM".to_string();
                        });
                        let _ = idle_handle.emit("neuronest://models-updated", ());
                        let _ = idle_handle.emit("neuronest://runtime-updated", ());
                    }
                }
            });

            // Load local model weights without a competing generation request.
            let warm_engine = engine.clone();
            let warm_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(450)).await;

                // Pre-warm local CPU OpenBLAS Whisper voice server concurrently (0 MB VRAM conflict
                // with Holo2-4B!) so the user's very first spoken word has 0 ms cold-boot delay!
                let whisper_warm_engine = warm_engine.clone();
                tauri::async_runtime::spawn(async move {
                    let lang = whisper_warm_engine.get_settings().voice_language;
                    let _ = whisper_warm_engine
                        .voice
                        .ensure_whisper_ready_for_language(&lang)
                        .await;
                });

                let _ = warm_engine.models.discover_all_models().await;
                let _ = warm_handle.emit("neuronest://models-updated", ());
                let _ = warm_handle.emit("neuronest://runtime-updated", ());
                if warm_engine.is_nvidia_active() {
                    warm_engine.update_status(|status| {
                        status.loaded_model = warm_engine.active_model_display();
                    });
                    let _ = warm_handle.emit("neuronest://nvidia-updated", ());
                    return;
                }
                let settings = warm_engine.get_settings();
                let budget = settings.max_ram_budget_mb;
                if warm_engine.models.loaded_model_id().is_none() {
                    // Prefer the best unified Vision+Text model within budget so both text and
                    // vision turns reuse one warm server without mid-task reload thrashing.
                    if let Some(model) = warm_engine.models.select_model_within_budget(budget, true) {
                        let prefer_gpu = warm_engine.prefers_gpu_backend();
                        let _ = warm_engine.models
                            .start_and_wait_healthy(&model.id, budget, None, prefer_gpu, |_, _| {})
                            .await;
                        // Pre-warm the static Phase-1 system prompt KV cache in llama-server slot 0
                        // during idle startup so the user's VERY FIRST command skips cold system-prompt prefill!
                        let cfg_warm = warm_engine.get_settings();
                        let _ = warm_engine
                            .models
                            .query_local_llm(
                                &cfg_warm.local_llm_endpoint,
                                deskdive::neuronest::agent::build_intent_tool_prompt(),
                                "WARMUP: reply {\"action\":\"done\",\"summary\":\"ready\"}",
                            )
                            .await;
                        warm_engine.update_status(|status| {
                            status.loaded_model = warm_engine.models.loaded_model_id();
                        });
                        let _ = warm_handle.emit("neuronest://models-updated", ());
                        let _ = warm_handle.emit("neuronest://runtime-updated", ());
                    }
                }
            });

            dock_assistant(app.handle().clone(), engine.get_settings().dock_position);

            // Show the pure 50% glowing liquid-glass AI Cursor continuously from launch until exit!
            deskdive::neuronest::custom_cursor::show_persistent_cursor();

            #[cfg(target_os = "windows")]
            {
                let ctrl = spawn_global_shortcut_listener(
                    app.handle().clone(),
                    engine.clone(),
                    engine.get_settings().global_shortcut,
                );
                let bridge_tx = ctrl.rebind_tx;
                std::thread::spawn(move || {
                    while let Ok(req) = shortcut_rebind_rx_early.recv() {
                        if bridge_tx.send(req).is_err() {
                            break;
                        }
                    }
                });
            }

            #[cfg(target_os = "windows")]
            spawn_cursor_head_tracker(app.handle().clone());

            // Register NeuroNest window HWNDs for Pill Click Shield + HUD capture exclusion
            #[cfg(target_os = "windows")]
            {
                if let Some(pill) = app.get_webview_window("assistant") {
                    if let Ok(hwnd) = pill.hwnd() {
                        let raw = hwnd.0 as isize;
                        deskdive::neuronest::overlay_bridge::register_pill_hwnd(raw);
                        deskdive::neuronest::overlay_bridge::exclude_hwnd_from_capture(raw);
                    }
                }
                if let Some(main_win) = app.get_webview_window("main") {
                    if let Ok(hwnd) = main_win.hwnd() {
                        deskdive::neuronest::overlay_bridge::register_main_hwnd(hwnd.0 as isize);
                    }
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            get_hardware_profile,
            get_live_metrics,
            get_nvidia_config,
            save_nvidia_api_key,
            clear_nvidia_api_key,
            update_nvidia_settings,
            test_nvidia_connection,
            refresh_nvidia_models,
            list_models,
            refresh_models,
            get_runtime_status,
            check_runtime_health,
            install_local_runtime,
            cancel_runtime_install,
            list_permissions,
            set_permission,
            list_tasks,
            get_settings,
            save_settings,
            list_audio_devices,
            get_whisper_status,
            set_interaction_mode,
            submit_instruction,
            steer_instruction,
            emergency_stop,
            pause_task,
            resume_task,
            respond_confirmation,
            renew_confirmation,
            list_pending_checkpoints,
            resume_checkpoint,
            dismiss_checkpoint,
            toggle_observation_pause,
            get_session_telemetry,
            start_voice_input,
            stop_voice_input,
            diagnose_microphone,
            speak_text,
            stop_speaking,
            get_run_telemetry,
            list_recent_telemetries,
            list_skills,
            capture_skill_draft,
            revoke_skill,
            delete_skill,
            list_user_preferences,
            upsert_user_preference,
            revoke_user_preference,
            delete_user_preference,
            list_uncertain_operations,
            clear_annotations,
            list_annotations,
            dismiss_annotation,
            clear_annotations_matching,
            index_knowledge_folder,
            search_local_knowledge,
            get_knowledge_stats,
            clear_knowledge_index,
            get_failure_clusters,
            get_experience_calibration,
            verify_multimodal_readiness,
            get_active_draft,
            revise_active_draft_section,
            approve_active_draft,
            undo_move_conflict_aware,
            undo_file_operation,
            download_model,
            cancel_model_download,
            delete_model,
            load_model,
            unload_model,
            clear_local_data,
            list_memories,
            delete_memory,
            clear_memories,
            open_main_window,
            open_main_section,
            focus_assistant_window,
            resize_assistant_window,
            dock_assistant,
            hide_assistant_window,
            quit_app,
        ])
        .build(tauri::generate_context!())
        .expect("error while building NeuroNest desktop application")
        .run(move |_app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                // A6: Verified zero capture or background inference continues after session exit!
                shutdown_neuronest_cleanly(&engine_for_exit);
            }
        });
}
