import React, { useState } from "react";
import { Check, Cpu, Mic, Shield, Sparkles, Volume2 } from "lucide-react";
import type { AppSettings, HardwareProfileInfo, PermissionEntry } from "../types";

interface OnboardingModalProps {
  hardware: HardwareProfileInfo | null;
  permissions: PermissionEntry[];
  settings: AppSettings;
  onSetPermission: (capability: string, granted: boolean) => Promise<void>;
  onTestSpeaker: () => Promise<void>;
  onComplete: (next: AppSettings) => Promise<void>;
}

export const OnboardingModal: React.FC<OnboardingModalProps> = ({
  hardware,
  permissions,
  settings,
  onSetPermission,
  onTestSpeaker,
  onComplete,
}) => {
  const [step, setStep] = useState(0);
  const [shortcut, setShortcut] = useState(settings.global_shortcut);

  const steps = [
    "Welcome",
    "Hardware",
    "Permissions",
    "Voice & Shortcut",
    "Ready",
  ];

  const finish = async () => {
    await onComplete({
      ...settings,
      global_shortcut: shortcut,
      onboarding_completed: true,
    });
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/70 backdrop-blur-sm flex items-center justify-center p-6">
      <div className="w-full max-w-lg rounded-3xl bg-[var(--nn-surface)] border border-[var(--nn-border)] p-6 shadow-2xl space-y-5">
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Sparkles className="w-4 h-4 text-[#8B8CF8]" />
            <span className="text-[12px] font-medium text-[var(--nn-text-muted)]">
              Step {step + 1} of {steps.length} · {steps[step]}
            </span>
          </div>
          <button
            type="button"
            onClick={finish}
            className="text-[12px] text-[var(--nn-text-muted)] hover:text-[var(--nn-text)] cursor-pointer"
          >
            Skip
          </button>
        </div>

        {step === 0 && (
          <div className="space-y-3">
            <h2 className="text-xl font-semibold text-[var(--nn-text)]">
              Welcome to NeuroNest
            </h2>
            <p className="text-[13px] text-[var(--nn-text-muted)] leading-relaxed">
              <strong>Your computer. Your AI. Your control.</strong> NeuroNest runs
              offline-first on your machine with no mandatory API keys, accounts, or
              cloud subscriptions. Model-free desktop commands work immediately.
            </p>
          </div>
        )}

        {step === 1 && (
          <div className="space-y-3">
            <div className="flex items-center gap-2 text-[var(--nn-text)] font-medium">
              <Cpu className="w-4 h-4 text-[#8B8CF8]" />
              <span>Detected Hardware</span>
            </div>
            {hardware ? (
              <div className="rounded-2xl bg-[var(--nn-bg)] border border-[var(--nn-border)] p-4 text-[12px] space-y-1.5">
                <div>CPU: {hardware.cpu_brand} ({hardware.cpu_cores} cores, {hardware.cpu_arch})</div>
                <div>RAM: {(hardware.total_ram_mb / 1024).toFixed(1)} GB total ({(hardware.available_ram_mb / 1024).toFixed(1)} GB free)</div>
                <div>GPU: {hardware.gpu_name ?? "Integrated / CPU fallback"}</div>
                <div>Disk free: {hardware.available_disk_gb} GB</div>
                <div className="pt-1 text-[var(--nn-success)] font-medium">
                  Recommended profile: {hardware.recommended_profile.toUpperCase()}
                  {hardware.recommended_model_id
                    ? ` · Suggested model: ${hardware.recommended_model_id}`
                    : " · Model-free mode"}
                </div>
              </div>
            ) : (
              <p className="text-[12px] text-[var(--nn-text-muted)]">Inspecting system…</p>
            )}
          </div>
        )}

        {step === 2 && (
          <div className="space-y-3">
            <div className="flex items-center gap-2 text-[var(--nn-text)] font-medium">
              <Shield className="w-4 h-4 text-[#8B8CF8]" />
              <span>Deny-by-Default Permissions</span>
            </div>
            <p className="text-[12px] text-[var(--nn-text-muted)]">
              Enable only the capabilities you want. You can revoke any permission at any time.
            </p>
            <div className="space-y-2 max-h-60 overflow-y-auto pr-1">
              {permissions.map((p) => (
                <label
                  key={p.capability}
                  className="flex items-center justify-between gap-3 p-2.5 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] cursor-pointer"
                >
                  <div>
                    <div className="text-[12px] font-medium text-[var(--nn-text)]">
                      {p.label}
                    </div>
                    <div className="text-[11px] text-[var(--nn-text-muted)]">
                      {p.description}
                    </div>
                  </div>
                  <input
                    type="checkbox"
                    checked={p.granted}
                    onChange={(e) => onSetPermission(p.capability, e.target.checked)}
                    className="accent-[#8B8CF8] w-4 h-4"
                  />
                </label>
              ))}
            </div>
          </div>
        )}

        {step === 3 && (
          <div className="space-y-4">
            <div className="flex items-center gap-2 text-[var(--nn-text)] font-medium">
              <Mic className="w-4 h-4 text-[#8B8CF8]" />
              <span>Voice & Global Shortcut</span>
            </div>
            <div className="space-y-2">
              <label className="text-[12px] text-[var(--nn-text-muted)] block">
                Global shortcut to summon the floating assistant
              </label>
              <input
                type="text"
                value={shortcut}
                onChange={(e) => setShortcut(e.target.value)}
                className="w-full px-3 py-2 rounded-xl bg-[var(--nn-bg)] border border-[var(--nn-border)] text-[13px] text-[var(--nn-text)]"
              />
            </div>
            <button
              type="button"
              onClick={onTestSpeaker}
              className="inline-flex items-center gap-2 px-3.5 py-2 rounded-xl bg-white/8 hover:bg-white/14 text-[12px] text-[var(--nn-text)] cursor-pointer"
            >
              <Volume2 className="w-4 h-4 text-[#8B8CF8]" />
              <span>Test offline speaker</span>
            </button>
          </div>
        )}

        {step === 4 && (
          <div className="space-y-3">
            <div className="flex items-center gap-2 text-[#34D399] font-medium">
              <Check className="w-4 h-4" />
              <span>NeuroNest is ready</span>
            </div>
            <p className="text-[13px] text-[var(--nn-text-muted)] leading-relaxed">
              The floating pill sits at the top of your screen. Press{" "}
              <kbd className="px-1.5 py-0.5 rounded bg-white/10 text-[11px]">
                {shortcut}
              </kbd>{" "}
              anytime, or press <strong>Escape twice</strong> to immediately stop
              any active automation.
            </p>
          </div>
        )}

        <div className="flex items-center justify-between pt-2">
          <button
            type="button"
            disabled={step === 0}
            onClick={() => setStep((s) => Math.max(0, s - 1))}
            className="px-3.5 py-1.5 rounded-xl text-[12px] text-[var(--nn-text-muted)] hover:text-[var(--nn-text)] disabled:opacity-30 cursor-pointer"
          >
            Back
          </button>
          {step < steps.length - 1 ? (
            <button
              type="button"
              onClick={() => setStep((s) => s + 1)}
              className="px-4 py-1.5 rounded-xl bg-[#8B8CF8] hover:bg-[#7A7BF0] text-white text-[12px] font-medium cursor-pointer"
            >
              Continue
            </button>
          ) : (
            <button
              type="button"
              onClick={finish}
              className="px-4 py-1.5 rounded-xl bg-[#34D399] hover:bg-[#2BC48A] text-[#0B1210] text-[12px] font-semibold cursor-pointer"
            >
              Start using NeuroNest
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
