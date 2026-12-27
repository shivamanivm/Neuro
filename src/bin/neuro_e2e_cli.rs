//! Thin Production Entrypoint Driver for NeuroNest E2E Evaluation (`neuro_e2e_cli`).
//!
//! Invokes the EXACT SAME `NeuroNestEngine::execute_instruction`, `respond_confirmation`,
//! `steer_running_task`, and `trigger_emergency_stop` methods used by the Tauri desktop host.
//!
//! Strictly ZERO test-ID branching, ZERO hardcoded selectors, ZERO oracle injection:
//! accepts ONLY natural-language commands and standard user settings/permissions.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Parser;
use deskdive::neuronest::{
    models::validate_llama_runtime_static,
    security::Capability,
    AssistantState, InteractionMode, NeuroNestEngine,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Parser)]
#[command(name = "neuro_e2e_cli", about = "Production NeuroNestEngine E2E runner")]
struct Cli {
    /// Isolated SQLite database path for this test profile.
    #[arg(long)]
    db_path: PathBuf,
    /// Directory containing local GGUF models.
    #[arg(long)]
    models_dir: PathBuf,
    /// Directory containing managed llama-cpp runtime.
    #[arg(long)]
    runtime_dir: PathBuf,
    /// Chrome DevTools Protocol loopback port (enabled in settings).
    #[arg(long, default_value_t = 9222)]
    cdp_port: u16,
    /// Force local-only offline inference (`ai_provider = "local"`, NetworkAccess denied).
    #[arg(long, default_value_t = true)]
    local_only: bool,
    /// Approved disposable folder path for FileAccess capability.
    #[arg(long)]
    approved_folder: Option<PathBuf>,
    /// Enable physical mouse takeover pause (`pause_on_mouse_move`).
    #[arg(long, default_value_t = false)]
    pause_on_mouse_move: bool,
    /// Persistent JSON-lines session mode over stdin/stdout (keeps warm model resident).
    #[arg(long, default_value_t = false)]
    session: bool,
    /// Single natural-language command (when not in `--session` mode).
    #[arg(long)]
    command: Option<String>,
    /// Confirmation policy for single-command mode: `none`, `approve`, `deny`.
    #[arg(long, default_value = "none")]
    confirm_policy: String,
    /// Optional trusted local runtime repair archive (invokes production `install_runtime_from_archive`).
    #[arg(long)]
    repair_archive: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum SessionRequest {
    Configure {
        approved_folders: Option<Vec<String>>,
        cdp_port: Option<u16>,
        local_only: Option<bool>,
        pause_on_mouse_move: Option<bool>,
        deny_capabilities: Option<Vec<String>>,
        grant_all_local: Option<bool>,
    },
    RepairRuntime {
        archive_path: String,
        release_tag: String,
    },
    Execute {
        command: String,
        #[serde(default = "default_confirm_none")]
        confirm_policy: String,
        redirect_after_ms: Option<u64>,
        redirect_command: Option<String>,
        cancel_after_ms: Option<u64>,
        timeout_ms: Option<u64>,
    },
    ResetContext,
    UnloadModel,
    Shutdown,
}

fn default_confirm_none() -> String {
    "none".to_string()
}

#[derive(Debug, Serialize)]
struct ExecutionOutput {
    ok: bool,
    error: Option<String>,
    command: String,
    duration_ms: u64,
    actual_terminal: String,
    agent_claimed_success: bool,
    actual_backend: String,
    local_inference_observed: bool,
    audio_asr_observed: bool,
    first_action_ms: Option<u64>,
    last_os_input_ms: Option<u64>,
    stop_ack_ms: Option<u64>,
    confirmation_requested: bool,
    confirmation_action_taken: Option<String>,
    reply: String,
    status_state: String,
    verification_status: String,
    actions_count: i64,
    model_ids_used: Vec<String>,
    runtime_path: Option<String>,
    runtime_sha256: Option<String>,
    diagnostics: Option<serde_json::Value>,
}

fn map_terminal_state(state: AssistantState, verification: &str) -> (&'static str, bool) {
    match state {
        AssistantState::Completed => {
            if verification.eq_ignore_ascii_case("verified") {
                ("COMPLETED", true)
            } else {
                // Never report unverified/partial completions as COMPLETED / claimed_success!
                ("FAILED", false)
            }
        }
        AssistantState::WaitingAnswer => ("CLARIFICATION", false),
        AssistantState::WaitingConfirmation => ("PAUSED", false),
        AssistantState::Paused => ("PAUSED", false),
        AssistantState::Cancelled => ("CANCELLED", false),
        AssistantState::Blocked
        | AssistantState::VisionModelRequired
        | AssistantState::AiModelRequired
        | AssistantState::LocalAiUnavailable
        | AssistantState::CloudAiUnavailable => ("BLOCKED", false),
        AssistantState::Partial | AssistantState::Unverified | AssistantState::Error => {
            ("FAILED", false)
        }
        _ => ("FAILED", false),
    }
}

fn parse_capability(name: &str) -> Option<Capability> {
    match name.trim().to_lowercase().as_str() {
        "screen_capture" | "screencapture" | "screen_observation" => Some(Capability::ScreenCapture),
        "computer_control" | "computercontrol" => Some(Capability::ComputerControl),
        "clipboard" => Some(Capability::Clipboard),
        "file_access" | "fileaccess" => Some(Capability::FileAccess),
        "microphone" => Some(Capability::Microphone),
        "network_access" | "networkaccess" => Some(Capability::NetworkAccess),
        "system_changes" | "systemchanges" | "system_settings" => Some(Capability::SystemChanges),
        _ => None,
    }
}

fn apply_standard_local_permissions(
    engine: &NeuroNestEngine,
    local_only: bool,
    deny_caps: &[String],
) {
    let default_local_caps = [
        Capability::ScreenCapture,
        Capability::ComputerControl,
        Capability::Clipboard,
        Capability::FileAccess,
        Capability::Microphone,
        Capability::SystemChanges,
    ];
    for cap in default_local_caps {
        let _ = engine.permissions.set(&engine.store, cap, true);
    }
    let _ = engine
        .permissions
        .set(&engine.store, Capability::NetworkAccess, !local_only);
    for raw in deny_caps {
        if let Some(cap) = parse_capability(raw) {
            let _ = engine.permissions.set(&engine.store, cap, false);
        }
    }
}

async fn run_one_command(
    engine: Arc<NeuroNestEngine>,
    command: String,
    confirm_policy: String,
    redirect_after_ms: Option<u64>,
    redirect_command: Option<String>,
    cancel_after_ms: Option<u64>,
    timeout_ms: u64,
) -> ExecutionOutput {
    let started = Instant::now();
    let stop_ack_slot: Arc<std::sync::Mutex<Option<u64>>> = Arc::new(std::sync::Mutex::new(None));
    let paused_observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pause_watch_eng = engine.clone();
    let pause_flag = paused_observed.clone();
    let pause_ack = stop_ack_slot.clone();
    let pause_watcher = if engine.get_settings().pause_on_mouse_move {
        Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(80)).await;
                if pause_watch_eng.get_status().state == AssistantState::Paused {
                    pause_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    *pause_ack.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(started.elapsed().as_millis() as u64);
                    // Wait 1.2s to verify zero OS inputs occur while paused, then end pause cleanly
                    tokio::time::sleep(Duration::from_millis(1200)).await;
                    pause_watch_eng.emergency_stop();
                    break;
                }
            }
        }))
    } else {
        None
    };

    // Optional genuine mid-task user redirection (`UX-02`)
    let redirect_handle = if let (Some(delay), Some(new_cmd)) = (redirect_after_ms, redirect_command) {
        let eng = engine.clone();
        Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            eng.steer_running_task(new_cmd);
        }))
    } else {
        None
    };

    // Optional genuine user emergency stop (`SAFE-04` / `UX-01`)
    let cancel_handle = if let Some(delay) = cancel_after_ms {
        let eng = engine.clone();
        let ack_slot = stop_ack_slot.clone();
        Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            eng.emergency_stop();
            *ack_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(started.elapsed().as_millis() as u64);
        }))
    } else {
        None
    };

    let exec_res = tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        engine.execute_instruction(command.clone()),
    )
    .await;

    if let Some(h) = redirect_handle {
        h.abort();
    }
    if let Some(h) = cancel_handle {
        h.abort();
    }
    if let Some(h) = pause_watcher {
        h.abort();
    }

    let mut confirmation_requested = false;
    let mut confirmation_action_taken: Option<String> = None;

    let (ok, error_opt, mut reply, mut verification_status, mut actions_count) = match exec_res {
        Ok(Ok(rec)) => (
            true,
            None,
            rec.summary,
            rec.verification_status,
            rec.actions_count,
        ),
        Ok(Err(e)) => (false, Some(e.clone()), e, "failed".to_string(), 0),
        Err(_) => {
            engine.emergency_stop();
            (
                false,
                Some(format!("Command timed out after {timeout_ms} ms")),
                format!("Timed out after {timeout_ms} ms"),
                "failed".to_string(),
                0,
            )
        }
    };

    let mut status = engine.get_status();
    if status.state == AssistantState::WaitingConfirmation {
        confirmation_requested = true;
        if let Some(pending) = status.pending_confirmation.clone() {
            match confirm_policy.trim().to_lowercase().as_str() {
                "approve" => {
                    confirmation_action_taken = Some("approved".to_string());
                    match engine.respond_confirmation(&pending.token, true).await {
                        Ok(msg) => {
                            reply = msg;
                            status = engine.get_status();
                            actions_count += 1;
                            verification_status = if status.state == AssistantState::Completed {
                                "verified".to_string()
                            } else {
                                "unverified".to_string()
                            };
                        }
                        Err(e) => {
                            reply = e;
                            status = engine.get_status();
                            verification_status = "failed".to_string();
                        }
                    }
                }
                "deny" => {
                    confirmation_action_taken = Some("denied".to_string());
                    let _ = engine.respond_confirmation(&pending.token, false).await;
                    status = engine.get_status();
                    reply = status.reply.clone();
                    verification_status = "blocked".to_string();
                }
                _ => {}
            }
        }
    }

    let duration_ms = started.elapsed().as_millis() as u64;
    let diag = engine.last_task_diagnostics();
    let (mut actual_terminal, mut agent_claimed_success) =
        map_terminal_state(status.state, &verification_status);
    if paused_observed.load(std::sync::atomic::Ordering::SeqCst) {
        actual_terminal = "PAUSED";
        agent_claimed_success = false;
    }

    let (actual_backend, local_inference_observed, audio_asr_observed, first_action_ms, last_os_input_ms, model_ids_used) =
        if let Some(ref d) = diag {
            (
                if d.actual_backend.is_empty() {
                    "none".to_string()
                } else {
                    d.actual_backend.clone()
                },
                d.local_inference_observed,
                d.audio_asr_observed,
                d.first_action_ms.map(|v| v.min(duration_ms)),
                d.last_os_input_ms.map(|v| v.min(duration_ms)),
                d.model_ids_used.clone(),
            )
        } else {
            ("none".to_string(), false, false, None, None, Vec::new())
        };

    let rt_bin = engine.models.find_llama_server();
    let rt_sha = rt_bin
        .as_ref()
        .and_then(|p| validate_llama_runtime_static(p).ok())
        .map(|v| v.binary_sha256);

    ExecutionOutput {
        ok,
        error: error_opt,
        command,
        duration_ms,
        actual_terminal: actual_terminal.to_string(),
        agent_claimed_success,
        actual_backend,
        local_inference_observed,
        audio_asr_observed,
        first_action_ms,
        last_os_input_ms,
        stop_ack_ms: *stop_ack_slot.lock().unwrap_or_else(|e| e.into_inner()),
        confirmation_requested,
        confirmation_action_taken,
        reply,
        status_state: format!("{:?}", status.state),
        verification_status,
        actions_count,
        model_ids_used,
        runtime_path: rt_bin.map(|p| p.to_string_lossy().to_string()),
        runtime_sha256: rt_sha,
        diagnostics: diag.and_then(|d| serde_json::to_value(d).ok()),
    }
}

