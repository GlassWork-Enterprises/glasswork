import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import type { FileChange, GitWorktreeRunCopy } from '@/lib/ipc/git';
import type { ConversationCitation, GrAnalysis } from '@/lib/ipc/research';
import { create } from 'zustand';
import { Attachment } from '@/lib/workroom/attachments';
import type { ArtifactContent } from '@/components/artifacts/types';
import {
  appendWorkbenchCommandRecord,
  workbenchProjectKey,
  type WorkbenchSession,
  type WorkbenchMode,
} from '@/lib/workbench';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import type { VisualPlanStatus } from '@/lib/visualPlan';
import type { StableArtifactAnchor } from '@/lib/artifactAnchors';
import type { RunTechnicalEvidence } from '@/lib/workroom/runTechnicalEvidence';
import { useWorkroomRuntimeStore, type WorkroomRunLane } from '@/stores/workroomRuntimeStore';
export type {
  WorkroomQueuedMessage,
  WorkroomRunLane,
} from '@/stores/workroomRuntimeStore';

export type WorkroomTurnRole =
  | 'user'
  | 'agent'
  | 'system';

export type WorkroomTurnResult =
  | {
      kind: 'changes';
      cwd?: string | null;
      /** A run copy's base commit: the file list is measured against it,
       *  so each file's preview must be too. */
      baseHead?: string | null;
      changedFiles: FileChange[];
    }
  | {
      kind: 'gr';
      projectId?: string | null;
      analysis: GrAnalysis;
    }
  | {
      kind: 'artifact';
      projectId?: string | null;
      artifact: ArtifactContent;
      citations?: ConversationCitation[];
    }
  | {
      kind: 'artifact_versions';
      projectId?: string | null;
      versions: ArtifactVersionRecord[];
    }
  | {
      kind: 'visual_plan';
      projectId?: string | null;
      title: string;
      mdx: string;
      summary?: string;
      status?: VisualPlanStatus;
    };

export interface WorkroomRunActivityEvent {
  id: string;
  label: string;
  timestamp: number;
  detail?: string;
  details?: string[];
  /** Provider-emitted reasoning retained by the run log and presented in its
   *  chronological expandable Thinking run. */
  fullText?: string;
  duration?: string;
  groupId?: string;
  sourceEventIds?: string[];
  /** Stable semantic identity used to combine repeated calls that served
   *  the same user action. This is presentation metadata, not ledger state. */
  aggregationKey?: string;
  /** Recovery guidance shown in the primary row when an action failed. */
  nextStep?: string;
  /** Mechanics retained behind the per-row Technical details disclosure. */
  technicalDetails?: WorkroomRunTechnicalDetail[];
  /** Typed, deterministic evidence rendered ahead of the raw mechanics. */
  technicalEvidence?: RunTechnicalEvidence[];
  /** Deterministic, user-facing explanation of what the action did or found.
   *  This is presentation metadata; raw evidence remains in technicalDetails
   *  and the immutable ledger. */
  narrativeDetails?: string[];
  /** Verification failures remain visible beside the answer even when activity is collapsed. */
  verificationWarnings?: string[];
  /** Typed model-progress phase used by the presentation reducer. */
  progressPhase?: string;
  category?: 'thinking' | 'context' | 'progress' | 'model' | 'read' | 'search' | 'web' | 'browser' | 'command' | 'tool' | 'review' | 'result';
  tone?: 'default' | 'success' | 'warning' | 'error';
}

export type WorkroomRunTechnicalDetailKind =
  | 'tool'
  | 'arguments'
  | 'duration'
  | 'result'
  | 'error'
  | 'retry'
  | 'evidence';

export interface WorkroomRunTechnicalDetail {
  kind: WorkroomRunTechnicalDetailKind;
  label: string;
  value: string;
  sourceEventId?: string;
}

