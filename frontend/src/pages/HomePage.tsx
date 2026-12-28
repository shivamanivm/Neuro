import React from "react";
import { ArrowUpRight, BookOpen, Eye, FileEdit, Play, RotateCcw, ShieldCheck, Terminal, X, Zap } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import type {
  AssistantStatusPayload,
  HardwareProfileInfo,
  InteractionMode,
  NvidiaConfigStatus,
  SessionCheckpointRecord,
  TaskRecord,
} from "../types";

interface HomePageProps {
  status: AssistantStatusPayload;
  hardware: HardwareProfileInfo | null;
  nvidiaConfig: NvidiaConfigStatus | null;
  tasks: TaskRecord[];
  checkpoints: SessionCheckpointRecord[];
  onRunExample: (instruction: string) => Promise<void>;
  onModeChange: (mode: InteractionMode) => Promise<void>;
  onResumeCheckpoint: (checkpointId: string) => Promise<void>;
  onDismissCheckpoint: (checkpointId: string) => Promise<void>;
}

const EXAMPLES = [
  { label: "Check battery & storage", cmd: "Check battery percentage" },
  { label: "Display system info", cmd: "Display system information" },
  { label: "List approved files", cmd: "List files in approved folder" },
  { label: "Find duplicate files", cmd: "Find duplicate files" },
];

const MODES: { id: InteractionMode; label: string; desc: string }[] = [
  { id: "answer", label: "Answer", desc: "Read-only facts" },
  { id: "guide", label: "Guide", desc: "Highlight & coach" },
  { id: "draft", label: "Draft", desc: "Edit without sending" },
  { id: "execute", label: "Execute", desc: "Full authorized control" },
];

