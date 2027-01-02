import type { AgentConfig } from '@/lib/ipc/agent';
import type { Project } from '@/lib/ipc/core';
import { api } from '@/lib/tauri';
import { artifactWorkbenchHandoff } from '@/lib/artifactCheckpoints';
import {
  artifactVersionOrdinal,
  isVersionSibling,
  isWorkbenchImageFormat,
  workbenchProjectKey,
  newWorkbenchSession,
  promoteArtifactExport,
  workbenchModeLabel,
  type ArtifactAnchor,
  type ArtifactImportModel,
  type WorkbenchSession,
  type WorkbenchMode,
} from '@/lib/workbench';
import {
  appendUserMessage,
  anchorFromCitation,
  listCitations,
  resolveSavedMessageAnchors,
  buildContextForRun,
  ensureThreadForSession,
  finalizeRun,
  hydrateTurnCitations,
  listThreadsForProjects,
  loadFinishedRunStatusTurns,
  loadRunArtifactTurns,
  loadThreadTranscript,
  loadTranscriptArtifactTurns,
  messagesToWorkroomTurns,
  startRun,
  deleteThread,
  type ConversationMessage,
  type ProjectThreadListing,
} from '@/lib/services/conversationService';
import { useAgentStore, type AgentSession } from '@/stores/agentStore';
import { agentAttachmentsFromComposer, type Attachment } from '@/lib/workroom/attachments';
import { persistComposerAttachments } from '@/lib/workroom/attachmentStore';
import { useProjectStore } from '@/stores/projectStore';
import { hasDetachedWorkbenchWindow, useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import { refreshSharedSettings, useSettingsStore } from '@/stores/settingsStore';
import { useSurfaceSessionStore, type WorkroomTurn } from '@/stores/surfaceSessionStore';
import { permissionModeForRun } from '@/lib/permissionMode';
import { buildDurableRunLog } from '@/lib/services/workroomRunService';
import { presentAgentRun, runCompletionText } from '@/lib/runPresentation';
import { recoverableRunStopLabel } from '@/lib/runStopReason';
import {
  agentRunPresentationUnchanged,
  friendlyRunError,
  preserveContextActivity,
} from '@/lib/workroom/runEventPresentation';
import type { WorkroomRunLane } from '@/stores/workroomRuntimeStore';

export type WorkbenchProjectionEvent =
  | 'workbench.session_created'
  | 'workbench.session_imported'
  | 'workbench.session_updated'
  | 'workbench.artifact_exported'
  | 'workbench.version_selected'
  | 'workbench.cell_updated'
  | 'workbench.comment_added'
  /** A human edit applied through the DOCX reader: the payload carries the
   *  applied transaction and its receipt, the same record an agent edit
   *  leaves. Every save writes one, autosaves included; rows are never
   *  merged, and only the Version history groups a version's saves. */
  | 'workbench.docx_applied'
  /** An undo or redo in the DOCX reader's working version: the payload
   *  names `fromRevision` and `toRevision`. `toRevision` is a revision an
   *  earlier `docx_applied` row saved or started from, except another
   *  program's save the reader reloaded: no row produced it, so the row
   *  names it by hash only and it cannot be replayed from the ledger. */
  | 'workbench.docx_undo'
  | 'workbench.docx_redo'
  | 'workbench.slides_applied'
  /** An undo or redo of an applied slides batch: the payload carries the
   *  revision the working version left (`from_revision`) and restored. */
  | 'workbench.slides_undo'
  | 'workbench.slides_redo'
  /** A human edit applied through the PDF reader, carrying the same
   *  transaction-and-receipt record as the DOCX one. */
  | 'workbench.pdf_applied'
  /** An undo or redo in the PDF reader: the working version it rewrote in
   *  place and the revision now in it. */
  | 'workbench.pdf_history_step';

// One process-local, stale-while-revalidate projection for the recent list.
// The SQLite projection remains authoritative; this cache only prevents the
// Workbench home screen from blanking for a second after the host already
// loaded the exact same sessions during surface hydration.
const recentSessionCache = new Map<string, WorkbenchSession[]>();
// A late list response must not bring back a locally deleted document,
// including documents that were only present in the recent-list cache.
const deletedSessionIds = new Set<string>();

function recentSessionCacheKey(args: {
  projectId?: string | null;
  kind?: WorkbenchMode | null;
}): string {
  return `${args.projectId ?? ''}\u0000${args.kind ?? ''}`;
}

function newestFirst(items: WorkbenchSession[]): WorkbenchSession[] {
  return [...items].sort((left, right) => right.updatedAt.localeCompare(left.updatedAt));
}

/** Synchronous cached projection for immediate home rendering. Callers must
 *  still refresh with listWorkbenchSessions in the background. */
export function peekWorkbenchSessions(args: {
  projectId?: string | null;
  kind?: WorkbenchMode | null;
}): WorkbenchSession[] | null {
  const cached = recentSessionCache.get(recentSessionCacheKey(args));
  return cached ? [...cached] : null;
}

export async function listWorkbenchSessions(args: {
  projectId?: string | null;
  kind?: WorkbenchMode | null;
}): Promise<WorkbenchSession[]> {
  // Zustand publishes immutable session records. Capture their identities
  // before the request so changes made while it is in flight win even when
  // two operations share the same timestamp.
  const before = useSurfaceSessionStore.getState().workbenchSessions;
  const loaded = await api.workbenchListSessions<WorkbenchSession>({
    projectId: args.projectId ?? null,
    kind: args.kind ?? null,
  });
  const current = useSurfaceSessionStore.getState().workbenchSessions;
  const merged = new Map<string, WorkbenchSession>();
  for (const session of loaded) {
    const local = current[session.id];
    if (deletedSessionIds.has(session.id) || (before[session.id] && !local)) continue;
    merged.set(session.id, local && (
      local !== before[session.id] || Date.parse(local.updatedAt) > Date.parse(session.updatedAt)
    ) ? local : session);
  }
  for (const local of Object.values(current)) {
    if (local !== before[local.id] && !deletedSessionIds.has(local.id)) merged.set(local.id, local);
  }
  const sessions = newestFirst([...merged.values()].filter((session) =>
    (!args.projectId || session.projectId === args.projectId) && (!args.kind || session.kind === args.kind)
  ));
  recentSessionCache.set(recentSessionCacheKey(args), sessions);
  return [...sessions];
}

export async function deleteWorkbenchSession(
  session: Pick<WorkbenchSession, 'id' | 'threadId'>
): Promise<WorkbenchSession> {
  const sessionId = session.id;
  if (useWorkbenchTabsStore.getState().detached.has(sessionId)) {
    throw new Error('Return this document to Workbench before deleting it.');
  }
  // A run on this document stops first: deleting under it removes the model
  // and ledger rows its tools are still writing. Best effort; no run is fine.
  // The run is keyed by the thread it drives, which for a document that
  // adopted a Workroom thread is not the document's own id.
  await api.agentStop(workbenchRuntimeIdFor(session)).catch(() => undefined);
  const deleted = await api.workbenchDeleteSession<WorkbenchSession>({ sessionId });
  deletedSessionIds.add(sessionId);
  // Workmate chat uses the same deep conversation module as Workroom/Chat.
  // Older sessions may have no thread yet, so transcript cleanup is best
  // effort after the document projection has been removed. An ADOPTED
  // thread is a Workroom conversation this artifact merely joined; it
  // stays. Only the artifact's own thread goes with it.
  if (!session.threadId) {
    await deleteThread(workbenchAgentSessionId(sessionId)).catch(() => undefined);
  }
  for (const [key, sessions] of recentSessionCache) {
    recentSessionCache.set(key, sessions.filter((entry) => entry.id !== sessionId));
  }
  return deleted;
}

export async function createWorkbenchSession(args: {
  projectId?: string | null;
  kind: WorkbenchMode;
  sourcePath?: string | null;
  title?: string | null;
  importModel?: ArtifactImportModel | null;
}): Promise<WorkbenchSession> {
  const session = newWorkbenchSession({
    projectId: args.projectId,
    kind: args.kind,
    sourcePath: args.sourcePath,
    title: args.title,
    importModel: args.importModel,
  });
  return persistWorkbenchSession(session, {
    eventType: args.sourcePath ? 'workbench.session_imported' : 'workbench.session_created',
    payload: {
      projectKey: workbenchProjectKey(args.projectId, args.kind),
      sourcePath: args.sourcePath ?? null,
    },
  });
}

export async function persistWorkbenchSession(
  session: WorkbenchSession,
  args: {
    eventType?: WorkbenchProjectionEvent;
    actor?: 'user' | 'agent' | 'system';
    payload?: Record<string, unknown>;
  } = {}
): Promise<WorkbenchSession> {
  const saved = await api.workbenchUpsertSession<WorkbenchSession>({
    session,
    eventType: args.eventType ?? 'workbench.session_updated',
    actor: args.actor ?? 'user',
    payload: args.payload ?? {},
  });
  deletedSessionIds.delete(saved.id);
  return saved;
}

export async function appendWorkbenchCommand(args: {
  sessionId: string;
  body: string;
  anchor?: ArtifactAnchor | null;
}): Promise<WorkbenchSession | null> {
  return api.workbenchAppendCommand<WorkbenchSession | null>({
    sessionId: args.sessionId,
    body: args.body,
    anchor: args.anchor ? { ...args.anchor } : null,
  });
}

/** Agent-runtime session id for a Workbench artifact session's chat runs.
 * Stable per artifact session so follow-up commands land in the same
 * agent-store transcript, mirroring how a Workroom chat thread reuses
 * one runtime session id across runs. */
export function workbenchAgentSessionId(workbenchSessionId: string): string {
  return `workmate-run:${workbenchSessionId}`;
}

/**
 * The ledger thread an artifact's chat reads and writes. By default that is
 * the artifact's own thread, whose id doubles as its runtime session id;
 * a session that adopted a Workroom conversation carries that thread's id
 * instead (`WorkbenchSession.threadId`).
 */
export function workbenchThreadIdFor(
  session: Pick<WorkbenchSession, 'id' | 'threadId'>
): string {
  return session.threadId || workbenchAgentSessionId(session.id);
}

/**
 * The agent-runtime session id a dock run executes under. For an adopted
 * thread this is `workmate-run:<threadId>` — derived FROM the thread, the
 * way Chat derives `chat:<threadId>` — so the Workroom's own runtime id
 * (the bare thread id) and the dock's never collide on one thread, and
 * `liveRuntimeIdForThread` can find either.
 */
export function workbenchRuntimeIdFor(
  session: Pick<WorkbenchSession, 'id' | 'threadId'>
): string {
  return session.threadId
    ? workbenchAgentSessionId(session.threadId)
    : workbenchAgentSessionId(session.id);
}

/**
 * Threads a Workbench chat may continue: the project's Workroom
 * conversations. Artifact-own and Chat threads are excluded — they are
 * bound to a surface that is not this one.
 */
export async function listAdoptableThreads(
  projectIds: (string | null)[]
): Promise<ProjectThreadListing[]> {
  const listings = await listThreadsForProjects({ projectIds });
  return listings.map(({ projectId, threads }) => ({
    projectId,
    threads: threads?.filter((thread) =>
      thread.mode !== 'workmate' &&
      thread.mode !== 'chat' &&
      !isWorkbenchAgentSession(thread.id)
    ) ?? null,
  }));
}

/**
 * Point an artifact's chat at another thread (or back at its own with
 * null). Only the session record changes: the thread itself is untouched,
 * so a Workroom conversation is never renamed or re-parented by being
 * adopted, and un-adopting never deletes anything.
 */
export async function adoptWorkbenchThread(
  session: WorkbenchSession,
  threadId: string | null
): Promise<WorkbenchSession> {
  return persistWorkbenchSession(
    { ...session, threadId: threadId ?? null },
    {
      eventType: 'workbench.session_updated',
      actor: 'user',
      payload: { threadId: threadId ?? null },
    }
  );
}

/** True when an agent-runtime session id belongs to a Workmate chat run.
 * Global listeners (session status toasts, PTY monitors) use this to leave
 * Workmate runs alone — the chat dock owns their lifecycle UI. */
export function isWorkbenchAgentSession(agentSessionId: string): boolean {
  return agentSessionId.startsWith('workmate-run:');
}

/** Resolve Workmate's typed permission mode from the same full-access
 * sources Workroom uses.
 *
 * Interplay with the ToolGate model-scope check: the auto position maps
 * to `auto` mode (not bypass), so the spreadsheet-model scope binding
 * stays live — a model-backed call against a foreign workbook demotes
 * to approval even while everything else runs promptlessly. Only the
 * legacy `bypass` mode (persisted configs) skips the scope check. */
export function workbenchRunPermissionMode(project: Project | null | undefined) {
  const fullAccess = useSurfaceSessionStore.getState().fullAccess;
  return permissionModeForRun(
    undefined,
    fullAccess || project?.permissionLevel === 'full_access'
  );
}

/** The open artifact's noun in the run preamble, which is where a
 *  Workbench run learns its primary surface. PDFs and images ride the
 *  `word` session kind (WordWorkspace routes on the format), so the format
 *  decides first: run_39e14ff8 was told "The open word document is the
 *  file w9-form.pdf." */
function workbenchSurfaceNoun(session: WorkbenchSession): string {
  const format = session.importModel?.format?.toLowerCase();
  if (isWorkbenchImageFormat(format)) return 'image';
  if (format === 'pdf') return 'PDF document';
  return session.kind === 'spreadsheet' ? 'spreadsheet' : `${workbenchModeLabel(session.kind)} document`;
}

/** Bind a Workmate command to the active artifact.
 *
 * Tool schemas own their operation shapes and examples. Repeating those
 * details here made every request carry a miniature spreadsheet tutorial,
 * encouraged generic SQL scans, and coupled this service to each tool's
 * private interface. The task contributes identity only: active model,
 * source path, the latest version this conversation saved, and the user's
 * words. */
export function workbenchRunTask(
  session: WorkbenchSession,
  command: string,
  workingDirectory?: string | null,
  latestSavedPath?: string | null
): string {
  const lines: string[] = [];
  const spreadsheet = session.importModel?.spreadsheet;
  if (spreadsheet?.modelId) {
    // No sheet list: the session holds the import-time snapshot, which goes
    // stale once a run adds a sheet (L11). The agent's first inspect reads
    // the live names.
    lines.push(
      `Active workbook target: ${spreadsheet.modelId}.` +
        ' Use this exact target to inspect or edit the current workbook; it is already open in Workbench. Use a new path when the user requests a separate workbook.',
      ...(session.sourcePath ? [`Workbook source path: ${session.sourcePath}.`] : []),
      ''
    );
  } else if (session.sourcePath) {
    const noun = workbenchSurfaceNoun(session);
    lines.push(
      `The open ${noun} is the file ${session.sourcePath}.`,
      ...(latestSavedPath ? [`The latest saved version from this conversation is ${latestSavedPath}.`] : []),
      ''
    );
  } else {
    // A legacy or demo session has no file, but the run must still learn
    // which surface it is in.
    lines.push(`The open ${workbenchSurfaceNoun(session)} has no saved file yet.`, '');
  }
  if (workingDirectory) {
    lines.push(
      `Project folder: ${workingDirectory}. Relative paths resolve against this project folder, not the open document's folder. To save beside the open document, use its full source path and a full output path in the same folder. Inspect the project folder to discover supporting document paths when the request depends on them.`,
      ''
    );
  }
  lines.push('User request:', command.trim());
  return lines.join('\n');
}

/** The newest `_vNN` sibling of the open file that this conversation's runs
 *  saved, read from the dock's saved-file chips. A run that saved a new
 *  version leaves the document session on the old file until the user
 *  clicks its chip, so the next run's preamble names it. Only a higher
 *  ordinal counts: the user's own newer reader fork is never called stale. */
export function latestSavedSibling(
  turns: readonly WorkroomTurn[],
  threadKey: string,
  sourcePath: string | null | undefined
): string | null {
  const base = sourcePath ? artifactVersionOrdinal(sourcePath) : null;
  if (base == null) return null;
  let latest: { path: string; ordinal: number } | null = null;
  for (const turn of turns) {
    if (turn.threadKey !== threadKey || turn.result?.kind !== 'artifact_versions') continue;
    for (const { path } of turn.result.versions) {
      const ordinal = artifactVersionOrdinal(path);
      if (ordinal == null || ordinal <= base || !isVersionSibling(sourcePath, path)) continue;
      if (!latest || ordinal > latest.ordinal) latest = { path, ordinal };
    }
  }
  return latest?.path ?? null;
}

let workbenchToolsPromise: Promise<string[]> | null = null;
async function workbenchTools(): Promise<string[]> {
  workbenchToolsPromise ??= api.workroomToolsForProduct('workbench').catch(() => []);
  return workbenchToolsPromise;
}

export interface WorkbenchAgentRunStart {
  agentSessionId: string;
  ledgerRunId: string;
  /** Persisted id of the user message — the transcript keys attachments by it. */
  userMessageId: string;
  providerType: string;
  model: string;
}

interface WorkbenchRunPresentation {
  statusTurnId: string;
  startedAt: number;
}

interface ActiveWorkbenchRun {
  session: WorkbenchSession;
  threadKey: string;
  lane: WorkroomRunLane;
}

// These runs outlive any dock/document view. Register before agent_start:
// a fast completion can arrive before its IPC acknowledgement returns.
const activeWorkbenchRuns = new Map<string, ActiveWorkbenchRun>();

/** A shared runtime can be visible in both windows. Only one projects its answer. */
export function tracksWorkbenchRun(runtimeId: string): boolean {
  return activeWorkbenchRuns.has(runtimeId);
}

/** The document whose chat runs as `runtimeId`, if it still exists. */
export async function workbenchSessionForRuntime(
  runtimeId: string
): Promise<WorkbenchSession | undefined> {
  const sessions = await listWorkbenchSessions({});
  return sessions.find((session) => workbenchRuntimeIdFor(session) === runtimeId);
}

/** Own a run that was already live when the page loaded. */
export function trackWorkbenchRun(run: ActiveWorkbenchRun): void {
  activeWorkbenchRuns.set(run.lane.sessionId, run);
}

async function finishWorkbenchRun(active: ActiveWorkbenchRun, agent: AgentSession): Promise<void> {
  const { session, threadKey, lane } = active;
  const store = useSurfaceSessionStore.getState();
  const response = [...agent.steps].reverse().find((step) => step.type === 'response');
  const error = [...agent.steps].reverse().find((step) => step.type === 'error');
  const stopped = !response && (error?.errorCode === 'user_stop'
    || agent.steps.some((step) => step.type === 'run_stopped' && step.reason === 'user_stop'));
  const failed = !response && !stopped && Boolean(error);
  const completedAt = Date.now();
  if (response?.content?.trim()) {
    // Modern loops finalize before emitting done. Legacy/event-only callers
    // still need the same durable answer before an unmounted dock hydrates.
    const assistantMessageId = response.assistantMessageId ?? (lane.ledgerRunId
      ? (await finalizeRun({ runId: lane.ledgerRunId, status: 'complete', message: { content: response.content } })).message?.id
      : undefined);
    const backendCitations = assistantMessageId
      ? await listCitations(assistantMessageId).catch(() => [])
      : [];
    const anchors = backendCitations.filter((citation) => citation.metadata?.anchorSurface === true).map(anchorFromCitation);
    const citations = backendCitations.filter((citation) => citation.metadata?.anchorSurface !== true);
    const needsRepair = anchors.length === 0;
    const answer = {
      role: 'agent' as const,
      content: response.content,
      threadKey,
      anchors,
      anchorsPending: needsRepair && Boolean(assistantMessageId),
      citations,
    };
    const existing = assistantMessageId && useSurfaceSessionStore.getState().turns.find((turn) => turn.id === assistantMessageId);
    const turnId = existing ? existing.id : store.appendTurn({ id: assistantMessageId ?? undefined, ...answer });
    if (existing) store.updateTurn(turnId, answer);
    if (needsRepair && assistantMessageId) {
      void resolveSavedMessageAnchors(assistantMessageId).then((resolved) => {
        store.updateTurn(turnId, { anchors: resolved.length > 0 ? resolved : anchors, anchorsPending: false });
      }).catch(() => store.updateTurn(turnId, { anchorsPending: false }));
    }
  }
  const errorCode = stopped ? 'user_stop' : error?.errorCode ?? 'agent_error';
  const reason = failed ? friendlyRunError(error?.content ?? '') : '';
  const detail = reason ? `${recoverableRunStopLabel(errorCode) ?? 'Run failed'}: ${reason}` : '';
  let handoff: ConversationMessage | null | undefined;
  if ((failed || stopped) && lane.ledgerRunId) {
    const finalized = await finalizeRun({
      runId: lane.ledgerRunId,
      status: stopped ? 'cancelled' : 'failed',
      message: detail ? { content: detail } : null,
      errorCode,
      errorMessage: stopped ? 'Run stopped by user.' : error?.content ?? 'Run failed.',
    });
    handoff = finalized.message;
  }
  const runLog = stopped
    ? presentAgentRun({ session: agent, lane, status: 'done', completedAt, stopped: true }).runLog
    : await buildDurableRunLog(agent, lane, failed ? 'failed' : 'done', completedAt);
  if (runLog && (failed || stopped)) runLog.stopReason = errorCode;
  if (lane.statusTurnId) store.updateTurn(lane.statusTurnId, {
    content: runCompletionText(failed ? 'failed' : 'done', completedAt - lane.startedAt, stopped, false, errorCode),
    status: failed ? 'failed' : 'done',
    runLog,
  });
  if (handoff) store.appendTurn({ id: handoff.id, role: 'agent', content: handoff.content, threadKey });
  else if (detail) store.appendTurn({ role: 'system', content: detail, threadKey });
  // The run's saved files, whatever its outcome, as the Workroom shows them
  // (appendArtifactVersionTurn): a failed or stopped run can still have
  // written work. A failed lookup shows nothing now; the next transcript
  // load asks again.
  if (lane.ledgerRunId) {
    const saved = await loadRunArtifactTurns(threadKey, [
      { runId: lane.ledgerRunId, projectId: session.projectId ?? null, createdAt: completedAt },
    ]);
    if (saved.status === 'loaded') saved.turns.forEach((turn) => store.appendTurn(turn));
    else console.warn('Could not list the files this run saved', saved.error);
  }
  if (failed || stopped || !lane.ledgerRunId || session.kind !== 'spreadsheet') return;
  // Newest first, but only exports of this session's live model can rename
  // its tab. A separately created workbook remains available in the run's
  // outputs; its file path must never be paired with the old grid model.
  const records = await api.artifactVersionLatestForRuns({ runIds: [lane.ledgerRunId], files: 'saved' });
  const current = useSurfaceSessionStore.getState().workbenchSessions[session.id];
  // Closing/deleting a session while a run finishes must not resurrect it.
  if (!current) return;
  const modelId = current.importModel?.spreadsheet?.modelId;
  if (!modelId || modelId !== session.importModel?.spreadsheet?.modelId) return;
  const exported = records.find((record) =>
    ['xlsx', 'xlsm', 'xls'].includes(record.artifactType.toLowerCase())
    && artifactWorkbenchHandoff(record)?.modelId === modelId
  );
  if (!exported) return;
  const promoted = promoteArtifactExport(current, exported.path, exported.artifactType, { author: 'agent' });
  const saved = await persistWorkbenchSession(promoted, {
    eventType: 'workbench.artifact_exported',
    actor: 'agent',
    payload: { path: exported.path, format: exported.artifactType, artifactVersionId: exported.id, versionId: promoted.currentVersionId },
  });
  // A completed background run updates its document without selecting it
  // over whichever tab the user opened while the run was in flight.
  if (useSurfaceSessionStore.getState().workbenchSessions[session.id]) {
    store.hydrateWorkbenchSessions([saved]);
  }
}

/** Application-lifetime owner of Workbench progress, answers and exports. */
export function initWorkbenchRunListeners(): () => void {
  const reconcile = (
    state = useAgentStore.getState(),
    previous?: ReturnType<typeof useAgentStore.getState>,
  ) => {
    for (const [runtimeId, active] of activeWorkbenchRuns) {
      const agent = state.sessions[runtimeId];
      const previousAgent = previous?.sessions[runtimeId];
      if (previousAgent === agent) continue;
      if (!agent) continue;
      // The preview subscribes to answer text directly. Rebuild the status
      // row only when its presentation or the run's lifecycle changes.
      if (
        agent.isRunning && previousAgent?.isRunning &&
        agentRunPresentationUnchanged(previousAgent, agent)
      ) continue;
      const scoped = { ...agent, steps: agent.steps.filter((step) => step.timestamp >= active.lane.startedAt) };
      if (agent.isRunning) {
        const store = useSurfaceSessionStore.getState();
        const turn = store.turns.find((entry) => entry.id === active.lane.statusTurnId);
        if (!turn) continue;
        const presentation = presentAgentRun({ session: scoped, lane: active.lane, status: 'running' });
        store.updateTurn(turn.id, { content: presentation.content, runLog: preserveContextActivity(turn.runLog, presentation.runLog) });
      } else if (scoped.steps.some((step) => ['response', 'error', 'run_stopped'].includes(step.type))) {
        activeWorkbenchRuns.delete(runtimeId);
        void finishWorkbenchRun(active, scoped).catch((error) => {
          console.error('Could not complete Workbench run', error);
          if (active.lane.statusTurnId) useSurfaceSessionStore.getState().updateTurn(active.lane.statusTurnId, {
            status: 'failed', content: `Could not finish recording this run: ${String(error)}`,
          });
        });
      }
    }
  };
  const unsubscribe = useAgentStore.subscribe(reconcile);
  reconcile();
  return unsubscribe;
}

/** Start Workbench against the artifact's own or adopted ledger thread.
 *  Register presentation before launching so completion never depends on
 *  the dock remaining mounted or on the startup acknowledgement arriving. */
export async function startWorkbenchAgentRun(args: {
  session: WorkbenchSession;
  command: string;
  workingDirectory?: string | null;
  /** Set when this command replaces one the user edited. */
  editOfMessageId?: string | null;
  /** Composer attachments — pasted images reach the model natively. */
  attachments?: Attachment[];
  presentation?: WorkbenchRunPresentation;
}): Promise<WorkbenchAgentRunStart> {
  if (hasDetachedWorkbenchWindow()) {
    // Never launch with an older, more permissive choice from another window.
    await refreshSharedSettings();
    if (args.session.projectId) {
      await useProjectStore.getState().fetchProjects();
      const { error } = useProjectStore.getState();
      if (error) throw new Error(error);
    }
  }
  const settingsState = useSettingsStore.getState();
  const provider = settingsState.settings?.defaultProvider;
  if (!provider?.providerType || !provider.model) {
    throw new Error('Configure a default model in Settings -> Models first.');
  }
  const tools = await workbenchTools();
  const agentSessionId = workbenchRuntimeIdFor(args.session);
  const threadId = workbenchThreadIdFor(args.session);
  const project =
    useProjectStore.getState().projects.find((entry) => entry.id === args.session.projectId) ??
    null;
  const workingDirectory = args.workingDirectory ?? project?.workingDirectory ?? undefined;
  if (!args.session.threadId) {
    // The artifact's own thread carries mode 'workmate' as its kind and the
    // artifact title as its name. importSessionHistory folds pre-ledger
    // chats (persisted in agent_session_history under this same id) into
    // the thread once. An ADOPTED thread is never ensured: ensure rewrites
    // the title with the caller's name and hard-fails on a project
    // mismatch, and append/startRun already take the project from the
    // thread row.
    await ensureThreadForSession(
      { id: agentSessionId, projectId: args.session.projectId ?? null, name: args.session.title },
      'workmate',
      true
    );
  }
  const command = args.command.trim();
  // Durable before anything reads them: the ledger record, the agent
  // payload and the transcript thumbnail all take the store path.
  const attachments = await persistComposerAttachments(args.attachments ?? []);
  const userMessage = await appendUserMessage({
    threadId,
    content: command,
    mode: 'workmate',
    attachments,
    editOfMessageId: args.editOfMessageId ?? null,
  });
  const run = await startRun({
    threadId,
    userMessageId: userMessage.id,
    mode: 'workmate',
    provider: provider.providerType,
    model: provider.model,
  });
  const latestSavedPath =
    args.session.kind === 'spreadsheet'
      ? null
      : latestSavedSibling(useSurfaceSessionStore.getState().turns, `workmate:${threadId}`, args.session.sourcePath);
  const config: AgentConfig = {
    providerType: provider.providerType,
    model: provider.model,
    baseUrl: provider.baseUrl,
    maxIterations: 0, // No turn-count cap; Stop and spending controls still apply.
    tools,
    permissionMode: workbenchRunPermissionMode(project),
    workingDirectory,
    projectId: args.session.projectId ?? null,
    profile: 'workbench',
    // Bind the run to the session's workbook. When the resolved permission
    // mode is NOT bypass, the backend ToolGate only auto-trusts
    // model-backed inspect/spreadsheet_edit calls inside this scope; anything
    // else needs explicit approval in the chat dock. Under bypass the
    // gate bypasses the scope check entirely — Workroom behaves the same.
    spreadsheetModelScope: args.session.importModel?.spreadsheet?.modelId ?? undefined,
    attachments: agentAttachmentsFromComposer(attachments),
    // The open file can sit anywhere on disk; the backend lets the run read
    // it without the outside-the-project prompt.
    workbenchFiles: [args.session.sourcePath, latestSavedPath].filter((path): path is string => Boolean(path)),
    conversationThreadId: threadId,
    conversationRunId: run.id,
  };
  try {
    const builtContext = await buildContextForRun({
      threadId,
      runId: run.id,
      userMessageId: userMessage.id,
      mode: 'workmate',
      currentPrompt: workbenchRunTask(args.session, command, workingDirectory, latestSavedPath),
    });
    if (args.presentation) {
      activeWorkbenchRuns.set(agentSessionId, {
        session: args.session,
        threadKey: `workmate:${threadId}`,
        lane: {
          sessionId: agentSessionId,
          label: 'Workbench chat',
          runMode: 'workmate',
          statusTurnId: args.presentation.statusTurnId,
          startedAt: args.presentation.startedAt,
          ledgerRunId: run.id,
          providerType: provider.providerType,
          model: provider.model,
        },
      });
      useSurfaceSessionStore.getState().updateTurn(args.presentation.statusTurnId, { runId: run.id });
    }
    await useAgentStore.getState().queueAgentRun(agentSessionId, builtContext.prompt, config);
  } catch (error) {
    activeWorkbenchRuns.delete(agentSessionId);
    await finalizeRun({
      runId: run.id,
      status: 'failed',
      errorCode: 'start_failed',
      errorMessage: error instanceof Error ? error.message : String(error),
    }).catch(() => undefined);
    throw error;
  }
  return {
    agentSessionId,
    ledgerRunId: run.id,
    userMessageId: userMessage.id,
    providerType: provider.providerType,
    model: provider.model,
  };
}

/** Display text for a persisted Workmate user message. New runs store the
 * raw command; messages imported from pre-ledger history stored the full
 * agent task (workbook teaching + "User request:\n<command>"). */
export function workbenchDisplayCommand(content: string): string {
  return /User request:\n([\s\S]*)$/.exec(content)?.[1]?.trim() || content;
}

/** Durable chat transcript for a Workbench session: ledger messages plus one
 * rebuilt status turn per finished run, plus each finished run's saved-file
 * chip row — WorkPanel's thread hydration, scoped to the Workmate thread.
 * `unresolvedArtifactRuns` names runs whose file lookup failed, whose chips
 * the caller keeps. Returns no turns when the session has no thread yet (no
 * command has ever run). */
export async function loadWorkbenchChatTranscript(
  threadId: string,
  threadKey: string
): Promise<{ turns: WorkroomTurn[]; unresolvedArtifactRuns: string[] }> {
  const messages = await loadThreadTranscript({ threadId }).catch(
    () => [] as ConversationMessage[]
  );
  const turns = messagesToWorkroomTurns(messages, threadKey).map((turn) =>
    turn.role === 'user' ? { ...turn, content: workbenchDisplayCommand(turn.content) } : turn
  );
  const hydratedTurns = await hydrateTurnCitations(turns);
  const runTurns = await loadFinishedRunStatusTurns(threadId, threadKey);
  const artifacts = await loadTranscriptArtifactTurns(threadKey, messages, runTurns);
  return {
    turns: [...hydratedTurns, ...runTurns, ...artifacts.turns].sort((a, b) => a.createdAt - b.createdAt),
    unresolvedArtifactRuns: artifacts.unresolvedRunIds,
  };
}
