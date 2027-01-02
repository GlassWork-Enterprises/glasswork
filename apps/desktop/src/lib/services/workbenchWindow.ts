import { emitTo } from '@tauri-apps/api/event';
import { getAllWindows, getCurrentWindow, Window } from '@tauri-apps/api/window';
import { documentViews, prepareWindowMove } from '@/components/workbench/windowMove';
import { confirmWorkbookClose } from '@/components/workbench/workbookSave';
import type { WorkbenchCloseRequest } from '@/lib/ipc/artifacts';
import { detachedWindowId, WORKBENCH_WINDOW_PREFIX } from '@/lib/platform';
import { api } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { workbenchProjectKey, type WorkbenchSession } from '@/lib/workbench';
import { computeWorkbenchTabGroups } from '@/lib/workbenchTabGroups';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSurfaceSessionStore, type PendingArtifactCitationTarget, type PendingSpreadsheetCitationTarget } from '@/stores/surfaceSessionStore';
import { dockedTabIds, hasDetachedWorkbenchWindow, useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import { listWorkbenchSessions, workbenchRuntimeIdFor } from './workbenchService';
import { resumeWorkbenchRun } from './liveRuns';
import { listenForTabTransfers, sendTabTransfer, type TabTransfer, type WindowView } from './workbenchTabTransfer';

const tabs = useWorkbenchTabsStore.getState;
const surfaceState = useSurfaceSessionStore.getState;
const labelFor = (windowId: string) => WORKBENCH_WINDOW_PREFIX + windowId;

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
  if (detachedWindowId) navigation.setActiveProject('workroom', session.projectId ?? null);
  surface.hydrateWorkbenchSessions([session]);
  const selection = documentViews.get(session.id)?.selection;
  if (reveal && selection) surface.setPendingSpreadsheetCitationTarget(selection);
  surface.setActiveWorkbenchMode(session.kind);
  surface.setActiveWorkbenchSession(useNavigationStore.getState().activeProjectId.workroom, session.kind, session.id);
  if (reveal) navigation.setActiveTab('workbench');
}