export interface WorkroomRunLog {
  /** Failed storage status can represent an explicitly incomplete pause. */
  stopReason?: string | null;
  startedAt: number;
  status: 'running' | 'done' | 'failed';
  completedAt?: number;
  runMode?: AgentRunMode;
  /** The model that handled the run. Durable traces may replace the
   * requested identity with the model that actually completed it. */
  providerType?: string;
  model?: string;
  /** The effort level the user chose, when the run's requests carried it. */
  effort?: string;
  /** Actual tool executions, not the number of grouped activity rows. */
  toolUseCount?: number;
  /** The durable run trace could not be read, so `events` cannot say
   *  whether the answer carried verification warnings. Never cached and
   *  never shown as a clean completed run. */
  traceUnavailable?: boolean;
  events: WorkroomRunActivityEvent[];
}

export interface WorkroomTurn {
  id: string;
  role: WorkroomTurnRole;
  content: string;
  /** Presentation only; content remains the exact task for edit and audit. */
  displayLabel?: string;
  threadKey: string;
  status?: 'running' | 'done' | 'failed';
  runId?: string;
  runLog?: WorkroomRunLog;
  grAnalysis?: GrAnalysis;
  citations?: ConversationCitation[];
  anchors?: ResolvedAnchor[];
  /** True while a just-appended turn's anchors await read-time resolution
   *  (chips render a pending mark instead of "#REF!"). */
  anchorsPending?: boolean;
  result?: WorkroomTurnResult;
  createdAt: number;
}

export interface ResolvedAnchor {
  kind: string;
  reference: string;
  modelId?: string | null;
  sourcePath?: string | null;
  sheetName?: string | null;
  cellRef?: string | null;
  rangeRef?: string | null;
  alive: boolean;
  role: string;
  liveValueSnapshot?: string | null;
  formula?: string | null;
  sourceId?: string | null;
}

export interface PendingSpreadsheetCitationTarget {
  sessionId: string;
  sheetName: string;
  cellRef: string;
}

export interface PendingArtifactCitationTarget {
  sessionId: string;
  anchor: StableArtifactAnchor;
}

export type WorkroomRunCopyStatus = 'running' | 'ready' | 'merged' | 'cleaned' | 'error';

export interface WorkroomRunCopy extends GitWorktreeRunCopy {
  sessionId: string;
  createdAt: number;
  status: WorkroomRunCopyStatus;
  message?: string | null;
}

export type WorkroomRunMode = 'work' | 'plan' | 'code' | 'grounded_research';
export type AgentRunMode = WorkroomRunMode | 'workmate';

/**
 * The modes that actually carry work out. Plan only drafts, and Grounded
 * Research answers from indexed sources; neither is a target an approved
 * plan can execute in. Code and Work are the two that run.
 */
export type WorkroomExecutionMode = Extract<WorkroomRunMode, 'work' | 'code'>;

export function isWorkroomExecutionMode(
  mode: WorkroomRunMode
): mode is WorkroomExecutionMode {
  return mode === 'work' || mode === 'code';
}

const FRESH_RUNNING_TURN_PRESERVE_MS = 60_000;
const MAX_ATTACHMENTS = 20;

/** Per-thread transcript paging state (thread history loads in pages). */
export interface ThreadHistoryState {
  /** Cursor for the next older page: oldest loaded message id. */
  oldestMessageId: string | null;
  /** createdAt (ms) of the oldest loaded message. */
  windowStart: number | null;
  hasMore: boolean;
  loadingOlder: boolean;
}

const EMPTY_THREAD_HISTORY: ThreadHistoryState = {
  oldestMessageId: null,
  windowStart: null,
  hasMore: false,
  loadingOlder: false,
};

