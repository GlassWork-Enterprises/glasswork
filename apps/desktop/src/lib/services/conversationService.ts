import type { ToolCallRecord } from '@/lib/ipc/agent';
import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import type { Session } from '@/lib/ipc/core';
import type { RunCopyReview } from '@/lib/ipc/git';
import type { ConversationCitation, GrAnalysis } from '@/lib/ipc/research';
import { api, tauriInvoke, tauriListen } from '@/lib/tauri';
import { claimFromPrecedingText } from '@/lib/citationHighlight';
import {
  answerAnchorPattern,
  canonicalCitationSourceUri,
  citationMetadataString,
  citationQuote,
  citationSourceTitle,
} from '@/lib/citations';
import {
  parseMessageAttachments,
  recordComposerAttachments,
  recordMessageAttachments,
  toMessageAttachmentDisplay,
  type Attachment,
} from '@/lib/workroom/attachments';
import { parseStudyArtifact } from '@/lib/studyArtifacts';
import { createVisualPlanArtifact, parseProposedPlan, visualPlanDisplayPrompt } from '@/lib/visualPlan';
import { presentLedgerRun } from '@/lib/runPresentation';
import {
  workroomTurnKey,
  type AgentRunMode,
  type ResolvedAnchor,
  type WorkroomRunLane,
  type WorkroomRunLog,
  type WorkroomTurn,
} from '@/stores/surfaceSessionStore';

export type ConversationMode = AgentRunMode | 'chat';

export interface ConversationThread {
  id: string;
  projectId?: string | null;
  title: string;
  mode: ConversationMode | string;
  pinned: boolean;
  sortOrder: number;
  createdAt: string;
  updatedAt: string;
  archivedAt?: string | null;
  activeBranchId?: string | null;
  activeLeafMessageId?: string | null;
  lastRunId?: string | null;
}

export interface ConversationMessage {
  id: string;
  threadId: string;
  projectId?: string | null;
  branchId?: string | null;
  parentMessageId?: string | null;
  role: 'user' | 'assistant' | 'system' | 'tool' | 'status' | string;
  mode: ConversationMode | string;
  content: string;
  contentFormat: string;
  status: 'pending' | 'running' | 'complete' | 'failed' | 'cancelled' | string;
  source: string;
  createdAt: string;
  runId?: string | null;
  retryOfMessageId?: string | null;
  metadata?: Record<string, unknown>;
}

export interface ConversationRun {
  id: string;
  threadId: string;
  projectId?: string | null;
  branchId?: string | null;
  userMessageId: string;
  assistantMessageId?: string | null;
  mode: ConversationMode | string;
  provider?: string | null;
  model?: string | null;
  status: string;
  startedAt: string;
  finishedAt?: string | null;
  durationMs?: number | null;
  errorCode?: string | null;
  errorMessage?: string | null;
  retryOfRunId?: string | null;
  contextSnapshotId?: string | null;
  metadata?: Record<string, unknown>;
}

export interface ConversationRunEvent {
  id: string;
  runId: string;
  threadId: string;
  branchId?: string | null;
  sequence: number;
  eventType: string;
  summary: string;
  detail?: Record<string, unknown>;
  groupId?: string | null;
  parentEventId?: string | null;
  startedAt: string;
  finishedAt?: string | null;
  status: string;
}

export interface ConversationContextSnapshot {
  id: string;
  threadId: string;
  branchId?: string | null;
  runId: string;
  createdAt: string;
  strategy: string;
  tokenBudget?: number | null;
  messages: Record<string, unknown>;
  sources: unknown[];
  omitted: unknown[];
  summary?: string | null;
}

export interface ConversationBuiltContext {
  snapshot: ConversationContextSnapshot;
  prompt: string;
}

export interface ConversationOutput {
  id: string;
  threadId: string;
  branchId?: string | null;
  runId?: string | null;
  kind: string;
  title: string;
  status: string;
  path?: string | null;
  content: Record<string, unknown>;
  createdAt: string;
  updatedAt: string;
}

export interface ConversationSourceRef {
  id: string;
  projectId?: string | null;
  threadId?: string | null;
  sourceType: string;
  title: string;
  uri: string;
  trustedState: string;
  metadata: Record<string, unknown>;
}

export interface ConversationCitationInspection {
  citation: ConversationCitation;
  source: ConversationSourceRef;
  passageText: string;
  excerpt: string;
  claimText?: string | null;
  anchorKind?: string | null;
  anchorLabel?: string | null;
  pageNumber?: number | null;
  slideNumber?: number | null;
  timecodeStartSeconds?: number | null;
  timecodeEndSeconds?: number | null;
  bbox?: [number, number, number, number] | null;
  capturedAt?: string | null;
  snapshotHash?: string | null;
}

export interface ConversationThreadSelection {
  thread: ConversationThread;
  messages: ConversationMessage[];
}

export interface ConversationFinalizedRun {
  run: ConversationRun;
  message?: ConversationMessage | null;
  citations: ConversationCitation[];
}

