import { create } from 'zustand';
import { createJSONStorage, persist } from 'zustand/middleware';
import { DEFAULT_SURFACE_ID, SURFACE_IDS, type SurfaceId } from '@/lib/surfaces';
import { detachedSessionId } from '@/lib/platform';

export type MainTab = SurfaceId;

interface NavigationState {
  initialized: boolean;
  activeTab: MainTab;
  activeSessionId: Record<MainTab, string | null>;
  activeProjectId: Record<MainTab, string | null>;
  sidebarCollapsed: boolean;
  workmateCollapsed: boolean;
  showSettings: boolean;
  settingsTab: string | null;
  unreadSessions: Set<string>;

  initialize: () => void;
  setActiveTab: (tab: MainTab) => void;
  setActiveSession: (tab: MainTab, sessionId: string | null) => void;
  setActiveProject: (tab: MainTab, projectId: string | null) => void;
  toggleSidebar: () => void;
  setSidebarCollapsed: (collapsed: boolean) => void;
  setWorkmateCollapsed: (collapsed: boolean) => void;
  setShowSettings: (show: boolean, tab?: string) => void;
  markUnread: (sessionId: string) => void;
  markRead: (sessionId: string) => void;
}

function emptySurfaceRecord(): Record<MainTab, string | null> {
  return Object.fromEntries(SURFACE_IDS.map((surface) => [surface, null])) as Record<MainTab, string | null>;
}

function normalizeMainTab(value: unknown): MainTab {
  return SURFACE_IDS.includes(value as MainTab) ? (value as MainTab) : DEFAULT_SURFACE_ID;
}

export const useNavigationStore = create<NavigationState>()(persist((set) => ({
  initialized: false,
  activeTab: DEFAULT_SURFACE_ID,
  activeSessionId: emptySurfaceRecord(),
  activeProjectId: emptySurfaceRecord(),
  sidebarCollapsed: false,
  workmateCollapsed: false,
  showSettings: false,
  settingsTab: null,
  unreadSessions: new Set(),

  initialize: () => set({ initialized: true }),

  setActiveTab: (tab) => set({ activeTab: tab }),

  setActiveSession: (tab, sessionId) =>
    set((state) => {
      const next = new Set(state.unreadSessions);
      if (sessionId) next.delete(sessionId);
      return {
        activeSessionId: {
          ...state.activeSessionId,
          [tab]: sessionId,
        },
        unreadSessions: next,
      };
    }),

  setActiveProject: (tab, projectId) =>
    set((state) => ({
      activeProjectId: {
        ...state.activeProjectId,
        [tab]: projectId,
      },
    })),

  toggleSidebar: () =>
    set((state) => ({ sidebarCollapsed: !state.sidebarCollapsed })),

  setSidebarCollapsed: (collapsed) => set({ sidebarCollapsed: collapsed }),

  setWorkmateCollapsed: (collapsed) => set({ workmateCollapsed: collapsed }),

  setShowSettings: (show, tab) =>
    set({ showSettings: show, settingsTab: tab ?? null }),

  markUnread: (sessionId) =>
    set((state) => {
      const next = new Set(state.unreadSessions);
      next.add(sessionId);
      return { unreadSessions: next };
    }),

  markRead: (sessionId) =>
    set((state) => {
      const next = new Set(state.unreadSessions);
      next.delete(sessionId);
      return { unreadSessions: next };
    }),
}), {
  name: 'glasswork.navigation',
  storage: createJSONStorage(() => detachedSessionId ? sessionStorage : localStorage),
  merge: (persisted, current) => {
    const persistedState = persisted as Partial<NavigationState> | undefined;
    return {
      ...current,
      ...persistedState,
      activeTab: normalizeMainTab(persistedState?.activeTab),
      activeSessionId: {
        ...emptySurfaceRecord(),
        ...(persistedState?.activeSessionId ?? {}),
      },
      activeProjectId: {
        ...emptySurfaceRecord(),
        ...(persistedState?.activeProjectId ?? {}),
      },
      unreadSessions: current.unreadSessions,
      initialized: current.initialized,
    };
  },
  partialize: (state) => ({
    activeTab: state.activeTab,
    activeSessionId: state.activeSessionId,
    activeProjectId: state.activeProjectId,
    sidebarCollapsed: state.sidebarCollapsed,
    workmateCollapsed: state.workmateCollapsed,
  }),
}));
