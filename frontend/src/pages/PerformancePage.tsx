import React from "react";
import type { HardwareProfileInfo, LiveResourceMetrics } from "../types";

interface PerformancePageProps {
  hardware: HardwareProfileInfo | null;
  metrics: LiveResourceMetrics | null;
}

export const PerformancePage: React.FC<PerformancePageProps> = ({
  hardware,
  metrics,
}) => {
  const totalTreeMb = metrics?.total_tree_ram_mb ?? metrics?.process_ram_mb ?? 0;
  const webviewMb = metrics?.webview_ram_mb ?? 0;
  const aiMb = metrics?.ai_runtime_ram_mb ?? 0;
  const voiceMb = metrics?.voice_runtime_ram_mb ?? 0;

  return (
    <div className="space-y-5">
      <div>
        <h1 className="text-xl font-semibold text-[var(--nn-text)]">
          Performance &amp; Resource Telemetry
        </h1>
        <p className="text-[13px] text-[var(--nn-text-muted)] mt-0.5">
          Full NeuroNest process-tree accounting (host, WebView2 UI, local AI, and local voice servers) plus live adaptive routing state.
        </p>
      </div>

      <div className="grid grid-cols-2 gap-3.5">
        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            CPU Utilization
          </div>
          <div className="text-2xl font-semibold text-[var(--nn-text)] mt-1 tabular-nums">
            {metrics ? `${metrics.cpu_usage_pct.toFixed(1)}%` : "—"}
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-1 truncate">
            {hardware?.cpu_brand ?? "Detecting CPU…"}
          </div>
        </div>

        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            Total NeuroNest Tree RAM
          </div>
          <div className="text-2xl font-semibold text-[var(--nn-text)] mt-1 tabular-nums">
            {metrics ? `${totalTreeMb.toFixed(1)} MB` : "—"}
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-1">
            System:{" "}
            {metrics
              ? `${(metrics.system_ram_used_mb / 1024).toFixed(1)} / ${(metrics.system_ram_total_mb / 1024).toFixed(1)} GB`
              : "—"}
          </div>
        </div>

        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            Memory Pressure &amp; Routing Tier
          </div>
          <div
            className={`text-lg font-semibold mt-1 capitalize ${
              metrics?.memory_pressure === "normal"
                ? "text-[var(--nn-success)]"
                : metrics?.memory_pressure === "elevated"
                ? "text-[var(--nn-warning)]"
                : "text-[var(--nn-danger)]"
            }`}
          >
            {metrics?.memory_pressure ?? "—"}
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-1 truncate">
            {metrics?.active_routing_tier ?? "Level 0 · Deterministic"}
          </div>
        </div>

        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4">
          <div className="text-[11px] uppercase tracking-wider text-[var(--nn-text-muted)]">
            Measured Latency
          </div>
          <div className="text-lg font-semibold text-[var(--nn-text)] mt-1 tabular-nums">
            {metrics?.last_task_ms != null ? `${metrics.last_task_ms} ms` : "No runs yet"}
          </div>
          <div className="text-[12px] text-[var(--nn-text-muted)] mt-1 truncate">
            Last AI inference:{" "}
            {metrics?.last_inference_ms != null
              ? `${metrics.last_inference_ms} ms`
              : "Model-free"}
          </div>
        </div>
      </div>

      {/* Honest Process-Tree Memory Breakdown */}
      {metrics && (
        <section
          aria-label="Process-tree memory breakdown"
          className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-2 text-[12px]"
        >
          <div className="font-medium text-[var(--nn-text)]">
            Process-Tree Memory Breakdown
          </div>
          <dl className="grid grid-cols-2 gap-x-6 gap-y-1.5 text-[var(--nn-text-muted)]">
            <div className="flex justify-between gap-2">
              <dt>Main Rust host (neuronest.exe)</dt>
              <dd className="tabular-nums text-[var(--nn-text)]">
                {metrics.process_ram_mb.toFixed(1)} MB
              </dd>
            </div>
            <div className="flex justify-between gap-2">
              <dt>WebView2 UI child processes</dt>
              <dd className="tabular-nums text-[var(--nn-text)]">
                {webviewMb.toFixed(1)} MB
              </dd>
            </div>
            <div className="flex justify-between gap-2">
              <dt>Managed Local AI (llama-server)</dt>
              <dd className="tabular-nums text-[var(--nn-text)]">
                {aiMb.toFixed(1)} MB
              </dd>
            </div>
            <div className="flex justify-between gap-2">
              <dt>Managed Local Voice (whisper-server)</dt>
              <dd className="tabular-nums text-[var(--nn-text)]">
                {voiceMb.toFixed(1)} MB
              </dd>
            </div>
          </dl>
          <div className="text-[11px] text-[var(--nn-text-muted)] pt-1 border-t border-[var(--nn-border)]">
            Runtime: {metrics.runtime_status}
          </div>
        </section>
      )}

      {metrics?.last_perception && (
        <dl className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-1 text-[12px]">
          <div className="font-medium text-[var(--nn-text)] mb-1">
            Last Visual Perception Breakdown
          </div>
          {([
            ["Screen capture", metrics.last_perception.capture_us],
            ["Accessibility inspection", metrics.last_perception.accessibility_us],
            ["Image preprocessing", metrics.last_perception.preprocessing_us],
            ["Image encoding", metrics.last_perception.encoding_us],
          ] as const).map(([label, microseconds]) => (
            <div key={label} className="flex justify-between gap-3">
              <dt className="text-[var(--nn-text-muted)]">{label}</dt>
              <dd className="tabular-nums text-[var(--nn-text)]">
                {(microseconds / 1000).toFixed(1)} ms
              </dd>
            </div>
          ))}
        </dl>
      )}

      {hardware && (
        <div className="rounded-2xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-4 space-y-1.5 text-[12px]">
          <div className="font-medium text-[var(--nn-text)] mb-2">
            Hardware &amp; Backend Capabilities
          </div>
          <div>
            OS: {hardware.os_name} {hardware.os_version} ({hardware.cpu_arch})
          </div>
          <div>
            GPU: {hardware.gpu_name ?? "None detected (CPU fallback active)"}
            {hardware.gpu_vram_mb ? ` (${hardware.gpu_vram_mb} MB VRAM)` : ""}
          </div>
          <div>Supported inference backends: {hardware.supported_backends.join(", ")}</div>
          <div>Free disk space: {hardware.available_disk_gb} GB</div>
        </div>
      )}
    </div>
  );
};