interface TerminalEvidenceRecord {
  id: string;
  sourceId: string;
  sourceTitle: string;
  location: string;
  sourceType: string;
  anchorKind?: string | null;
  anchorLabel?: string | null;
  pageNumber?: number | null;
  slideNumber?: number | null;
  timecodeStartSeconds?: number | null;
  timecodeEndSeconds?: number | null;
  bbox?: [number, number, number, number] | null;
  sourceOffsetStart?: number | null;
  sourceOffsetEnd?: number | null;
  excerpt: string;
  supportStrength: string;
  passageText: string;
  metadata: Record<string, unknown>;
}

export interface ConversationLedgerEventNotification {
  threadId: string;
  runId?: string | null;
  eventType?: string | null;
  sequence?: number | null;
}

export async function createThread(args: {
  projectId?: string | null;
  title?: string | null;
  mode?: ConversationMode | string | null;
}): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_create_thread', {
    request: {
      projectId: args.projectId ?? null,
      title: args.title ?? null,
      mode: args.mode ?? null,
    },
  });
}

export async function listThreads(
  projectId?: string | null,
  mode?: ConversationMode | string | null,
): Promise<ConversationThread[]> {
  return tauriInvoke<ConversationThread[]>('conversation_list_threads', {
    request: {
      projectId: projectId ?? null,
      mode: mode ?? null,
    },
  });
}

export interface ProjectThreadListing {
  projectId: string | null;
  threads: ConversationThread[] | null;
}

export interface ConversationListThreadsForProjectsRequest {
  projectIds: (string | null)[];
}

export async function listThreadsForProjects(request: ConversationListThreadsForProjectsRequest): Promise<ProjectThreadListing[]> {
  return tauriInvoke('conversation_list_threads_for_projects', { request });
}

export async function selectThread(args: {
  threadId: string;
  limit?: number | null;
}): Promise<ConversationThreadSelection> {
  return tauriInvoke<ConversationThreadSelection>('conversation_select_thread', {
    request: {
      threadId: args.threadId,
      limit: args.limit ?? null,
    },
  });
}

export async function ensureThreadForSession(
  session: Pick<Session, 'id' | 'projectId' | 'name'>,
  mode: ConversationMode,
  importSessionHistory = true,
): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_ensure_thread', {
    request: {
      threadId: session.id,
      projectId: session.projectId ?? null,
      title: session.name,
      mode,
      importSessionHistory,
    },
  });
}

/** Messages fetched per transcript page; older pages load on scroll-up. */
export const TRANSCRIPT_PAGE_SIZE = 120;

export interface ThreadTranscriptWindow {
  /** Cursor for the next older page (oldest loaded message). */
  oldestMessageId: string | null;
  /** createdAt (ms) of the oldest loaded message. */
  windowStart: number | null;
  hasMore: boolean;
}

function transcriptWindow(messages: ConversationMessage[]): ThreadTranscriptWindow {
  const oldest = messages[0] ?? null;
  return {
    oldestMessageId: oldest?.id ?? null,
    windowStart: oldest ? Date.parse(oldest.createdAt) || null : null,
    // The branch walker only returns a short page when it reached the root,
    // so a full page with a parent above it is the exact "more exists"
    // signal. The length check guards against mocks that ignore the limit.
    hasMore: Boolean(oldest?.parentMessageId) && messages.length >= TRANSCRIPT_PAGE_SIZE,
  };
}

function storedRunLog(value: unknown): WorkroomRunLog | null {
  if (!isRecord(value) || typeof value.startedAt !== 'number' || !Array.isArray(value.events)) {
    return null;
  }
  const validEvents = value.events.every(
    (event) => isRecord(event) && typeof event.id === 'string' && typeof event.label === 'string'
  );
  if (!validEvents) return null;
  return value as unknown as WorkroomRunLog;
}

/** A few externally-owned runs (currently the GR orchestrator) preserve an
 * exact final activity snapshot on the assistant message. Prefer it when a
 * legacy or interrupted event sink left the durable trace empty. */
export function restoreStoredRunLogs(
  runTurns: WorkroomTurn[],
  messages: ConversationMessage[]
): WorkroomTurn[] {
  const byRunId = new Map<string, WorkroomRunLog>();
  for (const message of messages) {
    if (!message.runId) continue;
    const runLog = storedRunLog(message.metadata?.runLog);
    if (runLog) byRunId.set(message.runId, runLog);
  }
  if (byRunId.size === 0) return runTurns;
  return runTurns.map((turn) => {
    const runLog = turn.runId ? byRunId.get(turn.runId) : undefined;
    if (!runLog) return turn;
    return {
      ...turn,
      runLog: {
        ...runLog,
        providerType: runLog.providerType ?? turn.runLog?.providerType,
        model: runLog.model ?? turn.runLog?.model,
      },
    };
  });
}

/** Loads the requested message page and the finished-run status turns
 *  in its window. Without a cursor this hydrates or refreshes the latest page. */
