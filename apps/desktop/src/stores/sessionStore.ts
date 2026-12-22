import type { LlmProvider, Session } from '@/lib/ipc/core';
import type { AppSettings } from '@/lib/ipc/settings';
import { create } from 'zustand';
import { api } from '@/lib/tauri';
import { forkThread as forkConversationThread } from '@/lib/services/conversationService';
import { WORKBENCH_RUNTIME_PREFIX } from '@/lib/services/threadRuntime';
import type { WorkroomRunProvider } from '@/lib/services/workroomRunService';
import { normalizeSurfaceId, toBackendSurfaceId, type SurfaceId } from '@/lib/surfaces';
import { useNavigationStore } from '@/stores/navigationStore';
import { DEFAULT_PROVIDER } from '@/stores/settingsStore';
import { workroomTurnKey, type WorkroomRunMode } from '@/stores/surfaceSessionStore';

type ModelSettings = Pick<AppSettings, 'defaultProvider' | 'groundedResearch'>;

export function researchFollowsAppModel(
  session: Session | null | undefined,
  settings: ModelSettings | null | undefined,
): boolean {
  return session?.providerFollowsApp === true
    || (!session?.providerPinned && !settings?.groundedResearch?.defaultProvider);
}

/**
 * The one owner of "which model does this task run on". The composer's
 * picker, submission, and Grounded Research all ask here.
 *
 * A concrete pick pins the task. Following the app model keeps resolving
 * the current app default, including after a submitted research run.
 */
export function workroomThreadProvider(
  session: Session | null | undefined,
  settings: ModelSettings | null | undefined,
  mode: WorkroomRunMode,
): WorkroomRunProvider {
  if (session?.providerPinned && !session.providerFollowsApp && session.provider.type.trim() && session.provider.model.trim()) {
    return { providerType: session.provider.type, model: session.provider.model, baseUrl: session.provider.baseUrl };
  }
  const configured = mode === 'grounded_research' && !researchFollowsAppModel(session, settings)
    ? settings?.groundedResearch?.defaultProvider ?? settings?.defaultProvider
    : settings?.defaultProvider;
  if (configured?.providerType?.trim() && configured.model?.trim()) {
    return { providerType: configured.providerType, model: configured.model, baseUrl: configured.baseUrl };
  }
  return { ...DEFAULT_PROVIDER };
}

/** Call after local launch preparation, immediately before dispatch. A
 * submitted run retains its visible model for recovery; a later picker
 * choice uses the same serialized persistence path and remains authoritative. */
export async function bindWorkroomRunProvider(
  sessionId: string,
  provider: WorkroomRunProvider,
  inheritAppModel = false,
): Promise<void> {
  const store = useSessionStore.getState();
  const session = store.getSession(sessionId);
  if (!session) throw new Error('Task was not found.');
  if (session.providerPinned) return;
  const followsApp = session.providerFollowsApp === true || inheritAppModel;
  if (
    session.providerFollowsApp &&
    session.provider.type === provider.providerType &&
    session.provider.model === provider.model &&
    session.provider.baseUrl === provider.baseUrl
  ) return;
  await store.updateSessionProvider(sessionId, {
    type: provider.providerType,
    model: provider.model,
    baseUrl: provider.baseUrl,
    apiKeyId: provider.providerType,
  }, followsApp);
}

/** A task's model as last persisted: what a failed pick rolls back to. */
type SavedProviderPick = Pick<Session, 'provider' | 'providerPinned' | 'providerFollowsApp'>;

interface SessionState {
  sessions: Session[];
  loading: boolean;
  error: string | null;
  /**
   * Per task, the chain of model-pick saves, resolving to the pick last
   * persisted. Picks are serialized so a slow first save cannot overwrite a
   * later pick; the chain lives in the store so a reset drops it too.
   */
  providerSaves: Record<string, Promise<SavedProviderPick>>;

