export type AssistantState =
  | "idle"
  | "listening"
  | "transcribing"
  | "thinking"
  | "planning"
  | "executing"
  | "speaking"
  | "waiting_confirmation"
  | "waiting_answer"
  | "waiting_for_app"
  | "paused"
  | "recovering"
  | "completed"
  | "partial"
  | "blocked"
  | "unverified"
  | "cancelled"
  | "error"
  | "model_downloading"
  | "model_loading"
  | "vision_model_required"
  | "ai_model_required"
  | "local_ai_unavailable"
  | "cloud_ai_unavailable"
  | "offline"
  | "unsupported";

export type InteractionMode = "answer" | "guide" | "draft" | "execute";

export type RouteLevel = "level0_model_free" | "vision_agent";

export type PerformanceProfile = "lite" | "balanced" | "advanced" | "pro";

export interface PendingConfirmation {
  token: string;
  task_id: string;
  action_summary: string;
  risk_level: "medium" | "high" | "critical";
  details: string;
  created_at_ms: number;
}

export interface AssistantStatusPayload {
  state: AssistantState;
  mode: InteractionMode;
  active_task_id: string | null;
  route_label: string;
  route_level: RouteLevel | null;
  status_message: string;
  current_task_summary: string;
  current_action_summary: string;
  transcript: string;
  reply: string;
  pending_confirmation: PendingConfirmation | null;
  mic_active: boolean;
  continuous_listening_active?: boolean;
  live_queue_count?: number;
  partial_transcript?: string;
  tts_active: boolean;
  audio_level: number;
  loaded_model: string | null;
  download_progress: number | null;
}

export interface HardwareProfileInfo {
  cpu_brand: string;
  cpu_arch: string;
  cpu_cores: number;
  total_ram_mb: number;
  available_ram_mb: number;
  gpu_name: string | null;
  gpu_vram_mb: number | null;
  available_disk_gb: number;
  os_name: string;
  os_version: string;
  supported_backends: string[];
  recommended_profile: PerformanceProfile;
  recommended_model_id: string | null;
}

export interface LiveResourceMetrics {
  cpu_usage_pct: number;
  process_ram_mb: number;
  webview_ram_mb?: number;
  ai_runtime_ram_mb?: number;
  voice_runtime_ram_mb?: number;
  total_tree_ram_mb?: number;
  active_routing_tier?: string;
  system_ram_used_mb: number;
  system_ram_total_mb: number;
  memory_pressure: "normal" | "elevated" | "critical";
  last_inference_ms: number | null;
  last_task_ms: number | null;
  last_perception?: {
    capture_us: number;
    accessibility_us: number;
    preprocessing_us: number;
    encoding_us: number;
  } | null;
  runtime_status: string;
}

export interface LongTermMemoryItem {
  id: string;
  kind: string;
  topic: string;
  content: string;
  keywords: string;
  success_count: number;
  updated_at: string;
}

export interface MicrophoneDiagnosticReport {
  device_name: string;
  sample_rate_hz: number;
  channels: number;
  active_channels: number;
  sample_format: string;
  duration_ms: number;
  ambient_noise_dbfs: number;
  peak_dbfs: number;
  estimated_snr_db: number;
  clipped_pct: number;
  audible_speech_detected: boolean;
  transcript: string;
  detected_language: string | null;
  confidence: number;
  avg_logprob: number | null;
  no_speech_prob: number | null;
  stt_latency_ms: number | null;
  quality_verdict: string;
  recommendations: string[];
}

export interface ModelCatalogEntry {
  id: string;
  name: string;
  family: string;
  quantization: string;
  provider?: string;
  size_bytes: number;
  mmproj_size_bytes: number;
  min_ram_gb: number;
  supports_vision: boolean;
  license: string;
  download_url: string;
  mmproj_url: string | null;
  sha256: string;
  recommended_for: PerformanceProfile[];
  installed: boolean;
  mmproj_installed: boolean;
  loaded: boolean;
  downloading: boolean;
  download_progress: number;
  local_path: string | null;
  mmproj_local_path: string | null;
  gguf_version: number | null;
}