export async function loadTranscriptWindow(args: {
  threadId: string;
  threadKey: string;
  beforeMessageId?: string;
}): Promise<LoadedTranscriptPage> {
  const messages = await loadThreadTranscript({
    threadId: args.threadId,
    limit: TRANSCRIPT_PAGE_SIZE,
    beforeMessageId: args.beforeMessageId,
  });
  const window = transcriptWindow(messages);
  const [turns, runTurns] = await Promise.all([
    hydrateTurnCitations(messagesToWorkroomTurns(messages, args.threadKey)),
    loadFinishedRunStatusTurns(args.threadId, args.threadKey, window.hasMore ? window.windowStart : null),
  ]);
  const pageRunTurns = restoreStoredRunLogs(runTurns, messages);
  const artifacts = await loadTranscriptArtifactTurns(args.threadKey, messages, pageRunTurns);
  return {
    turns: [...turns, ...pageRunTurns, ...artifacts.turns].sort(
      (a, b) => a.createdAt - b.createdAt,
    ),
    window,
    unresolvedArtifactRuns: artifacts.unresolvedRunIds,
  };
}

/** One transcript page. `unresolvedArtifactRuns` names runs whose saved-file
 *  lookup FAILED: the page cannot say whether they saved files, so callers
 *  keep the chips they already show for them (never "saved nothing"). */
export interface LoadedTranscriptPage {
  turns: WorkroomTurn[];
  window: ThreadTranscriptWindow;
  unresolvedArtifactRuns: string[];
}

export async function loadTranscriptForSession(
  session: Session,
  mode: ConversationMode,
): Promise<LoadedTranscriptPage & { thread: ConversationThread }> {
  const thread = await ensureThreadForSession(session, mode, true);
  const threadKey = workroomTurnKey(session.projectId ?? null, session.id);
  return { thread, ...(await loadTranscriptWindow({ threadId: thread.id, threadKey })) };
}

/** Loads the page of active-branch messages strictly above `beforeMessageId`.
 *  Returns already-shown run turns too — the store prepend dedupes by id. */
export async function loadOlderTranscriptTurns(args: {
  threadId: string;
  threadKey: string;
  beforeMessageId: string;
}): Promise<LoadedTranscriptPage> {
  return loadTranscriptWindow(args);
}

/** A run whose saved files become one chip row, placed at `createdAt`. */
export interface RunArtifactTarget {
  runId: string;
  projectId?: string | null;
  createdAt: number;
}

/** The saved-file lookup for a set of runs. A failure is its own outcome,
 *  never an empty `turns`: the caller must not read it as "no files". */
export type RunArtifactLookup =
  | { status: 'loaded'; turns: WorkroomTurn[] }
  | { status: 'failed'; runIds: string[]; error: unknown };

/** One run-scoped projection for live completion and transcript recovery.
 * The version ledger owns saved-file identity and the per-run file limit;
 * no second output store is written. */
export async function loadRunArtifactTurns(
  threadKey: string,
  runs: RunArtifactTarget[],
): Promise<RunArtifactLookup> {
  if (runs.length === 0) return { status: 'loaded', turns: [] };
  const runIds = runs.map((run) => run.runId);
  let versions: ArtifactVersionRecord[];
  try {
    versions = await api.artifactVersionLatestForRuns({ runIds, files: 'chips' });
  } catch (error) {
    return { status: 'failed', runIds, error };
  }
  const turns = runs.flatMap((run): WorkroomTurn[] => {
    const latest = versions.filter((version) => version.taskId === run.runId);
    if (latest.length === 0) return [];
    return [{
      id: `artifacts:${run.runId}`,
      runId: run.runId,
      threadKey,
      role: 'agent',
      content: `${latest.length} document version${latest.length === 1 ? '' : 's'} recorded.`,
      createdAt: run.createdAt,
      result: { kind: 'artifact_versions', projectId: run.projectId ?? null, versions: latest },
    }];
  });
  return { status: 'loaded', turns };
}

/** What each run that worked on a copy of the project left there: files to
 *  review, or what became of a copy without any. The engine recorded it when
 *  the run ended (`commands/run_copy.rs`). */
export async function loadRunCopyTurns(
  threadKey: string,
  runs: RunArtifactTarget[],
): Promise<WorkroomTurn[]> {
  if (runs.length === 0) return [];
  try {
    const reviews = await tauriInvoke<RunCopyReview[]>('run_copy_reviews', {
      runIds: runs.map((run) => run.runId),
    });
    return reviews.map((review) => ({
      id: `run-copy:${review.runId}`,
      threadKey,
      role: review.changedFiles.length > 0 ? 'agent' : 'system',
      content: review.message,
      createdAt: runs.find((run) => run.runId === review.runId)?.createdAt ?? Date.now(),
      result: review.changedFiles.length > 0
        ? {
            kind: 'changes',
            cwd: review.runCopyPath,
            baseHead: review.baseHead,
            changedFiles: review.changedFiles,
          }
        : undefined,
    }));
  } catch (error) {
    // No `runId` on these turns, so a card already shown survives this load.
    console.warn('Could not read what runs left in their copies', error);
    return [];
  }
}

