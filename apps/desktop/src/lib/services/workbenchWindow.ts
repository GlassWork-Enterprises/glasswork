import { emitTo } from '@tauri-apps/api/event';
import { getAllWindows, getCurrentWindow, Window } from '@tauri-apps/api/window';
import { documentViews, prepareWindowMove, type WorkbenchView } from '@/components/workbench/windowMove';
import { confirmWorkbookClose } from '@/components/workbench/workbookSave';
import { detachedSessionId, WORKBENCH_WINDOW_PREFIX } from '@/lib/platform';
import { api } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { workbenchProjectKey, type WorkbenchSession } from '@/lib/workbench';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSurfaceSessionStore, type PendingArtifactCitationTarget, type PendingSpreadsheetCitationTarget } from '@/stores/surfaceSessionStore';
import { dockedTabIds, hasDetachedWorkbenchWindow, useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import { listWorkbenchSessions, workbenchRuntimeIdFor } from './workbenchService';
import { resumeWorkbenchRun } from './liveRuns';

// Session data and edits live in the host. Only transient view state travels
// between the two webviews, directly, without writing drafts to localStorage.
interface WindowView {
  id: string;
  draft: string;
  view?: WorkbenchView;
}

function snapshot(id: string): WindowView {
  return {
    id,
    draft: useSurfaceSessionStore.getState().composerDrafts[`workmate:${id}`] ?? '',
    view: documentViews.get(id),
  };
}

function restore({ id, draft, view }: WindowView) {
  const surface = useSurfaceSessionStore.getState();
  surface.setComposerDraft(`workmate:${id}`, draft);
  if (view) documentViews.set(id, view);
}

function activate(session: WorkbenchSession, reveal: boolean) {
  const surface = useSurfaceSessionStore.getState();
  const navigation = useNavigationStore.getState();
  surface.hydrateWorkbenchSessions([session]);
  const selection = documentViews.get(session.id)?.selection;
  if (reveal && selection) surface.setPendingSpreadsheetCitationTarget(selection);
  surface.setActiveWorkbenchMode(session.kind);
  surface.setActiveWorkbenchSession(navigation.activeProjectId.workroom, session.kind, session.id);
  if (reveal) navigation.setActiveTab('workbench');
}

function takeOut(id: string) {
  const tabs = useWorkbenchTabsStore.getState();
  if (tabs.detached.has(id)) return;
  const ids = dockedTabIds();
  const index = ids.indexOf(id);
  const neighborId = ids[index + 1] ?? ids[index - 1];
  tabs.setDetached(id, true);
  const surface = useSurfaceSessionStore.getState();
  const project = useNavigationStore.getState().activeProjectId.workroom;
  const mode = surface.activeWorkbenchMode;
  const visible = surface.activeWorkbenchSessionIds[workbenchProjectKey(project, mode)] === id;
  // Tabs can also have been opened under another project's active slot.
  useSurfaceSessionStore.setState({
    activeWorkbenchSessionIds: Object.fromEntries(
      Object.entries(surface.activeWorkbenchSessionIds).filter(([, active]) => active !== id)
    ),
  });
  if (!visible) return;
  const neighbor = surface.workbenchSessions[neighborId];
  if (neighbor) activate(neighbor, false);
  else surface.clearActiveWorkbenchSession(project, mode);
}

const opening = new Set<string>();

export async function detachWorkbenchTab(id: string) {
  if (opening.has(id) || detachedSessionId) return;
  opening.add(id);
  try {
    await prepareWindowMove(id);
    if (!useWorkbenchTabsStore.getState().tabIds.includes(id)) return;
    await api.workbenchOpenWindow({ sessionId: id });
    if (opening.has(id)) takeOut(id);
  } catch (error) {
    showError(error, 'Could not move tab to a new window', { force: true });
  } finally {
    opening.delete(id);
  }
}

interface WindowClosed {
  sessionId: string;
  returnToWorkbench: boolean;
  tabIndex?: number;
}

async function onWindowClosed({ sessionId: id, returnToWorkbench, tabIndex }: WindowClosed) {
  opening.delete(id);
  const tabs = useWorkbenchTabsStore.getState();
  if (!tabs.detached.has(id)) return;
  if (!returnToWorkbench) tabs.closeDetachedTab(id);
  let session = useSurfaceSessionStore.getState().workbenchSessions[id];
  try {
    // Re-read after the editor actually closed, including Save As and
    // version switches. A failed read must still give the tab back.
    const latest = (await listWorkbenchSessions({})).find((item) => item.id === id);
    if (latest) session = latest;
  } catch (error) {
    showError(error, 'Could not refresh the Workbench session', { force: true });
  }
  if (returnToWorkbench) {
    tabs.setDetached(id, false);
    // A button return keeps the reserved position. A drop uses the same
    // visible indices as a horizontal reorder, skipping other windows.
    if (tabIndex != null) tabs.moveTab(id, tabIndex);
  }
  if (session) {
    if (returnToWorkbench) activate(session, true);
    else useSurfaceSessionStore.getState().hydrateWorkbenchSessions([session]);
    void resumeWorkbenchRun(workbenchRuntimeIdFor(session)).catch(console.warn);
  }
}

export function focusDetachedTab(id: string): boolean {
  if (!useWorkbenchTabsStore.getState().detached.has(id)) return false;
  void api.workbenchOpenWindow({ sessionId: id }).catch((error) =>
    showError(error, 'Could not show the Workbench window', { force: true })
  );
  return true;
}

async function focusMain() {
  const target = await Window.getByLabel('main');
  if (!target) throw new Error('The window is no longer available.');
  await target.show();
  await target.unminimize();
  await target.setFocus();
}

/** A saved file or citation opened in Workmate belongs in its own tab. */
export async function openOnMain(id: string) {
  await focusMain();
  await emitTo('main', 'workbench:show-session', id);
}

type CitationTarget = PendingArtifactCitationTarget | PendingSpreadsheetCitationTarget;
export function revealCitation(target: CitationTarget) {
  const id = target.sessionId;
  const remote = useWorkbenchTabsStore.getState().detached.has(id)
    ? WORKBENCH_WINDOW_PREFIX + id
    : detachedSessionId && detachedSessionId !== id ? 'main' : null;
  if (remote) {
    void emitTo(remote, 'workbench:reveal', target).catch(console.warn);
  } else if ('cellRef' in target) {
    useSurfaceSessionStore.getState().setPendingSpreadsheetCitationTarget(target);
  } else {
    useSurfaceSessionStore.getState().setPendingArtifactCitationTarget(target);
  }
}

export function initEditorNavigation() {
  // Check for model, permission or project changes made in the other window.
  const refresh = () => {
    if (!hasDetachedWorkbenchWindow()) return;
    void useSettingsStore.getState().fetchSettings();
    if (detachedSessionId) void useProjectStore.getState().fetchProjects();
  };
  window.addEventListener('focus', refresh);
  const listening = getCurrentWindow().listen<CitationTarget>('workbench:reveal', ({ payload }) => {
    if (!detachedSessionId || payload.sessionId === detachedSessionId) revealCitation(payload);
  });
  const unsubscribe = useNavigationStore.subscribe((state) => {
    if (!detachedSessionId || !state.showSettings) return;
    state.setShowSettings(false);
    void emitTo('main', 'workbench:settings', state.settingsTab).then(focusMain).catch(console.warn);
  });
  return () => {
    window.removeEventListener('focus', refresh);
    unsubscribe();
    void listening.then((stop) => stop());
  };
}

/** Only the main shell owns the persisted strip and reacts to native destruction. */
export function initWorkbenchWindows() {
  if (!('__TAURI_INTERNALS__' in window)) return;
  const main = getCurrentWindow();
  const stopNavigation = initEditorNavigation();
  let stopped = false;
  const listeners = [
    main.listen<WindowClosed>('workbench:window-closed', ({ payload }) => {
      if (!stopped) void onWindowClosed(payload);
    }),
    main.listen<string>('workbench:request-view', ({ payload: id }) => {
      if (stopped) return;
      void emitTo(WORKBENCH_WINDOW_PREFIX + id, 'workbench:view', snapshot(id));
    }),
    main.listen<WindowView>('workbench:view', ({ payload }) => {
      if (!stopped && useWorkbenchTabsStore.getState().detached.has(payload.id)) restore(payload);
    }),
    main.listen<string>('workbench:settings', ({ payload }) => {
      if (!stopped) useNavigationStore.getState().setShowSettings(true, payload);
    }),
    main.listen<string>('workbench:show-session', ({ payload: id }) => {
      if (stopped || focusDetachedTab(id)) return;
      void listWorkbenchSessions({}).then((items) => {
        const session = items.find((item) => item.id === id);
        if (session && !stopped) activate(session, true);
      }).catch((error) => showError(error, 'Could not open the document', { force: true }));
    }),
  ];
  // A reload of the main webview can leave the native editors running.
  void Promise.all(listeners).then(() => getAllWindows()).then((windows) => {
    if (stopped) return;
    for (const { label } of windows) {
      if (label.startsWith(WORKBENCH_WINDOW_PREFIX)) takeOut(label.slice(WORKBENCH_WINDOW_PREFIX.length));
    }
  }).catch((error) => console.warn('Could not list Workbench windows', error));
  return () => {
    stopped = true;
    stopNavigation();
    for (const listener of listeners) void listener.then((stop) => stop());
  };
}

async function requestView(id: string) {
  const win = getCurrentWindow();
  let received!: () => void;
  const ready = new Promise<void>((resolve) => { received = resolve; });
  const stop = await win.listen<WindowView>('workbench:view', ({ payload }) => {
    if (payload.id !== id) return;
    restore(payload);
    received();
  });
  // The main webview may be reloading. The ledger is sufficient to open.
  const timer = window.setTimeout(received, 1500);
  try {
    await emitTo('main', 'workbench:request-view', id);
    await ready;
  } finally {
    window.clearTimeout(timer);
    stop();
  }
}

export async function loadDetachedSession(id: string) {
  const [items] = await Promise.all([listWorkbenchSessions({}), requestView(id)]);
  const session = items.find((item) => item.id === id);
  if (!session) throw new Error('This Workbench session is no longer available.');
  useNavigationStore.getState().setActiveProject('workroom', session.projectId ?? null);
  activate(session, true);
}

let closing = false;
export async function closeWorkbenchWindow(id: string, action: 'close' | 'return', tabIndex?: number) {
  if (closing) return;
  closing = true;
  const returnToWorkbench = action === 'return';
  try {
    await prepareWindowMove(id, returnToWorkbench ? 'move' : 'close');
    if (!returnToWorkbench && !(await confirmWorkbookClose(id))) {
      closing = false;
      return;
    }
    // A close during startup must leave the original view and draft intact.
    if (useSurfaceSessionStore.getState().workbenchSessions[id]) {
      await emitTo('main', 'workbench:view', snapshot(id));
    }
    await api.workbenchCloseWindow({ returnToWorkbench, tabIndex });
  } catch (error) {
    closing = false;
    showError(error, returnToWorkbench ? 'Could not return tab to Workbench' : 'Could not close the window', { force: true });
  }
}