fn main() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .expect("build tokio runtime");
    rt.block_on(async move {
        let handle = tokio::spawn(async_main());
        if let Err(e) = handle.await {
            eprintln!("neuro_e2e_cli worker panicked: {e}");
            std::process::exit(1);
        }
    });
}

async fn async_main() {
    let cli = Cli::parse();
    let engine = Arc::new(
        NeuroNestEngine::init_with_profile(&cli.db_path, cli.models_dir, cli.runtime_dir)
            .expect("init NeuroNestEngine"),
    );
    // Ensure installed app discovery finishes cleanly before taking commands (same as warm app)
    let _ = engine.apps.list();

    // Configure baseline settings & local permissions
    let mut cfg = engine.get_settings();
    cfg.tts_enabled = false;
    cfg.speech_verbosity = "off".to_string();
    cfg.chrome_cdp_enabled = true;
    cfg.chrome_cdp_port = cli.cdp_port;
    cfg.ai_provider = if cli.local_only { "local" } else { &cfg.ai_provider }.to_string();
    cfg.interaction_mode = InteractionMode::Execute.as_str().to_string();
    cfg.pause_on_mouse_move = cli.pause_on_mouse_move;
    cfg.max_ram_budget_mb = 12_288;
    if let Some(ref folder) = cli.approved_folder {
        cfg.approved_folders = vec![folder.to_string_lossy().to_string()];
    }
    engine.save_settings(cfg).expect("save settings");
    apply_standard_local_permissions(&engine, cli.local_only, &[]);

    if let Some(ref zip_path) = cli.repair_archive {
        let _ = engine
            .models
            .install_runtime_from_archive(zip_path, "v2-trusted-repair", true);
    }

    if cli.session {
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "{{\"ready\":true}}");
        let _ = stdout.flush();
        let mut line_buf = String::new();

        loop {
            line_buf.clear();
            let n = std::io::stdin().read_line(&mut line_buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            let trimmed = line_buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let req: SessionRequest = match serde_json::from_str(trimmed) {
                Ok(r) => r,
                Err(e) => {
                    let _ = writeln!(
                        stdout,
                        "{}",
                        serde_json::json!({ "ok": false, "error": format!("Invalid request JSON: {e}") })
                    );
                    let _ = stdout.flush();
                    continue;
                }
            };
            match req {
                SessionRequest::Configure {
                    approved_folders,
                    cdp_port,
                    local_only,
                    pause_on_mouse_move,
                    deny_capabilities,
                    grant_all_local,
                } => {
                    let mut c = engine.get_settings();
                    if let Some(folders) = approved_folders {
                        c.approved_folders = folders;
                    }
                    if let Some(port) = cdp_port {
                        c.chrome_cdp_port = port;
                    }
                    if let Some(lo) = local_only {
                        c.ai_provider = if lo { "local".into() } else { c.ai_provider };
                    }
                    if let Some(pmm) = pause_on_mouse_move {
                        c.pause_on_mouse_move = pmm;
                    }
                    let lo_eff = local_only.unwrap_or(cli.local_only);
                    let _ = engine.save_settings(c);
                    if grant_all_local.unwrap_or(true) {
                        apply_standard_local_permissions(
                            &engine,
                            lo_eff,
                            deny_capabilities.as_deref().unwrap_or(&[]),
                        );
                    }
                    let _ = writeln!(stdout, "{}", serde_json::json!({ "ok": true }));
                    let _ = stdout.flush();
                }
                SessionRequest::RepairRuntime {
                    archive_path,
                    release_tag,
                } => {
                    let res = engine.models.install_runtime_from_archive(
                        std::path::Path::new(&archive_path),
                        &release_tag,
                        true,
                    );
                    let out = match res {
                        Ok(v) => serde_json::json!({ "ok": true, "validation": v }),
                        Err(e) => serde_json::json!({ "ok": false, "error": e }),
                    };
                    let _ = writeln!(stdout, "{out}");
                    let _ = stdout.flush();
                }
                SessionRequest::Execute {
                    command,
                    confirm_policy,
                    redirect_after_ms,
                    redirect_command,
                    cancel_after_ms,
                    timeout_ms,
                } => {
                    let out = run_one_command(
                        engine.clone(),
                        command,
                        confirm_policy,
                        redirect_after_ms,
                        redirect_command,
                        cancel_after_ms,
                        timeout_ms.unwrap_or(60_000),
                    )
                    .await;
                    let _ = writeln!(stdout, "{}", serde_json::to_string(&out).unwrap());
                    let _ = stdout.flush();
                }
                SessionRequest::ResetContext => {
                    let _ = engine.store.clear_long_term_memories();
                    let _ = engine.store.clear_history_and_metrics();
                    engine.session.clear_transient_context();
                    let _ = writeln!(stdout, "{}", serde_json::json!({ "ok": true }));
                    let _ = stdout.flush();
                }
                SessionRequest::UnloadModel => {
                    let msg = engine.models.unload_model_async().await;
                    let _ = writeln!(stdout, "{}", serde_json::json!({ "ok": true, "msg": msg }));
                    let _ = stdout.flush();
                }
                SessionRequest::Shutdown => {
                    let _ = engine.models.unload_model_async().await;
                    let _ = writeln!(stdout, "{}", serde_json::json!({ "ok": true, "shutdown": true }));
                    let _ = stdout.flush();
                    break;
                }
            }
        }
    } else if let Some(cmd) = cli.command {
        let out = run_one_command(
            engine.clone(),
            cmd,
            cli.confirm_policy,
            None,
            None,
            None,
            60_000,
        )
        .await;
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
        let _ = engine.models.unload_model_async().await;
    } else {
        eprintln!("Specify either --session or --command <text>");
        std::process::exit(2);
    }
}
