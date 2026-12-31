import type { ConversationOutput } from '@/lib/services/conversationService';
import type { DerivedGoal, RouteDecision, WorkPlan } from '@/lib/ipc/planning';
import { create } from 'zustand';
import { createJSONStorage, persist, type StateStorage } from 'zustand/middleware';
import type { ArtifactContent } from '@/components/artifacts/types';
import type { VisualPlanFeedback, VisualPlanStatus } from '@/lib/visualPlan';
import type { SurfaceId } from '@/lib/surfaces';

export type OutputTabKind =
  | 'file'
  | 'text_file'
  | 'source'
  | 'document'
  | 'pdf'
  | 'terminal'
  | 'visual_plan'
  | 'notebook'
  | 'deck'
  | 'infographic'
  | 'grounded_answer'
  | 'workbook'
  | 'docx_draft'
  | 'plan';

interface OutputTabBase {
  id: string;
  surfaceId: SurfaceId;
  projectId?: string | null;
  title: string;
  createdAt: number;
  updatedAt: number;
}

export type OutputTab =
  | (OutputTabBase & { kind: 'text_file'; path: string; sessionId: string | null })
  | (OutputTabBase & { kind: 'file'; path: string; modelId: string | null; threadId: string | null })
  | (OutputTabBase & { kind: 'docx_draft'; draftPath: string; sourcePath?: string | null; threadId: string; outputId: string; sha256: string; copyAttempt?: { path: string; status: 'pending' | 'saved' | 'failed'; sha256: string } | null })
  | (OutputTabBase & {
      kind: 'source';
      sourceTitle: string;
      sourceUri: string;
      sourceType: string;
      citationId: string;
      displayNumber?: number | null;
      passageText: string;
      excerpt: string;
      sourceOffsetStart?: number | null;
      sourceOffsetEnd?: number | null;
      /** The answer sentence this citation supports; used to locate the
       * highlight when exact source offsets are unavailable. */
      claimText?: string | null;
      anchorLabel?: string | null;
      anchorKind?: string | null;
      pageNumber?: number | null;
      slideNumber?: number | null;
      timecodeStartSeconds?: number | null;
      timecodeEndSeconds?: number | null;
      bbox?: [number, number, number, number] | null;
      /** Live spreadsheet target for an exact Workbench citation handoff. */
      modelId?: string | null;
      sheetName?: string | null;
      cellRef?: string | null;
    })
  | (OutputTabBase & {
      kind: 'document' | 'pdf' | 'notebook' | 'deck' | 'infographic';
      artifact: ArtifactContent;
    })
  | (OutputTabBase & {
      kind: 'terminal';
      sessionId: string;
    })
  | (OutputTabBase & {
      kind: 'visual_plan';
      mdx: string;
      summary?: string;
      feedback?: VisualPlanFeedback[];
      status?: VisualPlanStatus;
      approvedAt?: number | null;
      /** Set once the reviewer saves a local draft edit. The edited copy is
       *  written straight into `mdx`; this flag only lets "Request changes"
       *  offer itself when the plan was edited but carries no other notes. */
      edited?: boolean;
    })
  | (OutputTabBase & {
      kind: 'grounded_answer';
      answer: string;
      citationCount: number;
      unsupported?: boolean;
    })
  | (OutputTabBase & {
      /** A workbook a failed run built and never exported. The model is
       *  live in storage; this tab is the handle that turns it into a file. */
      kind: 'workbook';
      recoveryOutput?: ConversationOutput;
      modelId: string;
      boundPath?: string | null;
      appliedBatches: number;
    })
  | (OutputTabBase & {
      kind: 'plan';
      plan: WorkPlan;
      goal: DerivedGoal;
      decision: RouteDecision;
      prologue: string;
      reviewerNotes?: string | null;
    });

type OutputTabRuntimeField = 'id' | 'createdAt' | 'updatedAt';

export type OutputTabInput = OutputTab extends infer Tab
  ? Tab extends OutputTab
    ? Omit<Tab, OutputTabRuntimeField> & { id?: string }
    : never
  : never;

interface OutputTabsState {
  tabsByProject: Record<string, OutputTab[]>;
  activeTabByProject: Record<string, string | null>;
  panelOpenByProject: Record<string, boolean>;

  openTab: (projectKey: string, tab: OutputTabInput, options?: { openPanel?: boolean }) => OutputTab;
  closeTab: (projectKey: string, tabId: string) => void;
  setActiveTab: (projectKey: string, tabId: string | null) => void;
  setPanelOpen: (projectKey: string, open: boolean) => void;
  updateTab: (projectKey: string, tabId: string, patch: Partial<OutputTab>) => void;
  clearProjectTabs: (projectKey: string) => void;
}

export function outputProjectKey(surfaceId: SurfaceId, projectId?: string | null): string {
  return `${surfaceId}:${projectId || 'unscoped'}`;
}

export function outputTabId(kind: OutputTabKind, stableKey: string): string {
  return `${kind}:${stableKey}`;
}

