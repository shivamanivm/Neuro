import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AppSettings,
  AssistantStatusPayload,
  AudioDeviceList,
  HardwareProfileInfo,
  InteractionMode,
  LiveResourceMetrics,
  LongTermMemoryItem,
  MicrophoneDiagnosticReport,
  ModelCatalogEntry,
  NvidiaConfigStatus,
  NvidiaModelEntry,
  NvidiaTestResult,
  PermissionEntry,
  RuntimeStatusInfo,
  SessionCheckpointRecord,
  TaskRecord,
} from "../types";

const INITIAL_STATUS: AssistantStatusPayload = {
  state: "idle",
  mode: "execute",
  active_task_id: null,
  route_label: "Desktop Agent",
  route_level: null,
  status_message: "Ready",
  current_task_summary: "No active task — ready for your command",
  current_action_summary: "Waiting for voice or text instruction",
  transcript: "",
  reply: "",
  pending_confirmation: null,
  mic_active: false,
  continuous_listening_active: false,
  live_queue_count: 0,
  partial_transcript: "",
  tts_active: false,
  audio_level: 0,
  loaded_model: null,
  download_progress: null,
};

export function useNeuroNest(assistant: boolean, showMetrics: boolean) {
  const [status, setStatus] = useState<AssistantStatusPayload>(INITIAL_STATUS);
  const audioLevel = useRef(0);
  const revision = useRef(0);
  const [hardware, setHardware] = useState<HardwareProfileInfo | null>(null);
  const [metrics, setMetrics] = useState<LiveResourceMetrics | null>(null);
  const [models, setModels] = useState<ModelCatalogEntry[]>([]);
  const [runtime, setRuntime] = useState<RuntimeStatusInfo | null>(null);
  const [nvidiaConfig, setNvidiaConfig] = useState<NvidiaConfigStatus | null>(null);
  const [permissions, setPermissions] = useState<PermissionEntry[]>([]);
  const [tasks, setTasks] = useState<TaskRecord[]>([]);
  const [memories, setMemories] = useState<LongTermMemoryItem[]>([]);
  const [checkpoints, setCheckpoints] = useState<SessionCheckpointRecord[]>([]);
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [audioDevices, setAudioDevices] = useState<AudioDeviceList>({
    inputs: [],
    voices: [],
  });
  const [backendError, setBackendError] = useState<string | null>(null);

  const refreshAll = useCallback(async () => {
    try {
      const version = revision.current;
      const statusRequest = invoke<AssistantStatusPayload>("get_status").then(st => {
        if (version === revision.current) {
          setStatus(st);
          audioLevel.current = st.audio_level ?? 0;
        }
      });
      const config = invoke<AppSettings>("get_settings").then(setSettings);
      if (assistant) {
        await Promise.all([statusRequest, config]);
        setBackendError(null);
        return;
      }
      const [hw, mods, rt, nv, perms, hist, devs, ckpts, mems] = await Promise.all([
        invoke<HardwareProfileInfo>("get_hardware_profile"),
        invoke<ModelCatalogEntry[]>("list_models"),
        invoke<RuntimeStatusInfo>("get_runtime_status"),
        invoke<NvidiaConfigStatus>("get_nvidia_config").catch(() => null),
        invoke<PermissionEntry[]>("list_permissions"),
        invoke<TaskRecord[]>("list_tasks", { limit: 100 }),
        invoke<AudioDeviceList>("list_audio_devices"),
        invoke<SessionCheckpointRecord[]>("list_pending_checkpoints").catch(() => []),
        invoke<LongTermMemoryItem[]>("list_memories", { limit: 50 }).catch(() => []),
        statusRequest, config,
      ]);
      setHardware(hw);
      setModels(mods);
      setRuntime(rt);
      setNvidiaConfig(nv);
      setPermissions(perms);
      setTasks(hist);
      setAudioDevices(devs);
      setCheckpoints(ckpts);
      setMemories(mems);
      setBackendError(null);
    } catch (err) {
      setBackendError(String(err));
    }
  }, [assistant]);

  useEffect(() => {
    refreshAll();
    const unlistenStatus = listen<AssistantStatusPayload>(
      "neuronest://status",
      (ev) => {
        revision.current++;
        setStatus(ev.payload);
        audioLevel.current = ev.payload.audio_level ?? 0;
      }
    );
    if (assistant) {
      const unlistenAudio = listen<number>("neuronest://audio-level", (ev) => {
        audioLevel.current = ev.payload;
      });
      return () => {
        unlistenStatus.then((f) => f());
        unlistenAudio.then((f) => f());
      };
    }
    const unlistenTasks = listen("neuronest://tasks-updated", () => {
      invoke<TaskRecord[]>("list_tasks", { limit: 100 })
        .then(setTasks)
        .catch(() => {});
    });
    const unlistenModels = listen("neuronest://models-updated", () => {
      invoke<ModelCatalogEntry[]>("list_models")
        .then(setModels)
        .catch(() => {});
    });
    const unlistenRuntime = listen("neuronest://runtime-updated", () => {
      invoke<RuntimeStatusInfo>("get_runtime_status")
        .then(setRuntime)
        .catch(() => {});
    });
    const unlistenNvidia = listen("neuronest://nvidia-updated", () => {
      invoke<NvidiaConfigStatus>("get_nvidia_config")
        .then(setNvidiaConfig)
        .catch(() => {});
    });

    return () => {
      unlistenStatus.then((f) => f());
      unlistenTasks.then((f) => f());
      unlistenModels.then((f) => f());
      unlistenRuntime.then((f) => f());
      unlistenNvidia.then((f) => f());
    };
  }, [assistant, refreshAll]);

  useEffect(() => {
    if (assistant || !showMetrics) return;
    let disposed = false;
    let pending = false;
    let timer: number | undefined;
    const sample = async () => {
      window.clearTimeout(timer);
      if (document.hidden || pending || disposed) return;
      pending = true;
      try {
        const value = await invoke<LiveResourceMetrics>("get_live_metrics");
        if (!disposed) setMetrics(value);
      } catch {
        if (!disposed) setMetrics(null);
      } finally {
        pending = false;
        if (!disposed && !document.hidden) timer = window.setTimeout(sample, 2500);
      }
    };
    document.addEventListener("visibilitychange", sample);
    void sample();
    return () => {
      disposed = true;
      document.removeEventListener("visibilitychange", sample);
      window.clearTimeout(timer);
    };
  }, [assistant, showMetrics]);

  const submitInstruction = useCallback(async (instruction: string) => {
    const trimmed = instruction.trim();
    if (!trimmed) return;
    await invoke("submit_instruction", { instruction: trimmed });
  }, []);

  const steerInstruction = useCallback(async (instruction: string) => {
    const trimmed = instruction.trim();
    if (!trimmed) return;
    await invoke("steer_instruction", { instruction: trimmed });
  }, []);

  const setMode = useCallback(async (mode: InteractionMode) => {
    await invoke("set_interaction_mode", { mode });
  }, []);

  const emergencyStop = useCallback(async () => {
    await invoke("emergency_stop");
  }, []);

  const pauseTask = useCallback(async () => {
    await invoke("pause_task");
  }, []);

  const resumeTask = useCallback(async () => {
    await invoke("resume_task");
  }, []);

  const respondConfirmation = useCallback(
    async (token: string, approved: boolean) => {
      await invoke("respond_confirmation", { token, approved });
    },
    []
  );

  const renewConfirmation = useCallback(async (token: string) => {
    await invoke("renew_confirmation", { token });
  }, []);

  const toggleObservationPause = useCallback(async (paused: boolean) => {
    await invoke("toggle_observation_pause", { paused });
    setSettings((prev) => (prev ? { ...prev, observation_paused: paused } : prev));
  }, []);

  const dismissCheckpoint = useCallback(async (checkpointId: string) => {
    await invoke("dismiss_checkpoint", { checkpointId });
    const updated = await invoke<SessionCheckpointRecord[]>("list_pending_checkpoints").catch(() => []);
    setCheckpoints(updated);
  }, []);

  const resumeCheckpoint = useCallback(async (checkpointId: string) => {
    await invoke("resume_checkpoint", { checkpointId });
    const [updatedCkpts, updatedTasks] = await Promise.all([
      invoke<SessionCheckpointRecord[]>("list_pending_checkpoints").catch(() => []),
      invoke<TaskRecord[]>("list_tasks", { limit: 100 }).catch(() => []),
    ]);
    setCheckpoints(updatedCkpts);
    setTasks(updatedTasks);
  }, []);

  const startVoice = useCallback(async () => {
    await invoke("start_voice_input");
  }, []);

  const stopVoice = useCallback(async () => {
    await invoke("stop_voice_input");
  }, []);

  const stopSpeaking = useCallback(async () => {
    await invoke("stop_speaking");
  }, []);

  const setPermission = useCallback(
    async (capability: string, granted: boolean) => {
      await invoke("set_permission", { capability, granted });
      const updated = await invoke<PermissionEntry[]>("list_permissions");
      setPermissions(updated);
    },
    []
  );

  const updateSettings = useCallback(async (next: AppSettings) => {
    await invoke("save_settings", { settings: next });
    setSettings(next);
  }, []);

  const setVoiceLanguage = useCallback(
    async (lang: "auto" | "en" | "hi" | "te" | "kn") => {
      if (!settings) return;
      const next: AppSettings = { ...settings, voice_language: lang };
      await invoke("save_settings", { settings: next });
      setSettings(next);
    },
    [settings]
  );

  const undoTask = useCallback(async (undoId: string) => {
    const msg = await invoke<string>("undo_file_operation", { undoId });
    const updated = await invoke<TaskRecord[]>("list_tasks", { limit: 100 });
    setTasks(updated);
    return msg;
  }, []);

  const downloadModel = useCallback(async (modelId: string) => {
    await invoke("download_model", { modelId });
  }, []);

  const cancelModelDownload = useCallback(async (modelId: string) => {
    await invoke("cancel_model_download", { modelId });
  }, []);

  const deleteModel = useCallback(async (modelId: string) => {
    await invoke("delete_model", { modelId });
    const updated = await invoke<ModelCatalogEntry[]>("list_models");
    setModels(updated);
  }, []);

  const loadModel = useCallback(async (modelId: string) => {
    const msg = await invoke<string>("load_model", { modelId });
    const [updated, rt] = await Promise.all([
      invoke<ModelCatalogEntry[]>("list_models"),
      invoke<RuntimeStatusInfo>("get_runtime_status"),
    ]);
    setModels(updated);
    setRuntime(rt);
    return msg;
  }, []);

  const refreshModels = useCallback(async () => {
    const updated = await invoke<ModelCatalogEntry[]>("refresh_models");
    const rt = await invoke<RuntimeStatusInfo>("get_runtime_status");
    setModels(updated);
    setRuntime(rt);
    return updated;
  }, []);

  const unloadModel = useCallback(async () => {
    const msg = await invoke<string>("unload_model");
    const [updated, rt] = await Promise.all([
      invoke<ModelCatalogEntry[]>("list_models"),
      invoke<RuntimeStatusInfo>("get_runtime_status"),
    ]);
    setModels(updated);
    setRuntime(rt);
    return msg;
  }, []);

  const installRuntime = useCallback(async () => {
    await invoke("install_local_runtime");
  }, []);

  const cancelRuntimeInstall = useCallback(async () => {
    await invoke("cancel_runtime_install");
  }, []);

  const checkRuntimeHealth = useCallback(async () => {
    const ok = await invoke<boolean>("check_runtime_health");
    const rt = await invoke<RuntimeStatusInfo>("get_runtime_status");
    setRuntime(rt);
    return ok;
  }, []);

  const saveNvidiaApiKey = useCallback(
    async (apiKey: string, enableProvider = true) => {
      const nv = await invoke<NvidiaConfigStatus>("save_nvidia_api_key", {
        apiKey,
        enableProvider,
      });
      setNvidiaConfig(nv);
      const [cfg, perms] = await Promise.all([
        invoke<AppSettings>("get_settings"),
        invoke<PermissionEntry[]>("list_permissions"),
      ]);
      setSettings(cfg);
      setPermissions(perms);
      return nv;
    },
    []
  );

  const clearNvidiaApiKey = useCallback(async () => {
    const nv = await invoke<NvidiaConfigStatus>("clear_nvidia_api_key");
    setNvidiaConfig(nv);
    const cfg = await invoke<AppSettings>("get_settings");
    setSettings(cfg);
    return nv;
  }, []);

  const updateNvidiaSettings = useCallback(
    async (enabled: boolean, modelId?: string, fastMode?: boolean) => {
      const nv = await invoke<NvidiaConfigStatus>("update_nvidia_settings", {
        enabled,
        modelId: modelId ?? null,
        fastMode: fastMode ?? null,
      });
      setNvidiaConfig(nv);
      const [cfg, perms] = await Promise.all([
        invoke<AppSettings>("get_settings"),
        invoke<PermissionEntry[]>("list_permissions"),
      ]);
      setSettings(cfg);
      setPermissions(perms);
      return nv;
    },
    []
  );

  const testNvidiaConnection = useCallback(async (modelId?: string) => {
    const res = await invoke<NvidiaTestResult>("test_nvidia_connection", {
      modelId: modelId ?? null,
    });
    const nv = await invoke<NvidiaConfigStatus>("get_nvidia_config").catch(() => null);
    if (nv) setNvidiaConfig(nv);
    return res;
  }, []);

  const refreshNvidiaModels = useCallback(async () => {
    const list = await invoke<NvidiaModelEntry[]>("refresh_nvidia_models");
    const nv = await invoke<NvidiaConfigStatus>("get_nvidia_config").catch(() => null);
    if (nv) setNvidiaConfig(nv);
    return list;
  }, []);

  const openMainSection = useCallback(async (section: string) => {
    await invoke("open_main_section", { section });
  }, []);

  const clearLocalData = useCallback(async () => {
    await invoke("clear_local_data");
    await refreshAll();
  }, [refreshAll]);

  const openMainWindow = useCallback(async () => {
    await invoke("open_main_window");
  }, []);

  const dockAssistant = useCallback(
    async (position: "top-left" | "top-center" | "top-right") => {
      await invoke("dock_assistant", { position });
    },
    []
  );

  const hideAssistant = useCallback(async () => {
    await invoke("hide_assistant_window");
  }, []);

  const quitApp = useCallback(async () => {
    await invoke("quit_app");
  }, []);

  const testSpeaker = useCallback(async () => {
    await invoke("speak_text", {
      text: "NeuroNest offline voice is ready.",
    });
  }, []);

  const diagnoseMicrophone = useCallback(async (durationMs = 2800) => {
    return invoke<MicrophoneDiagnosticReport>("diagnose_microphone", {
      durationMs,
    });
  }, []);

  const deleteMemory = useCallback(async (id: string) => {
    await invoke<boolean>("delete_memory", { id });
    const updated = await invoke<LongTermMemoryItem[]>("list_memories", { limit: 50 }).catch(() => []);
    setMemories(updated);
  }, []);

  const clearMemories = useCallback(async () => {
    await invoke<number>("clear_memories");
    setMemories([]);
  }, []);

  return {
    status,
    audioLevel,
    hardware,
    metrics,
    models,
    runtime,
    nvidiaConfig,
    permissions,
    tasks,
    memories,
    checkpoints,
    settings,
    audioDevices,
    backendError,
    refreshAll,
    submitInstruction,
    steerInstruction,
    setMode,
    emergencyStop,
    pauseTask,
    resumeTask,
    respondConfirmation,
    renewConfirmation,
    toggleObservationPause,
    dismissCheckpoint,
    resumeCheckpoint,
    startVoice,
    stopVoice,
    stopSpeaking,
    setPermission,
    updateSettings,
    setVoiceLanguage,
    undoTask,
    downloadModel,
    cancelModelDownload,
    deleteModel,
    loadModel,
    unloadModel,
    refreshModels,
    installRuntime,
    cancelRuntimeInstall,
    checkRuntimeHealth,
    saveNvidiaApiKey,
    clearNvidiaApiKey,
    updateNvidiaSettings,
    testNvidiaConnection,
    refreshNvidiaModels,
    clearLocalData,
    openMainWindow,
    openMainSection,
    dockAssistant,
    hideAssistant,
    quitApp,
    testSpeaker,
    diagnoseMicrophone,
    deleteMemory,
    clearMemories,
  };
}
