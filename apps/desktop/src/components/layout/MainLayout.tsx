import { Suspense, lazy, useEffect } from 'react';
import { TopTabs } from './TopTabs';
import { UpdateRelaunchDialog } from './UpdateRelaunchDialog';
import { GeneralChatPopup } from '@/components/chat/GeneralChatPopup';
import { SettingsPanel } from '../settings/SettingsPanel';
import { mod } from '@/lib/keyboard';
import { normalizeSurfaceId } from '@/lib/surfaces';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useProjectStore } from '@/stores/projectStore';

// Surfaces are lazy so a session only parses the surface it visits;
// vite.config.ts's manualChunks comment depends on this boundary staying
// at the panel switch (Rollup auto-chunks each lazy import).
const WorkbenchSurface = lazy(() =>
  import('@/components/workbench').then((m) => ({ default: m.WorkbenchSurface }))
);
const WorkroomSurface = lazy(() =>
  import('@/components/workroom').then((m) => ({ default: m.WorkroomSurface }))
);

/** Holds the surface's place while its code loads. */
function SurfaceSkeleton() {
  return (
    <div role="status" aria-label="Loading" className="flex h-full gap-4 p-4">
      <div className="h-full w-60 animate-pulse rounded-lg bg-background-secondary motion-reduce:animate-none" />
      <div className="h-full flex-1 animate-pulse rounded-lg bg-background-secondary motion-reduce:animate-none" />
    </div>
  );
}

export function MainLayout() {
  const {
    activeTab,
    showSettings,
    settingsTab,
    setShowSettings,
  } = useNavigationStore();
  const { fetchSessions } = useSessionStore();
  const settings = useSettingsStore((state) => state.settings);
  const { fetchSettings } = useSettingsStore();
  const { fetchProjects } = useProjectStore();
  const currentSurface = normalizeSurfaceId(activeTab, settings);

  useEffect(() => {
    fetchSessions();
    fetchSettings();
    fetchProjects();
  }, [fetchSessions, fetchSettings, fetchProjects]);

  // While the Settings modal is open, mod+A outside a text field is a
  // deliberate no-op. Surface handlers below the overlay stand down when a
  // modal dialog is present (SpreadsheetGrid's window-level select-all
  // fallback bails on [aria-modal="true"]), so without this guard the
  // webview's NATIVE select-all runs and highlights the entire app behind
  // the dialog. Suppression is a property of the modal, not of any one
  // surface — Settings opens over Workroom too — so it lives here with the
  // modal markup. It must be a window listener, not onKeyDown on the dialog
  // container: the common repro parks focus on document.body (the opener
  // unmounted or blurred), and body keydowns never bubble through the
  // dialog subtree. Text fields (the API-key inputs) keep the native
  // per-field select-all; range-selecting the dialog contents is
  // deliberately not attempted.
  useEffect(() => {
    if (!showSettings) return;
    const suppressSelectAll = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (!mod(event) || event.shiftKey || event.key.toLowerCase() !== 'a') return;
      const target = event.target instanceof Element ? event.target : null;
      if (target?.closest('textarea,input,[contenteditable="true"]')) return;
      event.preventDefault();
    };
    window.addEventListener('keydown', suppressSelectAll);
    return () => window.removeEventListener('keydown', suppressSelectAll);
  }, [showSettings]);

  return (
    // The single window wash lives here. Panels below add their own thin
    // tints; nothing else paints a full-bleed background (glass rule).
    <div className="flex h-screen flex-col bg-background">
      {/* Top Bar */}
      <TopTabs />

      {/* Main Content Area */}
      <div className="relative flex flex-1 overflow-hidden">
        <main className="flex-1 overflow-hidden transition-all duration-200">
          <Suspense fallback={<SurfaceSkeleton />}>
            {currentSurface === 'workbench' ? <WorkbenchSurface /> : <WorkroomSurface />}
          </Suspense>
        </main>
        <GeneralChatPopup />
      </div>
      <UpdateRelaunchDialog />

      {/* Settings Overlay. The dialog role is load-bearing beyond a11y: the
          Workbench surface stays mounted beneath this overlay, its
          window-level select-all fallback (SpreadsheetGrid) leaves targets
          inside [role="dialog"] alone, and the modal guard above owns
          mod+A while aria-modal is up. */}
      {showSettings && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center"
          role="dialog"
          aria-modal="true"
          aria-label="Settings"
        >
          <div
            className="absolute inset-0 bg-solid-base/80"
            onClick={() => setShowSettings(false)}
          />
          <div className="relative z-10 h-[85vh] w-[90vw] max-w-6xl overflow-hidden rounded-lg border border-border bg-popover shadow-2xl">
            <SettingsPanel
              onClose={() => setShowSettings(false)}
              defaultTab={settingsTab ?? undefined}
            />
          </div>
        </div>
      )}
    </div>
  );
}