function takeOut(id: string, windowId: string) {
  if (tabs().detached.has(id)) {
    tabs().setDetached(id, windowId);
    return;
  }
  const ids = dockedTabIds();
  const index = ids.indexOf(id);
  const neighborId = ids[index + 1] ?? ids[index - 1];
  tabs().setDetached(id, windowId);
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

// A window can outlive its first tab. Never reuse its label when that
// document is torn off again while other tabs still live there.
const opening = new Map<string, string>();
function members(windowId: string) {
  return tabs().tabIds.filter((id) => tabs().detached.get(id) === windowId);
}

async function createEditor(id: string) {
  const windowId = members(id).length ? crypto.randomUUID() : id;
  opening.set(windowId, id);
  try {
    await api.workbenchOpenWindow({ sessionId: id, windowId: windowId === id ? undefined : windowId });
    if (opening.has(windowId)) takeOut(id, windowId);
  } finally {
    opening.delete(windowId);
  }
}

interface WindowClosed extends WorkbenchCloseRequest {
  sessionId: string;
}

async function finishTabs(ids: string[], returnToWorkbench: boolean, tabIndex?: number, selected = ids[0]) {
  if (!ids.length) return;
  if (!returnToWorkbench) for (const id of ids) tabs().closeDetachedTab(id);
  try {
    const latest = await listWorkbenchSessions({});
    surfaceState().hydrateWorkbenchSessions(latest.filter((item) => ids.includes(item.id)));
  } catch (error) {
    showError(error, 'Could not refresh the Workbench session', { force: true });
  }
  if (returnToWorkbench) {
    tabs().returnTabs(ids, tabIndex);
    const session = surfaceState().workbenchSessions[selected];
    if (session) activate(session, true);
  }
  for (const id of ids) {
    const session = surfaceState().workbenchSessions[id];
    if (session) void resumeWorkbenchRun(workbenchRuntimeIdFor(session)).catch(console.warn);
  }
}

function onWindowClosed({ sessionId: windowId, returnToWorkbench, tabIndex, group }: WindowClosed) {
  opening.delete(windowId);
  const owned = members(windowId);
  // The closing window supplies order and selection. Only main knows
  // membership, so a stale order must never claim a different window's tabs.
  if (returnToWorkbench && group && group.tabIds.length === owned.length &&
      owned.every((id) => group.tabIds.includes(id)) && owned.includes(group.activeTabId)) {
    return finishTabs(group.tabIds, true, tabIndex, group.activeTabId);
  }
  return finishTabs(owned, returnToWorkbench, tabIndex);
}

export function focusDetachedTab(id: string): boolean {
  if (detachedWindowId && tabs().tabIds.includes(id) && activeId() !== id) {
    void selectDetachedTab(id);
    return true;
  }
  const windowId = tabs().detached.get(id);
  if (!windowId) return false;
  // The native show path also restores minimized windows. A separate
  // selection tells the editor which of its tabs to surface.
  void api.workbenchOpenWindow({ sessionId: id, windowId })
    .then(() => emitTo(labelFor(windowId), 'workbench:select', id))
    .catch((error) => showError(error, 'Could not show the Workbench window', { force: true }));
  return true;
}

async function focusWindow(label: string) {
  const target = await Window.getByLabel(label);
  if (!target) throw new Error('The window is no longer available.');
  await target.show();
  await target.unminimize();
  await target.setFocus();
}

/** A saved file or citation opened in Workmate belongs in its own tab. */
export async function openOnMain(id: string) {
  await focusWindow('main');
  await emitTo('main', 'workbench:show-session', id);
}

type CitationTarget = PendingArtifactCitationTarget | PendingSpreadsheetCitationTarget;
export function revealCitation(target: CitationTarget) {
  const id = target.sessionId;
  const windowId = tabs().detached.get(id);
  const remote = windowId ? labelFor(windowId)
    : detachedWindowId && !tabs().tabIds.includes(id) ? 'main' : null;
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
    if (detachedWindowId) void useProjectStore.getState().fetchProjects();
  };
  window.addEventListener('focus', refresh);
  const win = getCurrentWindow();
  const listening = win.listen<CitationTarget>('workbench:reveal', ({ payload }) => {
    if (!detachedWindowId || tabs().tabIds.includes(payload.sessionId)) revealCitation(payload);
  });
  const listeners = [listening];
  if (detachedWindowId) {
    listeners.push(
      listenForTabTransfers(acceptTab),
      win.listen<string>('workbench:select', ({ payload }) => void selectDetachedTab(payload)),
      win.listen('workbench:request-tabs', () => {
        void emitTo('main', 'workbench:members', { windowId: detachedWindowId, ids: tabs().tabIds });
      })
    );
  }
  const unsubscribe = useNavigationStore.subscribe((state) => {
    if (!detachedWindowId || !state.showSettings) return;
    state.setShowSettings(false);
    void emitTo('main', 'workbench:settings', state.settingsTab).then(() => focusWindow('main')).catch(console.warn);
  });
  return () => {
    window.removeEventListener('focus', refresh);
    unsubscribe();
    for (const listener of listeners) void listener.then((stop) => stop());
  };
}

