import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { ArrowDownLeft, FileText, Presentation, Table2 } from 'lucide-react';
import { InstantTitleTooltip } from '@/components/layout/InstantTitleTooltip';
import { WindowControls } from '@/components/layout/WindowControls';
import { useWorkbenchWindowDrag } from '@/components/layout/workbenchWindowDrag';
import { ModelSetupDialog } from '@/components/onboarding/ModelSetupDialog';
import { Toaster } from '@/components/ui/sonner-toaster';
import { isMacShell, isWindowsShell } from '@/lib/platform';
import { initWorkbenchRunListeners } from '@/lib/services/workbenchService';
import { initLiveRuns } from '@/lib/services/liveRuns';
import { closeWorkbenchWindow, initEditorNavigation, loadDetachedSession } from '@/lib/services/workbenchWindow';
import { cn } from '@/lib/utils';
import { useAgentStore } from '@/stores/agentStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { WorkbookSaveDialogs } from './WorkbookSaveDialogs';
import { WorkbenchSurface } from './WorkbenchSurface';
import { useWorkbookUnsavedMarks } from './useWorkbookUnsavedMarks';

/** One existing session. App-wide startup, navigation and background jobs
 * stay in the main webview even when that window is hidden. */
export default function WorkbenchWindow({ sessionId }: { sessionId: string }) {
  const [error, setError] = useState<string | null>(null);
  const { startDrag, dropHint } = useWorkbenchWindowDrag(sessionId);
  const session = useSurfaceSessionStore((state) => state.workbenchSessions[sessionId]);
  const unsaved = useWorkbookUnsavedMarks([sessionId])[sessionId];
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
      if (!stopped) void closeWorkbenchWindow(sessionId, 'close');
    });
    void Promise.all([
      listening,
      useSettingsStore.getState().fetchSettings(),
      useProjectStore.getState().fetchProjects(),
    ]).then(() => {
      if (!stopped) return loadDetachedSession(sessionId);
    }).catch((cause) => {
      if (!stopped) setError(String(cause));
    });
    return () => {
      stopped = true;
      void listening.then((unlisten) => unlisten()).catch(console.warn);
    };
  }, [sessionId]);

  const Icon = session?.kind === 'slides' ? Presentation : session?.kind === 'spreadsheet' ? Table2 : FileText;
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
        <Icon aria-hidden className="pointer-events-none h-4 w-4 shrink-0 text-primary" />
        <span data-tauri-drag-region title="Drag to the Workbench tab bar to return"
          className="min-w-0 truncate text-sm font-medium">{title ?? 'Workbench'}</span>
        {unsaved && <span aria-label="Unsaved changes" role="img" className="pointer-events-none h-1.5 w-1.5 shrink-0 rounded-full bg-foreground-secondary" />}
        {dropHint && (
          <span role="status" className="pointer-events-none max-w-[45%] shrink-0 truncate text-xs text-primary">
            {dropHint}
          </span>
        )}
        <button type="button" data-no-window-drag="true" className="ml-auto flex shrink-0 items-center gap-1.5 rounded-md px-2 py-1.5 text-xs text-foreground-secondary hover:bg-background-hover hover:text-foreground"
          onClick={() => void closeWorkbenchWindow(sessionId, 'return')}>
          <ArrowDownLeft aria-hidden className="h-4 w-4" />
          Return to Workbench
        </button>
        <WindowControls />
      </header>
      <main className="min-h-0 flex-1 overflow-hidden">
        {error ? <div className="p-5 text-sm text-destructive" role="alert">Could not open this tab. {error}</div>
          : session ? <WorkbenchSurface /> : <div className="p-5 text-sm text-foreground-secondary" role="status">Opening document…</div>}
      </main>
      <WorkbookSaveDialogs />
      <ModelSetupDialog />
      <InstantTitleTooltip />
      <Toaster />
    </div>
  );
}
