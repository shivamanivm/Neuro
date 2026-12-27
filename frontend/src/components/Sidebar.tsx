import React from "react";
import {
  Activity,
  Cpu,
  Gauge,
  Home,
  Power,
  Settings,
  Shield,
} from "lucide-react";

export type NavSection =
  | "home"
  | "activity"
  | "models"
  | "permissions"
  | "performance"
  | "settings";

interface SidebarProps {
  active: NavSection;
  onSelect: (s: NavSection) => void;
  onQuit: () => Promise<void>;
  loadedModel: string | null;
  state: string;
}

const ITEMS: { id: NavSection; label: string; icon: React.ReactNode }[] = [
  { id: "home", label: "Home", icon: <Home className="w-4 h-4" /> },
  { id: "activity", label: "Activity", icon: <Activity className="w-4 h-4" /> },
  { id: "models", label: "AI Models", icon: <Cpu className="w-4 h-4" aria-hidden="true" /> },
  { id: "permissions", label: "Permissions", icon: <Shield className="w-4 h-4" /> },
  { id: "performance", label: "Performance", icon: <Gauge className="w-4 h-4" /> },
  { id: "settings", label: "Settings", icon: <Settings className="w-4 h-4" /> },
];

export const Sidebar: React.FC<SidebarProps> = ({
  active,
  onSelect,
  onQuit,
  loadedModel,
  state,
}) => {
  return (
    <aside className="w-56 shrink-0 border-r border-[var(--nn-border)] bg-[var(--nn-bg)] flex flex-col justify-between p-3.5 select-none">
      <div>
        <div className="flex items-center gap-2.5 px-2.5 py-2 mb-3">
          <div className="w-7 h-7 rounded-xl bg-[var(--nn-accent)]/18 border border-[var(--nn-accent)]/40 flex items-center justify-center">
            <span className="w-2.5 h-2.5 rounded-full bg-[var(--nn-accent)]" />
          </div>
          <div>
            <div className="text-[14px] font-semibold tracking-tight text-[var(--nn-text)]">
              NeuroNest
            </div>
            <div className="text-[11px] text-[var(--nn-text-muted)]">
              Local-first assistant
            </div>
          </div>
        </div>

        <nav className="space-y-0.5" aria-label="Primary navigation">
          {ITEMS.map((item) => {
            const isActive = active === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => onSelect(item.id)}
                className={`w-full flex items-center gap-2.5 px-3 py-2 rounded-xl text-[13px] transition-colors cursor-pointer ${
                  isActive
                    ? "bg-[var(--nn-surface)] text-[var(--nn-text)] font-medium border border-[var(--nn-border)]"
                    : "text-[var(--nn-text-muted)] hover:text-[var(--nn-text)] hover:bg-white/5"
                }`}
              >
                {item.icon}
                <span>{item.label}</span>
              </button>
            );
          })}
        </nav>
      </div>

      <div className="space-y-2">
        <div className="px-3 py-2.5 rounded-xl bg-[var(--nn-surface)] border border-[var(--nn-border)] text-[11px]">
          <div className="flex items-center gap-2 text-[var(--nn-text)] font-medium">
            <span className="w-2 h-2 rounded-full bg-[var(--nn-success)]" />
            <span>
              {loadedModel?.startsWith("NVIDIA")
                ? "NVIDIA API · Active"
                : loadedModel
                ? "Local AI · Loaded"
                : "Direct Mode · Ready"}
            </span>
          </div>
          <div className="text-[var(--nn-text-muted)] mt-1 truncate" title={loadedModel ?? undefined}>
            {loadedModel ? loadedModel : `State: ${state}`}
          </div>
        </div>
        <button
          type="button"
          onClick={onQuit}
          title="Close NeuroNest, floating bar, AI cursor, and local servers cleanly"
          aria-label="Quit NeuroNest"
          className="w-full flex items-center justify-center gap-2 px-3 py-2 rounded-xl text-[12.5px] font-medium bg-rose-500/12 hover:bg-rose-500/25 text-rose-300 border border-rose-500/25 transition-colors cursor-pointer"
        >
          <Power className="w-3.5 h-3.5" aria-hidden="true" />
          <span>Quit NeuroNest</span>
        </button>
      </div>
    </aside>
  );
};
