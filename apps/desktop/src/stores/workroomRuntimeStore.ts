import type { AgentRuntimeQueueMode } from '@/lib/ipc/agent';
import { create } from 'zustand';
// Type-only: erased at build time, so this does not create a runtime cycle
// with surfaceSessionStore (which imports this store's value). The lane's
// mode used to be a hand-copied union that silently went stale whenever a
// mode was added.
import type { AgentRunMode, WorkroomRunActivityEvent } from '@/stores/surfaceSessionStore';

export interface WorkroomRunLane {
  sessionId: string;
  threadKey?: string;
  label: string;
  startedAt: number;
  runMode?: AgentRunMode;
  providerType?: string;
  model?: string;
  statusTurnId?: string;
  ledgerRunId?: string;
  ledgerUserMessageId?: string;
  /** What the run did before this page loaded, from its saved trace. */
  restoredActivity?: WorkroomRunActivityEvent[];
}

export interface WorkroomQueuedMessage {
  id: string;
  text: string;
  mode: AgentRuntimeQueueMode;
  /** The agent session whose queue holds the message. The application's
   *  drain listener finds the chip by it when no composer is mounted. */
  runtimeId?: string;
}

/** A message that was queued when an update restarted GlassWork. No run
 *  holds it: it waits for the user to send or remove it. */
export interface WorkroomSavedMessage {
  id: string;
  text: string;
}

/** A sent message pulled back into the composer for editing. The next
 *  submit on this thread replaces that message instead of following it. */
export interface WorkroomPendingEdit {
  /** Ledger id of the message being replaced. */
  messageId: string;
  /** Attachments the message carried that could not be restored — their
   *  bytes are gone (app restart). Surfaced, never silently dropped. */
  attachmentsLost: number;
}

interface WorkroomRuntimeState {
  /** In-flight submits keyed by composer/thread scope. */
  submittingScopes: Record<string, boolean>;
  /** Process-local runs. Durable run truth remains in the conversation ledger. */
  activeLanes: WorkroomRunLane[];
  /** Messages waiting to enter an active runtime, keyed by thread. */
  queuedMessages: Record<string, WorkroomQueuedMessage[]>;
  /** Messages saved from before an update, keyed by thread. */
  savedMessages: Record<string, WorkroomSavedMessage[]>;
  /** In-progress message edits, keyed by thread. */
  pendingEdits: Record<string, WorkroomPendingEdit>;
  setSubmitting: (scope: string, value: boolean) => void;
  addLane: (lane: WorkroomRunLane) => void;
  removeLane: (sessionId: string, statusTurnId?: string) => void;
  addQueuedMessage: (
    threadKey: string,
    message: Omit<WorkroomQueuedMessage, 'id'>
  ) => string;
  setQueuedMessageMode: (
    threadKey: string,
    id: string,
    mode: AgentRuntimeQueueMode
  ) => void;
  removeQueuedMessage: (threadKey: string, id: string) => void;
  clearQueuedMessages: (threadKey: string) => void;
  addSavedMessages: (threadKey: string, texts: string[]) => void;
  removeSavedMessage: (threadKey: string, id: string) => void;
  beginEdit: (threadKey: string, edit: WorkroomPendingEdit) => void;
  clearEdit: (threadKey: string) => void;
  reset: () => void;
}

const initialRuntimeState = {
  submittingScopes: {},
  activeLanes: [],
  queuedMessages: {},
  savedMessages: {},
  pendingEdits: {},
} satisfies Pick<
  WorkroomRuntimeState,
  'submittingScopes' | 'activeLanes' | 'queuedMessages' | 'savedMessages' | 'pendingEdits'
>;

/** Volatile Workroom coordination. Nothing in this store survives a restart. */
export const useWorkroomRuntimeStore = create<WorkroomRuntimeState>()((set) => ({
  ...initialRuntimeState,
  setSubmitting: (scope, value) =>
    set((state) => {
      const submittingScopes = { ...state.submittingScopes };
      if (value) submittingScopes[scope] = true;
      else delete submittingScopes[scope];
      return { submittingScopes };
    }),
  addLane: (lane) => set((state) => ({ activeLanes: [...state.activeLanes, lane] })),
  removeLane: (sessionId, statusTurnId) =>
    set((state) => ({
      activeLanes: state.activeLanes.filter((lane) => {
        if (lane.sessionId !== sessionId) return true;
        return statusTurnId ? lane.statusTurnId !== statusTurnId : false;
      }),
    })),
  addQueuedMessage: (threadKey, message) => {
    const id = crypto.randomUUID();
    set((state) => ({
      queuedMessages: {
        ...state.queuedMessages,
        [threadKey]: [...(state.queuedMessages[threadKey] ?? []), { ...message, id }],
      },
    }));
    return id;
  },
  setQueuedMessageMode: (threadKey, id, mode) =>
    set((state) => ({
      queuedMessages: {
        ...state.queuedMessages,
        [threadKey]: (state.queuedMessages[threadKey] ?? []).map((message) =>
          message.id === id ? { ...message, mode } : message
        ),
      },
    })),
  removeQueuedMessage: (threadKey, id) =>
    set((state) => ({
      queuedMessages: {
        ...state.queuedMessages,
        [threadKey]: (state.queuedMessages[threadKey] ?? []).filter(
          (message) => message.id !== id
        ),
      },
    })),
  clearQueuedMessages: (threadKey) =>
    set((state) => {
      if (!state.queuedMessages[threadKey]) return {};
      const queuedMessages = { ...state.queuedMessages };
      delete queuedMessages[threadKey];
      return { queuedMessages };
    }),
  addSavedMessages: (threadKey, texts) =>
    set((state) => ({
      savedMessages: {
        ...state.savedMessages,
        [threadKey]: [
          ...(state.savedMessages[threadKey] ?? []),
          ...texts.map((text) => ({ id: crypto.randomUUID(), text })),
        ],
      },
    })),
  removeSavedMessage: (threadKey, id) =>
    set((state) => ({
      savedMessages: {
        ...state.savedMessages,
        [threadKey]: (state.savedMessages[threadKey] ?? []).filter((message) => message.id !== id),
      },
    })),
  beginEdit: (threadKey, edit) =>
    set((state) => ({ pendingEdits: { ...state.pendingEdits, [threadKey]: edit } })),
  clearEdit: (threadKey) =>
    set((state) => {
      if (!state.pendingEdits[threadKey]) return {};
      const pendingEdits = { ...state.pendingEdits };
      delete pendingEdits[threadKey];
      return { pendingEdits };
    }),
  reset: () => set(initialRuntimeState),
}));