/** Every finished run on the page shows its chips, whatever its outcome:
 *  the files its agent selected, or every file it saved when no selection
 *  stands, so a failed, stopped, or empty-answer run keeps its written work.
 *  The chip sits just after the run's answer, or after its status turn when
 *  it ended without one. */
export async function loadTranscriptArtifactTurns(
  threadKey: string,
  messages: ConversationMessage[],
  runTurns: WorkroomTurn[],
): Promise<{ turns: WorkroomTurn[]; unresolvedRunIds: string[] }> {
  const projectId = messages.find((message) => message.projectId)?.projectId ?? null;
  const targets = new Map<string, RunArtifactTarget>();
  for (const message of messages) {
    if (message.role !== 'assistant' || !message.runId) continue;
    if (message.status === 'running' || message.status === 'pending') continue;
    targets.set(message.runId, {
      runId: message.runId,
      projectId: message.projectId ?? projectId,
      createdAt: (Date.parse(message.createdAt) || 0) + 1,
    });
  }
  for (const turn of runTurns) {
    if (!turn.runId || targets.has(turn.runId)) continue;
    targets.set(turn.runId, {
      runId: turn.runId,
      projectId,
      createdAt: (turn.runLog?.completedAt ?? turn.createdAt) + 1,
    });
  }
  const runs = [...targets.values()];
  const [lookup, copies] = await Promise.all([
    loadRunArtifactTurns(threadKey, runs),
    loadRunCopyTurns(threadKey, runs),
  ]);
  if (lookup.status === 'loaded') {
    return { turns: [...lookup.turns, ...copies], unresolvedRunIds: [] };
  }
  console.warn('Could not restore saved run files', lookup.error);
  return { turns: copies, unresolvedRunIds: lookup.runIds };
}

export async function loadThreadTranscript(args: {
  threadId: string;
  limit?: number | null;
  beforeMessageId?: string | null;
}): Promise<ConversationMessage[]> {
  return tauriInvoke<ConversationMessage[]>('conversation_load_transcript', {
    request: {
      threadId: args.threadId,
      limit: args.limit ?? 500,
      beforeMessageId: args.beforeMessageId ?? null,
    },
  });
}

export function subscribeToConversationLedgerEvents(
  handler: (payload: ConversationLedgerEventNotification) => void
): Promise<() => void> {
  return tauriListen<ConversationLedgerEventNotification>(
    'conversation:ledger_event_appended',
    handler
  );
}

/** Subscribe before catching up, so projection changes during registration are not lost. */
export async function watchThreadProjection(
  threadId: string,
  refresh: () => void,
): Promise<() => void> {
  let timer: ReturnType<typeof setTimeout> | null = null;
  const unlisten = await subscribeToConversationLedgerEvents((payload) => {
    if (payload.threadId !== threadId) return;
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      refresh();
    }, 120);
  });
  refresh();
  return () => {
    if (timer !== null) clearTimeout(timer);
    unlisten();
  };
}

export async function renameThread(args: {
  threadId: string;
  title: string;
}): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_rename_thread', {
    request: {
      threadId: args.threadId,
      title: args.title,
    },
  });
}

export async function setThreadMode(args: {
  threadId: string;
  mode: ConversationMode | string;
}): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_set_thread_mode', {
    request: {
      threadId: args.threadId,
      mode: args.mode,
    },
  });
}

export async function pinThread(args: {
  threadId: string;
  pinned: boolean;
}): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_pin_thread', {
    request: {
      threadId: args.threadId,
      pinned: args.pinned,
    },
  });
}

export async function reorderThread(args: {
  threadId: string;
  sortOrder: number;
}): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_reorder_thread', {
    request: {
      threadId: args.threadId,
      sortOrder: args.sortOrder,
    },
  });
}

export async function deleteThread(threadId: string): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_delete_thread', {
    request: { threadId },
  });
}

export async function forkThread(args: {
  threadId: string;
  targetThreadId?: string | null;
  fromMessageId?: string | null;
  fromMessageSequence?: number | null;
  title?: string | null;
}): Promise<ConversationThread> {
  return tauriInvoke<ConversationThread>('conversation_fork_thread', {
    request: {
      threadId: args.threadId,
      targetThreadId: args.targetThreadId ?? null,
      fromMessageId: args.fromMessageId ?? null,
      fromMessageSequence: args.fromMessageSequence ?? null,
      title: args.title ?? null,
    },
  });
}

export async function appendUserMessage(args: {
  threadId: string;
  content: string;
  mode: ConversationMode;
  attachments?: Attachment[];
  /** Display-only label; full content stays in the ledger and model context. */
  displayLabel?: string;
  /** Id of the sent message this one replaces, when the user edited it. */
  editOfMessageId?: string | null;
}): Promise<ConversationMessage> {
  // The ledger stores display metadata only (kind/label/mime): raw pasted
  // image bytes (dataBase64) never enter the database — the agent gets
  // them natively through AgentConfig attachments.
  const display = toMessageAttachmentDisplay(args.attachments ?? []);
  const message = await tauriInvoke<ConversationMessage>('conversation_append_user_message', {
    request: {
      threadId: args.threadId,
      content: args.content,
      mode: args.mode,
      attachments: display,
      displayLabel: args.displayLabel,
      editOfMessageId: args.editOfMessageId ?? null,
    },
  });
  recordMessageAttachments(message.id, display);
  // Keeps the live attachments — bytes included — reachable if the user
  // edits this message later. The ledger copy above cannot do that.
  recordComposerAttachments(message.id, args.attachments ?? []);
  return message;
}

