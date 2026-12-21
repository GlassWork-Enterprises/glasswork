import { create } from 'zustand';
import {
  CENTERED_PANEL_POSITION,
  type FloatingPanelSize,
  type NormalizedPanelPosition,
} from '@/lib/floatingPanel';

export interface GeneralChatRun {
  runId: string;
  startedAt: number;
  providerType: string;
  model: string;
}

interface GeneralChatState {
  open: boolean;
  activeThreadId: string | null;
  showRecents: boolean;
  popupPosition: NormalizedPanelPosition;
  popupSize: FloatingPanelSize | null;
  activeRuns: Record<string, GeneralChatRun>;
  openChat: () => void;
  closeChat: () => void;
  startNewChat: () => void;
  selectThread: (threadId: string) => void;
  toggleRecents: () => void;
  setPopupPosition: (position: NormalizedPanelPosition) => void;
  setPopupGeometry: (position: NormalizedPanelPosition, size: FloatingPanelSize) => void;
  resetPopupPosition: () => void;
  setActiveRun: (threadId: string, run: GeneralChatRun) => void;
  clearActiveRun: (threadId: string) => void;
  forgetThread: (threadId: string) => void;
}

export const useGeneralChatStore = create<GeneralChatState>((set) => ({
  open: false,
  activeThreadId: null,
  showRecents: true,
  popupPosition: CENTERED_PANEL_POSITION,
  popupSize: null,
  activeRuns: {},
  openChat: () => set({ open: true }),
  closeChat: () => set({ open: false }),
  startNewChat: () => set({ open: true, activeThreadId: null, showRecents: true }),
  selectThread: (threadId) => set({ open: true, activeThreadId: threadId, showRecents: false }),
  toggleRecents: () => set((state) => ({ showRecents: !state.showRecents })),
  setPopupPosition: (popupPosition) => set({ popupPosition }),
  setPopupGeometry: (popupPosition, popupSize) => set({ popupPosition, popupSize }),
  resetPopupPosition: () => set({ popupPosition: CENTERED_PANEL_POSITION }),
  setActiveRun: (threadId, run) =>
    set((state) => ({ activeRuns: { ...state.activeRuns, [threadId]: run } })),
  clearActiveRun: (threadId) =>
    set((state) => {
      const activeRuns = { ...state.activeRuns };
      delete activeRuns[threadId];
      return { activeRuns };
    }),
  forgetThread: (threadId) =>
    set((state) => {
      const activeRuns = { ...state.activeRuns };
      delete activeRuns[threadId];
      return {
        activeRuns,
        ...(state.activeThreadId === threadId
          ? { activeThreadId: null, showRecents: true }
          : {}),
      };
    }),
}));
