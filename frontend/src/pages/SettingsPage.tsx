import React, { useEffect, useState } from "react";
import { Accessibility, Brain, Mic, Shield, Sliders, Trash2, Volume2 } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  AudioDeviceList,
  LongTermMemoryItem,
  MicrophoneDiagnosticReport,
  UserPreferenceRecord,
} from "../types";

interface SettingsPageProps {
  settings: AppSettings;
  audioDevices: AudioDeviceList;
  memories: LongTermMemoryItem[];
  onSave: (next: AppSettings) => Promise<void>;
  onClearData: () => Promise<void>;
  onTestSpeaker: () => Promise<void>;
  onDiagnoseMicrophone: (durationMs?: number) => Promise<MicrophoneDiagnosticReport>;
  onDeleteMemory: (id: string) => Promise<void>;
  onClearMemories: () => Promise<void>;
}

export const SettingsPage: React.FC<SettingsPageProps> = ({
  settings,
  audioDevices,
  memories,
  onSave,
  onClearData,
  onTestSpeaker,
  onDiagnoseMicrophone,
  onDeleteMemory,
  onClearMemories,
}) => {
  const [draft, setDraft] = useState<AppSettings>(settings);
  const [newFolder, setNewFolder] = useState("");
  const [newSurface, setNewSurface] = useState("");
  const [savedNotice, setSavedNotice] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [shortcutDraft, setShortcutDraft] = useState(settings.global_shortcut);
  const [userPrefs, setUserPrefs] = useState<UserPreferenceRecord[]>([]);
  const [prefKey, setPrefKey] = useState("standing_instruction");
  const [prefValue, setPrefValue] = useState("");
  const [micDiagRunning, setMicDiagRunning] = useState(false);
  const [micDiagReport, setMicDiagReport] = useState<MicrophoneDiagnosticReport | null>(null);
  const [micDiagError, setMicDiagError] = useState<string | null>(null);

  const runMicDiagnostic = async () => {
    setMicDiagRunning(true);
    setMicDiagError(null);
    try {
      const report = await onDiagnoseMicrophone(3000);
      setMicDiagReport(report);
    } catch (err) {
      setMicDiagError(String(err));
    } finally {
      setMicDiagRunning(false);
    }
  };

  useEffect(() => {
    setDraft(settings);
    setShortcutDraft(settings.global_shortcut);
  }, [settings]);

  useEffect(() => {
    invoke<UserPreferenceRecord[]>("list_user_preferences")
      .then((items) => setUserPrefs(Array.isArray(items) ? items : []))
      .catch(() => {});
  }, []);

  const patch = async (partial: Partial<AppSettings>) => {
    setSaveError(null);
    const next = { ...draft, ...partial };
    setDraft(next);
    try {
      await onSave(next);
      setSavedNotice("Settings saved locally.");
      window.setTimeout(() => setSavedNotice(null), 2200);
    } catch (err) {
      setDraft(settings);
      setShortcutDraft(settings.global_shortcut);
      setSaveError(String(err));
    }
  };

  const addOrUpdatePreference = async () => {
    const key = prefKey.trim();
    const val = prefValue.trim();
    if (!key || !val) return;
    setSaveError(null);
    try {
      const scope = key.startsWith("standing_instruction") ? "standing" : "global";
      const finalKey =
        key === "standing_instruction"
          ? `standing_instruction:${Date.now()}`
          : key;
      await invoke("upsert_user_preference", {
        prefKey: finalKey,
        prefValue: val,
        scope,
        provenance: "settings_ui",
        expiresAt: null,
      });
      setPrefValue("");
      const refreshed = await invoke<UserPreferenceRecord[]>("list_user_preferences").catch(() => []);
      setUserPrefs(Array.isArray(refreshed) ? refreshed : []);
      setSavedNotice("Saved standing preference.");
      window.setTimeout(() => setSavedNotice(null), 2200);
    } catch (err) {
      setSaveError(String(err));
    }
  };

  const removePreference = async (targetKey: string) => {
    await invoke("delete_user_preference", { prefKey: targetKey }).catch(() => {});
    const refreshed = await invoke<UserPreferenceRecord[]>("list_user_preferences").catch(() => []);
    setUserPrefs(Array.isArray(refreshed) ? refreshed : []);
  };

  const addFolder = async () => {
    const trimmed = newFolder.trim();
    if (!trimmed || draft.approved_folders.includes(trimmed)) return;
    setNewFolder("");
    await patch({ approved_folders: [...draft.approved_folders, trimmed] });
  };

  const addExcludedSurface = async () => {
    const trimmed = newSurface.trim();
    if (!trimmed || draft.excluded_surfaces.includes(trimmed)) return;
    setNewSurface("");
    await patch({ excluded_surfaces: [...draft.excluded_surfaces, trimmed] });
  };

  return (
    <div className="space-y-6">
      <div className="flex items-center justify-between gap-4">
        <div>
          <h1 className="text-xl font-semibold text-[var(--nn-text)]">
            Settings &amp; Accessibility
          </h1>
          <p className="text-[13px] text-[var(--nn-text-muted)] mt-0.5">
            Every control below is wired to the local NeuroNest runtime.
          </p>
        </div>
        {savedNotice && (
          <span role="status" aria-live="polite" className="text-[12px] text-[var(--nn-success)] font-medium">
            {savedNotice}
          </span>
        )}
      </div>
      {saveError && (
        <div role="alert" className="rounded-xl border border-[var(--nn-danger)]/50 bg-[var(--nn-danger)]/15 px-3.5 py-2.5 text-[12px] text-[var(--nn-danger)]">
          {saveError}
        </div>
      )}

      {/* Accessibility & Motor / Visual Coaching (F36, F37, A2) */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <div className="flex items-center gap-2">
          <Accessibility className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
          <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
            Accessibility, Switch Scanning &amp; Screen Coaching
          </h2>
        </div>

        <div className="space-y-2.5">
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span>High-contrast WCAG AAA theme (pure black/white/yellow focus)</span>
            <input
              type="checkbox"
              checked={draft.high_contrast}
              onChange={(e) => patch({ high_contrast: e.target.checked })}
              className="w-5 h-5 accent-[var(--nn-accent)]"
            />
          </label>
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span>Large hit targets (&ge; 48&times;48 px buttons across assistant &amp; panels)</span>
            <input
              type="checkbox"
              checked={draft.large_targets}
              onChange={(e) => patch({ large_targets: e.target.checked })}
              className="w-5 h-5 accent-[var(--nn-accent)]"
            />
          </label>
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span>Single-switch scanning (Space/Enter activates highlighted Pause/Stop/controls)</span>
            <input
              type="checkbox"
              checked={draft.switch_scan_enabled}
              onChange={(e) => patch({ switch_scan_enabled: e.target.checked })}
              className="w-5 h-5 accent-[var(--nn-accent)]"
            />
          </label>
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span>Stable anchored assistant panel (never moves or collapses while working)</span>
            <input
              type="checkbox"
              checked={draft.stable_panel_mode}
              onChange={(e) => patch({ stable_panel_mode: e.target.checked })}
              className="w-5 h-5 accent-[var(--nn-accent)]"
            />
          </label>
        </div>

        <div className="grid grid-cols-2 gap-3 pt-1">
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">
              Switch Scan Interval ({draft.scan_interval_ms} ms)
            </span>
            <input
              type="range"
              min={600}
              max={4000}
              step={100}
              value={draft.scan_interval_ms}
              onChange={(e) => patch({ scan_interval_ms: Number(e.target.value) })}
              className="w-full accent-[var(--nn-accent)]"
            />
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">
              Mouse Tremor Deadband ({draft.tremor_deadband_px} px)
            </span>
            <input
              type="range"
              min={20}
              max={160}
              step={5}
              value={draft.tremor_deadband_px}
              onChange={(e) => patch({ tremor_deadband_px: Number(e.target.value) })}
              className="w-full accent-[var(--nn-accent)]"
            />
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Overlay Coaching Contrast</span>
            <select
              value={draft.overlay_contrast}
              onChange={(e) =>
                patch({ overlay_contrast: e.target.value as "standard" | "high" })
              }
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="standard">Standard</option>
              <option value="high">High Contrast</option>
            </select>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">
              Overlay Label Scale ({Math.round(draft.overlay_text_scale * 100)}%)
            </span>
            <input
              type="range"
              min={0.85}
              max={2.0}
              step={0.05}
              value={draft.overlay_text_scale}
              onChange={(e) => patch({ overlay_text_scale: Number(e.target.value) })}
              className="w-full accent-[var(--nn-accent)]"
            />
          </label>
        </div>
      </section>

      {/* Appearance & Floating Assistant */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
          Appearance &amp; Timing
        </h2>
        <div className="grid grid-cols-2 gap-3">
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Theme</span>
            <select
              value={draft.theme}
              onChange={(e) => patch({ theme: e.target.value as "dark" | "light" })}
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="dark">Dark</option>
              <option value="light">Light</option>
            </select>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Dock Position</span>
            <select
              value={draft.dock_position}
              onChange={(e) =>
                patch({ dock_position: e.target.value as AppSettings["dock_position"] })
              }
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="top-center">Top Center</option>
              <option value="top-left">Top Left</option>
              <option value="top-right">Top Right</option>
            </select>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Global Shortcut (Win32 Show/Hide Toggle)</span>
            <div className="flex gap-1.5">
              <input
                type="text"
                value={shortcutDraft}
                onChange={(e) => setShortcutDraft(e.target.value)}
                placeholder="Alt+Space"
                className="flex-1 min-w-0 px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
              />
              <button
                type="button"
                onClick={() => patch({ global_shortcut: shortcutDraft.trim() })}
                className="nn-target px-3 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white font-medium cursor-pointer"
              >
                Bind
              </button>
            </div>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Action Speed</span>
            <select
              value={draft.action_speed}
              onChange={(e) =>
                patch({ action_speed: e.target.value as AppSettings["action_speed"] })
              }
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="slow">Careful (Slow)</option>
              <option value="normal">Normal</option>
              <option value="fast">Fast</option>
            </select>
          </label>
        </div>
      </section>

      {/* Offline Voice & Spoken Privacy (F17, F35, A1) */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <div className="flex items-center justify-between">
          <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
            Offline Voice &amp; Spoken Announcements
          </h2>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={micDiagRunning}
              onClick={runMicDiagnostic}
              className="nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl bg-[var(--nn-accent-strong)]/20 hover:bg-[var(--nn-accent-strong)]/35 border border-[var(--nn-accent)]/40 text-[var(--nn-text)] disabled:opacity-50 cursor-pointer"
            >
              <Mic className={`w-4 h-4 text-[var(--nn-accent)] ${micDiagRunning ? "animate-pulse" : ""}`} aria-hidden="true" />
              <span>{micDiagRunning ? "Listening 3s… Speak now" : "Calibrate Mic & Test STT"}</span>
            </button>
            <button
              type="button"
              onClick={onTestSpeaker}
              className="nn-target inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl bg-white/10 hover:bg-white/18 text-[var(--nn-text)] cursor-pointer"
            >
              <Volume2 className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
              <span>Test Offline TTS</span>
            </button>
          </div>
        </div>

        {micDiagError && (
          <div role="alert" className="rounded-xl bg-[var(--nn-danger)]/15 border border-[var(--nn-danger)]/40 px-3 py-2 text-[var(--nn-danger)]">
            {micDiagError}
          </div>
        )}

        {micDiagReport && (
          <div
            role="status"
            aria-live="polite"
            className="rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] p-3 space-y-2"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-[var(--nn-text)]">
                Mic Diagnostic: {micDiagReport.device_name}
              </span>
              <span
                className={`px-2 py-0.5 rounded-full text-[11px] font-semibold ${
                  micDiagReport.quality_verdict === "Excellent"
                    ? "bg-[var(--nn-success)]/20 text-[var(--nn-success)]"
                    : micDiagReport.quality_verdict === "Fair"
                    ? "bg-[var(--nn-warning)]/20 text-[var(--nn-warning)]"
                    : "bg-[var(--nn-danger)]/20 text-[var(--nn-danger)]"
                }`}
              >
                {micDiagReport.quality_verdict}
              </span>
            </div>
            <div className="grid grid-cols-3 gap-2 text-[11px] text-[var(--nn-text-muted)]">
              <div>Format: {micDiagReport.sample_rate_hz} Hz · {micDiagReport.active_channels}/{micDiagReport.channels} ch ({micDiagReport.sample_format})</div>
              <div>Noise floor: {micDiagReport.ambient_noise_dbfs.toFixed(1)} dBFS · Peak: {micDiagReport.peak_dbfs.toFixed(1)} dBFS</div>
              <div>SNR: {micDiagReport.estimated_snr_db.toFixed(1)} dB · Clipping: {micDiagReport.clipped_pct.toFixed(2)}%</div>
            </div>
            {micDiagReport.transcript && (
              <div className="text-[12px] text-[var(--nn-text)] pt-1 border-t border-[var(--nn-border)]">
                <strong>Heard:</strong> &ldquo;{micDiagReport.transcript}&rdquo;{" "}
                <span className="text-[11px] text-[var(--nn-text-muted)]">
                  ({Math.round(micDiagReport.confidence * 100)}% conf
                  {micDiagReport.detected_language ? ` · ${micDiagReport.detected_language}` : ""}
                  {micDiagReport.avg_logprob != null ? ` · logprob ${micDiagReport.avg_logprob.toFixed(2)}` : ""}
                  {micDiagReport.stt_latency_ms != null ? ` · ${micDiagReport.stt_latency_ms} ms` : ""})
                </span>
              </div>
            )}
            {micDiagReport.recommendations.map((rec, i) => (
              <div key={i} className="text-[11px] text-[var(--nn-text-muted)]">
                • {rec}
              </div>
            ))}
          </div>
        )}

        <div className="grid grid-cols-2 gap-3">
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">
              Voice Recognition Language (Offline Whisper Multilingual)
            </span>
            <select
              value={draft.voice_language ?? "auto"}
              onChange={(e) =>
                patch({
                  voice_language: e.target.value as AppSettings["voice_language"],
                })
              }
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="auto">Auto-detect (English / हिन्दी / Hinglish / తెలుగు / ಕನ್ನಡ)</option>
              <option value="en">English / Indian English (en)</option>
              <option value="hi">Hindi / Hinglish · हिन्दी (hi)</option>
              <option value="te">Telugu · తెలుగు (te)</option>
              <option value="kn">Kannada · ಕನ್ನಡ (kn)</option>
            </select>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Spoken Verbosity</span>
            <select
              value={draft.speech_verbosity}
              onChange={(e) =>
                patch({ speech_verbosity: e.target.value as AppSettings["speech_verbosity"] })
              }
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="off">Off</option>
              <option value="brief">Brief (Recommended)</option>
              <option value="detailed">Detailed</option>
            </select>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">Microphone</span>
            <select
              value={draft.selected_mic}
              onChange={(e) => patch({ selected_mic: e.target.value })}
              className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            >
              <option value="default">System Default</option>
              {audioDevices.inputs.map((dev) => (
                <option key={dev} value={dev}>
                  {dev}
                </option>
              ))}
            </select>
          </label>
          <label className="space-y-1">
            <span className="text-[var(--nn-text-muted)] block">
              Speech Volume ({Math.round(draft.tts_volume * 100)}%)
            </span>
            <input
              type="range"
              min={0}
              max={1}
              step={0.05}
              value={draft.tts_volume}
              onChange={(e) => patch({ tts_volume: Number(e.target.value) })}
              className="w-full accent-[var(--nn-accent)]"
            />
          </label>
        </div>

        <label className="flex items-center justify-between pt-1 cursor-pointer">
          <span>Fast Voice Mode (auto-stop when you finish speaking &amp; execute immediately)</span>
          <input
            type="checkbox"
            checked={draft.voice_mode_auto_send ?? true}
            onChange={(e) => patch({ voice_mode_auto_send: e.target.checked })}
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>

        <label className="flex items-center justify-between pt-1 cursor-pointer">
          <span>Speak outcomes aloud (offline OS speech synthesis)</span>
          <input
            type="checkbox"
            checked={draft.tts_enabled}
            onChange={(e) => patch({ tts_enabled: e.target.checked })}
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>
        <label className="flex items-center justify-between cursor-pointer">
          <span>Redact emails, tokens &amp; private numbers from spoken output (recommended)</span>
          <input
            type="checkbox"
            checked={draft.redact_sensitive_speech}
            onChange={(e) => patch({ redact_sensitive_speech: e.target.checked })}
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>
        <label className="flex items-center justify-between cursor-pointer">
          <span>Keep listening after I turn on the mic</span>
          <input
            type="checkbox"
            checked={draft.always_on_live_voice ?? draft.continuous_listening}
            onChange={(e) =>
              patch({
                always_on_live_voice: e.target.checked,
                continuous_listening: e.target.checked,
              })
            }
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>
      </section>

      {/* Privacy, Excluded Surfaces, Chrome CDP & Safety Rollback (A6, M3) */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <div className="flex items-center gap-2">
          <Shield className="w-4 h-4 text-[var(--nn-success)]" aria-hidden="true" />
          <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
            Privacy, Browser Grounding &amp; Safety Controls
          </h2>
        </div>

        <label className="flex items-center justify-between cursor-pointer">
          <span>Pause all screen observation immediately</span>
          <input
            type="checkbox"
            checked={draft.observation_paused}
            onChange={(e) => patch({ observation_paused: e.target.checked })}
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>
        <label className="flex items-center justify-between cursor-pointer">
          <span>Read-only safe rollback mode (disables all desktop &amp; file mutations)</span>
          <input
            type="checkbox"
            checked={draft.read_only_rollback}
            onChange={(e) => patch({ read_only_rollback: e.target.checked })}
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>
        <label className="flex items-center justify-between cursor-pointer">
          <span>Opt-in loopback Chrome DevTools grounding (127.0.0.1 only)</span>
          <input
            type="checkbox"
            checked={draft.chrome_cdp_enabled}
            onChange={(e) => patch({ chrome_cdp_enabled: e.target.checked })}
            className="w-5 h-5 accent-[var(--nn-accent)]"
          />
        </label>
        {draft.chrome_cdp_enabled && (
          <label className="space-y-1 block">
            <span className="text-[var(--nn-text-muted)] block">Local Chrome CDP Port</span>
            <input
              type="number"
              min={1024}
              max={65535}
              value={draft.chrome_cdp_port}
              onChange={(e) => patch({ chrome_cdp_port: Number(e.target.value) || 9222 })}
              className="w-36 px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            />
          </label>
        )}

        <div className="pt-2 space-y-2">
          <div className="font-medium text-[var(--nn-text)]">
            Excluded Sensitive Surfaces (Never Captured)
          </div>
          <div className="flex gap-2">
            <input
              type="text"
              value={newSurface}
              onChange={(e) => setNewSurface(e.target.value)}
              placeholder="Add window title keyword (e.g. Vault, Bank)…"
              aria-label="Add excluded sensitive surface pattern"
              className="flex-1 px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
            />
            <button
              type="button"
              onClick={addExcludedSurface}
              className="nn-target px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white font-medium cursor-pointer"
            >
              Add
            </button>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {draft.excluded_surfaces.map((surf) => (
              <span
                key={surf}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[11px]"
              >
                <span>{surf}</span>
                <button
                  type="button"
                  onClick={() =>
                    patch({
                      excluded_surfaces: draft.excluded_surfaces.filter((s) => s !== surf),
                    })
                  }
                  aria-label={`Remove excluded surface ${surf}`}
                  className="text-[var(--nn-text-muted)] hover:text-[var(--nn-danger)] cursor-pointer"
                >
                  &times;
                </button>
              </span>
            ))}
          </div>
        </div>
      </section>

      {/* Approved Folders */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
          Approved File Scopes
        </h2>
        <div className="flex gap-2">
          <input
            type="text"
            value={newFolder}
            onChange={(e) => setNewFolder(e.target.value)}
            placeholder="Add approved folder path…"
            aria-label="Approved folder path"
            className="flex-1 px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
          />
          <button
            type="button"
            onClick={addFolder}
            className="nn-target px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white font-medium cursor-pointer"
          >
            Add
          </button>
        </div>
        <div className="space-y-1.5">
          {draft.approved_folders.map((folder) => (
            <div
              key={folder}
              className="flex items-center justify-between px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)]"
            >
              <span className="truncate">{folder}</span>
              <button
                type="button"
                onClick={() =>
                  patch({
                    approved_folders: draft.approved_folders.filter((f) => f !== folder),
                  })
                }
                aria-label={`Remove approved folder ${folder}`}
                className="nn-target px-3 text-[var(--nn-text-muted)] hover:text-[var(--nn-danger)] cursor-pointer"
              >
                Remove
              </button>
            </div>
          ))}
        </div>
      </section>

      {/* Standing Instructions & Preferred Applications (`G012`, `G069`) */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <div className="flex items-center gap-2">
          <Sliders className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
          <div>
            <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
              Standing Instructions &amp; Preferred Applications ({userPrefs.length})
            </h2>
            <p className="text-[11px] text-[var(--nn-text-muted)]">
              Applied automatically across tasks unless you explicitly name another app in a request.
            </p>
          </div>
        </div>
        <div className="flex gap-2 flex-wrap">
          <select
            value={prefKey}
            onChange={(e) => setPrefKey(e.target.value)}
            aria-label="Preference category"
            className="px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
          >
            <option value="standing_instruction">Standing Instruction</option>
            <option value="preferred_browser">Preferred Browser</option>
            <option value="preferred_mail_app">Preferred Mail App</option>
            <option value="preferred_editor">Preferred Document Editor</option>
            <option value="preferred_music_app">Preferred Music App</option>
          </select>
          <input
            type="text"
            value={prefValue}
            onChange={(e) => setPrefValue(e.target.value)}
            placeholder={
              prefKey === "standing_instruction"
                ? "e.g., Keep summaries concise and bulleted"
                : "e.g., Google Chrome / Notepad / Outlook"
            }
            aria-label="Preference value"
            className="flex-1 min-w-[200px] px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[var(--nn-text)]"
          />
          <button
            type="button"
            onClick={addOrUpdatePreference}
            className="nn-target px-4 py-2 rounded-xl bg-[var(--nn-accent-strong)] text-white font-medium cursor-pointer"
          >
            Save Rule
          </button>
        </div>
        {userPrefs.length > 0 && (
          <div className="space-y-1.5 max-h-40 overflow-y-auto pr-1">
            {userPrefs.map((p) => (
              <div
                key={p.pref_key}
                className="flex items-center justify-between gap-3 px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)]"
              >
                <div className="min-w-0">
                  <div className="font-medium text-[var(--nn-text)] truncate">{p.pref_value}</div>
                  <div className="text-[11px] text-[var(--nn-text-muted)] truncate">
                    {p.pref_key.startsWith("standing_instruction")
                      ? "Standing instruction"
                      : p.pref_key.replace(/_/g, " ")}
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => removePreference(p.pref_key)}
                  aria-label={`Remove preference ${p.pref_value}`}
                  className="nn-target px-2.5 py-1 text-[11px] text-[var(--nn-text-muted)] hover:text-[var(--nn-danger)] cursor-pointer"
                >
                  Remove
                </button>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Long-Term Memory Privacy Controls (V3) */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-3 text-[12px]">
        <div className="flex items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Brain className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
            <div>
              <h2 className="text-[13px] font-semibold text-[var(--nn-text)]">
                Learned Session Memory ({memories.length})
              </h2>
              <p className="text-[11px] text-[var(--nn-text-muted)]">
                Redacted workflow hints stored locally in SQLite (auto-pruned after {draft.retention_days} days). Inspect or delete anytime.
              </p>
            </div>
          </div>
          {memories.length > 0 && (
            <button
              type="button"
              onClick={onClearMemories}
              className="nn-target px-3 py-1.5 rounded-xl bg-[var(--nn-danger)]/15 hover:bg-[var(--nn-danger)]/25 text-[var(--nn-danger)] font-medium cursor-pointer"
            >
              Clear Memories
            </button>
          )}
        </div>
        {memories.length === 0 ? (
          <div className="text-[11px] text-[var(--nn-text-muted)]">
            No learned memories stored yet.
          </div>
        ) : (
          <div className="space-y-1.5 max-h-48 overflow-y-auto pr-1">
            {memories.map((m) => (
              <div
                key={m.id}
                className="flex items-start justify-between gap-3 px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)]"
              >
                <div className="min-w-0">
                  <div className="font-medium text-[var(--nn-text)] truncate">{m.topic}</div>
                  <div className="text-[11px] text-[var(--nn-text-muted)] truncate">
                    {m.kind} · used {m.success_count}x
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => onDeleteMemory(m.id)}
                  aria-label={`Delete memory ${m.topic}`}
                  className="text-[11px] text-[var(--nn-text-muted)] hover:text-[var(--nn-danger)] shrink-0 cursor-pointer px-2 py-1"
                >
                  Delete
                </button>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Local Data Deletion (A6) */}
      <section className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 flex items-center justify-between gap-4 text-[12px]">
        <div>
          <div className="font-semibold text-[var(--nn-text)]">
            Clear Local Task History &amp; Telemetry
          </div>
          <div className="text-[var(--nn-text-muted)]">
            Clears retained task history and metrics on this device while preserving active file undo recovery journals.
          </div>
        </div>
        <button
          type="button"
          onClick={onClearData}
          className="nn-target inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-[var(--nn-danger)]/20 hover:bg-[var(--nn-danger)]/30 text-[var(--nn-danger)] font-semibold cursor-pointer"
        >
          <Trash2 className="w-4 h-4" aria-hidden="true" />
          <span>Clear History</span>
        </button>
      </section>
    </div>
  );
};