export interface RuntimeStatusInfo {
  runtime_installed: boolean;
  runtime_path: string | null;
  runtime_running: boolean;
  runtime_healthy: boolean;
  runtime_backend: string;
  runtime_version: string;
  runtime_download_size_bytes: number;
  runtime_downloading: boolean;
  runtime_download_progress: number;
  loaded_model_id: string | null;
  loaded_model_vision: boolean;
  installed_models_count: number;
  installed_vision_models_count: number;
  endpoint: string;
  last_error: string | null;
  ollama_detected?: boolean;
  ollama_endpoint?: string;
  ollama_models_count?: number;
  active_provider?: string;
  last_shift_message?: string | null;
}

export interface NvidiaModelEntry {
  id: string;
  name: string;
  speed_tier: string;
  badge: string;
  active_params: string;
  context_window: string;
  supports_vision: boolean;
  supports_fast_mode: boolean;
  is_default: boolean;
  description: string;
}

export interface NvidiaConfigStatus {
  enabled: boolean;
  key_configured: boolean;
  key_source: "saved" | "env" | "none" | string;
  key_hint: string | null;
  selected_model: string;
  fast_mode: boolean;
  endpoint: string;
  last_latency_ms: number | null;
  last_error: string | null;
  models: NvidiaModelEntry[];
}

export interface NvidiaTestResult {
  ok: boolean;
  model_id: string;
  latency_ms: number;
  reply_preview: string;
  message: string;
}

export interface PermissionEntry {
  capability:
    | "screen_capture"
    | "microphone"
    | "computer_control"
    | "clipboard"
    | "file_access"
    | "network_access"
    | "system_changes";
  label: string;
  description: string;
  granted: boolean;
  updated_at: string | null;
}

export interface TaskRecord {
  id: string;
  instruction: string;
  mode: InteractionMode;
  route: string;
  status: string;
  verification_status:
    | "verified"
    | "partial"
    | "blocked"
    | "unverified"
    | "failed"
    | "skipped";
  summary: string;
  actions_count: number;
  duration_ms: number;
  can_undo: boolean;
  undo_id: string | null;
  created_at: string;
}

export interface SessionCheckpointRecord {
  checkpoint_id: string;
  run_id: string;
  redacted_goal: string;
  mode: string;
  goal_revision: number;
  verified_steps_json: string;
  pending_step: string;
  status: string;
  updated_at: string;
}

export interface UserPreferenceRecord {
  pref_key: string;
  pref_value: string;
  scope: string;
  provenance: string;
  created_at: string;
  expires_at: string | null;
  revoked: boolean;
}

export interface AppSettings {
  theme: "dark" | "light";
  global_shortcut: string;
  dock_position: "top-center" | "top-left" | "top-right";
  interaction_mode: InteractionMode;
  performance_profile: PerformanceProfile;
  tts_enabled: boolean;
  tts_volume: number;
  tts_voice: string;
  continuous_listening: boolean;
  wake_word_enabled: boolean;
  selected_mic: string;
  action_speed: "slow" | "normal" | "fast";
  max_ram_budget_mb: number;
  retention_days: number;
  launch_at_startup: boolean;
  onboarding_completed: boolean;
  approved_folders: string[];
  local_llm_endpoint: string;
  whisper_endpoint: string;
  // Accessibility, coaching, privacy & safety settings (Milestones 1-4, A1-A6)
  tremor_deadband_px: number;
  high_contrast: boolean;
  large_targets: boolean;
  switch_scan_enabled: boolean;
  scan_interval_ms: number;
  stable_panel_mode: boolean;
  speech_verbosity: "off" | "brief" | "detailed";
  redact_sensitive_speech: boolean;
  chrome_cdp_enabled: boolean;
  chrome_cdp_port: number;
  read_only_rollback: boolean;
  use_v2_session_engine: boolean;
  record_activity_history: boolean;
  overlay_contrast: "standard" | "high";
  overlay_text_scale: number;
  pointer_pace_ms: number;
  observation_paused: boolean;
  excluded_surfaces: string[];
  voice_language: "auto" | "en" | "hi" | "te" | "kn";
  voice_mode_auto_send: boolean;
  pause_on_mouse_move?: boolean;
  always_on_live_voice?: boolean;
  ai_provider?: "local" | "nvidia" | string;
  nvidia_model?: string;
  nvidia_fast_mode?: boolean;
  private_session_mode?: boolean;
  literal_dictation_mode?: boolean;
  reduced_motion?: boolean;
  experimental_compact_policy?: boolean;
}

export interface AudioDeviceList {
  inputs: string[];
  voices: string[];
}