export async function finalizeRun(args: {
  runId: string;
  status: 'complete' | 'failed' | 'cancelled';
  message?: {
    content: string;
    metadata?: Record<string, unknown>;
  } | null;
  citations?: ConversationCitation[];
  citationSourceType?: string;
  errorCode?: string | null;
  errorMessage?: string | null;
}): Promise<ConversationFinalizedRun> {
  const citations = args.message
    ? terminalEvidence(args.message.content, args.citations ?? [], args.citationSourceType)
    : [];
  return tauriInvoke<ConversationFinalizedRun>('conversation_finalize_run', {
    request: {
      runId: args.runId,
      status: args.status,
      message: args.message
        ? { content: args.message.content, metadata: args.message.metadata ?? {} }
        : null,
      citations,
      errorCode: args.errorCode ?? null,
      errorMessage: args.errorMessage ?? null,
    },
  });
}

export async function startRun(args: {
  threadId: string;
  userMessageId: string;
  mode: ConversationMode;
  provider?: string | null;
  model?: string | null;
  metadata?: Record<string, unknown>;
}): Promise<ConversationRun> {
  return tauriInvoke<ConversationRun>('conversation_start_run', {
    request: {
      threadId: args.threadId,
      userMessageId: args.userMessageId,
      mode: args.mode,
      provider: args.provider ?? null,
      model: args.model ?? null,
      metadata: args.metadata ?? {},
    },
  });
}

export async function appendRunEvent(args: {
  runId: string;
  threadId: string;
  eventType: string;
  summary: string;
  detail?: Record<string, unknown>;
  groupId?: string | null;
  parentEventId?: string | null;
  status?: string;
}): Promise<ConversationRunEvent> {
  return tauriInvoke<ConversationRunEvent>('conversation_append_run_event', {
    request: {
      runId: args.runId,
      threadId: args.threadId,
      eventType: args.eventType,
      summary: args.summary,
      detail: args.detail ?? {},
      groupId: args.groupId ?? null,
      parentEventId: args.parentEventId ?? null,
      status: args.status ?? 'complete',
    },
  });
}

export async function buildContextForRun(args: {
  threadId: string;
  runId: string;
  userMessageId: string;
  mode: ConversationMode;
  currentPrompt?: string | null;
  tokenBudget?: number | null;
}): Promise<ConversationBuiltContext> {
  return tauriInvoke<ConversationBuiltContext>('conversation_build_context', {
    request: {
      threadId: args.threadId,
      runId: args.runId,
      userMessageId: args.userMessageId,
      mode: args.mode,
      currentPrompt: args.currentPrompt ?? null,
      tokenBudget: args.tokenBudget ?? null,
    },
  });
}

export async function loadRunTrace(args: {
  runId: string;
}): Promise<ConversationRunEvent[]> {
  return tauriInvoke<ConversationRunEvent[]>('conversation_load_run_trace', {
    request: {
      runId: args.runId,
    },
  });
}

export async function listThreadRuns(threadId: string): Promise<ConversationRun[]> {
  return tauriInvoke<ConversationRun[]>('conversation_list_thread_runs', {
    request: { threadId },
  });
}

export async function listToolCalls(runId: string): Promise<ToolCallRecord[]> {
  return tauriInvoke<ToolCallRecord[]>('conversation_list_tool_calls', {
    request: { runId },
  });
}

/** Finished runs never change, so their rebuilt status turns are cached —
 *  but only once their trace has actually been read. A failed read is
 *  retried on the next load instead of caching a trace-less "completed" turn
 *  that would hide the run's verification warnings for the whole session. */
const finishedRunTurnCache = new Map<string, Omit<WorkroomTurn, 'threadKey'>>();

// Initial hydration and the ledger subscription's catch-up can reach the
// same finished run together. Share its read, including a failure, only
// until it settles so the next refresh can retry.
const pendingFinishedTraces = new Map<string, Promise<ConversationRunEvent[]>>();

function readFinishedTrace(runId: string): Promise<ConversationRunEvent[]> {
  const pending = pendingFinishedTraces.get(runId);
  if (pending) return pending;
  const read = loadRunTrace({ runId }).finally(() => pendingFinishedTraces.delete(runId));
  pendingFinishedTraces.set(runId, read);
  return read;
}

/** Rebuilds one shared status turn per finished run so the same ledger
 *  presentation survives projection refreshes and app reloads on every
 *  surface. User-stopped runs rebuild as a quiet done "Stopped." turn;
 *  app-quit runs (errorCode 'app_quit') rebuild their durable partial
 *  work under a neutral "Run interrupted" turn. */
