import { lazy, Suspense, useCallback, useEffect, useState } from 'react';
import { MainLayout } from './components/layout/MainLayout';
import { Toaster } from './components/ui/sonner-toaster';
import { ErrorBoundary } from './components/ErrorBoundary';
import { LoadingScreen } from './components/LoadingScreen';
import { ChatGptWelcomeDialog } from './components/chatgpt/ChatGptWelcomeDialog';
import { FirstRunScreen } from './components/onboarding/FirstRunScreen';
import { ModelSetupDialog } from './components/onboarding/ModelSetupDialog';
import { SettingsOverlay } from './components/settings/SettingsOverlay';
import { InstantTitleTooltip } from './components/layout/InstantTitleTooltip';
import { useNavigationStore } from './stores/navigationStore';
import { usePtyStatusMonitor } from './hooks/usePtyStatusMonitor';
import { useChartRendererDownload } from './hooks/useChartRendererDownload';
import { initRoutineListener } from '@/lib/services/routineFireService';
import { initGeneralChatRunListeners } from '@/lib/services/generalChatService';
import { initWorkbenchRunListeners } from '@/lib/services/workbenchService';
import { useWorkroomAgentLifecycle } from '@/hooks/useWorkroomAgentLifecycle';
import { useAgentStore } from './stores/agentStore';
import { registerPermanentDeepLinkListener } from './lib/cloudSignIn';
import { useGrStore } from './stores/grStore';
import { useSettingsStore } from './stores/settingsStore';
import { useSurfaceSessionStore } from './stores/surfaceSessionStore';
import { workroomComposerKey } from './stores/sessionStore';
import { needsFirstRun } from './lib/firstRun';
import { runSmokeIpcChainIfRequested } from './lib/smokeIpc';
import { showLastSessionCrashNotice } from './lib/crashReports';
import { showLeftOverProgramsNotice } from './lib/leftOverPrograms';
import { initWaitingThreadListener } from './lib/waitingThread';
import { initLiveRuns } from '@/lib/services/liveRuns';
import { restoreUnsent } from '@/lib/unsentAfterUpdate';
import { showError } from '@/lib/toast';
import { detachedWindowId } from '@/lib/platform';
import { initWorkbenchWindows } from '@/lib/services/workbenchWindow';

const WorkbenchWindow = lazy(() => import('./components/workbench/WorkbenchWindow'));

function AppContent() {
  const { initialized, initialize } = useNavigationStore();
  const [firstRun, setFirstRun] = useState<'checking' | 'show' | 'done'>('checking');

  usePtyStatusMonitor();
  useChartRendererDownload();

  const initAgentListeners = useAgentStore((s) => s.initListeners);
  const initIngestionListeners = useGrStore((s) => s.initIngestionListeners);
  const startTextSourceJob = useGrStore((s) => s.startTextSourceJob);
  const fetchSettings = useSettingsStore((s) => s.fetchSettings);
  const setActiveProject = useNavigationStore((s) => s.setActiveProject);
  const setActiveTab = useNavigationStore((s) => s.setActiveTab);
  const setShowSettings = useNavigationStore((s) => s.setShowSettings);
  const showSettings = useNavigationStore((s) => s.showSettings);
  const setRunMode = useSurfaceSessionStore((s) => s.setRunMode);
  const engageGroundedResearch = useCallback((projectId: string) => {
    setRunMode(workroomComposerKey(projectId), 'grounded_research');
  }, [setRunMode]);

  useEffect(() => {
    if (!initialized) {
      initialize();
    }
  }, [initialized, initialize]);

  useEffect(() => {
    let cancelled = false;
    // One settings fetch serves the app and the first-run gate, which may
    // save a new default over those settings.
    void needsFirstRun(fetchSettings())
      // Never trap the app behind its own gate.
      .catch(() => false)
      .then((show) => {
        if (!cancelled) setFirstRun(show ? 'show' : 'done');
      });
    return () => {
      cancelled = true;
    };
  }, [fetchSettings]);

  useEffect(() => {
    const cleanup = initAgentListeners();
    return cleanup;
  }, [initAgentListeners]);

  // The first-run screen's privacy link opens all of Settings. Back from it,
  // a model set up there answers the screen.
  const settingsOverFirstRun = firstRun === 'show' && showSettings;
  useEffect(() => {
    if (!settingsOverFirstRun) return;
    return () => {
      void needsFirstRun(Promise.resolve())
        .catch(() => true)
        .then((show) => {
          if (!show) setFirstRun('done');
        });
    };
  }, [settingsOverFirstRun]);

  useEffect(() => initGeneralChatRunListeners(), []);
  useEffect(() => initWorkbenchRunListeners(), []);
  useEffect(() => initWorkbenchWindows(), []);
  useEffect(() => initWaitingThreadListener(), []);
  useWorkroomAgentLifecycle();
  // After every listener above: they carry and finish what this restores.
  useEffect(() => initLiveRuns(), []);

  // Packaged-smoke real-IPC round-trip; a no-op unless CI launched the
  // app with GLASSWORK_SMOKE_IPC=1 (scripts/windows-package-smoke.ps1).
  useEffect(() => void runSmokeIpcChainIfRequested(), []);

  // Routines fire through the normal Workroom run path; the listener
  // lives for the app's lifetime, like the agent event listeners.
  useEffect(() => {
    const cleanup = initRoutineListener();
    return cleanup;
  }, []);

  useEffect(() => {
    const cleanup = initIngestionListeners();
    return cleanup;
  }, [initIngestionListeners]);

  useEffect(() => {
    let cleanup: (() => void) | null = null;
    registerPermanentDeepLinkListener(
      () => {},
      () => {},
      (payload) => {
        setActiveProject('workroom', payload.projectId);
        engageGroundedResearch(payload.projectId);
        setActiveTab('workroom');
        void startTextSourceJob(
          payload.projectId,
          payload.title,
          [payload.url, payload.content].filter(Boolean).join('\n\n')
        );
      }
    )
      .then((unlisten) => {
        cleanup = unlisten;
      })
      .catch(() => {});
    return () => {
      cleanup?.();
    };
  }, [engageGroundedResearch, setActiveProject, setActiveTab, startTextSourceJob]);

  // Once the Toaster below is mounted: a toast raised before it is lost.
  const mainLayoutShown = initialized && firstRun === 'done';
  useEffect(() => {
    if (!mainLayoutShown) return;
    void restoreUnsent().catch((error) =>
      showError(error, 'Could not bring back unsent messages', { force: true })
    );
    void showLastSessionCrashNotice();
    void showLeftOverProgramsNotice();
  }, [mainLayoutShown]);

  if (!initialized || firstRun === 'checking') {
    return <LoadingScreen />;
  }

  if (firstRun === 'show') {
    return (
      <>
        <FirstRunScreen
          onDone={(next) => {
            setActiveTab('workroom');
            if (next !== 'workroom') setShowSettings(true, next);
            setFirstRun('done');
          }}
        />
        <SettingsOverlay />
        <Toaster />
      </>
    );
  }

  return (
    <div className="h-screen w-screen overflow-hidden bg-background text-foreground">
      <MainLayout />
      <ModelSetupDialog />
      <ChatGptWelcomeDialog />
      <InstantTitleTooltip />
      <Toaster />
    </div>
  );
}

function App() {
  return (
    <ErrorBoundary>
      {detachedWindowId ? (
        <Suspense fallback={<LoadingScreen />}>
          <WorkbenchWindow windowId={detachedWindowId} />
        </Suspense>
      ) : <AppContent />}
    </ErrorBoundary>
  );
}

export default App;
