import { create } from 'zustand';
import { persist } from 'zustand/middleware';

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
  if (typeof window !== 'undefined') {
    const legacy = window.localStorage.getItem('glasswork.workmateTabs');
    if (legacy && !window.localStorage.getItem('glasswork.workbenchTabs')) {
      window.localStorage.setItem('glasswork.workbenchTabs', legacy);
      window.localStorage.removeItem('glasswork.workmateTabs');
    }
  }
} catch {
  // Storage unavailable (tests, headless): start empty like any first run.
}

export const useWorkbenchTabsStore = create<WorkbenchTabsState>()(
  persist(
    (set, get) => ({
      tabIds: [],
      collapsedGroups: {},
      openTab: (sessionId) =>
        set((state) =>
          state.tabIds.includes(sessionId) ? state : { tabIds: [...state.tabIds, sessionId] }
        ),
      closeTab: (sessionId) => {
        const { tabIds } = get();
        const index = tabIds.indexOf(sessionId);
        if (index === -1) return null;
        const next = tabIds[index + 1] ?? tabIds[index - 1] ?? null;
        set({ tabIds: tabIds.filter((id) => id !== sessionId) });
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
          const from = state.tabIds.indexOf(sessionId);
          if (from === -1) return state;
          const to = Math.max(0, Math.min(state.tabIds.length - 1, toIndex));
          if (to === from) return state;
          const tabIds = [...state.tabIds];
          tabIds.splice(from, 1);
          tabIds.splice(to, 0, sessionId);
          return { tabIds };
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
      reset: () => set({ tabIds: [], collapsedGroups: {} }),
    }),
    {
      name: 'glasswork.workbenchTabs',
      partialize: (state) => ({
        tabIds: state.tabIds,
        collapsedGroups: state.collapsedGroups,
      }),
    }
  )
);