export async function loadFinishedRunStatusTurns(
  threadId: string,
  threadKey: string,
  windowStart: number | null = null,
): Promise<WorkroomTurn[]> {
  const runs = await listThreadRuns(threadId).catch(() => [] as ConversationRun[]);
  const turns: WorkroomTurn[] = [];
  for (const run of runs) {
    if (!run.finishedAt || run.status === 'running' || run.status === 'pending') continue;
    const cached = finishedRunTurnCache.get(run.id);
    const startedAt = cached?.createdAt ?? (Date.parse(run.startedAt) || Date.now());
    // Older status turns would be orphaned above this page. Their traces
    // will be read when the user loads the page containing their start.
    if (windowStart !== null && startedAt < windowStart) continue;
    if (cached) {
      turns.push({ ...cached, threadKey });
      continue;
    }
    const completedAt = Date.parse(run.finishedAt) || undefined;
    const durationMs = run.durationMs ?? (completedAt ? Math.max(0, completedAt - startedAt) : 0);
    // A user stop is not a failure: the live turn closes as done "Stopped."
    // while the ledger records the abort under errorCode 'user_stop'.
    const userStopped = run.errorCode === 'user_stop';
    // Nor is an app quit mid-run (recorded by the backend startup sweep as
    // errorCode 'app_quit'): the durable partial work rebuilds under a
    // neutral interrupted turn instead of red failure styling.
    const interrupted = run.errorCode === 'app_quit';
    const status = run.status === 'complete' || userStopped || interrupted ? 'done' : 'failed';
    const lane: WorkroomRunLane = {
      sessionId: threadId,
      threadKey,
      label: '',
      startedAt,
      runMode: run.mode as AgentRunMode,
      providerType: run.provider ?? undefined,
      model: run.model ?? undefined,
    };
    let traceUnavailable = false;
    const events = await readFinishedTrace(run.id).catch((error) => {
      console.warn('failed to load run trace', run.id, error);
      traceUnavailable = true;
      return [] as ConversationRunEvent[];
    });
    const presentation = presentLedgerRun({
      events,
      lane,
      status,
      completedAt,
      durationMs,
      stopped: userStopped,
      interrupted,
      stopReason: run.errorCode,
    });
    if (!presentation.runLog) continue;
    const runLog = traceUnavailable
      ? { ...presentation.runLog, traceUnavailable: true }
      : presentation.runLog;
    const turn: Omit<WorkroomTurn, 'threadKey'> = {
      id: `run:${run.id}`,
      runId: run.id,
      role: 'system',
      status,
      content: presentation.content,
      runLog,
      createdAt: startedAt,
    };
    if (!traceUnavailable) finishedRunTurnCache.set(run.id, turn);
    turns.push({ ...turn, threadKey });
  }
  return turns;
}

/** The host owns chooser, pre-publication intent and receipt; the renderer cannot
 * lose the chosen destination by dying between two IPC calls. */
export async function exportWorkbookOutput(output: ConversationOutput): Promise<{ path: string; output: ConversationOutput; warning: string | null } | null> {
  return tauriInvoke('conversation_export_workbook', {
    request: { threadId: output.threadId, outputId: output.id },
  });
}

/** A human-selected, byte-preserving copy; null means the chooser was cancelled. */
export async function saveDocxDraftCopy(threadId: string, outputId: string, expectedSha256: string): Promise<{ path: string; warning: string | null } | null> {
  return tauriInvoke('conversation_save_docx_draft', { request: { threadId, outputId, expectedSha256 } });
}

export async function listOutputs(threadId: string): Promise<ConversationOutput[]> {
  return tauriInvoke<ConversationOutput[]>('conversation_list_outputs', {
    request: { threadId },
  });
}

export async function listCitations(assistantMessageId: string): Promise<ConversationCitation[]> {
  return tauriInvoke<ConversationCitation[]>('conversation_list_citations', {
    request: {
      assistantMessageId,
    },
  });
}

export async function inspectCitation(citationId: string): Promise<ConversationCitationInspection> {
  return tauriInvoke<ConversationCitationInspection>('conversation_inspect_citation', {
    request: {
      citationId,
    },
  });
}

// The citing statement for display number `number` (markers like [2] or
// [1, 3]): the bullet/paragraph preceding the marker's first occurrence.
// Persisted per citation so the source view can highlight the
// claim-supporting passage instead of the chunk's opening.
export function claimSentenceForCitation(answer: string, number: number): string | null {
  const pattern = /\[(\d+(?:\s*[,;]\s*\d+)*)\]/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(answer)) !== null) {
    const numbers = match[1].split(/[^\d]+/).filter(Boolean).map(Number);
    if (!numbers.includes(number)) continue;
    const claim = claimFromPrecedingText(answer.slice(0, match.index));
    if (claim) return claim;
  }
  return null;
}

export function citationPersistenceEntries(
  answer: string,
  citations: ConversationCitation[]
): Array<{ citation: ConversationCitation; displayNumber: number; claimText: string | null }> {
  // Numeric answer markers are positional: [n] means citations[n - 1].
  // Reordering after generation silently attaches claims to the wrong source.
  return citations.map((citation, index) => ({
    citation,
    displayNumber: index + 1,
    claimText: claimSentenceForCitation(answer, index + 1),
  }));
}