/** Only the main shell owns the persisted strip and reacts to native destruction. */
export function initWorkbenchWindows() {
  if (!('__TAURI_INTERNALS__' in window)) return;
  const main = getCurrentWindow();
  const stopNavigation = initEditorNavigation();
  let stopped = false;
  const listeners = [
    listenForTabTransfers(routeTab),
    main.listen<WindowClosed>('workbench:window-closed', ({ payload }) => {
      if (!stopped) void onWindowClosed(payload);
    }),
    main.listen<string>('workbench:request-view', ({ payload: windowId }) => {
      if (stopped) return;
      const id = opening.get(windowId) ?? members(windowId)[0];
      if (id) void emitTo(labelFor(windowId), 'workbench:view', snapshot(id));
    }),
    main.listen<{ windowId: string; ids: string[] }>('workbench:members', ({ payload }) => {
      if (stopped) return;
      for (const id of payload.ids) {
        if (tabs().tabIds.includes(id) && !tabs().detached.has(id)) takeOut(id, payload.windowId);
      }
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
      if (label.startsWith(WORKBENCH_WINDOW_PREFIX)) void emitTo(label, 'workbench:request-tabs');
    }
  }).catch((error) => console.warn('Could not list Workbench windows', error));
  return () => {
    stopped = true;
    stopNavigation();
    for (const listener of listeners) void listener.then((stop) => stop());
  };
}

async function requestView(windowId: string) {
  const win = getCurrentWindow();
  let received!: (id: string) => void;
  const ready = new Promise<string>((resolve) => { received = resolve; });
  const stop = await win.listen<WindowView>('workbench:view', ({ payload }) => {
    restore(payload);
    received(payload.id);
  });
  // The main webview may be reloading. The ledger is sufficient to open.
  const timer = window.setTimeout(() => received(tabs().tabIds[0] ?? windowId), 1500);
  try {
    await emitTo('main', 'workbench:request-view', windowId);
    return await ready;
  } finally {
    window.clearTimeout(timer);
    stop();
  }
}

export async function loadDetachedSession(windowId: string) {
  const [items, id] = await Promise.all([listWorkbenchSessions({}), requestView(windowId)]);
  const session = items.find((item) => item.id === id);
  if (!session) throw new Error('This Workbench session is no longer available.');
  surfaceState().hydrateWorkbenchSessions(items.filter((item) => tabs().tabIds.includes(item.id)));
  activate(session, true);
}

function activeId() {
  const project = useNavigationStore.getState().activeProjectId.workroom;
  const { activeWorkbenchMode, activeWorkbenchSessionIds } = surfaceState();
  return activeWorkbenchSessionIds[workbenchProjectKey(project, activeWorkbenchMode)];
}

// The mounted editor may have a cell being typed, slide edits in review,
// or a save in flight. It can veto a switch just as it can veto a tear-off.
async function prepareSwitch(id: string) {
  const current = activeId();
  if (current && current !== id) await prepareWindowMove(current);
}

let busy = false;
export async function selectDetachedTab(id: string) {
  if (busy || !tabs().tabIds.includes(id) || activeId() === id) return;
  const session = surfaceState().workbenchSessions[id];
  if (!session) return;
  busy = true;
  try {
    await prepareSwitch(id);
    activate(session, true);
  } catch (error) {
    showError(error, 'Could not switch tabs', { force: true });
  } finally {
    busy = false;
  }
}

async function acceptTab({ source, destination, tab, tabIndex, expires }: TabTransfer) {
  if (source !== 'main' || destination !== getCurrentWindow().label || busy || !tabs().tabIds.length) {
    throw new Error('The destination window is unavailable.');
  }
  busy = true;
  try {
    const session = (await listWorkbenchSessions({})).find((item) => item.id === tab.id);
    if (!session) throw new Error('This Workbench session is no longer available.');
    await prepareSwitch(tab.id);
    if (Date.now() >= expires) throw new Error('The tab move expired.');
    restore(tab);
    activate(session, true);
    if (tabIndex != null) tabs().moveTab(tab.id, tabIndex);
    void getCurrentWindow().setFocus().catch(console.warn);
  } finally {
    busy = false;
  }
}

