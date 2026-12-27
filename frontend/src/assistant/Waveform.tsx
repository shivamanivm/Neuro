import React from "react";

interface WaveformProps {
  level: number;
  active: boolean;
  tone?: "accent" | "success";
}

const BAR_WEIGHTS = [0.45, 0.78, 1.0, 0.85, 0.6, 0.92, 0.5];

export const Waveform: React.FC<WaveformProps> = ({
  level,
  active,
  tone = "accent",
}) => {
  const clamped = active ? Math.max(0.08, Math.min(1, level)) : 0;
  const pct = Math.round(clamped * 100);
  const colorClass = tone === "success" ? "bg-[var(--nn-success)]" : "bg-[var(--nn-accent)]";

  return (
    <div
      role="img"
      className="flex items-center gap-[3px] h-5 px-1"
      aria-label={active ? `Live audio level ${pct}%` : "Audio inactive"}
    >
      {BAR_WEIGHTS.map((weight, idx) => {
        const heightPx = active ? Math.max(3, Math.round(clamped * weight * 18)) : 3;
        return (
          <span
            key={idx}
            aria-hidden="true"
            className={`w-[3px] rounded-full transition-[height,opacity] duration-100 ${
              active ? `${colorClass} opacity-95` : "bg-[var(--nn-text-muted)]/35 opacity-60"
            }`}
            style={{ height: `${heightPx}px` }}
          />
        );
      })}
    </div>
  );
};
