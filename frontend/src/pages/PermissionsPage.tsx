import React from "react";
import { ShieldAlert, ShieldCheck } from "lucide-react";
import type { PermissionEntry } from "../types";

interface PermissionsPageProps {
  permissions: PermissionEntry[];
  onToggle: (capability: string, granted: boolean) => Promise<void>;
}

function formatUpdatedAt(iso: string | null): string | null {
  if (!iso) return null;
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) return null;
  return dt.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export const PermissionsPage: React.FC<PermissionsPageProps> = ({
  permissions,
  onToggle,
}) => {
  return (
    <div className="space-y-5">
      <div>
        <h1 className="text-xl font-semibold text-[var(--nn-text)]">
          Permissions
        </h1>
        <p className="text-[13px] text-[var(--nn-text-muted)] mt-0.5">
          Deny-by-default security boundary enforced independently of the AI model. Revoke any capability at any time.
        </p>
      </div>

      <div className="space-y-2.5">
        {permissions.map((p) => {
          const updated = formatUpdatedAt(p.updated_at);
          return (
            <div
              key={p.capability}
              className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 flex items-center justify-between gap-4"
            >
              <div className="flex items-start gap-3">
                {p.granted ? (
                  <ShieldCheck className="w-5 h-5 text-[var(--nn-success)] shrink-0 mt-0.5" aria-hidden="true" />
                ) : (
                  <ShieldAlert className="w-5 h-5 text-[var(--nn-text-muted)] shrink-0 mt-0.5" aria-hidden="true" />
                )}
                <div>
                  <div className="text-[13px] font-medium text-[var(--nn-text)]">
                    {p.label}
                  </div>
                  <div className="text-[12px] text-[var(--nn-text-muted)] mt-0.5">
                    {p.description}
                  </div>
                  {updated && (
                    <div className="text-[11px] text-[var(--nn-text-muted)]/80 mt-0.5">
                      Updated {updated}
                    </div>
                  )}
                </div>
              </div>

              <button
                type="button"
                aria-pressed={p.granted}
                aria-label={`${p.label}: ${p.granted ? "Granted — click to revoke" : "Denied — click to grant"}`}
                onClick={() => onToggle(p.capability, !p.granted)}
                className={`nn-target px-4 py-1.5 rounded-full text-[12px] font-medium transition-colors cursor-pointer shrink-0 ${
                  p.granted
                    ? "bg-[var(--nn-success)]/18 text-[var(--nn-success)] hover:bg-[var(--nn-danger)]/20 hover:text-[var(--nn-danger)]"
                    : "bg-white/8 text-[var(--nn-text-muted)] hover:bg-[var(--nn-accent)]/25 hover:text-[var(--nn-accent)]"
                }`}
              >
                {p.granted ? "Granted" : "Denied"}
              </button>
            </div>
          );
        })}
      </div>
    </div>
  );
};
