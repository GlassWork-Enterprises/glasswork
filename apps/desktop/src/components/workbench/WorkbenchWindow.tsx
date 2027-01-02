import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { ArrowDownLeft, GripVertical } from 'lucide-react';
import { InstantTitleTooltip } from '@/components/layout/InstantTitleTooltip';
import { WindowControls } from '@/components/layout/WindowControls';
import { WorkbenchTabStrip } from '@/components/layout/WorkbenchTabStrip';
import { useWorkbenchWindowDrag } from '@/components/layout/workbenchWindowDrag';
import { ModelSetupDialog } from '@/components/onboarding/ModelSetupDialog';
import { Toaster } from '@/components/ui/sonner-toaster';
import { isMacShell, isWindowsShell } from '@/lib/platform';
import { initWorkbenchRunListeners } from '@/lib/services/workbenchService';
import { initLiveRuns } from '@/lib/services/liveRuns';
import { closeWorkbenchWindow, initEditorNavigation, loadDetachedSession } from '@/lib/services/workbenchWindow';
import { cn } from '@/lib/utils';
import { workbenchProjectKey } from '@/lib/workbench';
import { useAgentStore } from '@/stores/agentStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { WorkbenchSurface } from './WorkbenchSurface';

/** Each native editor has its own strip and active document. The window
 * label stays stable when the first tab moves elsewhere. */
export default function WorkbenchWindow({ windowId }: { windowId: string }) {
  const [error, setError] = useState<string | null>(null);
  const project = useNavigationStore((state) => state.activeProjectId.workroom);
  const sessionId = useSurfaceSessionStore((state) =>
    state.activeWorkbenchSessionIds[workbenchProjectKey(project, state.activeWorkbenchMode)]);
  const { startDrag, dropHint } = useWorkbenchWindowDrag(sessionId ?? windowId);
  const session = useSurfaceSessionStore((state) => sessionId ? state.workbenchSessions[sessionId] : undefined);
  const title = session?.title;
  useEffect(() => {
    if (title) void getCurrentWindow().setTitle(title).catch(console.warn);
  }, [title]);

  useEffect(() => useAgentStore.getState().initListeners(), []);
  useEffect(() => initEditorNavigation(), []);
  useEffect(() => initWorkbenchRunListeners(), []);
  useEffect(() => initLiveRuns({ observeOnly: true }), []);
  useEffect(() => {
    let stopped = false;
    const listening = getCurrentWindow().onCloseRequested((event) => {
      event.preventDefault();
      if (!stopped) void closeWorkbenchWindow(windowId, 'close-all');
    });
    void Promise.all([
      listening,
      useSettingsStore.getState().fetchSettings(),
      useProjectStore.getState().fetchProjects(),
    ]).then(() => {
      if (!stopped) return loadDetachedSession(windowId);
    }).catch((cause) => {
      if (!stopped) setError(String(cause));
    });
    return () => {
      stopped = true;
      void listening.then((unlisten) => unlisten()).catch(console.warn);
    };
  }, [windowId]);

  return (
    <div className="flex h-screen flex-col overflow-hidden bg-background text-foreground">
      <header
        data-tauri-drag-region
        onMouseDown={startDrag}
        className={cn(
          'flex h-12 shrink-0 select-none items-center gap-2 border-b',
          dropHint ? 'border-primary bg-primary/10' : 'border-border',
          isMacShell ? 'pl-[84px]' : 'pl-4',
          !isWindowsShell && 'pr-3'
        )}
      >
        <WorkbenchTabStrip className="min-w-0 flex-1 self-stretch" />
        <div data-tauri-drag-region title="Drag to move window" className="flex w-8 shrink-0 cursor-grab items-center justify-center self-stretch">
          <GripVertical aria-hidden className="pointer-events-none h-4 w-4 text-foreground-muted" />
        </div>
        {dropHint && (
          <span role="status" className="pointer-events-none max-w-[45%] shrink-0 truncate text-xs text-primary">
            {dropHint}
          </span>
        )}
        <button type="button" data-no-window-drag="true" className="ml-auto flex shrink-0 items-center gap-1.5 rounded-md px-2 py-1.5 text-xs text-foreground-secondary hover:bg-background-hover hover:text-foreground"
          disabled={!session} onClick={() => void closeWorkbenchWindow(sessionId, 'return')}>
          <ArrowDownLeft aria-hidden className="h-4 w-4" />
          Return to Workbench
        </button>
        <WindowControls />
      </header>
      <main className="min-h-0 flex-1 overflow-hidden">
        {error ? <div className="p-5 text-sm text-destructive" role="alert">Could not open this tab. {error}</div>
          : session ? <WorkbenchSurface /> : <div className="p-5 text-sm text-foreground-secondary" role="status">Opening document…</div>}
      </main>
      <ModelSetupDialog />
      <InstantTitleTooltip />
      <Toaster />
    </div>
  );
}