// Main alone updates ownership, including when a tab passes directly from
// one detached editor to another. A release never deletes the saved session.
async function routeTab(transfer: TabTransfer) {
  const { source, destination, tab, tabIndex, expires } = transfer;
  const owner = tabs().detached.get(tab.id);
  if (!tabs().tabIds.includes(tab.id) || source !== (owner ? labelFor(owner) : 'main') ||
      source === destination || Date.now() >= expires) {
    throw new Error('This tab has already moved.');
  }
  if (owner) restore(tab);
  if (destination === 'main' || destination === 'close') {
    await finishTabs([tab.id], destination === 'main', tabIndex);
    return;
  }
  if (destination === 'new') {
    await createEditor(tab.id);
    return;
  }
  const windowId = destination.slice(WORKBENCH_WINDOW_PREFIX.length);
  if (!destination.startsWith(WORKBENCH_WINDOW_PREFIX) || !members(windowId).length) {
    throw new Error('The destination window has closed.');
  }
  await sendTabTransfer(destination, { ...transfer, source: 'main' });
  if (!members(windowId).length) throw new Error('The destination window has closed.');
  takeOut(tab.id, windowId);
}

async function transferTab(id: string, destination: string, tabIndex?: number) {
  const transfer = {
    source: getCurrentWindow().label, destination, tab: snapshot(id), tabIndex,
    expires: Date.now() + 15000,
  };
  if (!detachedWindowId) return routeTab(transfer);
  await sendTabTransfer('main', transfer);
  if (destination === 'main') void focusWindow('main').catch(console.warn);
  const neighbor = tabs().closeTab(id);
  if (!neighbor) {
    // Ownership has already changed. The native destruction notification
    // therefore has no tabs left to close in this window.
    await api.workbenchCloseWindow({ returnToWorkbench: false });
  } else if (activeId() === id) {
    activate(surfaceState().workbenchSessions[neighbor], true);
  }
}

export function detachWorkbenchTab(id: string) {
  return moveWorkbenchTab(id, 'new');
}

export async function moveWorkbenchTab(id: string, destination: string, tabIndex?: number) {
  if (destination === 'main') return closeWorkbenchWindow(id, 'return', tabIndex);
  if (busy || !dockedTabIds().includes(id)) return;
  if (detachedWindowId && destination === 'new' && tabs().tabIds.length === 1) return;
  busy = true;
  try {
    await prepareWindowMove(id);
    await transferTab(id, destination, tabIndex);
  } catch (error) {
    showError(error, destination === 'new' ? 'Could not move tab to a new window' : 'Could not move tab', { force: true });
  } finally {
    busy = false;
  }
}

// Title-bar drags and native closes act on the whole window. A tab drag,
// the tab's X and the Return button act on one document.
export async function closeWorkbenchWindow(
  id: string,
  action: 'close' | 'return' | 'close-all' | 'return-all',
  tabIndex?: number
) {
  if (busy) return;
  const all = tabs().tabIds;
  const ids = action === 'close-all' || action === 'return-all' ? all : [id];
  const returning = action === 'return' || action === 'return-all';
  busy = true;
  let destroying = false;
  try {
    for (const current of ids) {
      await prepareWindowMove(current, returning ? 'move' : 'close');
      if (!returning && !(await confirmWorkbookClose(current))) return;
    }
    if (ids.length < all.length) {
      await transferTab(id, returning ? 'main' : 'close', tabIndex);
      return;
    }
    for (const current of ids) {
      if (surfaceState().workbenchSessions[current]) await emitTo('main', 'workbench:view', snapshot(current));
    }
    const request: WorkbenchCloseRequest = { returnToWorkbench: returning, tabIndex };
    if (action === 'return-all' && ids.length > 1) {
      const groups = computeWorkbenchTabGroups(ids, surfaceState().workbenchSessions);
      const tabIds = groups ? groups.flatMap((group) => group.tabIds) : ids;
      request.group = { tabIds, activeTabId: id };
    }
    await api.workbenchCloseWindow(request);
    destroying = true;
  } catch (error) {
    showError(error, returning ? 'Could not return tab to Workbench' : 'Could not close the window', { force: true });
  } finally {
    busy = destroying;
  }
}