function terminalEvidence(
  answer: string,
  citations: ConversationCitation[],
  defaultSourceType?: string,
): TerminalEvidenceRecord[] {
  return citationPersistenceEntries(answer, citations).map(({ citation, claimText }) => {
    const sourceId = citationSourceId(citation);
    const sourceTitle = citationSourceTitle(citation);
    const sourceUri = canonicalCitationSourceUri(citationSourceUri(citation, sourceId));
    const sourceType = citationMetadataString(citation, 'sourceType') ?? defaultSourceType ?? 'source';
    const quote = citationQuote(citation);
    const passageText =
      citation.passageText ??
      citationMetadataString(citation, 'passageText') ??
      citationMetadataString(citation, 'text') ??
      quote;
    const snapshotHash = citationMetadataString(citation, 'snapshotHash');
    return {
      id: citation.id,
      sourceId,
      sourceTitle,
      location: citation.location ?? citation.locationLabel ?? sourceUri,
      sourceType,
      anchorKind: citation.anchorKind ?? null,
      anchorLabel: citation.anchorLabel ?? null,
      pageNumber: citation.pageNumber ?? null,
      slideNumber: citation.slideNumber ?? null,
      timecodeStartSeconds: citation.timecodeStartSeconds ?? null,
      timecodeEndSeconds: citation.timecodeEndSeconds ?? null,
      bbox: citation.bbox ?? null,
      sourceOffsetStart: citation.sourceOffsetStart ?? null,
      sourceOffsetEnd: citation.sourceOffsetEnd ?? null,
      excerpt: quote,
      supportStrength: citation.supportStrength ?? 'source',
      passageText,
      metadata: {
        ...(citation.metadata ?? {}),
        uri: sourceUri,
        originalCitationId:
          citationMetadataString(citation, 'originalCitationId') ?? citation.id,
        sourceId,
        location: citation.location ?? citation.locationLabel ?? null,
        anchorKind: citation.anchorKind ?? null,
        anchorLabel: citation.anchorLabel ?? null,
        pageNumber: citation.pageNumber ?? null,
        slideNumber: citation.slideNumber ?? null,
        timecodeStartSeconds: citation.timecodeStartSeconds ?? null,
        timecodeEndSeconds: citation.timecodeEndSeconds ?? null,
        bbox: citation.bbox ?? null,
        excerpt: quote,
        claimText,
        passageText,
        ...(snapshotHash ? { snapshotHash } : {}),
      },
    };
  });
}

function citationSourceId(citation: ConversationCitation): string {
  return (
    citation.sourceId ??
    citationMetadataString(citation, 'sourceId') ??
    citation.sourceRefId ??
    citation.id
  );
}

function citationSourceUri(citation: ConversationCitation, sourceId: string): string {
  return (
    citationMetadataString(citation, 'uri') ??
    citationMetadataString(citation, 'url') ??
    citation.location ??
    citation.locationLabel ??
    (sourceId ? `knowledge-source:${sourceId}` : 'source')
  );
}

export function messagesToWorkroomTurns(
  messages: ConversationMessage[],
  threadKey: string,
): WorkroomTurn[] {
  return messages.flatMap((message) => {
    const content = message.content.trim();
    if (!content) return [];
    if (message.role === 'tool') return [];
    if (message.source === 'compaction') return [];
    if (message.role === 'system' && message.source === 'simple_loop_import' && !content.startsWith('<compacted_history')) {
      return [];
    }
    const role = message.role === 'assistant' ? 'agent' : message.role === 'status' ? 'system' : message.role;
    if (role !== 'user' && role !== 'agent' && role !== 'system') return [];
    if (role === 'user') {
      recordMessageAttachments(message.id, parseMessageAttachments(message.metadata));
    }
    const turnStatus =
      message.status === 'running' || message.status === 'failed'
        ? message.status
        : message.status === 'cancelled'
          ? 'failed'
          : undefined;
    const metadata = message.metadata ?? {};
    const completedAnswer = role === 'agent' && message.status === 'complete' && metadata.incomplete !== true;
    const groundedAnalysis =
      completedAnswer && metadata.outputKind === 'grounded_answer' && isRecord(metadata.analysis)
        ? (metadata.analysis as unknown as GrAnalysis)
        : null;
    const visualPlan =
      completedAnswer
        ? parseProposedPlan(content) ?? (metadata.outputKind === 'visual_plan' ? createVisualPlanArtifact(content) : null)
        : null;
    // Study artifacts persist the raw fenced answer; re-parse on hydration so
    // reloads render the same viewer as the live run. The engine saves a
    // Workroom answer with no marker, so there the fence alone decides, as it
    // does live. A null parse falls back to the plain text turn, mirroring
    // parseStudyArtifact's contract.
    const studyArtifact =
      completedAnswer && (metadata.outputKind === 'study_artifact'
        || ['work', 'plan', 'code'].includes(message.mode))
        ? parseStudyArtifact(content)
        : null;
    return [{
      id: message.id,
      role,
      content: visualPlan ? 'Visual plan ready.' : role === 'user' ? visualPlanDisplayPrompt(content) : content,
      displayLabel: role === 'user' && typeof metadata.displayLabel === 'string'
        && metadata.displayLabel === 'Implement approved plan' ? metadata.displayLabel : undefined,
      threadKey,
      status: turnStatus,
      runId: message.runId ?? undefined,
      citations: groundedAnalysis?.citations,
      grAnalysis: groundedAnalysis ?? undefined,
      result: groundedAnalysis
        ? {
            kind: 'gr',
            projectId: message.projectId ?? null,
            analysis: groundedAnalysis,
          }
        : visualPlan
          ? {
              kind: 'visual_plan',
              projectId: message.projectId ?? null,
              title: visualPlan.title,
              mdx: visualPlan.mdx,
              summary: visualPlan.summary,
              status: 'draft',
            }
          : studyArtifact
            ? {
                kind: 'artifact',
                projectId: message.projectId ?? null,
                artifact: studyArtifact,
              }
            : undefined,
      createdAt: Date.parse(message.createdAt) || Date.now(),
    }];
  });
}

