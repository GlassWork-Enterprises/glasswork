import { useMemo } from 'react';
import { create } from 'zustand';
import { createJSONStorage, persist } from 'zustand/middleware';
import { detachedWindowId } from '@/lib/platform';

/**
 * The title-bar working set: ordered ids of Workbench sessions the user has
 * open as tabs.
 *
 * Deliberately small and dependency-free: `surfaceSessionStore` calls into
 * this store from its activation actions, so importing it back from here
 * would be a cycle. Which session a tab SHOWS (title, kind, active state)
 * is read from the session stores at render time — this store owns only
 * membership and order. Closing a tab never deletes the session; it leaves
 * the working set, nothing more.
 */
interface WorkbenchTabsState {
  tabIds: string[];
  /** Main records the live window for each reserved tab. Persist only tab order. */
  detached: ReadonlyMap<string, string>;
  setDetached: (id: string, windowId: string | null) => void;
  /** Dock one or more tabs in a single update, in the order the editor shows them. */
  returnTabs: (ids: string[], toIndex?: number) => void;
  /** Drop one reserved tab without briefly docking it. */
  closeDetachedTab: (id: string) => void;
  /**
   * Group chips the user has collapsed, keyed by group id (a projectId, or
   * 'scratch'). Grouping itself is DERIVED from session.projectId at render
   * time (lib/workbenchTabGroups); only this collapse choice is state.
   */
  collapsedGroups: Record<string, true>;
  /** Append if absent (idempotent — reopening never reorders). */
  openTab: (sessionId: string) => void;
  /**
   * Remove the tab and return the neighbor the caller should activate when
   * the closed tab was the visible one: the right neighbor, else the left,
   * else null (the caller shows Workbench home).
   */
  closeTab: (sessionId: string) => string | null;
  /** Drop tabs whose sessions no longer exist (deleted while we were away). */
  pruneTabs: (existingSessionIds: string[]) => void;
  /** Move a tab to `toIndex` (clamped); unknown ids are a no-op. */
  moveTab: (sessionId: string, toIndex: number) => void;
  toggleGroupCollapsed: (groupId: string) => void;
  /** Activating a session inside a collapsed group re-opens the group. */
  expandGroup: (groupId: string) => void;
  reset: () => void;
}

// One-time key carry-over from the pre-rename Workmate era: without it the
// persisted tab working set is silently orphaned under the old key.
try {
  if (typeof window !== 'undefined' && !detachedWindowId) {
    const legacy = window.localStorage.getItem('glasswork.workmateTabs');
    if (legacy && !window.localStorage.getItem('glasswork.workbenchTabs')) {
      window.localStorage.setItem('glasswork.workbenchTabs', legacy);
      window.localStorage.removeItem('glasswork.workmateTabs');
    }
  }
} catch {
  // Storage unavailable (tests, headless): start empty like any first run.
}

// Put visible tabs into the available slots, leaving the positions reserved
// by other windows untouched.
function withVisibleOrder(tabIds: string[], detached: ReadonlyMap<string, string>, visible: string[]) {
  let index = 0;
  return tabIds.map((id) => detached.has(id) ? id : visible[index++]);
}

export const useWorkbenchTabsStore = create<WorkbenchTabsState>()(
  persist(
    (set) => ({
      tabIds: [],
      detached: new Map<string, string>(),
      setDetached: (id, windowId) => set((state) => {
        if ((state.detached.get(id) ?? null) === windowId) return state;
        const next = new Map(state.detached);
        if (windowId) next.set(id, windowId);
        else next.delete(id);
        return { detached: next };
      }),
      returnTabs: (ids, toIndex) => set((state) => {
        if (!ids.length) return state;
        const detached = new Map(state.detached);
        for (const id of ids) {
          if (!detached.delete(id)) return state;
        }
        // The button restores the reserved position. A drag inserts at the
        // marker measured before any returning tabs became visible.
        if (toIndex == null) return { detached };
        const visible = state.tabIds.filter((id) => !state.detached.has(id));
        visible.splice(Math.max(0, toIndex), 0, ...ids);
        return { detached, tabIds: withVisibleOrder(state.tabIds, detached, visible) };
      }),
      closeDetachedTab: (id) => set((state) => {
        const detached = new Map(state.detached);
        if (!detached.delete(id)) return state;
        return { detached, tabIds: state.tabIds.filter((tab) => tab !== id) };
      }),
      collapsedGroups: {},
      openTab: (sessionId) =>
        set((state) =>
          state.tabIds.includes(sessionId) ? state : { tabIds: [...state.tabIds, sessionId] }
        ),
      closeTab: (sessionId) => {
        const tabIds = dockedTabIds();
        const index = tabIds.indexOf(sessionId);
        if (index === -1) return null;
        const next = tabIds[index + 1] ?? tabIds[index - 1] ?? null;
        set((state) => ({ tabIds: state.tabIds.filter((id) => id !== sessionId) }));
        return next;
      },
      pruneTabs: (existingSessionIds) =>
        set((state) => {
          const existing = new Set(existingSessionIds);
          const tabIds = state.tabIds.filter((id) => existing.has(id));
          return tabIds.length === state.tabIds.length ? state : { tabIds };
        }),
      moveTab: (sessionId, toIndex) =>
        set((state) => {
          const visible = dockedTabIds();
          const from = visible.indexOf(sessionId);
          if (from === -1) return state;
          const to = Math.max(0, Math.min(visible.length - 1, toIndex));
          if (to === from) return state;
          const reordered = [...visible];
          reordered.splice(from, 1);
          reordered.splice(to, 0, sessionId);
          return { tabIds: withVisibleOrder(state.tabIds, state.detached, reordered) };
        }),
      toggleGroupCollapsed: (groupId) =>
        set((state) => {
          const collapsedGroups = { ...state.collapsedGroups };
          if (collapsedGroups[groupId]) delete collapsedGroups[groupId];
          else collapsedGroups[groupId] = true;
          return { collapsedGroups };
        }),
      expandGroup: (groupId) =>
        set((state) => {
          if (!state.collapsedGroups[groupId]) return state;
          const collapsedGroups = { ...state.collapsedGroups };
          delete collapsedGroups[groupId];
          return { collapsedGroups };
        }),
      reset: () => set({ tabIds: [], detached: new Map(), collapsedGroups: {} }),
    }),
    {
      name: 'glasswork.workbenchTabs',
      storage: createJSONStorage(() => detachedWindowId ? sessionStorage : localStorage),
      partialize: (state) => ({
        tabIds: state.tabIds,
        collapsedGroups: state.collapsedGroups,
      }),
    }
  )
);

export function hasDetachedWorkbenchWindow(): boolean {
  return Boolean(detachedWindowId || useWorkbenchTabsStore.getState().detached.size);
}

export function dockedTabIds(): string[] {
  const { tabIds, detached } = useWorkbenchTabsStore.getState();
  return detached.size ? tabIds.filter((id) => !detached.has(id)) : tabIds;
}

export function useDockedTabIds(): string[] {
  const tabIds = useWorkbenchTabsStore((state) => state.tabIds);
  const detached = useWorkbenchTabsStore((state) => state.detached);
  return useMemo(() => tabIds.filter((id) => !detached.has(id)), [tabIds, detached]);
}
