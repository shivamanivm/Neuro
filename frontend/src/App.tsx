import React, { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Mic, MicOff, Square } from "lucide-react";
import { FloatingPill } from "./assistant/FloatingPill";
import { OnboardingModal } from "./components/OnboardingModal";
import { Sidebar, type NavSection } from "./components/Sidebar";
import { useNeuroNest } from "./hooks/useNeuroNest";
import { ActivityPage } from "./pages/ActivityPage";
import { HomePage } from "./pages/HomePage";
import { ModelsPage } from "./pages/ModelsPage";
import { PerformancePage } from "./pages/PerformancePage";
import { PermissionsPage } from "./pages/PermissionsPage";
import { SettingsPage } from "./pages/SettingsPage";

export const App: React.FC = () => {
  const [section, setSection] = useState<NavSection>("home");

  const isAssistantWindow =
    window.location.hash === "#assistant" ||
    window.location.search.includes("view=assistant");

  const nn = useNeuroNest(isAssistantWindow, section === "performance");

  // Apply Dark / Light / High Contrast + Large Targets theme classes globally (F36, A2)
  useEffect(() => {
    const theme = nn.settings?.theme ?? "dark";
    const highContrast = nn.settings?.high_contrast ?? false;
    const largeTargets = nn.settings?.large_targets ?? false;
    document.documentElement.classList.toggle("light", !highContrast && theme === "light");
    document.documentElement.classList.toggle("dark", !highContrast && theme !== "light");
    document.documentElement.classList.toggle("high-contrast", highContrast);
    document.documentElement.classList.toggle("large-targets", largeTargets);
  }, [nn.settings?.theme, nn.settings?.high_contrast, nn.settings?.large_targets]);

  useEffect(() => {
    const unlisten = listen<string>("neuronest://navigate", (ev) => {
      const target = ev.payload as NavSection;
      if (
        ["home", "activity", "models", "permissions", "performance", "settings"].includes(
          target
        )
      ) {
        setSection(target);
      }
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  if (isAssistantWindow) {
    return (
      <FloatingPill
        status={nn.status}
        audioLevel={nn.audioLevel}
        observationPaused={nn.settings?.observation_paused ?? false}
        stablePanelMode={nn.settings?.stable_panel_mode ?? false}
        switchScanEnabled={nn.settings?.switch_scan_enabled ?? false}
        scanIntervalMs={nn.settings?.scan_interval_ms ?? 1500}
        voiceLanguage={nn.settings?.voice_language ?? "auto"}
        onVoiceLanguageChange={nn.setVoiceLanguage}
        onSubmit={nn.submitInstruction}
        onSteer={nn.steerInstruction}
        onModeChange={nn.setMode}
        onStop={nn.emergencyStop}
        onPause={nn.pauseTask}
        onResume={nn.resumeTask}
        onConfirm={nn.respondConfirmation}
        onRenewConfirmation={nn.renewConfirmation}
        onToggleObservationPause={nn.toggleObservationPause}
        onStartVoice={nn.startVoice}
        onStopVoice={nn.stopVoice}
        onStopSpeaking={nn.stopSpeaking}
        onOpenMain={nn.openMainWindow}
        onOpenModels={() => nn.openMainSection("models")}
        onDock={nn.dockAssistant}
        onHideBar={nn.hideAssistant}
        onQuit={nn.quitApp}
      />
    );
  }

  return (
    <div className="h-screen w-screen flex bg-[var(--nn-bg)] text-[var(--nn-text)] overflow-hidden">
      <Sidebar
        active={section}
        onSelect={setSection}
        onQuit={nn.quitApp}
        loadedModel={nn.status.loaded_model}
        state={nn.status.state}
      />
      <div className="flex-1 flex flex-col min-w-0 overflow-hidden">
        <main className="flex-1 overflow-y-auto p-7" tabIndex={0}>
          <div className="max-w-3xl mx-auto">
            {section === "home" && (
              <HomePage
                status={nn.status}
                hardware={nn.hardware}
                nvidiaConfig={nn.nvidiaConfig}
                tasks={nn.tasks}
                checkpoints={nn.checkpoints}
                onRunExample={nn.submitInstruction}
                onModeChange={nn.setMode}
                onResumeCheckpoint={nn.resumeCheckpoint}
                onDismissCheckpoint={nn.dismissCheckpoint}
              />
            )}
            {section === "activity" && (
              <ActivityPage tasks={nn.tasks} onUndo={nn.undoTask} />
            )}
            {section === "models" && (
              <ModelsPage
                models={nn.models}
                runtime={nn.runtime}
                nvidiaConfig={nn.nvidiaConfig}
                hardware={nn.hardware}
                onDownload={nn.downloadModel}
                onCancelDownload={nn.cancelModelDownload}
                onDelete={nn.deleteModel}
                onLoad={nn.loadModel}
                onUnload={nn.unloadModel}
                onRefreshModels={nn.refreshModels}
                onInstallRuntime={nn.installRuntime}
                onCancelRuntimeInstall={nn.cancelRuntimeInstall}
                onCheckHealth={nn.checkRuntimeHealth}
                onSaveNvidiaKey={nn.saveNvidiaApiKey}
                onClearNvidiaKey={nn.clearNvidiaApiKey}
                onUpdateNvidiaSettings={nn.updateNvidiaSettings}
                onTestNvidiaConnection={nn.testNvidiaConnection}
                onRefreshNvidiaModels={nn.refreshNvidiaModels}
              />
            )}
            {section === "permissions" && (
              <PermissionsPage
                permissions={nn.permissions}
                onToggle={nn.setPermission}
              />
            )}
            {section === "performance" && (
              <PerformancePage hardware={nn.hardware} metrics={nn.metrics} />
            )}
            {section === "settings" && nn.settings && (
              <SettingsPage
                settings={nn.settings}
                audioDevices={nn.audioDevices}
                memories={nn.memories}
                onSave={nn.updateSettings}
                onClearData={nn.clearLocalData}
                onTestSpeaker={nn.testSpeaker}
                onDiagnoseMicrophone={nn.diagnoseMicrophone}
                onDeleteMemory={nn.deleteMemory}
                onClearMemories={nn.clearMemories}
              />
            )}
          </div>
        </main>

        {/* Bottom 1-2 line Live Task Summary Bar */}
        <footer
          aria-label="Live task summary"
          role="status"
          aria-live="polite"
          className="shrink-0 border-t border-[var(--nn-border)] bg-[var(--nn-surface)]/95 px-6 py-2.5 flex items-center justify-between gap-4"
        >
          <div className="min-w-0 flex-1 space-y-0.5 text-[12px] leading-snug">
            <div className="flex items-center gap-2 min-w-0">
              <span
                className={`w-2 h-2 rounded-full shrink-0 ${
                  nn.status.state === "executing" ||
                  nn.status.state === "thinking" ||
                  nn.status.state === "planning"
                    ? "bg-[var(--nn-success)] animate-pulse"
                    : nn.status.state === "listening" || nn.status.state === "transcribing"
                    ? "bg-[var(--nn-accent)] animate-pulse"
                    : nn.status.state === "error" ||
                      nn.status.state === "local_ai_unavailable" ||
                      nn.status.state === "cloud_ai_unavailable"
                    ? "bg-[var(--nn-danger)]"
                    : "bg-[var(--nn-accent)]"
                }`}
                aria-hidden="true"
              />
              <span className="font-semibold text-[var(--nn-text)] shrink-0">Task:</span>
              <span
                className="text-[var(--nn-text)] truncate"
                title={nn.status.current_task_summary || "No active task"}
              >
                {nn.status.current_task_summary || "No active task — ready for your command"}
              </span>
              {(nn.status.live_queue_count ?? 0) > 0 && (
                <span className="px-1.5 py-0.5 rounded-full text-[10px] font-semibold bg-sky-500/20 text-sky-300 shrink-0">
                  +{nn.status.live_queue_count} queued
                </span>
              )}
            </div>
            <div className="flex items-center gap-2 min-w-0 pl-4">
              <span className="font-medium text-[var(--nn-accent)] shrink-0">Action:</span>
              <span
                className="text-[var(--nn-text-muted)] truncate"
                title={nn.status.current_action_summary || nn.status.status_message}
              >
                {nn.status.partial_transcript?.trim()
                  ? `Hearing: “${nn.status.partial_transcript.trim()}”`
                  : nn.status.current_action_summary || nn.status.status_message || "Ready"}
              </span>
            </div>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={() => (nn.status.mic_active ? nn.stopVoice() : nn.startVoice())}
              className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full text-[12px] font-medium transition-colors cursor-pointer ${
                nn.status.mic_active
                  ? "bg-rose-500/20 text-rose-300 border border-rose-400/40"
                  : "bg-white/10 hover:bg-white/18 text-[var(--nn-text)]"
              }`}
              title="Always-On Live Voice (English / हिन्दी / తెలుగు / ಕನ್ನಡ)"
            >
              {nn.status.mic_active ? (
                <Mic className="w-3.5 h-3.5 animate-pulse" aria-hidden="true" />
              ) : (
                <MicOff className="w-3.5 h-3.5" aria-hidden="true" />
              )}
              <span>
                {nn.status.continuous_listening_active && nn.status.mic_active
                  ? "Live ON"
                  : nn.status.mic_active
                  ? "Listening…"
                  : "Voice Mode"}
              </span>
            </button>
            {(nn.status.state === "executing" ||
              nn.status.state === "thinking" ||
              nn.status.state === "planning" ||
              nn.status.state === "recovering" ||
              nn.status.state === "transcribing" ||
              nn.status.state === "waiting_confirmation" ||
              nn.status.state === "waiting_answer" ||
              nn.status.state === "waiting_for_app" ||
              nn.status.state === "paused" ||
              nn.status.state === "speaking" ||
              nn.status.state === "model_loading" ||
              nn.status.state === "model_downloading" ||
              nn.status.state === "listening") && (
              <button
                type="button"
                onClick={nn.emergencyStop}
                className="inline-flex items-center gap-1 px-3 py-1.5 rounded-full text-[12px] font-semibold bg-[var(--nn-danger)]/20 hover:bg-[var(--nn-danger)]/35 text-[var(--nn-danger)] cursor-pointer"
              >
                <Square className="w-3 h-3 fill-current" aria-hidden="true" />
                <span>Stop</span>
              </button>
            )}
          </div>
        </footer>
      </div>

      {nn.settings && !nn.settings.onboarding_completed && (
        <OnboardingModal
          hardware={nn.hardware}
          permissions={nn.permissions}
          settings={nn.settings}
          onSetPermission={nn.setPermission}
          onTestSpeaker={nn.testSpeaker}
          onComplete={nn.updateSettings}
        />
      )}
    </div>
  );
};

export default App;