interface SurfaceSessionState {
  attachments: Attachment[];
  fullAccess: boolean;
  runOnCopy: boolean;
  /** Primary run mode selected in the Workroom composer. */
  runMode: WorkroomRunMode;
  /** Hydrated/picked modes by task; the conversation ledger remains durable. */
  threadRunModes: Record<string, WorkroomRunMode>;
  threadExecutionModes: Record<string, WorkroomExecutionMode>;
  setThreadRunMode: (threadKey: string, mode: WorkroomRunMode) => void;
  activateThreadRunMode: (threadKey: string) => void;
  /**
   * The execution mode the composer was last in. Approving a plan returns
   * here, so a plan drafted from Code executes in Code instead of silently
   * dropping into Work's wider tool ceiling and promptless posture. Kept
   * current by `activateThreadRunMode` so every caller maintains it without
   * knowing it exists.
   */
  lastExecutionMode: WorkroomExecutionMode;
  turns: WorkroomTurn[];
  /** Unsent composer text keyed by surface + conversation/session scope. */
  composerDrafts: Record<string, string>;
  /** Bumped when an example prompt is clicked; WorkroomInput consumes it.
   *  autoSend prompts (plan review loop) submit immediately instead of
   *  waiting for the user to press Send. */
  pendingPrompt: { text: string; nonce: number; autoSend?: boolean; displayLabel?: string } | null;
  terminalOpen: boolean;
  terminalSessionId: string | null;
  runCopies: Record<string, WorkroomRunCopy>;
  workbenchSessions: Record<string, WorkbenchSession>;
  activeWorkbenchSessionIds: Record<string, string>;
  /**
   * project:mode keys where the user explicitly chose Workbench HOME (the
   * "+" new-tab page, or the Home button). Mount hydration must not
   * default-activate a session over an explicit home choice — the same
   * remount-clobber bug tab clicks had, in reverse. Any session
   * activation clears the key's pin.
   */
  workbenchHomePins: Record<string, true>;
  /** Which artifact editor Workbench shows; handoffs retarget it. */
  activeWorkbenchMode: WorkbenchMode;
  setActiveWorkbenchMode: (mode: WorkbenchMode) => void;
  pendingSpreadsheetCitationTarget: PendingSpreadsheetCitationTarget | null;
  pendingArtifactCitationTarget: PendingArtifactCitationTarget | null;
  gridLensAnchors: Record<string, ResolvedAnchor[]>;
  addAttachment: (attachment: Attachment) => void;
  removeAttachment: (id: string) => void;
  /** Replace the whole tray at once — used when editing a sent message
   *  restores exactly the attachments it was sent with. */
  setAttachments: (attachments: Attachment[]) => void;
  setFullAccess: (v: boolean) => void;
  setRunOnCopy: (v: boolean) => void;
  /** Pick the mode of the task `threadKey` names and show it. The target is
   *  explicit: a caller that navigates never relies on having done so first. */
  setRunMode: (threadKey: string, mode: WorkroomRunMode) => void;
  appendTurn: (t: Omit<WorkroomTurn, 'id' | 'createdAt' | 'threadKey'> & { id?: string; threadKey?: string }) => string;
  hydrateThreadTurns: (
    threadKey: string,
    turns: Array<Omit<WorkroomTurn, 'id' | 'createdAt' | 'threadKey'> & { id?: string; threadKey?: string; createdAt: number }>,
    options?: {
      /** Keep existing turns older than this createdAt (ms) — previously
       *  paged-in history the refetched window no longer covers. */
      preserveBefore?: number | null;
      /** Runs whose saved-file lookup failed on this load: keep the file
       *  chips already shown for them instead of reading "saved nothing". */
      keepArtifactsForRuns?: readonly string[];
    }
  ) => void;
  /** Insert older-history turns; skips ids already present. Returns the
   *  number of turns actually added (0 = pagination made no progress). */
  prependThreadTurns: (threadKey: string, turns: WorkroomTurn[]) => number;
  threadHistory: Record<string, ThreadHistoryState>;
  setThreadHistory: (threadKey: string, patch: Partial<ThreadHistoryState>) => void;
  /** Drop `turnId` and everything after it: an edit replaces it. */
  pruneThreadTurnsFrom: (threadKey: string, turnId: string) => void;
  /** Mutate an existing turn in place by id. */
  updateTurn: (id: string, patch: Partial<WorkroomTurn>) => void;
  /** Move a turn to the end of the list, e.g. a live run after a message
   *  it took mid-run, so its activity stays where the user is reading. */
  moveTurnToEnd: (id: string) => void;
  prefillPrompt: (text: string, options?: { autoSend?: boolean; displayLabel?: string }) => void;
  consumePendingPrompt: () => void;
  setComposerDraft: (key: string, text: string) => void;
  setTerminalOpen: (v: boolean) => void;
  setTerminalSessionId: (sessionId: string | null) => void;
  addRunCopy: (copy: WorkroomRunCopy) => void;
  updateRunCopy: (sessionId: string, patch: Partial<WorkroomRunCopy>) => void;
  upsertWorkbenchSession: (session: WorkbenchSession) => void;
  /**
   * Merge session records only — no activation, no title-bar tab. The
   * Workbench mount effect bulk-loads every project session through this;
   * routing it through upsert would open a tab per session.
   */
  hydrateWorkbenchSessions: (sessions: WorkbenchSession[]) => void;
  setActiveWorkbenchSession: (
    projectId: string | null | undefined,
    mode: WorkbenchMode,
    sessionId: string,
    opts?: {
      /**
       * Pass false when activation is background reconciliation (mount
       * hydration) rather than the user opening a session — a closed tab
       * must not resurrect itself on every Workbench mount.
       */
      openTab?: boolean;
    }
  ) => void;
  clearActiveWorkbenchSession: (projectId: string | null | undefined, mode: WorkbenchMode) => void;
  removeWorkbenchSession: (sessionId: string) => void;
  updateWorkbenchSession: (sessionId: string, patch: Partial<WorkbenchSession>) => void;
  appendWorkbenchCommand: (sessionId: string, body: string) => void;
  setPendingSpreadsheetCitationTarget: (target: PendingSpreadsheetCitationTarget) => void;
  takePendingSpreadsheetCitationTarget: (sessionId: string) => PendingSpreadsheetCitationTarget | null;
  setPendingArtifactCitationTarget: (target: PendingArtifactCitationTarget) => void;
  takePendingArtifactCitationTarget: (sessionId: string) => PendingArtifactCitationTarget | null;
  setGridLensAnchors: (sessionId: string, anchors: ResolvedAnchor[]) => void;
  clearGridLens: (sessionId: string) => void;
  reset: () => void;
}

