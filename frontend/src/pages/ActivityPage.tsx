import React, { useMemo, useState } from "react";
import { RotateCcw, Search } from "lucide-react";
import type { TaskRecord } from "../types";

interface ActivityPageProps {
  tasks: TaskRecord[];
  onUndo: (undoId: string) => Promise<string>;
}

function formatLocalTime(iso: string): string {
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) return iso;
  return dt.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export const ActivityPage: React.FC<ActivityPageProps> = ({ tasks, onUndo }) => {
  const [feedback, setFeedback] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<"all" | "completed" | "issues">("all");

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return tasks.filter((t) => {
      if (statusFilter === "completed" && t.status !== "completed") return false;
      if (statusFilter === "issues" && t.status === "completed") return false;
      if (!q) return true;
      return (
        t.instruction.toLowerCase().includes(q) ||
        t.summary.toLowerCase().includes(q) ||
        t.route.toLowerCase().includes(q)
      );
    });
  }, [tasks, query, statusFilter]);

  const handleUndo = async (undoId: string) => {
    try {
      const msg = await onUndo(undoId);
      setFeedback(msg);
    } catch (err) {
      setFeedback(`Undo failed: ${String(err)}`);
    }
  };

  return (
    <div className="space-y-5">
      <div>
        <h1 className="text-xl font-semibold text-[var(--nn-text)]">Activity</h1>
        <p className="text-[13px] text-[var(--nn-text-muted)] mt-0.5">
          Local SQLite history of executed tasks, verification outcomes, and reversible file operations.
        </p>
      </div>

      {tasks.length > 0 && (
        <div className="flex items-center gap-2.5 flex-wrap">
          <div className="relative flex-1 min-w-[200px]">
            <Search className="w-3.5 h-3.5 text-[var(--nn-text-muted)] absolute left-3 top-1/2 -translate-y-1/2" aria-hidden="true" />
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Filter tasks or summaries…"
              aria-label="Filter task history"
              className="w-full pl-8 pr-3 py-1.5 rounded-xl bg-[var(--nn-surface)] border border-[var(--nn-border)] text-[12px] text-[var(--nn-text)]"
            />
          </div>
          <div role="group" aria-label="Filter by task outcome" className="flex items-center gap-1.5">
            {(
              [
                ["all", "All"],
                ["completed", "Completed"],
                ["issues", "Blocked / Issues"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                aria-pressed={statusFilter === id}
                onClick={() => setStatusFilter(id)}
                className={`px-3 py-1.5 rounded-xl text-[12px] font-medium border cursor-pointer transition-colors ${
                  statusFilter === id
                    ? "border-[var(--nn-accent)] bg-[var(--nn-accent)]/18 text-[var(--nn-text)]"
                    : "border-[var(--nn-border)] bg-[var(--nn-surface)] text-[var(--nn-text-muted)] hover:text-[var(--nn-text)]"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      )}

      {feedback && (
        <div role="status" aria-live="polite" className="px-4 py-2.5 rounded-2xl bg-[var(--nn-accent)]/15 border border-[var(--nn-accent)]/35 text-[12px] text-[var(--nn-text)]">
          {feedback}
        </div>
      )}

      {filtered.length === 0 ? (
        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-6 text-[13px] text-[var(--nn-text-muted)]">
          {tasks.length === 0
            ? "No tasks have been executed yet."
            : "No tasks match your current filter."}
        </div>
      ) : (
        <div className="space-y-2.5">
          {filtered.map((t) => (
            <div
              key={t.id}
              className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 flex items-start justify-between gap-4"
            >
              <div className="space-y-1 min-w-0">
                <div className="flex items-center gap-2 flex-wrap">
                  <span className="text-[13px] font-medium text-[var(--nn-text)]">
                    {t.instruction}
                  </span>
                  <span className="px-2 py-0.5 rounded-full text-[10px] bg-white/8 text-[var(--nn-text-muted)]">
                    {t.route}
                  </span>
                  <span className="px-2 py-0.5 rounded-full text-[10px] bg-white/8 text-[var(--nn-text-muted)] capitalize">
                    {t.mode}
                  </span>
                </div>
                <div className="text-[12px] text-[var(--nn-text-muted)]">
                  {t.summary}
                </div>
                <div className="text-[11px] text-[var(--nn-text-muted)]">
                  {formatLocalTime(t.created_at)} · {t.actions_count} action(s) · {t.duration_ms} ms · Verification:{" "}
                  <strong className="text-[var(--nn-text)] capitalize">
                    {t.verification_status}
                  </strong>
                </div>
              </div>

              <div className="flex items-center gap-2 shrink-0">
                <span
                  className={`px-2.5 py-0.5 rounded-full text-[11px] font-medium capitalize ${
                    t.status === "completed"
                      ? "bg-[var(--nn-success)]/15 text-[var(--nn-success)]"
                      : t.status === "cancelled" || t.status === "partial" || t.status === "waiting_answer"
                      ? "bg-[var(--nn-warning)]/15 text-[var(--nn-warning)]"
                      : "bg-[var(--nn-danger)]/15 text-[var(--nn-danger)]"
                  }`}
                >
                  {t.status.replace(/_/g, " ")}
                </span>
                {t.can_undo && t.undo_id && (
                  <button
                    type="button"
                    onClick={() => handleUndo(t.undo_id!)}
                    className="nn-target inline-flex items-center gap-1 px-2.5 py-1 rounded-xl bg-white/8 hover:bg-white/15 text-[11px] text-[var(--nn-text)] cursor-pointer"
                  >
                    <RotateCcw className="w-3 h-3" aria-hidden="true" />
                    <span>Undo</span>
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