export async function hydrateTurnCitations(turns: WorkroomTurn[]): Promise<WorkroomTurn[]> {
  const agentTurns = turns.filter((turn) => turn.role === 'agent' && turn.id);
  if (agentTurns.length === 0) return turns;
  const loaded = await Promise.all(
    agentTurns.map(async (turn): Promise<readonly [
      string,
      { citations: ConversationCitation[]; anchors: ResolvedAnchor[] },
    ]> => {
      try {
        const citations = await listCitations(turn.id);
        const persistedAnchors = citations
          .filter((citation) => citation.metadata?.anchorSurface === true)
          .map(anchorFromCitation);
        const repairedAnchors =
          persistedAnchors.length === 0 && hasExplicitAnswerAnchors(turn.content)
            ? await resolveSavedMessageAnchors(turn.id)
            : [];
        return [turn.id, { citations, anchors: persistedAnchors.length > 0 ? persistedAnchors : repairedAnchors }] as const;
      } catch {
        return [turn.id, { citations: [], anchors: [] }] as const;
      }
    })
  );
  const byMessageId = new Map(
    loaded.filter(([, value]) => value.citations.length > 0 || value.anchors.length > 0)
  );
  if (byMessageId.size === 0) return turns;
  return turns.map((turn) => {
    const loadedValue = byMessageId.get(turn.id);
    if (!loadedValue) return turn;
    const citations = loadedValue.citations.filter(
      (citation) => citation.metadata?.anchorSurface !== true
    );
    // Artifact cards render citations from the result, not the turn.
    const result =
      turn.result?.kind === 'artifact' ? { ...turn.result, citations } : turn.result;
    return { ...turn, citations, anchors: loadedValue.anchors, result };
  });
}

function hasExplicitAnswerAnchors(content: string): boolean {
  return answerAnchorPattern().test(content);
}

interface ResolvedAnswerAnchorPayload {
  kind: string;
  reference: string;
  modelId?: string | null;
  sourcePath?: string | null;
  sheetName?: string | null;
  cellRef?: string | null;
  rangeRef?: string | null;
  alive: boolean;
  role: string;
  displayValue?: string | null;
  formula?: string | null;
  sourceId?: string | null;
}

/** Recover navigable legacy references, never historical values from current state.
 * Only durable citation metadata can establish a captured answer value.
 */
export async function resolveSavedMessageAnchors(
  assistantMessageId: string
): Promise<ResolvedAnchor[]> {
  const anchors = await tauriInvoke<ResolvedAnswerAnchorPayload[]>(
    'conversation_resolve_message_anchors',
    { request: { assistantMessageId } }
  );
  return anchors.map((anchor) => ({
    kind: anchor.kind,
    reference: anchor.reference,
    modelId: anchor.modelId,
    sourcePath: anchor.sourcePath,
    sheetName: anchor.sheetName,
    cellRef: anchor.cellRef,
    rangeRef: anchor.rangeRef,
    alive: anchor.alive,
    role: anchor.role,
    liveValueSnapshot: null,
    formula: null,
    sourceId: anchor.sourceId,
  }));
}

export function anchorFromCitation(citation: ConversationCitation): ResolvedAnchor {
  const metadata = citation.metadata ?? {};
  const text = (key: string) => typeof metadata[key] === 'string' ? metadata[key] as string : null;
  return {
    kind: text('anchorKind') ?? 'cell',
    reference: text('anchorRef') ?? citation.anchorLabel ?? '',
    modelId: text('modelId'),
    sourcePath: text('sourcePath'),
    sheetName: text('sheetName'),
    cellRef: text('cellRef'),
    rangeRef: text('rangeRef'),
    alive: metadata.alive === true,
    role: text('role') ?? 'ghost',
    liveValueSnapshot: text('liveValueSnapshot'),
    formula: text('formula'),
    sourceId: text('sourceId'),
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}