export function workroomTurnKey(projectId?: string | null, sessionId?: string | null): string {
  if (sessionId) return `session:${sessionId}`;
  if (projectId) return `project:${projectId}`;
  return 'scratch';
}

export function hasLiveWorkroomLane(threadKey: string, lanes: readonly WorkroomRunLane[]): boolean {
  return lanes.some((lane) =>
    (lane.threadKey ?? (lane.sessionId ? workroomTurnKey(null, lane.sessionId) : undefined)) === threadKey
  );
}

/** Composer draft scope for a Workroom thread. The transcript (WorkPanel)
 *  and the composer (WorkroomInput) both address the same draft, and an
 *  edit pulled from one has to land in the other. */
export function workroomComposerDraftKey(threadKey: string): string {
  return `workroom:${threadKey}`;
}

function currentWorkroomTurnKey(): string {
  const navigation = useNavigationStore.getState();
  return workroomTurnKey(
    navigation.activeProjectId.workroom,
    navigation.activeSessionId.workroom
  );
}

export const useSurfaceSessionStore = create<SurfaceSessionState>()((set, get) => ({
  attachments: [],
  fullAccess: true,
  runOnCopy: false,
  runMode: 'work',
  threadRunModes: {},
  threadExecutionModes: {},
  lastExecutionMode: 'work',
  turns: [],
  threadHistory: {},
  composerDrafts: {},
  pendingPrompt: null,
  terminalOpen: false,
  terminalSessionId: null,
  runCopies: {},
  workbenchSessions: {},
  activeWorkbenchSessionIds: {},
  workbenchHomePins: {},
  activeWorkbenchMode: 'spreadsheet',
  pendingSpreadsheetCitationTarget: null,
  pendingArtifactCitationTarget: null,
  gridLensAnchors: {},

  setComposerDraft: (key, text) =>
    set((state) => {
      const composerDrafts = { ...state.composerDrafts };
      if (text) composerDrafts[key] = text;
      else delete composerDrafts[key];
      return { composerDrafts };
    }),

  addAttachment: (attachment) =>
    set((state) => {
      const existingIndex = attachment.locator
        ? state.attachments.findIndex((a) => a.locator === attachment.locator)
        : -1;
      if (existingIndex >= 0) {
        const attachments = [...state.attachments];
        attachments[existingIndex] = attachment;
        return { attachments };
      }
      if (state.attachments.length >= MAX_ATTACHMENTS) return {};
      return { attachments: [...state.attachments, attachment] };
    }),
  removeAttachment: (id) =>
    set((state) => ({ attachments: state.attachments.filter((a) => a.id !== id) })),
  setAttachments: (attachments) => set({ attachments: attachments.slice(0, MAX_ATTACHMENTS) }),
  setFullAccess: (v) => set({ fullAccess: v }),
  setRunOnCopy: (v) => set({ runOnCopy: v }),
  setRunMode: (threadKey, runMode) => {
    get().setThreadRunMode(threadKey, runMode);
    get().activateThreadRunMode(threadKey);
  },
  setThreadRunMode: (threadKey, mode) =>
    set((state) => ({
      threadRunModes: { ...state.threadRunModes, [threadKey]: mode },
      threadExecutionModes: isWorkroomExecutionMode(mode) ? { ...state.threadExecutionModes, [threadKey]: mode } : state.threadExecutionModes,
    })),
  activateThreadRunMode: (threadKey) =>
    set((state) => {
      const runMode = state.threadRunModes[threadKey] ?? 'work';
      return {
        runMode,
        lastExecutionMode: state.threadExecutionModes[threadKey] ?? 'work',
      };
    }),
  appendTurn: (t) => {
    const id = t.id ?? crypto.randomUUID();
    const threadKey = t.threadKey ?? currentWorkroomTurnKey();
    set((state) => {
      const index = state.turns.findIndex((turn) => turn.id === id && turn.threadKey === threadKey);
      if (index < 0) {
        return { turns: [...state.turns, { ...t, id, threadKey, createdAt: Date.now() }] };
      }
      // Durable turns can arrive through both hydration and live events.
      // A repeated identity enriches the existing turn; omitted fields do
      // not erase hydrated metadata. Use updateTurn for explicit clearing.
      const incoming = Object.fromEntries(Object.entries(t).filter(([, value]) => value !== undefined));
      return {
        turns: state.turns.map((turn, i) => i === index
          ? { ...turn, ...incoming, id, threadKey, createdAt: turn.createdAt }
          : turn),
      };
    });
    return id;
  },
  hydrateThreadTurns: (threadKey, turns, options) => {
    set((state) => {
      const existing = state.turns.filter((turn) => turn.threadKey === threadKey);
      const now = Date.now();
      const liveLane = hasLiveWorkroomLane(threadKey, useWorkroomRuntimeStore.getState().activeLanes);
      if (existing.some((turn) =>
        turn.status === 'running' && (liveLane || now - turn.createdAt < FRESH_RUNNING_TURN_PRESERVE_MS)
      )) return state;
      const existingById = new Map(existing.map((turn) => [turn.id, turn]));
      const incoming = turns.map((turn) => {
        const id = turn.id ?? crypto.randomUUID();
        const local = existingById.get(id);
        return {
          ...turn,
          id,
          threadKey: turn.threadKey ?? threadKey,
          result: turn.result ?? local?.result,
          citations: turn.citations ?? local?.citations,
          grAnalysis: turn.grAnalysis ?? local?.grAnalysis,
        };
      });
      const incomingIds = new Set(incoming.map((turn) => turn.id));
      const preserveBefore = options?.preserveBefore ?? null;
      const incomingRunIds = new Set(
        incoming.map((turn) => turn.runId).filter((runId): runId is string => Boolean(runId))
      );
      const incomingRunLogs = incoming
        .filter((turn) => turn.runId && turn.runLog)
        .map((turn) => turn.runLog as WorkroomRunLog);
      // The projection replaces a run's local turns, except a file-chip row
      // whose lookup failed on this load: the page cannot say it saved nothing.
      const unresolvedArtifacts = new Set(options?.keepArtifactsForRuns ?? []);
      const replacedByIncomingRun = (turn: WorkroomTurn) =>
        Boolean(turn.runId) &&
        incomingRunIds.has(turn.runId as string) &&
        !(turn.result?.kind === 'artifact_versions' && unresolvedArtifacts.has(turn.runId as string));
      // Local status turns created before run ids were recorded (or by flows
      // that never set one) still describe a run the projection now covers;
      // match them to rebuilt run turns by run-log time overlap.
      const coveredByIncomingRun = (turn: WorkroomTurn) =>
        !turn.runId &&
        Boolean(turn.runLog) &&
        incomingRunLogs.some(
          (log) =>
            (turn.runLog as WorkroomRunLog).startedAt <=
              (log.completedAt ?? Number.MAX_SAFE_INTEGER) &&
            log.startedAt <=
              ((turn.runLog as WorkroomRunLog).completedAt ?? Number.MAX_SAFE_INTEGER)
        );
      // Older transcript pages the refetched window no longer reaches. A
      // local status turn can sit below the window start (it is appended at
      // click time, before its user message is persisted), so this path must
      // apply the same run dedupe as `preserved` — otherwise the projection's
      // rebuilt run turn and the stale local one both render.
      const olderPages =
        preserveBefore == null
          ? []
          : existing.filter(
              (turn) =>
                turn.createdAt < preserveBefore &&
                !incomingIds.has(turn.id) &&
                !replacedByIncomingRun(turn) &&
                !coveredByIncomingRun(turn)
            );
      const olderPageIds = new Set(olderPages.map((turn) => turn.id));
      const preserved = existing.filter(
        (turn) =>
          !incomingIds.has(turn.id) &&
          !olderPageIds.has(turn.id) &&
          !replacedByIncomingRun(turn) &&
          ((turn.role === 'system' &&
            turn.runLog &&
            turn.status !== 'running' &&
            !coveredByIncomingRun(turn)) ||
            Boolean(turn.result))
      );
      return {
        turns: [
          ...state.turns.filter((turn) => turn.threadKey !== threadKey),
          ...olderPages,
          ...preserved,
          ...incoming,
        ].sort((a, b) => a.createdAt - b.createdAt),
      };
    });
  },
  prependThreadTurns: (threadKey, turns) => {
    let added = 0;
    set((state) => {
      const existingIds = new Set(
        state.turns.filter((turn) => turn.threadKey === threadKey).map((turn) => turn.id)
      );
      const fresh = turns.filter((turn) => !existingIds.has(turn.id));
      added = fresh.length;
      if (fresh.length === 0) return {};
      return {
        turns: [
          ...state.turns,
          ...fresh.map((turn) => ({ ...turn, threadKey })),
        ].sort((a, b) => a.createdAt - b.createdAt),
      };
    });
    return added;
  },
  setThreadHistory: (threadKey, patch) =>
    set((state) => ({
      threadHistory: {
        ...state.threadHistory,
        [threadKey]: {
          ...EMPTY_THREAD_HISTORY,
          ...state.threadHistory[threadKey],
          ...patch,
        },
      },
    })),
  pruneThreadTurnsFrom: (threadKey, turnId) => {
    set((state) => {
      const targetIndex = state.turns.findIndex((turn) => turn.threadKey === threadKey && turn.id === turnId);
      if (targetIndex < 0) return {};
      return {
        turns: state.turns.filter((turn, index) => turn.threadKey !== threadKey || index < targetIndex),
      };
    });
  },
  updateTurn: (id, patch) =>
    set((state) => ({
      turns: state.turns.map((t) => (t.id === id ? { ...t, ...patch } : t)),
    })),
  moveTurnToEnd: (id) =>
    set((state) => {
      const index = state.turns.findIndex((turn) => turn.id === id);
      if (index < 0 || index === state.turns.length - 1) return {};
      const turns = [...state.turns];
      const [turn] = turns.splice(index, 1);
      return { turns: [...turns, turn] };
    }),
  setActiveWorkbenchMode: (mode) => set({ activeWorkbenchMode: mode }),
  prefillPrompt: (text, options) =>
    set({ pendingPrompt: { text, nonce: Date.now(), autoSend: options?.autoSend ?? false, displayLabel: options?.displayLabel } }),
  consumePendingPrompt: () => set({ pendingPrompt: null }),
  setTerminalOpen: (terminalOpen) => set({ terminalOpen }),
  setTerminalSessionId: (terminalSessionId) => set({ terminalSessionId }),
  addRunCopy: (copy) =>
    set((state) => ({
      runCopies: {
        ...state.runCopies,
        [copy.sessionId]: copy,
      },
    })),
  updateRunCopy: (sessionId, patch) =>
    set((state) => {
      const existing = state.runCopies[sessionId];
      if (!existing) return {};
      return {
        runCopies: {
          ...state.runCopies,
          [sessionId]: { ...existing, ...patch },
        },
      };
    }),
  upsertWorkbenchSession: (session) => {
    // A late save may resolve after its editor moved to another window.
    if (useWorkbenchTabsStore.getState().detached.has(session.id)) {
      get().hydrateWorkbenchSessions([session]);
      return;
    }
    // Upsert is the "this session is in front of the user" path (open,
    // handoff, import, saves to the visible session), so it also joins the
    // title-bar working set. Bulk record loads go through
    // hydrateWorkbenchSessions instead.
    useWorkbenchTabsStore.getState().openTab(session.id);
    set((state) => ({
      workbenchSessions: {
        ...state.workbenchSessions,
        [session.id]: session,
      },
      activeWorkbenchSessionIds: {
        ...state.activeWorkbenchSessionIds,
        [workbenchProjectKey(session.projectId, session.kind)]: session.id,
      },
    }));
  },
  hydrateWorkbenchSessions: (sessions) =>
    set((state) => {
      if (sessions.length === 0) return {};
      const workbenchSessions = { ...state.workbenchSessions };
      for (const session of sessions) {
        workbenchSessions[session.id] = session;
      }
      return { workbenchSessions };
    }),
  setActiveWorkbenchSession: (projectId, mode, sessionId, opts) => {
    if (useWorkbenchTabsStore.getState().detached.has(sessionId)) return;
    if (opts?.openTab !== false) {
      useWorkbenchTabsStore.getState().openTab(sessionId);
    }
    set((state) => {
      const key = workbenchProjectKey(projectId, mode);
      const workbenchHomePins = { ...state.workbenchHomePins };
      delete workbenchHomePins[key];
      return {
        activeWorkbenchSessionIds: {
          ...state.activeWorkbenchSessionIds,
          [key]: sessionId,
        },
        workbenchHomePins,
      };
    });
  },
  clearActiveWorkbenchSession: (projectId, mode) =>
    set((state) => {
      const key = workbenchProjectKey(projectId, mode);
      const activeWorkbenchSessionIds = { ...state.activeWorkbenchSessionIds };
      delete activeWorkbenchSessionIds[key];
      // An explicit clear is the user choosing HOME; pin it so mount
      // hydration cannot default-activate a session over that choice.
      return {
        activeWorkbenchSessionIds,
        workbenchHomePins: { ...state.workbenchHomePins, [key]: true as const },
      };
    }),
  removeWorkbenchSession: (sessionId) => {
    // A deleted session force-closes its title-bar tab.
    useWorkbenchTabsStore.getState().closeTab(sessionId);
    set((state) => {
      const workbenchSessions = { ...state.workbenchSessions };
      delete workbenchSessions[sessionId];
      const activeWorkbenchSessionIds = Object.fromEntries(
        Object.entries(state.activeWorkbenchSessionIds).filter(([, id]) => id !== sessionId)
      );
      return { workbenchSessions, activeWorkbenchSessionIds };
    });
  },
  updateWorkbenchSession: (sessionId, patch) =>
    set((state) => {
      const existing = state.workbenchSessions[sessionId];
      if (!existing) return {};
      return {
        workbenchSessions: {
          ...state.workbenchSessions,
          [sessionId]: {
            ...existing,
            ...patch,
            updatedAt: patch.updatedAt ?? new Date().toISOString(),
          },
        },
      };
    }),
  appendWorkbenchCommand: (sessionId, body) =>
    set((state) => {
      const existing = state.workbenchSessions[sessionId];
      if (!existing) return {};
      return {
        workbenchSessions: {
          ...state.workbenchSessions,
          [sessionId]: appendWorkbenchCommandRecord(existing, body, existing.patches[0]?.anchor),
        },
      };
    }),
  setPendingSpreadsheetCitationTarget: (target) =>
    set({ pendingSpreadsheetCitationTarget: target }),
  takePendingSpreadsheetCitationTarget: (sessionId) => {
    const target = get().pendingSpreadsheetCitationTarget;
    if (!target || target.sessionId !== sessionId) return null;
    set({ pendingSpreadsheetCitationTarget: null });
    return target;
  },
  setPendingArtifactCitationTarget: (target) =>
    set({ pendingArtifactCitationTarget: target }),
  takePendingArtifactCitationTarget: (sessionId) => {
    const target = get().pendingArtifactCitationTarget;
    if (!target || target.sessionId !== sessionId) return null;
    set({ pendingArtifactCitationTarget: null });
    return target;
  },
  setGridLensAnchors: (sessionId, anchors) =>
    set((state) => ({
      gridLensAnchors: { ...state.gridLensAnchors, [sessionId]: anchors },
    })),
  clearGridLens: (sessionId) =>
    set((state) => {
      const gridLensAnchors = { ...state.gridLensAnchors };
      delete gridLensAnchors[sessionId];
      return { gridLensAnchors };
    }),
  reset: () => {
    set({
      attachments: [],
      turns: [],
      threadHistory: {},
      composerDrafts: {},
      pendingPrompt: null,
      terminalOpen: false,
      terminalSessionId: null,
      runCopies: {},
      runMode: 'work',
      threadRunModes: {},
          threadExecutionModes: {},
      lastExecutionMode: 'work',
      workbenchSessions: {},
      activeWorkbenchSessionIds: {},
      workbenchHomePins: {},
      pendingSpreadsheetCitationTarget: null,
      pendingArtifactCitationTarget: null,
      gridLensAnchors: {},
    });
    useWorkroomRuntimeStore.getState().reset();
  },
}));

// `fullAccess` is the runtime face of the persisted Glass Box switch
// (`agent.askBeforeActing`): every composer toggle and run launch reads
// this one field, and the settings store is the durable source. The sync
// runs on every settings change — including the startup fetch, which is
// how a saved ask-before-acting choice survives a restart.
useSettingsStore.subscribe((state) => {
  const fullAccess = !(state.settings?.agent?.askBeforeActing ?? false);
  if (useSurfaceSessionStore.getState().fullAccess !== fullAccess) {
    useSurfaceSessionStore.setState({ fullAccess });
  }
});