export const HomePage: React.FC<HomePageProps> = ({
  status,
  hardware,
  nvidiaConfig,
  tasks,
  checkpoints,
  onRunExample,
  onModeChange,
  onResumeCheckpoint,
  onDismissCheckpoint,
}) => {
  const nvidiaActive = Boolean(nvidiaConfig?.enabled && nvidiaConfig?.key_configured);
  const renderModeIcon = (mode: InteractionMode) => {
    switch (mode) {
      case "answer":
        return <BookOpen className="w-4 h-4" aria-hidden="true" />;
      case "guide":
        return <Eye className="w-4 h-4" aria-hidden="true" />;
      case "draft":
        return <FileEdit className="w-4 h-4" aria-hidden="true" />;
      case "execute":
        return <Zap className="w-4 h-4" aria-hidden="true" />;
    }
  };

  return (
    <div className="space-y-6">
      <div className="flex items-start justify-between gap-4 flex-wrap">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-[var(--nn-text)]">
            NeuroNest
          </h1>
          <p className="text-[13px] text-[var(--nn-text-muted)] mt-1">
            {nvidiaActive
              ? "Local-first desktop control with opt-in NVIDIA Nemotron BYOK reasoning active."
              : "Offline-first local AI assistant to answer questions and operate apps on your screen."}
          </p>
        </div>
        <button
          type="button"
          onClick={() => invoke("focus_assistant_window").catch(() => {})}
          className="nn-target inline-flex items-center gap-2 px-4 py-2 rounded-2xl bg-[var(--nn-accent-strong)] text-white text-[13px] font-medium hover:opacity-90 cursor-pointer"
        >
          <span>Summon Floating Assistant</span>
          <ArrowUpRight className="w-4 h-4" aria-hidden="true" />
        </button>
      </div>

      {/* Explicit 4-Mode Selector (Answer / Guide / Draft / Execute — F46) */}
      <div
        role="group"
        aria-label="Interaction mode"
        className="grid grid-cols-4 gap-2.5"
      >
        {MODES.map((m) => {
          const active = status.mode === m.id;
          return (
            <button
              key={m.id}
              type="button"
              aria-pressed={active}
              onClick={() => onModeChange(m.id)}
              className={`nn-target flex flex-col items-start gap-0.5 px-3.5 py-2.5 rounded-2xl border text-left transition-colors cursor-pointer ${
                active
                  ? "border-[var(--nn-accent)] bg-[var(--nn-accent)]/18 text-[var(--nn-text)]"
                  : "border-[var(--nn-border)] bg-[var(--nn-surface)] text-[var(--nn-text-muted)] hover:text-[var(--nn-text)]"
              }`}
            >
              <div className="flex items-center gap-1.5 font-semibold text-[13px]">
                {renderModeIcon(m.id)}
                <span>{m.label}</span>
              </div>
              <span className="text-[11px] opacity-90">{m.desc}</span>
            </button>
          );
        })}
      </div>

      {/* A4: Privacy-Preserving Interrupted Task Checkpoints (NEVER auto-resumed!) */}
      {checkpoints.length > 0 && (
        <section
          aria-label="Interrupted task checkpoints"
          className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-warning)]/50 p-4 space-y-2.5"
        >
          <div className="flex items-center gap-2 text-[13px] font-semibold text-[var(--nn-warning)]">
            <RotateCcw className="w-4 h-4" aria-hidden="true" />
            <span>Interrupted Tasks Available (Never Auto-Resumed)</span>
          </div>
          {checkpoints.map((cp) => {
            let completedSteps: string[] = [];
            try {
              const parsed = JSON.parse(cp.verified_steps_json);
              if (Array.isArray(parsed)) {
                completedSteps = parsed.map(String).filter(Boolean);
              }
            } catch {
              completedSteps = [];
            }
            return (
              <div
                key={cp.checkpoint_id}
                className="flex items-start justify-between gap-3 p-3 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)]"
              >
                <div className="min-w-0 space-y-1">
                  <div className="text-[13px] font-medium text-[var(--nn-text)]">
                    {cp.redacted_goal}
                  </div>
                  {completedSteps.length > 0 && (
                    <div className="text-[11px] text-[var(--nn-success)]">
                      Completed ({completedSteps.length}): {completedSteps.join(" · ")}
                    </div>
                  )}
                  <div className="text-[11px] text-[var(--nn-text-muted)]">
                    Pending: {cp.pending_step} · Mode: {cp.mode}
                  </div>
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  <button
                    type="button"
                    onClick={() => onResumeCheckpoint(cp.checkpoint_id)}
                    aria-label={`Resume remaining steps for ${cp.redacted_goal}`}
                    className="nn-target inline-flex items-center gap-1 px-3 py-1.5 rounded-xl bg-[var(--nn-accent-strong)] text-white text-[12px] font-medium cursor-pointer"
                  >
                    <Play className="w-3.5 h-3.5" aria-hidden="true" />
                    <span>Resume</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onDismissCheckpoint(cp.checkpoint_id)}
                    aria-label={`Dismiss checkpoint for ${cp.redacted_goal}`}
                    className="nn-target inline-flex items-center gap-1 px-3 py-1.5 rounded-xl bg-white/10 text-[12px] text-[var(--nn-text)] cursor-pointer"
                  >
                    <X className="w-3.5 h-3.5" aria-hidden="true" />
                    <span>Dismiss</span>
                  </button>
                </div>
              </div>
            );
          })}
        </section>
      )}

      {/* Live Status Summary */}
      <div className="grid grid-cols-3 gap-3.5">
        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            Assistant State
          </div>
          <div className="text-[15px] font-medium text-[var(--nn-text)] mt-1.5 capitalize">
            {status.state.replace(/_/g, " ")}
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-0.5 capitalize">
            Mode: {status.mode}
          </div>
        </div>

        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            Hardware Profile
          </div>
          <div className="text-[15px] font-medium text-[var(--nn-text)] mt-1.5 uppercase">
            {hardware?.recommended_profile ?? "Detecting…"}
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-0.5">
            {hardware
              ? `${(hardware.total_ram_mb / 1024).toFixed(0)} GB RAM · ${hardware.cpu_cores} cores`
              : "Checking system"}
          </div>
        </div>

        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            Privacy Boundary
          </div>
          <div
            className={`flex items-center gap-1.5 text-[15px] font-medium mt-1.5 ${
              nvidiaActive ? "text-[var(--nn-accent)]" : "text-[var(--nn-success)]"
            }`}
          >
            <ShieldCheck className="w-4 h-4" aria-hidden="true" />
            <span>{nvidiaActive ? "Opt-In BYOK Active" : "100% On-Device"}</span>
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-0.5 truncate">
            {nvidiaActive
              ? `NVIDIA NIM (${nvidiaConfig?.selected_model ?? "Nemotron"}) · Local fallback ready`
              : "100% Local Offline AI · Zero cloud APIs"}
          </div>
        </div>
      </div>

      {/* Deterministic Local Commands */}
      <div className="space-y-2.5">
        <div className="flex items-center gap-2 text-[13px] font-medium text-[var(--nn-text)]">
          <Terminal className="w-4 h-4 text-[var(--nn-accent)]" aria-hidden="true" />
          <span>Model-Free Local Commands</span>
        </div>
        <div className="grid grid-cols-2 gap-2.5">
          {EXAMPLES.map((ex) => (
            <button
              key={ex.cmd}
              type="button"
              onClick={() => onRunExample(ex.cmd)}
              className="nn-target flex items-center justify-between gap-2 px-3.5 py-2.5 rounded-2xl bg-[var(--nn-surface)] hover:bg-[var(--nn-surface-hover)] border border-[var(--nn-border)] text-left transition-colors cursor-pointer"
            >
              <div>
                <div className="text-[13px] font-medium text-[var(--nn-text)]">
                  {ex.label}
                </div>
                <div className="text-[11px] text-[var(--nn-text-muted)]">
                  {ex.cmd}
                </div>
              </div>
              <Play className="w-4 h-4 text-[var(--nn-accent)] shrink-0" aria-hidden="true" />
            </button>
          ))}
        </div>
      </div>

      {/* Recent Tasks */}
      <div className="space-y-2.5">
        <div className="text-[13px] font-medium text-[var(--nn-text)]">
          Recent Tasks
        </div>
        {tasks.length === 0 ? (
          <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 text-[12px] text-[var(--nn-text-muted)]">
            No tasks recorded yet. Try a command above or summon the floating assistant.
          </div>
        ) : (
          <div className="space-y-2">
            {tasks.slice(0, 5).map((t) => (
              <div
                key={t.id}
                className="flex items-center justify-between gap-3 px-4 py-3 rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)]"
              >
                <div className="min-w-0">
                  <div className="text-[13px] font-medium text-[var(--nn-text)] truncate">
                    {t.instruction}
                  </div>
                  <div className="text-[11px] text-[var(--nn-text-muted)] truncate">
                    {t.summary}
                  </div>
                </div>
                <span className="text-[11px] text-[var(--nn-text-muted)] shrink-0 capitalize">
                  {t.verification_status}
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
};