  fetchSessions: () => Promise<void>;
  createSession: (
    name: string,
    sessionType: 'terminal' | 'chat' | 'document',
    workingDirectory: string | null,
    provider: LlmProvider,
    surface: SurfaceId,
    projectId?: string | null
  ) => Promise<Session>;
  forkAgentSession: (sourceSessionId: string, name?: string) => Promise<Session>;
  forkAgentSessionAt: (
    sourceSessionId: string,
    forkAfterSequence: number,
    label?: string,
    name?: string
  ) => Promise<Session>;
  deleteSession: (sessionId: string, thread?: 'archive' | 'purge') => Promise<void>;
  updateSession: (session: Session) => Promise<void>;
  updateSessionProvider: (sessionId: string, provider: LlmProvider, followsApp?: boolean) => Promise<void>;
  updateSessionStatus: (sessionId: string, status: Session['status']) => void;
  getSession: (sessionId: string) => Session | undefined;
  renameSession: (sessionId: string, newName: string) => Promise<void>;
  toggleStarSession: (sessionId: string) => Promise<void>;
}

const ACTIVITY_REFRESH_MS = 30_000;

export const useSessionStore = create<SessionState>((set, get) => ({
  sessions: [],
  loading: false,
  error: null,
  providerSaves: {},

  fetchSessions: async () => {
    set({ loading: true, error: null });
    try {
      const sessions = await api.listSessions();

      // Ensure defaults for sessions created before migrations
      set({ sessions: sessions.map((s) => ({
        ...s,
        surface: normalizeSurfaceId(s.surface),
        starred: s.starred ?? false,
        projectId: s.projectId ?? null,
        sortOrder: s.sortOrder ?? 0,
        pinned: s.pinned ?? false,
      })), loading: false });
    } catch (e) {
      set({ error: String(e), loading: false });
    }
  },

  createSession: async (name, sessionType, workingDirectory, provider, surface, projectId) => {
    set({ loading: true, error: null });
    try {
      const session = await api.createSession(
        name,
        sessionType,
        workingDirectory,
        provider,
        toBackendSurfaceId(surface),
        projectId
      );
      set((state) => ({
        sessions: [session, ...state.sessions],
        loading: false,
      }));
      return session;
    } catch (e) {
      set({ error: String(e), loading: false });
      throw e;
    }
  },

  forkAgentSession: async (sourceSessionId, name) => {
    const source = get().sessions.find((s) => s.id === sourceSessionId);
    if (!source) {
      throw new Error('Source thread was not found.');
    }

    set({ loading: true, error: null });
    let forked: Session | null = null;
    try {
      forked = await api.createSession(
        name?.trim() || `${source.name} (fork)`,
        source.sessionType,
        source.workingDirectory ?? null,
        source.provider,
        toBackendSurfaceId(source.surface),
        source.projectId ?? null,
        source.providerPinned === true,
        source.providerFollowsApp === true
      );
      await forkConversationThread({
        threadId: source.id,
        targetThreadId: forked.id,
        title: forked.name,
      });
      set((state) => ({
        sessions: [forked!, ...state.sessions],
        loading: false,
      }));
      return forked;
    } catch (e) {
      if (forked) {
        try {
          await api.deleteSession(forked.id);
        } catch (cleanupError) {
          console.warn('Failed to clean up incomplete fork:', cleanupError);
        }
      }
      set({ error: String(e), loading: false });
      throw e;
    }
  },

  forkAgentSessionAt: async (sourceSessionId, forkAfterSequence, _label, name) => {
    const source = get().sessions.find((s) => s.id === sourceSessionId);
    if (!source) {
      throw new Error('Source thread was not found.');
    }

    set({ loading: true, error: null });
    let forked: Session | null = null;
    try {
      forked = await api.createSession(
        name?.trim() || `${source.name} (from ${forkAfterSequence})`,
        source.sessionType,
        source.workingDirectory ?? null,
        source.provider,
        toBackendSurfaceId(source.surface),
        source.projectId ?? null,
        source.providerPinned === true,
        source.providerFollowsApp === true
      );
      await forkConversationThread({
        threadId: source.id,
        targetThreadId: forked.id,
        fromMessageSequence: forkAfterSequence,
        title: forked.name,
      });
      set((state) => ({
        sessions: [forked!, ...state.sessions],
        loading: false,
      }));
      return forked;
    } catch (e) {
      if (forked) {
        try {
          await api.deleteSession(forked.id);
        } catch (cleanupError) {
          console.warn('Failed to clean up incomplete fork:', cleanupError);
        }
      }
      set({ error: String(e), loading: false });
      throw e;
    }
  },

  deleteSession: async (sessionId, thread) => {
    set({ loading: true, error: null });
    try {
      // The backend stops the Workroom run on this thread. A Workbench dock
      // that adopted the thread runs it under its own runtime id, which only
      // the frontend names; stop that one here. Best effort; no run is fine.
      if (thread) {
        await api.agentStop(`${WORKBENCH_RUNTIME_PREFIX}${sessionId}`).catch(() => undefined);
      }
      await api.deleteSession(sessionId, thread);
      set((state) => ({
        sessions: state.sessions.filter((s) => s.id !== sessionId),
        loading: false,
      }));
    } catch (e) {
      set({ error: String(e), loading: false });
      throw e;
    }
  },

  updateSession: async (session) => {
    try {
      const updated = await api.updateSession(session);
      set((state) => ({
        sessions: state.sessions.map((s) => (s.id === updated.id ? updated : s)),
      }));
    } catch (e) {
      set({ error: String(e) });
      throw e;
    }
  },

  updateSessionProvider: async (sessionId, provider, followsApp = false) => {
    const session = get().getSession(sessionId);
    if (!session) throw new Error('Task was not found.');
    const pick = { provider, providerPinned: !followsApp, providerFollowsApp: followsApp };
    const lastSaved = get().providerSaves[sessionId]
      ?? Promise.resolve({
        provider: session.provider,
        providerPinned: session.providerPinned,
        providerFollowsApp: session.providerFollowsApp,
      });
    set((state) => ({ sessions: state.sessions.map((entry) => entry.id === sessionId ? { ...entry, ...pick } : entry) }));
    const outcome = lastSaved.then(async (saved) => {
      const current = get().getSession(sessionId);
      if (!current) return { saved, failed: false };
      try {
        await api.updateSession({ ...current, ...pick });
        return { saved: pick, failed: false };
      } catch (error) {
        return { saved, failed: true, error };
      }
    });
    const chain = outcome.then(({ saved }) => saved);
    set((state) => ({ providerSaves: { ...state.providerSaves, [sessionId]: chain } }));
    const { saved, failed, error } = await outcome;
    if (get().providerSaves[sessionId] === chain) {
      set((state) => {
        const providerSaves = { ...state.providerSaves };
        delete providerSaves[sessionId];
        if (!failed) return { providerSaves };
        return {
          providerSaves,
          sessions: state.sessions.map((entry) =>
            entry.id === sessionId && entry.provider === provider ? { ...entry, ...saved } : entry),
          error: String(error),
        };
      });
    }
    if (failed) throw error;
  },

  updateSessionStatus: (sessionId, status) => {
    set((state) => {
      const session = state.sessions.find((entry) => entry.id === sessionId);
      if (!session) return state;
      const now = Date.now();
      const elapsed = now - Date.parse(session.lastActivityAt);
      // Thinking and tool events repeat throughout a run. Keep recency
      // moving on long runs without notifying subscribers on every event.
      if (session.status === status && elapsed >= 0 && elapsed < ACTIVITY_REFRESH_MS) {
        return state;
      }
      return {
        sessions: state.sessions.map((entry) =>
          entry === session ? { ...entry, status, lastActivityAt: new Date(now).toISOString() } : entry
        ),
      };
    });
  },

  getSession: (sessionId) => {
    return get().sessions.find((s) => s.id === sessionId);
  },

  renameSession: async (sessionId, newName) => {
    const session = get().sessions.find((s) => s.id === sessionId);
    if (!session) return;
    await get().updateSession({ ...session, name: newName });
  },

  toggleStarSession: async (sessionId) => {
    const session = get().sessions.find((s) => s.id === sessionId);
    if (!session) return;
    await get().updateSession({ ...session, starred: !session.starred });
  },
}));

/** The Workroom task a project's composer shows: the active chat task when
 *  it belongs to that project; otherwise none (the project's new-task
 *  composer). Navigation alone is not enough: the active task can belong
 *  to another project. */
export function activeWorkroomTask(projectId: string | null | undefined): Session | undefined {
  const sessionId = useNavigationStore.getState().activeSessionId.workroom;
  const session = sessionId ? useSessionStore.getState().getSession(sessionId) : undefined;
  return session?.surface === 'workroom'
    && session.sessionType === 'chat'
    && (session.projectId ?? null) === (projectId ?? null)
    ? session
    : undefined;
}

/** The thread key of the composer a project shows. */
export function workroomComposerKey(projectId: string | null | undefined): string {
  return workroomTurnKey(projectId, activeWorkroomTask(projectId)?.id);
}