function nextTabId(): string {
  return typeof crypto !== 'undefined' && 'randomUUID' in crypto
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

const memoryStorage = new Map<string, string>();

const fallbackStorage: StateStorage = {
  getItem: (name) => memoryStorage.get(name) ?? null,
  setItem: (name, value) => {
    memoryStorage.set(name, value);
  },
  removeItem: (name) => {
    memoryStorage.delete(name);
  },
};

export const useOutputTabsStore = create<OutputTabsState>()(
  persist(
    (set, get) => ({
      tabsByProject: {},
      activeTabByProject: {},
      panelOpenByProject: {},

      openTab: (projectKey, tabInput, options) => {
        const now = Date.now();
        const tab: OutputTab = {
          ...tabInput,
          id: tabInput.id ?? nextTabId(),
          createdAt: now,
          updatedAt: now,
        } as OutputTab;

        set((state) => {
          const existing = state.tabsByProject[projectKey] ?? [];
          const existingIndex = existing.findIndex((entry) => entry.id === tab.id);
          const openPanel = options?.openPanel ?? true;
          const tabs: OutputTab[] =
            existingIndex >= 0
              ? existing.map((entry, index): OutputTab => {
                  if (index !== existingIndex) return entry;
                  return entry.kind === tab.kind
                    ? ({ ...entry, ...tab, createdAt: entry.createdAt, updatedAt: now } as OutputTab)
                    : ({ ...tab, createdAt: entry.createdAt, updatedAt: now } as OutputTab);
                })
              : [...existing, tab];

          return {
            tabsByProject: { ...state.tabsByProject, [projectKey]: tabs },
            // Ledger hydration must not steal a preview while switching conversations.
            activeTabByProject: {
              ...state.activeTabByProject,
              [projectKey]: !openPanel && state.panelOpenByProject[projectKey]
                ? state.activeTabByProject[projectKey] ?? tab.id
                : tab.id,
            },
            panelOpenByProject: {
              ...state.panelOpenByProject,
              [projectKey]: openPanel ? true : state.panelOpenByProject[projectKey] ?? false,
            },
          };
        });

        return (get().tabsByProject[projectKey] ?? []).find((entry) => entry.id === tab.id) ?? tab;
      },

      closeTab: (projectKey, tabId) =>
        set((state) => {
          const currentTabs = state.tabsByProject[projectKey] ?? [];
          const nextTabs = currentTabs.filter((tab) => tab.id !== tabId);
          const currentActive = state.activeTabByProject[projectKey] ?? null;
          const nextActive =
            currentActive === tabId
              ? nextTabs[Math.max(0, currentTabs.findIndex((tab) => tab.id === tabId) - 1)]?.id ??
                nextTabs[0]?.id ??
                null
              : currentActive;

          return {
            tabsByProject: { ...state.tabsByProject, [projectKey]: nextTabs },
            activeTabByProject: { ...state.activeTabByProject, [projectKey]: nextActive },
            panelOpenByProject: {
              ...state.panelOpenByProject,
              [projectKey]: nextTabs.length > 0 && (state.panelOpenByProject[projectKey] ?? false),
            },
          };
        }),

      setActiveTab: (projectKey, tabId) =>
        set((state) => ({
          activeTabByProject: { ...state.activeTabByProject, [projectKey]: tabId },
          panelOpenByProject: {
            ...state.panelOpenByProject,
            [projectKey]: tabId ? true : state.panelOpenByProject[projectKey] ?? false,
          },
        })),

      setPanelOpen: (projectKey, open) =>
        set((state) => ({
          panelOpenByProject: { ...state.panelOpenByProject, [projectKey]: open },
        })),

      updateTab: (projectKey, tabId, patch) =>
        set((state) => {
          const tabs = state.tabsByProject[projectKey] ?? [];
          const nextTabs: OutputTab[] = tabs.map((tab): OutputTab =>
            tab.id === tabId ? ({ ...tab, ...patch, updatedAt: Date.now() } as OutputTab) : tab
          );
          return {
            tabsByProject: {
              ...state.tabsByProject,
              [projectKey]: nextTabs,
            },
          };
        }),

      clearProjectTabs: (projectKey) =>
        set((state) => ({
          tabsByProject: { ...state.tabsByProject, [projectKey]: [] },
          activeTabByProject: { ...state.activeTabByProject, [projectKey]: null },
          panelOpenByProject: { ...state.panelOpenByProject, [projectKey]: false },
        })),
    }),
    {
      name: 'glasswork:output-tabs:v1',
      storage: createJSONStorage(() =>
        typeof window !== 'undefined' && window.localStorage
          ? window.localStorage
          : fallbackStorage
      ),
      partialize: (state) => ({
        tabsByProject: state.tabsByProject,
        activeTabByProject: state.activeTabByProject,
      }),
      merge: (persistedState, currentState) => {
        const persisted =
          persistedState && typeof persistedState === 'object'
            ? (persistedState as Partial<OutputTabsState>)
            : {};
        return {
          ...currentState,
          tabsByProject: persisted.tabsByProject ?? currentState.tabsByProject,
          activeTabByProject: persisted.activeTabByProject ?? currentState.activeTabByProject,
          panelOpenByProject: {},
        };
      },
    }
  )
);
