import React, { useEffect, useState } from "react";
import {
  Activity,
  ArrowRightLeft,
  CheckCircle2,
  Cpu,
  Download,
  Eye,
  EyeOff,
  KeyRound,
  Play,
  RefreshCw,
  Server,
  ShieldCheck,
  Sparkles,
  Square,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import type {
  HardwareProfileInfo,
  ModelCatalogEntry,
  NvidiaConfigStatus,
  NvidiaTestResult,
  RuntimeStatusInfo,
} from "../types";

interface ModelsPageProps {
  models: ModelCatalogEntry[];
  runtime: RuntimeStatusInfo | null;
  nvidiaConfig: NvidiaConfigStatus | null;
  hardware: HardwareProfileInfo | null;
  onDownload: (id: string) => Promise<void>;
  onCancelDownload: (id: string) => Promise<void>;
  onDelete: (id: string) => Promise<void>;
  onLoad: (id: string) => Promise<string>;
  onUnload: () => Promise<string | void>;
  onRefreshModels: () => Promise<ModelCatalogEntry[]>;
  onInstallRuntime: () => Promise<void>;
  onCancelRuntimeInstall: () => Promise<void>;
  onCheckHealth: () => Promise<boolean>;
  onSaveNvidiaKey: (apiKey: string, enableProvider?: boolean) => Promise<NvidiaConfigStatus>;
  onClearNvidiaKey: () => Promise<NvidiaConfigStatus>;
  onUpdateNvidiaSettings: (
    enabled: boolean,
    modelId?: string,
    fastMode?: boolean
  ) => Promise<NvidiaConfigStatus>;
  onTestNvidiaConnection: (modelId?: string) => Promise<NvidiaTestResult>;
  onRefreshNvidiaModels: () => Promise<unknown>;
}

function formatBytes(bytes: number): string {
  if (!bytes || bytes <= 0) return "Local";
  const gb = bytes / (1024 * 1024 * 1024);
  if (gb >= 1) return `${gb.toFixed(2)} GB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export const ModelsPage: React.FC<ModelsPageProps> = ({
  models,
  runtime,
  nvidiaConfig,
  hardware,
  onDownload,
  onCancelDownload,
  onDelete,
  onLoad,
  onUnload,
  onRefreshModels,
  onInstallRuntime,
  onCancelRuntimeInstall,
  onCheckHealth,
  onSaveNvidiaKey,
  onClearNvidiaKey,
  onUpdateNvidiaSettings,
  onTestNvidiaConnection,
  onRefreshNvidiaModels,
}) => {
  const [confirmDownload, setConfirmDownload] = useState<ModelCatalogEntry | null>(null);
  const [confirmRuntime, setConfirmRuntime] = useState(false);
  const [busyModel, setBusyModel] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [shiftLog, setShiftLog] = useState<string | null>(null);

  // NVIDIA Free API (Nemotron-3 BYOK) state
  const [nvKeyInput, setNvKeyInput] = useState("");
  const [nvShowKey, setNvShowKey] = useState(false);
  const [nvSelectedModel, setNvSelectedModel] = useState(
    nvidiaConfig?.selected_model ?? "nvidia/nemotron-3.5-lightning-30b-a3b"
  );
  const [nvFastMode, setNvFastMode] = useState(nvidiaConfig?.fast_mode ?? true);
  const [nvBusy, setNvBusy] = useState(false);
  const [nvTesting, setNvTesting] = useState(false);
  const [nvRefreshing, setNvRefreshing] = useState(false);
  const [nvFeedback, setNvFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    if (nvidiaConfig?.selected_model) {
      setNvSelectedModel(nvidiaConfig.selected_model);
    }
    if (typeof nvidiaConfig?.fast_mode === "boolean") {
      setNvFastMode(nvidiaConfig.fast_mode);
    }
  }, [nvidiaConfig?.selected_model, nvidiaConfig?.fast_mode]);

  const nvidiaModels = nvidiaConfig?.models ?? [];
  const selectedNvMeta =
    nvidiaModels.find((m) => m.id === nvSelectedModel) ?? nvidiaModels[0] ?? null;

  const ollamaModels = models.filter((m) => m.provider === "ollama");
  const localGgufModels = models.filter((m) => m.provider !== "ollama");
  const activeModel = models.find((m) => m.loaded) ?? null;

  const handleSaveNvidiaKey = async (e: React.FormEvent) => {
    e.preventDefault();
    setNvBusy(true);
    setNvFeedback(null);
    try {
      const res = await onSaveNvidiaKey(nvKeyInput, true);
      setNvKeyInput("");
      setNvShowKey(false);
      setNvFeedback({
        ok: true,
        text: `NVIDIA key encrypted & saved (${res.key_hint ?? "configured"}). Switched active AI to ${res.selected_model}.`,
      });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvBusy(false);
    }
  };

  const handleClearNvidiaKey = async () => {
    setNvBusy(true);
    setNvFeedback(null);
    try {
      await onClearNvidiaKey();
      setNvKeyInput("");
      setNvFeedback({
        ok: true,
        text: "Saved NVIDIA API key cleared — reverted to 100% Local Offline AI.",
      });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvBusy(false);
    }
  };

  const handleNvidiaModelDropdownChange = async (nextModel: string) => {
    setNvSelectedModel(nextModel);
    setNvBusy(true);
    setNvFeedback(null);
    try {
      const res = await onUpdateNvidiaSettings(
        Boolean(nvidiaConfig?.enabled),
        nextModel,
        nvFastMode
      );
      setNvFeedback({
        ok: true,
        text: `Selected NVIDIA model: ${res.selected_model}`,
      });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvBusy(false);
    }
  };

  const handleToggleNvidiaEnabled = async (nextEnabled: boolean) => {
    setNvBusy(true);
    setNvFeedback(null);
    try {
      const res = await onUpdateNvidiaSettings(nextEnabled, nvSelectedModel, nvFastMode);
      setNvFeedback({
        ok: true,
        text: res.enabled
          ? `NVIDIA Nemotron API active (${res.selected_model}).`
          : "Switched back to 100% Local Offline AI.",
      });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvBusy(false);
    }
  };

  const handleToggleNvidiaFastMode = async (nextFast: boolean) => {
    setNvFastMode(nextFast);
    setNvBusy(true);
    try {
      await onUpdateNvidiaSettings(
        Boolean(nvidiaConfig?.enabled),
        nvSelectedModel,
        nextFast
      );
      setNvFeedback({
        ok: true,
        text: nextFast
          ? "Ultra-fast direct mode enabled (enable_thinking=false for minimum latency)."
          : "Deep thinking mode enabled (higher reasoning depth, higher latency).",
      });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvBusy(false);
    }
  };

  const handleTestNvidia = async () => {
    setNvTesting(true);
    setNvFeedback(null);
    try {
      const res = await onTestNvidiaConnection(nvSelectedModel);
      setNvFeedback({ ok: res.ok, text: res.message });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvTesting(false);
    }
  };

  const handleRefreshNvidiaCatalog = async () => {
    setNvRefreshing(true);
    try {
      await onRefreshNvidiaModels();
      setNvFeedback({
        ok: true,
        text: "Refreshed live Nemotron model list from integrate.api.nvidia.com.",
      });
    } catch (err) {
      setNvFeedback({ ok: false, text: String(err) });
    } finally {
      setNvRefreshing(false);
    }
  };

  const handleRefresh = async () => {
    setRefreshing(true);
    setShiftLog("Scanning desktop for running Ollama models and local GGUF files…");
    try {
      const all = await onRefreshModels();
      const olCount = all.filter((m) => m.provider === "ollama").length;
      const ggufCount = all.filter((m) => m.provider !== "ollama" && m.installed).length;
      setShiftLog(
        `Scan complete: ${olCount} Ollama model(s) + ${ggufCount} local GGUF model(s) detected.`
      );
    } catch (err) {
      setShiftLog(`Scan failed: ${String(err)}`);
    } finally {
      setRefreshing(false);
    }
  };

  const handleConfirmDownload = async () => {
    if (!confirmDownload) return;
    const m = confirmDownload;
    setConfirmDownload(null);
    const total = m.size_bytes + (m.mmproj_size_bytes || 0);
    setShiftLog(`Downloading ${m.name} (${formatBytes(total)})…`);
    try {
      await onDownload(m.id);
    } catch (err) {
      setShiftLog(`Download failed: ${String(err)}`);
    }
  };

  const handleConfirmRuntime = async () => {
    setConfirmRuntime(false);
    setShiftLog("Downloading and extracting official llama.cpp runtime…");
    try {
      await onInstallRuntime();
    } catch (err) {
      setShiftLog(`Runtime install failed: ${String(err)}`);
    }
  };

  const handleLoadOrSwitch = async (m: ModelCatalogEntry) => {
    const prevName = activeModel?.name;
    setBusyModel(m.id);
    setShiftLog(
      prevName && prevName !== m.name
        ? `Shifting model: ${prevName} → ${m.name}… (unloading previous model to free VRAM)`
        : `Loading ${m.name}…`
    );
    try {
      const msg = await onLoad(m.id);
      setShiftLog(msg);
    } catch (err) {
      setShiftLog(`Could not switch to ${m.name}: ${String(err)}`);
    } finally {
      setBusyModel(null);
    }
  };

  const handleUnload = async () => {
    setBusyModel("__unload__");
    setShiftLog("Unloading active model and freeing GPU VRAM / RAM…");
    try {
      const msg = await onUnload();
      setShiftLog(typeof msg === "string" && msg ? msg : "Model unloaded — VRAM/RAM freed ✓");
    } catch (err) {
      setShiftLog(`Unload error: ${String(err)}`);
    } finally {
      setBusyModel(null);
    }
  };

  const handleHealthCheck = async () => {
    const ok = await onCheckHealth();
    setShiftLog(
      ok
        ? `Active local AI runtime is healthy (${runtime?.endpoint ?? "127.0.0.1"}).`
        : "No model currently loaded. Click Load / Switch on any Ollama or local GGUF model below."
    );
  };

  const liveShiftText =
    shiftLog ||
    runtime?.last_shift_message ||
    (activeModel
      ? `Active model running: ${activeModel.name}`
      : "No model currently loaded — select any detected Ollama or local GGUF model below.");

  return (
    <div className="space-y-5">
      <div className="flex items-start justify-between gap-4 flex-wrap">
        <div>
          <h1 className="text-xl font-semibold text-[var(--nn-text)]">
            AI Models · NVIDIA Nemotron-3 &amp; Local AI
          </h1>
          <p className="text-[13px] text-[var(--nn-text-muted)] mt-0.5">
            Run 100% offline with Ollama / Holo2-4B, or optionally plug in your free NVIDIA Nemotron-3 API key for blazing-fast cloud speed with instant model dropdown switching.
          </p>
        </div>
        <button
          type="button"
          disabled={refreshing}
          onClick={handleRefresh}
          className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-sky-500/20 hover:bg-sky-500/30 border border-sky-400/40 text-sky-200 text-[12px] font-semibold cursor-pointer disabled:opacity-50"
        >
          <RefreshCw
            className={`w-4 h-4 ${refreshing ? "animate-spin" : ""}`}
            aria-hidden="true"
          />
          <span>{refreshing ? "Detecting…" : "Detect Ollama & Local Models"}</span>
        </button>
      </div>

      {/* NVIDIA Free API (Nemotron-3 BYOK + Fastest Default Model Dropdown) */}
      <section
        aria-label="NVIDIA Free API Nemotron-3"
        className="rounded-2xl bg-[var(--nn-surface)] border border-emerald-400/35 p-5 space-y-4"
      >
        <div className="flex items-start justify-between gap-4 flex-wrap">
          <div className="space-y-1">
            <div className="flex items-center gap-2 flex-wrap">
              <Zap className="w-4 h-4 text-emerald-400" aria-hidden="true" />
              <h2 className="text-[15px] font-semibold text-[var(--nn-text)]">
                NVIDIA Free API (Nemotron-3)
              </h2>
              {nvidiaConfig?.enabled ? (
                <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] bg-emerald-500/20 text-emerald-300 font-semibold">
                  <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                  Active{nvidiaConfig.last_latency_ms ? ` · ${nvidiaConfig.last_latency_ms} ms` : ""}
                </span>
              ) : nvidiaConfig?.key_configured ? (
                <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-sky-500/20 text-sky-300 font-medium">
                  Key Saved ({nvidiaConfig.key_hint}) · Standby
                </span>
              ) : (
                <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-white/10 text-[var(--nn-text-muted)]">
                  Optional · Offline Default Unchanged
                </span>
              )}
            </div>
            <p className="text-[12px] text-[var(--nn-text-muted)]">
              Paste a free key from <code>build.nvidia.com</code> (encrypted locally with Windows DPAPI). Defaulting to{" "}
              <strong className="text-[var(--nn-text)]">Nemotron-3.5 Lightning 30B-A3B</strong>{" "}
              for fastest request-response speed, with automatic Super VL vision fallback for screenshots.
            </p>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              disabled={nvBusy || !nvidiaConfig?.key_configured}
              onClick={() => handleToggleNvidiaEnabled(!nvidiaConfig?.enabled)}
              className={`nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-[12px] font-semibold cursor-pointer disabled:opacity-50 ${
                nvidiaConfig?.enabled
                  ? "bg-emerald-500/25 border border-emerald-400/50 text-emerald-200 hover:bg-rose-500/20 hover:text-rose-200"
                  : "bg-emerald-500/20 hover:bg-emerald-500/35 border border-emerald-400/40 text-emerald-200"
              }`}
            >
              <Sparkles className="w-3.5 h-3.5" aria-hidden="true" />
              <span>
                {nvidiaConfig?.enabled ? "Using NVIDIA API (Switch to Local)" : "Use NVIDIA Free API"}
              </span>
            </button>
          </div>
        </div>

        {/* API Key Paste Form */}
        <form onSubmit={handleSaveNvidiaKey} className="flex items-center gap-2 flex-wrap">
          <div className="relative flex-1 min-w-[240px]">
            <KeyRound
              className="w-4 h-4 text-[var(--nn-text-muted)] absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              aria-hidden="true"
            />
            <input
              type={nvShowKey ? "text" : "password"}
              value={nvKeyInput}
              onChange={(e) => setNvKeyInput(e.target.value)}
              placeholder={
                nvidiaConfig?.key_configured
                  ? `Saved key: ${nvidiaConfig.key_hint ?? "configured"} — paste new nvapi-... key to replace`
                  : "Paste your free NVIDIA API key (nvapi-...) from build.nvidia.com"
              }
              aria-label="NVIDIA API key"
              autoComplete="off"
              className="w-full pl-9 pr-10 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[12.5px] text-[var(--nn-text)] placeholder:text-[var(--nn-text-muted)]"
            />
            <button
              type="button"
              onClick={() => setNvShowKey((v) => !v)}
              aria-label={nvShowKey ? "Hide API key" : "Show API key"}
              className="absolute right-2.5 top-1/2 -translate-y-1/2 text-[var(--nn-text-muted)] hover:text-[var(--nn-text)] cursor-pointer"
            >
              {nvShowKey ? (
                <EyeOff className="w-4 h-4" aria-hidden="true" />
              ) : (
                <Eye className="w-4 h-4" aria-hidden="true" />
              )}
            </button>
          </div>

          <button
            type="submit"
            disabled={nvBusy || !nvKeyInput.trim()}
            className="nn-target px-4 py-2 rounded-xl bg-emerald-600 hover:bg-emerald-500 text-white text-[12px] font-semibold cursor-pointer disabled:opacity-50"
          >
            {nvBusy ? "Saving…" : "Save & Activate Key"}
          </button>

          <button
            type="button"
            disabled={nvTesting || !nvidiaConfig?.key_configured}
            onClick={handleTestNvidia}
            className="nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl bg-white/10 hover:bg-white/18 text-[var(--nn-text)] text-[12px] font-medium cursor-pointer disabled:opacity-50"
          >
            <Activity className="w-3.5 h-3.5 text-emerald-400" aria-hidden="true" />
            <span>{nvTesting ? "Testing…" : "Test Connection"}</span>
          </button>

          {nvidiaConfig?.key_configured && nvidiaConfig.key_source === "saved" && (
            <button
              type="button"
              disabled={nvBusy}
              onClick={handleClearNvidiaKey}
              aria-label="Clear saved NVIDIA API key"
              className="nn-target inline-flex items-center gap-1 px-3 py-2 rounded-xl bg-rose-500/15 hover:bg-rose-500/25 text-rose-300 text-[12px] font-medium cursor-pointer disabled:opacity-50"
            >
              <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
              <span>Clear</span>
            </button>
          )}
        </form>

        {/* Model Selector Dropdown + Speed Table Summary */}
        <div className="grid grid-cols-1 md:grid-cols-3 gap-3 items-end">
          <label className="md:col-span-2 space-y-1">
            <span className="text-[12px] font-medium text-[var(--nn-text)] block">
              Select NVIDIA Nemotron Model (Default: Fastest Speed)
            </span>
            <select
              aria-label="NVIDIA Nemotron model selector"
              value={nvSelectedModel}
              disabled={nvBusy}
              onChange={(e) => handleNvidiaModelDropdownChange(e.target.value)}
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[12.5px] text-[var(--nn-text)]"
            >
              {nvidiaModels.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.name} [{m.badge}] — {m.active_params}, {m.context_window} ctx
                  {m.supports_vision ? ", Vision" : ""}
                </option>
              ))}
            </select>
          </label>

          <div className="flex items-center justify-between gap-2">
            <label className="inline-flex items-center gap-2 text-[12px] text-[var(--nn-text)] cursor-pointer select-none">
              <input
                type="checkbox"
                checked={nvFastMode}
                disabled={nvBusy}
                onChange={(e) => handleToggleNvidiaFastMode(e.target.checked)}
                className="w-4 h-4 accent-emerald-500"
              />
              <span>Instant Mode (No CoT wait)</span>
            </label>
            <button
              type="button"
              disabled={nvRefreshing}
              onClick={handleRefreshNvidiaCatalog}
              title="Refresh live NVIDIA NIM model catalog"
              className="nn-target inline-flex items-center gap-1 px-2.5 py-2 rounded-xl bg-white/8 hover:bg-white/15 text-[var(--nn-text)] text-[11.5px] cursor-pointer disabled:opacity-50"
            >
              <RefreshCw
                className={`w-3.5 h-3.5 ${nvRefreshing ? "animate-spin" : ""}`}
                aria-hidden="true"
              />
              <span>Sync List</span>
            </button>
          </div>
        </div>

        {selectedNvMeta && (
          <div className="rounded-xl bg-[var(--nn-bg)]/80 border border-[var(--nn-border)] px-3.5 py-2.5 text-[12px] flex items-center justify-between gap-3 flex-wrap">
            <div className="space-y-0.5">
              <div className="font-medium text-[var(--nn-text)]">
                <code>{selectedNvMeta.id}</code> · {selectedNvMeta.badge}
              </div>
              <div className="text-[var(--nn-text-muted)]">{selectedNvMeta.description}</div>
            </div>
            <div className="text-[11px] text-[var(--nn-text-muted)] shrink-0">
              {selectedNvMeta.active_params} · {selectedNvMeta.context_window} ctx ·{" "}
              {selectedNvMeta.supports_vision ? "Native Vision" : "Auto-uses Super VL for Vision"}
            </div>
          </div>
        )}

        {nvFeedback && (
          <div
            role="status"
            aria-live="polite"
            className={`text-[12px] px-3 py-2 rounded-xl border ${
              nvFeedback.ok
                ? "bg-emerald-500/12 border-emerald-400/35 text-emerald-200"
                : "bg-rose-500/12 border-rose-400/35 text-rose-200"
            }`}
          >
            {nvFeedback.text}
          </div>
        )}
      </section>

      {/* Live Active Model & Model Shifting Verification Banner */}
      <div
        role="status"
        aria-live="polite"
        className="rounded-2xl bg-[var(--nn-surface)] border border-sky-400/35 p-4 flex items-center justify-between gap-4 flex-wrap"
      >
        <div className="flex items-start gap-3 min-w-0 flex-1">
          <ArrowRightLeft
            className={`w-5 h-5 shrink-0 mt-0.5 ${
              busyModel ? "text-amber-400 animate-pulse" : "text-sky-400"
            }`}
            aria-hidden="true"
          />
          <div className="min-w-0 space-y-1">
            <div className="flex items-center gap-2 flex-wrap">
              <span className="text-[13px] font-semibold text-[var(--nn-text)]">
                Model Shifting Status:
              </span>
              {activeModel ? (
                <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] bg-emerald-500/20 text-emerald-300 font-semibold">
                  <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                  Active: {activeModel.name}
                </span>
              ) : (
                <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-white/10 text-[var(--nn-text-muted)] font-medium">
                  Unloaded (Idle)
                </span>
              )}
              {runtime?.active_provider && runtime.active_provider !== "none" && (
                <span className="px-2 py-0.5 rounded-full text-[11px] bg-sky-500/15 text-sky-300 uppercase font-medium">
                  {runtime.active_provider === "ollama" ? "Ollama" : "llama.cpp"}
                </span>
              )}
            </div>
            <div className="text-[12.5px] text-[var(--nn-text)]">{liveShiftText}</div>
          </div>
        </div>

        {activeModel && (
          <button
            type="button"
            disabled={busyModel !== null}
            onClick={handleUnload}
            className="nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl bg-white/10 hover:bg-rose-500/25 text-[var(--nn-text)] hover:text-rose-200 text-[12px] font-medium cursor-pointer disabled:opacity-50"
          >
            <Square className="w-3.5 h-3.5" aria-hidden="true" />
            <span>Unload Active Model</span>
          </button>
        )}
      </div>

      {/* Auto-Detected Ollama Section */}
      <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3">
        <div className="flex items-center justify-between gap-3 flex-wrap">
          <div className="flex items-center gap-2 flex-wrap">
            <Server className="w-4 h-4 text-sky-400" aria-hidden="true" />
            <span className="text-[14px] font-semibold text-[var(--nn-text)]">
              Auto-Detected Ollama Models
            </span>
            {runtime?.ollama_detected ? (
              <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] bg-emerald-500/20 text-emerald-300 font-medium">
                <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                Ollama Running · {ollamaModels.length} model{ollamaModels.length === 1 ? "" : "s"}
              </span>
            ) : (
              <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-white/10 text-[var(--nn-text-muted)]">
                Ollama Not Detected on {runtime?.ollama_endpoint ?? "http://127.0.0.1:11434"}
              </span>
            )}
          </div>
          <span className="text-[11px] text-[var(--nn-text-muted)]">
            100% Loopback Local · Zero Cloud Keys
          </span>
        </div>

        {ollamaModels.length === 0 ? (
          <p className="text-[12px] text-[var(--nn-text-muted)]">
            {runtime?.ollama_detected
              ? "Ollama is running with 0 models pulled. Pull any model in Ollama (e.g. `ollama pull llava` or `ollama pull llama3.2`), then click Detect Ollama & Local Models."
              : "If you have Ollama installed on this desktop, start Ollama and click Detect Ollama & Local Models — NeuroNest will auto-detect and let you load/unload any of your Ollama models immediately."}
          </p>
        ) : (
          <div className="space-y-2.5">
            {ollamaModels.map((m) => {
              const isBusy = busyModel === m.id;
              return (
                <div
                  key={m.id}
                  className={`rounded-xl border p-3.5 flex items-center justify-between gap-3 flex-wrap ${
                    m.loaded
                      ? "bg-sky-500/10 border-sky-400/50"
                      : "bg-white/[0.03] border-[var(--nn-border)]"
                  }`}
                >
                  <div className="space-y-1 min-w-0">
                    <div className="flex items-center gap-2 flex-wrap">
                      <span className="text-[14px] font-semibold text-[var(--nn-text)]">
                        {m.name}
                      </span>
                      <span className="px-2 py-0.5 rounded-full text-[11px] bg-white/10 text-[var(--nn-text)]">
                        {m.quantization}
                      </span>
                      <span className="px-2 py-0.5 rounded-full text-[11px] bg-sky-500/15 text-sky-300">
                        {m.supports_vision ? "Vision + UIA" : "Text + UIA"}
                      </span>
                      {m.loaded && (
                        <span className="px-2 py-0.5 rounded-full text-[11px] bg-emerald-500/20 text-emerald-300 font-semibold">
                          Active Now
                        </span>
                      )}
                    </div>
                    <div className="text-[12px] text-[var(--nn-text-muted)]">
                      Size: <strong>{formatBytes(m.size_bytes)}</strong> · Family: {m.family} · Runtime: Ollama
                    </div>
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    {m.loaded ? (
                      <button
                        type="button"
                        disabled={busyModel !== null}
                        onClick={handleUnload}
                        className="nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl bg-white/10 hover:bg-rose-500/25 text-[var(--nn-text)] text-[12px] font-medium cursor-pointer"
                      >
                        <Square className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>Unload</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={busyModel !== null}
                        onClick={() => handleLoadOrSwitch(m)}
                        className="nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl bg-emerald-500/20 hover:bg-emerald-500/35 text-emerald-300 text-[12px] font-semibold cursor-pointer disabled:opacity-50"
                      >
                        <Play className="w-3.5 h-3.5" aria-hidden="true" />
                        <span>
                          {isBusy
                            ? "Shifting…"
                            : activeModel
                            ? "Shift to Model"
                            : "Load Model"}
                        </span>
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Managed Built-in llama.cpp Runtime Card */}
      <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3">
        <div className="flex items-start justify-between gap-4 flex-wrap">
          <div className="space-y-1">
            <div className="flex items-center gap-2 flex-wrap">
              <Cpu className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
              <span className="text-[14px] font-medium text-[var(--nn-text)]">
                Built-in Managed Runtime (llama.cpp {runtime?.runtime_version ?? "b13525"})
              </span>
              {runtime?.runtime_healthy && runtime.active_provider === "llama_cpp" ? (
                <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] bg-[var(--nn-success)]/20 text-[var(--nn-success)] font-medium">
                  <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
                  Healthy · Active
                </span>
              ) : runtime?.runtime_path ? (
                <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-[var(--nn-accent)]/20 text-[var(--nn-accent)] font-medium">
                  Installed · Ready
                </span>
              ) : (
                <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-[var(--nn-warning)]/20 text-[var(--nn-warning)] font-medium">
                  Not Installed (Optional if using Ollama)
                </span>
              )}
            </div>
            <div className="text-[12px] text-[var(--nn-text-muted)]">
              Backend: <strong className="uppercase">{runtime?.runtime_backend ?? "vulkan"}</strong> ·
              Endpoint: <code>{runtime?.endpoint ?? "http://127.0.0.1:11435/v1"}</code>
              {hardware?.gpu_name ? ` · GPU: ${hardware.gpu_name}` : ""}
            </div>
            {runtime?.last_error && (
              <div role="alert" className="text-[12px] text-[var(--nn-danger)]">
                {runtime.last_error}
              </div>
            )}
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {runtime?.runtime_downloading ? (
              <button
                type="button"
                onClick={onCancelRuntimeInstall}
                className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-[var(--nn-danger)]/20 text-[var(--nn-danger)] text-[12px] font-medium cursor-pointer"
              >
                <X className="w-4 h-4" aria-hidden="true" />
                <span>Cancel</span>
              </button>
            ) : !runtime?.runtime_path ? (
              <button
                type="button"
                onClick={() => setConfirmRuntime(true)}
                className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white text-[12px] font-medium cursor-pointer"
              >
                <Download className="w-4 h-4" aria-hidden="true" />
                <span>
                  Install Runtime ({formatBytes(runtime?.runtime_download_size_bytes ?? 31_142_707)})
                </span>
              </button>
            ) : (
              <button
                type="button"
                onClick={handleHealthCheck}
                className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-white/10 hover:bg-white/15 text-[var(--nn-text)] text-[12px] font-medium cursor-pointer"
              >
                <Activity className="w-4 h-4 text-[var(--nn-success)]" aria-hidden="true" />
                <span>Health Check</span>
              </button>
            )}
          </div>
        </div>

        {runtime?.runtime_downloading && (
          <div className="space-y-1">
            <div className="w-full h-2 bg-white/10 rounded-full overflow-hidden">
              <div
                className="h-full bg-[var(--nn-accent)] transition-all duration-200"
                style={{ width: `${runtime.runtime_download_progress}%` }}
              />
            </div>
            <div className="text-[12px] text-[var(--nn-text-muted)]">
              Installing llama.cpp runtime… {runtime.runtime_download_progress.toFixed(0)}%
            </div>
          </div>
        )}
      </div>

      {/* Built-in Holo2-4B & Locally Detected Desktop GGUF Models */}
      <div className="space-y-3">
        <div className="flex items-center gap-2 text-[13px] font-semibold text-[var(--nn-text)]">
          <ShieldCheck className="w-4 h-4 text-[var(--nn-success)]" aria-hidden="true" />
          <span>Built-in Holo2-4B &amp; Local Desktop GGUF Models</span>
        </div>

        {localGgufModels.map((m) => {
          const combinedBytes = m.size_bytes + (m.mmproj_size_bytes || 0);
          const ready = m.supports_vision ? m.installed && m.mmproj_installed : m.installed;
          const isLoadingThis = busyModel === m.id;
          return (
            <div
              key={m.id}
              className={`rounded-2xl bg-[var(--nn-surface)] border p-5 space-y-3 ${
                m.loaded ? "border-sky-400/50" : "border-[var(--nn-border)]"
              }`}
            >
              <div className="flex items-start justify-between gap-4 flex-wrap">
                <div className="space-y-1.5">
                  <div className="flex items-center gap-2 flex-wrap">
                    <Eye className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
                    <span className="text-[15px] font-semibold text-[var(--nn-text)]">
                      {m.name}
                    </span>
                    <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-white/10 text-[var(--nn-text)]">
                      {m.quantization}
                    </span>
                    {ready && m.gguf_version && (
                      <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-[var(--nn-success)]/20 text-[var(--nn-success)] font-medium">
                        GGUF v{m.gguf_version}
                        {m.mmproj_installed ? " + mmproj verified" : " verified"}
                      </span>
                    )}
                    {m.loaded && (
                      <span className="px-2.5 py-0.5 rounded-full text-[11px] bg-sky-500/25 text-sky-300 font-semibold">
                        Active Now
                      </span>
                    )}
                  </div>
                  <div className="text-[12px] text-[var(--nn-text-muted)]">
                    Size: <strong>{formatBytes(combinedBytes)}</strong> · License: {m.license} ·
                    100% On-Device (Auto GPU/CPU)
                  </div>
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {m.downloading ? (
                    <button
                      type="button"
                      onClick={() => onCancelDownload(m.id)}
                      className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-[var(--nn-danger)]/20 text-[var(--nn-danger)] text-[12px] font-medium cursor-pointer"
                    >
                      <X className="w-4 h-4" aria-hidden="true" />
                      <span>Cancel Download</span>
                    </button>
                  ) : !ready && m.download_url ? (
                    <button
                      type="button"
                      onClick={() => setConfirmDownload(m)}
                      className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white text-[12px] font-medium cursor-pointer"
                    >
                      <Download className="w-4 h-4" aria-hidden="true" />
                      <span>Download ({formatBytes(combinedBytes)})</span>
                    </button>
                  ) : (
                    <>
                      {m.loaded ? (
                        <button
                          type="button"
                          disabled={busyModel !== null}
                          onClick={handleUnload}
                          className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-white/10 hover:bg-white/15 text-[var(--nn-text)] text-[12px] font-medium cursor-pointer"
                        >
                          <Square className="w-3.5 h-3.5" aria-hidden="true" />
                          <span>Unload Model</span>
                        </button>
                      ) : (
                        <button
                          type="button"
                          disabled={busyModel !== null}
                          onClick={() => handleLoadOrSwitch(m)}
                          className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-[var(--nn-success)]/20 hover:bg-[var(--nn-success)]/30 text-[var(--nn-success)] text-[12px] font-medium disabled:opacity-50 cursor-pointer"
                        >
                          <Play className="w-4 h-4" aria-hidden="true" />
                          <span>
                            {isLoadingThis
                              ? "Shifting…"
                              : activeModel
                              ? "Shift to Model"
                              : "Load Model"}
                          </span>
                        </button>
                      )}
                      {m.download_url && (
                        <button
                          type="button"
                          onClick={() => onDelete(m.id)}
                          aria-label={`Delete ${m.name} local files`}
                          title={`Delete ${m.name} local files`}
                          className="nn-target inline-flex items-center justify-center p-2.5 rounded-xl bg-white/8 hover:bg-[var(--nn-danger)]/20 text-[var(--nn-text-muted)] hover:text-[var(--nn-danger)] cursor-pointer"
                        >
                          <Trash2 className="w-4 h-4" aria-hidden="true" />
                        </button>
                      )}
                    </>
                  )}
                </div>
              </div>

              {m.downloading && (
                <div className="space-y-1">
                  <div className="w-full h-2 bg-white/10 rounded-full overflow-hidden">
                    <div
                      className="h-full bg-[var(--nn-accent)] transition-all duration-200"
                      style={{ width: `${m.download_progress}%` }}
                    />
                  </div>
                  <div className="text-[12px] text-[var(--nn-text-muted)]">
                    Downloading {m.name}… {m.download_progress.toFixed(1)}%
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>

      {/* Explicit Consent Dialog for Model Download */}
      {confirmDownload && (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="confirm-model-title"
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-sm flex items-center justify-center p-4"
        >
          <div className="w-full max-w-md rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-5 space-y-4">
            <h2 id="confirm-model-title" className="text-[16px] font-semibold text-[var(--nn-text)]">
              Confirm Local Model Download
            </h2>
            <p className="text-[13px] text-[var(--nn-text-muted)] leading-relaxed">
              NeuroNest will download <strong>{confirmDownload.name}</strong> (
              <strong>
                {formatBytes(
                  confirmDownload.size_bytes + (confirmDownload.mmproj_size_bytes || 0)
                )}
              </strong>
              ) from Hugging Face with SHA-256 verification. You can cancel or delete it at any time.
            </p>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmDownload(null)}
                className="nn-target px-4 py-2 rounded-xl bg-white/10 text-[var(--nn-text)] text-[12px] font-medium cursor-pointer"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={handleConfirmDownload}
                className="nn-target px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white text-[12px] font-semibold cursor-pointer"
              >
                Download Model
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Explicit Consent Dialog for llama.cpp Runtime Install */}
      {confirmRuntime && (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="confirm-rt-title"
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-sm flex items-center justify-center p-4"
        >
          <div className="w-full max-w-md rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-5 space-y-4">
            <h2 id="confirm-rt-title" className="text-[16px] font-semibold text-[var(--nn-text)]">
              Install Local llama.cpp Runtime
            </h2>
            <p className="text-[13px] text-[var(--nn-text-muted)] leading-relaxed">
              NeuroNest will download the official open-source <strong>llama.cpp</strong> Windows binary (
              <strong>
                {formatBytes(runtime?.runtime_download_size_bytes ?? 31_142_707)}
              </strong>
              ) to run local GGUF models on your device.
            </p>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmRuntime(false)}
                className="nn-target px-4 py-2 rounded-xl bg-white/10 text-[var(--nn-text)] text-[12px] font-medium cursor-pointer"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={handleConfirmRuntime}
                className="nn-target px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white text-[12px] font-semibold cursor-pointer"
              >
                Install Runtime
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
