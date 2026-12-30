import { recoverableRunStopLabel } from '@/lib/runStopReason';
import { prepareRun } from './runPreparation';
import { isUserStopError } from './threadRuntime';
import { agentAttachmentsFromComposer } from '@/lib/workroom/attachments';
import type { AgentConfig } from '@/lib/ipc/agent';
import type { Project, Session } from '@/lib/ipc/core';
import type { FileChange, RunCopyCleanup } from '@/lib/ipc/git';
import type { ConversationCitation, GrAnalysis } from '@/lib/ipc/research';
import type { AppSettings } from '@/lib/ipc/settings';
import { api } from '@/lib/tauri';
import { useContextUsageStore } from '@/stores/contextUsageStore';
import {
  conversationContextTokenBudget,
  resolveModelContextWindow,
} from '@/lib/modelContext';
import { showError } from '@/lib/toast';
import { isAgentCompletionHandledExternally } from '@/lib/services/agentCompletionRegistry';
import { summarizeAttachment, type Attachment } from '@/lib/workroom/attachments';
import { buildVisualPlanPrompt, parseProposedPlan } from '@/lib/visualPlan';
import { parseStudyArtifact } from '@/lib/studyArtifacts';
import { outputSuggestsUnsupported } from '@/lib/grAnswerGuards';
import { permissionModeForRun } from '@/lib/permissionMode';
import { launchForRunMode, type WorkroomRunProfile } from '@/lib/workroom/runModes';
import {
  anchorFromCitation,
  appendUserMessage,
  buildContextForRun,
  createOutput,
  ensureThreadForSession,
  finalizeRun,
  listCitations,
  loadRunTrace,
  loadRunArtifactTurns,
  startRun,
} from '@/lib/services/conversationService';
import {
  friendlyRunError,
} from '@/lib/workroom/runEventPresentation';
import {
  presentAgentRun,
  presentLedgerRun,
  runCompletionText,
} from '@/lib/runPresentation';
import { useAgentStore, type AgentSession, type AgentStep } from '@/stores/agentStore';
import { bindWorkroomRunProvider, useSessionStore } from '@/stores/sessionStore';
import {
  useSurfaceSessionStore,
  workroomTurnKey,
  type AgentRunMode,
  type WorkroomRunActivityEvent,
  type WorkroomRunCopy,
  type WorkroomRunLane,
  type WorkroomRunLog,
  type WorkroomRunMode,
  type WorkroomTurn,
} from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';
import { playCompletionChime } from '@/lib/completionSound';
import { loadProjectSpreadsheetSourceBinding } from '@/lib/workroomModelSources';

export interface WorkroomRunProvider {
  providerType: string;
  model: string;
  baseUrl?: string;
}

interface WorkroomRunLedgerSeed {
  userMessageId?: string | null;
  runId?: string | null;
}

export function initialWorkroomRunLog(
  runMode: AgentRunMode,
  startedAt = Date.now(),
  provider?: Pick<WorkroomRunProvider, 'providerType' | 'model'>,
): WorkroomRunLog {
  return {
    startedAt,
    status: 'running',
    runMode,
    ...(provider?.providerType ? { providerType: provider.providerType } : {}),
    ...(provider?.model ? { model: provider.model } : {}),
    events: [
      {
        id: `${startedAt}:context`,
        label: runMode === 'plan' ? 'Preparing plan context' : 'Preparing context',
        category: 'context',
        timestamp: startedAt,
      },
    ],
  };
}

// One cached manifest PER PROFILE. A single 'workroom' slot was fine while
// every Workroom run shared one tool list; Code fetches a different, much
// narrower one, and a shared slot would hand whichever profile asked first
// to every later run.
const workroomToolsByProfile = new Map<WorkroomRunProfile, Promise<string[]>>();

export function runCitationsFromAgentSteps(steps: AgentStep[]): ConversationCitation[] {
  const citations: ConversationCitation[] = [];
  const seen = new Set<string>();
  for (const step of steps) {
    if (step.type !== 'tool_result' && step.type !== 'tool_execution_end') continue;
    if (step.isError) continue;
    // 'search'/'inspect' are the live tools; 'web_research'/'url_fetch'
    // survive for historical traces (pre-facade runs).
    const isSearch = step.toolName === 'search' || step.toolName === 'web_research';
    const isFetch = step.toolName === 'inspect' || step.toolName === 'url_fetch';
    if (!isSearch && !isFetch) continue;
    const output = parseToolJson(step.toolResult);
    if (!output) continue;
    // A web search returns a results array; a URL fetch returns one page
    // object. inspect results without a URL shape (file/spreadsheet reads)
    // fall out naturally below because they carry no url field.
    const entries = isSearch
      ? Array.isArray(output.results)
        ? output.results
        : []
      : [output];
    for (const entry of entries) {
      if (!isRecord(entry)) continue;
      const url =
        stringField(entry, 'canonicalUrl') ??
        stringField(entry, 'url') ??
        stringField(entry, 'requestedUrl');
      if (!url || seen.has(url)) continue;
      const title = stringField(entry, 'title') ?? url;
      const snippets = Array.isArray(entry.snippets) ? entry.snippets.filter(isRecord) : [];
      const firstSnippet = snippets[0];
      const excerpt =
        (firstSnippet ? stringField(firstSnippet, 'excerpt') : null) ??
        stringField(entry, 'searchSnippet') ??
        stringField(entry, 'snippet') ??
        truncateCitationText(stringField(entry, 'text') ?? '');
      if (!excerpt) continue;
      seen.add(url);
      citations.push({
        id: `web_${stableCitationKey(url)}`,
        sourceId: stableCitationKey(url),
        sourceTitle: title,
        location: url,
        locationLabel: url,
        quote: excerpt,
        excerpt,
        supportStrength: 'source',
        metadata: {
          sourceType: 'web',
          uri: url,
          url,
          title,
          provider: stringField(output, 'provider') ?? step.toolName,
          passageText: stringField(entry, 'text') ?? excerpt,
          snippet: excerpt,
        },
      });
    }
  }
  return citations;
}

function parseToolJson(value: string | undefined): Record<string, unknown> | null {
  if (!value) return null;
  const evidenceHeader = '\n\nCiteable evidence (numbers are stable for this entire run):';
  const evidenceIndex = value.indexOf(evidenceHeader);
  const rawValue = evidenceIndex >= 0 ? value.slice(0, evidenceIndex) : value;
  try {
    const parsed = JSON.parse(rawValue);
    return isRecord(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function stringField(value: Record<string, unknown>, key: string): string | null {
  const field = value[key];
  return typeof field === 'string' && field.trim() ? field : null;
}

function truncateCitationText(value: string): string {
  const trimmed = value.replace(/\s+/g, ' ').trim();
  if (!trimmed) return '';
  return trimmed.length > 600 ? `${trimmed.slice(0, 597).trim()}...` : trimmed;
}

function stableCitationKey(value: string): string {
  let hash = 5381;
  for (let index = 0; index < value.length; index += 1) {
    hash = ((hash << 5) + hash) ^ value.charCodeAt(index);
  }
  return (hash >>> 0).toString(36);
}

/** The tool manifest the Rust registry publishes for one run profile.
 *  Cached for the process; a failed fetch caches an empty list so the run
 *  falls back to the backend's own defaults instead of retrying per run. */
export function ensureWorkroomToolsLoaded(
  profile: WorkroomRunProfile = 'workroom'
): Promise<string[]> {
  const cached = workroomToolsByProfile.get(profile);
  if (cached) return cached;
  const pending = api
    .workroomToolsForProduct(profile)
    .catch(() => [] as string[]);
  workroomToolsByProfile.set(profile, pending);
  return pending;
}

interface LaunchWorkroomRunArgs {
  task: string;
  provider: WorkroomRunProvider;
  sessionOverride?: Session;
  existingStatusTurnId?: string;
  visibleTask?: string;
  ledger?: WorkroomRunLedgerSeed;
  settings?: AppSettings | null;
  project?: Project | null;
  attachments: Attachment[];
  fullAccess: boolean;
  runMode: WorkroomRunMode;
  runOnCopy: boolean;
  ensureChatThread: (task: string, provider: WorkroomRunProvider) => Promise<Session>;
  setActiveSession: (sessionId: string) => void;
  queueAgentRun: (sessionId: string, task: string, config: AgentConfig) => Promise<void>;
  appendTurn: (
    turn: Omit<WorkroomTurn, 'id' | 'createdAt' | 'threadKey'> & {
      id?: string;
      threadKey?: string;
    }
  ) => string;
  updateTurn: (id: string, patch: Partial<WorkroomTurn>) => void;
  removeLane: (sessionId: string, statusTurnId?: string) => void;
  addLane: (lane: WorkroomRunLane) => void;
  addRunCopy: (copy: WorkroomRunCopy) => void;
  updateRunCopy: (sessionId: string, patch: Partial<WorkroomRunCopy>) => void;
}

export async function launchWorkroomRun(args: LaunchWorkroomRunArgs): Promise<void> {
  // One typed table decides BOTH halves of a mode's launch identity, so the
  // profile and the posture can never disagree about which mode this is.
  const launch = launchForRunMode(args.runMode);
  // The manifest is independent of session/worktree provisioning. Fetch it
  // while those finish, then record the resolved ceiling before starting.
  // Mark the prefetch handled immediately: if an earlier await throws first,
  // the await below never runs and the rejection would otherwise go
  // unhandled. Awaiting the original still surfaces its error.
  const toolsReady = ensureWorkroomToolsLoaded(launch.profile);
  void toolsReady.catch(() => {});
  const agentSettings = args.settings?.agent;
  const permissionMode = permissionModeForRun(
    launch.requestedPermissionMode,
    args.fullAccess || args.project?.permissionLevel === 'full_access'
  );
  let preparedCopy: WorkroomRunCopy | null = null;
  let runCopySessionId: string | null = null;
  let statusTurnId: string | null = args.existingStatusTurnId ?? null;
  let ledgerRunId: string | null = null;
  let preparation: ReturnType<typeof prepareRun> | undefined;

  try {
    let runWorkingDirectory = args.project?.workingDirectory?.trim() || null;
    let runCopyNotice: string | null = null;
    if (args.runOnCopy) {
      const baseCwd = runWorkingDirectory;
      if (!baseCwd) {
        throw new Error('Run on a copy requires a git-backed project folder.');
      }
      const seed = crypto.randomUUID();
      const copy = await api.gitWorktreePrepareRunCopy(baseCwd, seed);
      preparedCopy = {
        ...copy,
        sessionId: '',
        createdAt: Date.now(),
        status: 'running',
      };
      runCopyNotice = `Run on a copy is active. This run will work in ${copy.path} on ${copy.branch}; its changed files will be listed here for review. Nothing is merged into your project: the changes stay on that branch.`;
      runWorkingDirectory = copy.path;
    }

    const visibleTask = args.visibleTask ?? args.task;
    const created = args.sessionOverride ?? await args.ensureChatThread(visibleTask, args.provider);
    preparation = prepareRun(created.id);
    const ledgerThread = await ensureThreadForSession(created, args.runMode, true);
    let ledgerUserMessageId = args.ledger?.userMessageId ?? null;
    if (!ledgerUserMessageId) {
      const persistedUser = await appendUserMessage({
        threadId: ledgerThread.id,
        content: visibleTask,
        mode: args.runMode,
        attachments: args.attachments,
      });
      ledgerUserMessageId = persistedUser.id;
    }
    const tools = await toolsReady;
    if (args.ledger?.runId) {
      ledgerRunId = args.ledger.runId;
    } else {
      const ledgerRun = await startRun({
        threadId: ledgerThread.id,
        userMessageId: ledgerUserMessageId!,
        mode: args.runMode,
        provider: args.provider.providerType,
        model: args.provider.model,
        // The ledger has to answer "what was this run allowed to do?"
        // after the fact. The posture alone does not say it — the tool
        // ceiling is half the answer, and Code's whole point is a narrower
        // ceiling — so record the resolved profile and manifest too.
        metadata: {
          permissionMode: permissionMode ?? null,
          runOnCopy: args.runOnCopy,
          profile: launch.profile,
          tools,
        },
      });
      ledgerRunId = ledgerRun.id;
    }

    useContextUsageStore.getState().markRunStarted(
      ledgerThread.id,
      args.provider.providerType,
      args.provider.model,
    );

    runCopySessionId = created.id;
    const threadProjectId = created.projectId ?? args.project?.id ?? null;
    const threadKey = workroomTurnKey(threadProjectId, created.id);
    if (preparedCopy) {
      preparedCopy = { ...preparedCopy, sessionId: created.id };
      args.addRunCopy(preparedCopy);
    }
    args.setActiveSession(created.id);
    if (runCopyNotice) {
      args.appendTurn({
        role: 'system',
        content: runCopyNotice,
        threadKey,
      });
    }

    const runStartedAt = Date.now();
    const runLog = initialWorkroomRunLog(args.runMode, runStartedAt, args.provider);
    if (statusTurnId) {
      args.updateTurn(statusTurnId, {
        content: args.runMode === 'plan' ? 'Drafting a plan...' : 'Gathering context...',
        status: 'running',
        runId: ledgerRunId ?? undefined,
        runLog,
      });
    } else {
      statusTurnId = args.appendTurn({
        role: 'system',
        content: args.runMode === 'plan' ? 'Drafting a plan...' : 'Gathering context...',
        status: 'running',
        runId: ledgerRunId ?? undefined,
        runLog,
        threadKey,
      });
    }

    args.addLane({
      sessionId: created.id,
      threadKey,
      label: visibleTask.slice(0, 60) + (visibleTask.length > 60 ? '...' : ''),
      startedAt: runStartedAt,
      runMode: args.runMode,
      providerType: args.provider.providerType,
      model: args.provider.model,
      statusTurnId,
      ledgerRunId,
      ledgerUserMessageId,
    });

    if (!ledgerRunId || !ledgerUserMessageId) {
      throw new Error('Conversation ledger run was not initialized.');
    }

    // Spreadsheet scope has only two deterministic priority signals: a
    // file the user attached/selected, or a path/filename they explicitly
    // wrote. Otherwise conversation-linked artifacts are made available
    // without trying to resolve pronouns or semantic relevance in code.
    // Model metadata and source binding do not depend on one another. A
    // remote context-length lookup must not serialize the local file reads.
    const [spreadsheetBinding, contextWindowTokens] = await preparation.wait(Promise.all([
      api.artifactVersionList({ sessionId: created.id, limit: 12 })
        .catch(() => [])
        .then((conversationArtifacts) => loadProjectSpreadsheetSourceBinding(args.project?.id, {
          prompt: visibleTask,
          conversationArtifacts,
          attachedPaths: args.attachments
            .filter((attachment) => attachment.kind === 'file')
            .map((attachment) => attachment.locator),
        })),
      resolveModelContextWindow(
        args.provider.providerType,
        args.provider.model,
        args.provider.baseUrl,
      ),
    ]));
    preparation.check();
    const agentPrompt = args.runMode === 'plan' ? buildVisualPlanPrompt(args.task) : args.task;
    const sourceAwarePrompt = spreadsheetBinding.promptContext
      ? `${agentPrompt}\n\n${spreadsheetBinding.promptContext}`
      : agentPrompt;
    const builtContext = await preparation.wait(buildContextForRun({
      threadId: ledgerThread.id,
      runId: ledgerRunId,
      userMessageId: ledgerUserMessageId,
      mode: args.runMode,
      currentPrompt: sourceAwarePrompt,
      tokenBudget: conversationContextTokenBudget(contextWindowTokens),
    }));
    if (statusTurnId) {
      args.updateTurn(statusTurnId, {
        content: args.runMode === 'plan' ? 'Plan context ready.' : 'Context ready.',
        runLog: {
          ...runLog,
          events: [
            ...runLog.events,
            {
              id: `${runStartedAt}:context-built`,
              label: 'Built conversation context',
              category: 'context',
              timestamp: Date.now(),
            },
          ],
        },
      });
    }

    await bindWorkroomRunProvider(created.id, args.provider);
    preparation.check();
    await args.queueAgentRun(created.id, builtContext.prompt, {
      providerType: args.provider.providerType,
      model: args.provider.model,
      contextWindowTokens,
      baseUrl: args.provider.baseUrl,
      maxIterations: 0, // No turn-count cap; Stop and spending controls still apply.
      tools,
      permissionMode,
      workingDirectory: runWorkingDirectory ?? undefined,
      projectId: args.project?.id ?? null,
      profile: launch.profile,
      spreadsheetModelScopes: spreadsheetBinding.modelIds,
      bashAllowlist: agentSettings?.bashAllowlist,
      conversationThreadId: ledgerThread.id,
      conversationRunId: ledgerRunId,
      attachments: agentAttachmentsFromComposer(args.attachments),
      pinnedConstraints: [],
    });
  } catch (error) {
    await handleLaunchFailure({
      error,
      ledgerRunId,
      statusTurnId,
      runCopySessionId,
      preparedCopy,
      updateTurn: args.updateTurn,
      removeLane: args.removeLane,
      updateRunCopy: args.updateRunCopy,
    });
  } finally {
    preparation?.release();
  }
}

async function handleLaunchFailure(args: {
  error: unknown;
  ledgerRunId: string | null;
  statusTurnId: string | null;
  runCopySessionId: string | null;
  preparedCopy: WorkroomRunCopy | null;
  updateTurn: (id: string, patch: Partial<WorkroomTurn>) => void;
  removeLane: (sessionId: string, statusTurnId?: string) => void;
  updateRunCopy: (sessionId: string, patch: Partial<WorkroomRunCopy>) => void;
}) {
  const stopped = isUserStopError(args.error);
  if (args.ledgerRunId) {
    await finalizeRun({
      runId: args.ledgerRunId,
      status: stopped ? 'cancelled' : 'failed',
      errorCode: stopped ? 'user_stop' : 'start_failed',
      errorMessage: args.error instanceof Error ? args.error.message : String(args.error),
    }).catch(() => undefined);
  }

  if (args.statusTurnId) {
    const state = useSurfaceSessionStore.getState();
    const laneStillActive = useWorkroomRuntimeStore.getState().activeLanes.some(
      (lane) =>
        lane.sessionId === args.runCopySessionId && lane.statusTurnId === args.statusTurnId
    );
    const statusTurn = state.turns.find((turn) => turn.id === args.statusTurnId);
    if (laneStillActive || statusTurn?.status === 'running') {
      args.updateTurn(args.statusTurnId, {
        content: stopped ? runCompletionText('done', 0, true) : 'Run could not start.',
        status: stopped ? 'done' : 'failed',
        ...(stopped && statusTurn?.runLog ? { runLog: { ...statusTurn.runLog, completedAt: Date.now(), status: 'done' as const } } : {}),
      });
    }
    if (args.runCopySessionId) {
      args.removeLane(args.runCopySessionId, args.statusTurnId);
    }
  }

  if (args.preparedCopy) {
    if (args.runCopySessionId) {
      args.updateRunCopy(args.runCopySessionId, {
        status: 'error',
        message: args.error instanceof Error ? args.error.message : String(args.error),
      });
    }
    await api
      .gitWorktreeCleanupRunCopy(
        args.preparedCopy.baseCwd,
        args.preparedCopy.path,
        args.preparedCopy.branch
      )
      .catch(() => undefined);
  }

  if (!stopped) showError(
    args.error instanceof Error ? args.error : new Error(String(args.error)),
    'Failed to start session'
  );
}

export async function buildDurableRunLog(
  session: AgentSession | undefined,
  lane: WorkroomRunLane | undefined,
  status: Exclude<WorkroomRunLog['status'], 'running'>,
  completedAt?: number
): Promise<WorkroomRunLog | undefined> {
  if (!lane?.ledgerRunId) {
    return presentAgentRun({ session, lane, status, completedAt }).runLog;
  }
  try {
    const runLog = presentLedgerRun({
      events: await loadRunTrace({ runId: lane.ledgerRunId }),
      lane,
      status,
      completedAt,
      durationMs: Math.max(0, (completedAt ?? Date.now()) - lane.startedAt),
    }).runLog;
    if (runLog && runLog.events.length > 0) {
      return runLog;
    }
  } catch (error) {
    console.warn('failed to load durable run trace', error);
    // The live steps carry no verification warnings: say the trace is
    // missing rather than present the run as cleanly completed.
    const live = presentAgentRun({ session, lane, status, completedAt }).runLog;
    return live && { ...live, traceUnavailable: true };
  }
  return presentAgentRun({ session, lane, status, completedAt }).runLog;
}

export function runLogsEqual(left?: WorkroomRunLog, right?: WorkroomRunLog): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.status === right.status &&
    left.stopReason === right.stopReason &&
    left.startedAt === right.startedAt &&
    left.completedAt === right.completedAt &&
    left.runMode === right.runMode &&
    left.providerType === right.providerType &&
    left.model === right.model &&
    runActivityEventsEqual(left.events, right.events)
  );
}

function runActivityEventsEqual(
  left: WorkroomRunActivityEvent[],
  right: WorkroomRunActivityEvent[],
): boolean {
  if (left.length !== right.length) return false;
  return left.every((event, index) => {
    const other = right[index];
    return (
      event.id === other.id &&
      event.label === other.label &&
      event.category === other.category &&
      event.tone === other.tone &&
      event.timestamp === other.timestamp &&
      event.detail === other.detail &&
      event.fullText === other.fullText &&
      event.duration === other.duration &&
      event.groupId === other.groupId &&
      event.aggregationKey === other.aggregationKey &&
      event.nextStep === other.nextStep &&
      event.progressPhase === other.progressPhase &&
      JSON.stringify(event.details ?? []) === JSON.stringify(other.details ?? []) &&
      JSON.stringify(event.narrativeDetails ?? []) === JSON.stringify(other.narrativeDetails ?? []) &&
      JSON.stringify(event.sourceEventIds ?? []) === JSON.stringify(other.sourceEventIds ?? []) &&
      JSON.stringify(event.technicalDetails ?? []) === JSON.stringify(other.technicalDetails ?? []) &&
      JSON.stringify(event.technicalEvidence ?? []) === JSON.stringify(other.technicalEvidence ?? [])
    );
  });
}

function findPendingLane(sessionId: string): WorkroomRunLane | undefined {
  const state = useSurfaceSessionStore.getState();
  const turnById = new Map(state.turns.map((turn) => [turn.id, turn]));
  const matching = [...useWorkroomRuntimeStore.getState().activeLanes]
    .reverse()
    .filter((lane) => lane.sessionId === sessionId);
  return (
    matching.find(
      (lane) => lane.statusTurnId && turnById.get(lane.statusTurnId)?.status === 'running'
    ) ?? matching[0]
  );
}

export interface WorkroomAgentCompletionDeps {
  activeProjectId: string | null;
  appendTurn: LaunchWorkroomRunArgs['appendTurn'];
  updateTurn: LaunchWorkroomRunArgs['updateTurn'];
  removeLane: (sessionId: string, statusTurnId?: string) => void;
  updateRunCopy: LaunchWorkroomRunArgs['updateRunCopy'];
  /** The files a run changed in its copy, against the copy's base commit.
   * Rejects when git cannot answer. */
  fetchRunCopyChangedFiles: (copyPath: string, baseHead: string) => Promise<FileChange[]>;
  /** Asks the backend to remove a run copy. The backend decides, and keeps
   * any copy that still holds work. */
  cleanupRunCopy: (runCopy: WorkroomRunCopy) => Promise<RunCopyCleanup>;
  handledRunTurns: Set<string>;
}

/**
 * Keys that identify "this run's terminal event has already been projected".
 *
 * Phase-agnostic on purpose. A run has one terminal outcome, so whichever
 * handler arrives first claims it and the others must stand down. The two
 * handlers used to write DISJOINT grammars into this one set — done wrote
 * `<session>:done:<id>` while error wrote a bare `<id>` — so a done key could
 * never suppress an error projection of the same run. That mattered because
 * the done path removes its lane only after `await buildDurableRunLog`: a late
 * `error` step landing inside that await still found the lane alive, appended
 * "Run failed:" underneath a completed answer, and re-finalized the run.
 *
 * Several ids because any one of them may be absent; matching on any is what
 * establishes identity when the others are undefined.
 */
function terminalHandlingKeys(
  sessionId: string,
  lane: WorkroomRunLane | undefined,
  messageId?: string | null
): string[] {
  return [lane?.ledgerRunId, lane?.statusTurnId, messageId]
    .filter((id): id is string => Boolean(id))
    .map((id) => `${sessionId}:terminal:${id}`);
}

/** True when this run's terminal event was already projected; claims it if not. */
function claimTerminalHandling(
  handled: Set<string>,
  keys: string[]
): boolean {
  if (keys.some((key) => handled.has(key))) return false;
  keys.forEach((key) => handled.add(key));
  return true;
}

/** The answer of a Grounded Research run that went on while the page
 * reloaded. Its own flow (grRunService) finishes every other one and was lost
 * with the page, so the engine's own citations are recorded here instead. */
function restoredGroundedAnalysis(
  lane: WorkroomRunLane | undefined,
  answer: string,
  agent: AgentSession | undefined,
): GrAnalysis | null {
  if (lane?.runMode !== 'grounded_research') return null;
  const question = useSurfaceSessionStore
    .getState()
    .turns.find((turn) => turn.id === lane.ledgerUserMessageId);
  return {
    query: question?.content ?? '',
    mode: 'ask',
    answer,
    citations: agent?.resolvedCitations ?? [],
    claims: [],
    contradictions: [],
    unsupported: outputSuggestsUnsupported(answer),
  };
}

/** Record the user's Stop of such a run. The page keeps a Grounded Research
 * run's ledger; the engine finishes every other stopped run itself. */
export async function finishStoppedRestoredResearch(lane: WorkroomRunLane): Promise<void> {
  if (lane.runMode !== 'grounded_research' || !lane.ledgerRunId) return;
  if (isAgentCompletionHandledExternally(lane.sessionId)) return;
  await finalizeRun({
    runId: lane.ledgerRunId,
    status: 'cancelled',
    errorCode: 'user_stop',
    errorMessage: 'Run stopped by user.',
  });
}

export async function handleWorkroomAgentDone(
  payload: { sessionId: string; content: string; assistantMessageId?: string | null },
  deps: WorkroomAgentCompletionDeps
): Promise<void> {
  // Grounded Research runs are driven end-to-end by grRunService and
  // persist their own assistant message with full citation metadata —
  // handling them here too wrote a second, metadata-less copy.
  if (isAgentCompletionHandledExternally(payload.sessionId)) return;
  const session = useSessionStore.getState().getSession(payload.sessionId);
  if (!session || session.surface !== 'workroom') return;
  const lane = findPendingLane(payload.sessionId);
  // Equal answers from different runs are ordinary. Only a run/message
  // identity can establish that a terminal event has already been handled.
  const handledKeys = terminalHandlingKeys(
    payload.sessionId,
    lane,
    payload.assistantMessageId
  );
  if (!claimTerminalHandling(deps.handledRunTurns, handledKeys)) return;

  const completedAt = Date.now();
  const responseContent = payload.content.trim();
  const threadKey = workroomTurnKey(session.projectId ?? deps.activeProjectId ?? null, payload.sessionId);

  if (responseContent.length === 0) {
    await markEmptyResponseFailure(payload.sessionId, threadKey, lane, completedAt, deps);
    await appendArtifactVersionTurn(session, lane, deps);
    return;
  }

  if (lane?.statusTurnId) {
    const runLog = await buildDurableRunLog(
      useAgentStore.getState().sessions[payload.sessionId],
      lane,
      'done',
      completedAt
    );
    deps.updateTurn(lane.statusTurnId, {
      content: runLog
        ? runCompletionText('done', completedAt - runLog.startedAt)
        : 'Run complete.',
      status: 'done',
      runLog,
    });
    deps.removeLane(payload.sessionId, lane.statusTurnId);
  } else if (lane) {
    // Same rule as the failure path: a lane that outlives its terminal event
    // pins a "Working" spinner whose Stop button is a no-op, because the
    // backend run is already gone. `statusTurnId` is optional, so this is the
    // only thing standing between an absent status turn and a stuck surface.
    deps.removeLane(payload.sessionId, undefined);
  }

  playCompletionChime();
  const visualPlan = lane?.runMode === 'plan' ? parseProposedPlan(responseContent) : null;
  const isVisualPlan = visualPlan !== null;
  const agent = useAgentStore.getState().sessions[payload.sessionId];
  const grounded = restoredGroundedAnalysis(lane, responseContent, agent);
  // Exactly one valid glasswork:study fence upgrades the answer to a
  // structured artifact card; anything else stays a plain text turn.
  const studyArtifact = visualPlan || grounded ? null : parseStudyArtifact(responseContent);
  const tabProjectId = session.projectId ?? deps.activeProjectId ?? null;
  let completedTurnId: string | null = null;
  let persistedAssistantMessageId: string | null = null;
  const runCitationDrafts = grounded?.citations ?? runCitationsFromAgentSteps(agent?.steps ?? []);

  if (responseContent.length > 0 || visualPlan) {
    // Agent-loop completions are already durable. Externally driven runs use
    // the same atomic terminal operation when the backend did not finish them.
    const backendMessageId = payload.assistantMessageId ?? null;
    const messageMetadata = visualPlan
      ? {
          outputKind: 'visual_plan',
          title: visualPlan.title,
          summary: visualPlan.summary,
        }
      : studyArtifact
        ? {
            outputKind: 'study_artifact',
            title: studyArtifact.title,
          }
        : grounded
          ? {
              outputKind: 'grounded_answer',
              citationCount: grounded.citations.length,
              analysis: grounded,
            }
          : {};
    const finalized = backendMessageId
      ? {
          message: { id: backendMessageId },
          citations: await listCitations(backendMessageId).catch(() => []),
        }
      : lane?.ledgerRunId
        ? await finalizeRun({
            runId: lane.ledgerRunId,
            status: 'complete',
            message: { content: responseContent, metadata: messageMetadata },
            citations: runCitationDrafts,
            citationSourceType: grounded ? 'knowledge' : 'web',
          }).catch((error) => {
            console.warn('failed to finalize completed run', error);
            return null;
          })
        : null;
    const persistedAssistant = finalized?.message ?? null;
    persistedAssistantMessageId = persistedAssistant?.id ?? null;
    const backendCitations = finalized?.citations ?? [];
    const completedAnchors = backendCitations
      .filter((citation) => citation.metadata?.anchorSurface === true)
      .map(anchorFromCitation);
    const sourceCitations = backendCitations.filter(
      (citation) => citation.metadata?.anchorSurface !== true
    );
    const completedCitations = sourceCitations.length > 0 ? sourceCitations : runCitationDrafts;
    completedTurnId = deps.appendTurn({
      id: persistedAssistantMessageId ?? undefined,
      role: 'agent',
      content: isVisualPlan ? 'Visual plan ready.' : responseContent,
      threadKey,
      citations: completedCitations,
      anchors: completedAnchors,
      grAnalysis: grounded ?? undefined,
      result: visualPlan
        ? {
            kind: 'visual_plan',
            projectId: tabProjectId,
            title: visualPlan.title,
            mdx: visualPlan.mdx,
            summary: visualPlan.summary,
            status: 'draft',
          }
        : studyArtifact
          ? {
              kind: 'artifact',
              projectId: tabProjectId,
              artifact: studyArtifact,
              citations: completedCitations,
            }
          : grounded
            ? { kind: 'gr', projectId: tabProjectId, analysis: grounded }
            : undefined,
    });
  }

  if (visualPlan && completedTurnId && lane?.ledgerRunId) {
    await createOutput({
      id: `plan:${completedTurnId}`,
      threadId: session.id,
      runId: lane.ledgerRunId,
      kind: 'plan',
      title: visualPlan.title,
      status: 'ready',
      content: {
        outputTabKind: 'visual_plan',
        mdx: visualPlan.mdx,
        summary: visualPlan.summary,
        status: 'draft',
      },
    }).catch((error) => console.warn('failed to persist plan output', error));
  }

  await appendArtifactVersionTurn(session, lane, deps);
  await handleRunCopyDone(payload.sessionId, session, threadKey, lane, deps);
}

export async function handleWorkroomAgentError(
  payload: { sessionId: string; error: string; errorCode?: string | null },
  deps: WorkroomAgentCompletionDeps
): Promise<void> {
  // Externally driven runs (Grounded Research) surface their own errors.
  if (isAgentCompletionHandledExternally(payload.sessionId)) return;
  const session = useSessionStore.getState().getSession(payload.sessionId);
  if (!session || session.surface !== 'workroom') return;
  const lane = findPendingLane(payload.sessionId);
  const handledKeys = terminalHandlingKeys(payload.sessionId, lane);
  if (handledKeys.length > 0 && !claimTerminalHandling(deps.handledRunTurns, handledKeys)) {
    return;
  }
  const friendlyError = friendlyRunError(payload.error);

  if (lane?.statusTurnId) {
    const completedAt = Date.now();
    const runLog = await buildDurableRunLog(
      useAgentStore.getState().sessions[payload.sessionId],
      lane,
      'failed',
      completedAt
    );
    if (runLog && payload.errorCode) runLog.stopReason = payload.errorCode;
    deps.updateTurn(lane.statusTurnId, {
      content: runLog
        ? `${runCompletionText('failed', completedAt - runLog.startedAt, false, false, payload.errorCode)}: ${friendlyError}`
        : `${recoverableRunStopLabel(payload.errorCode) ?? 'Run failed'}: ${friendlyError}`,
      status: 'failed',
      runLog,
    });
    deps.removeLane(payload.sessionId, lane.statusTurnId);
  } else if (lane) {
    // A lane without a status turn must still be removed on terminal
    // failure — leaving it alive pins a "Working" spinner whose Stop
    // button is a no-op (the backend run is already gone).
    deps.removeLane(payload.sessionId, undefined);
  }

  if (lane?.ledgerRunId) {
    await finalizeRun({
      runId: lane.ledgerRunId,
      status: 'failed',
      errorCode: payload.errorCode ?? 'agent_error',
      errorMessage: payload.error,
    }).catch((error) => console.warn('failed to persist run failure', error));
  }

  const threadKey = workroomTurnKey(session.projectId ?? deps.activeProjectId ?? null, payload.sessionId);
  deps.appendTurn({
    role: 'system',
    content: `${recoverableRunStopLabel(payload.errorCode) ?? 'Run failed'}: ${friendlyError}`,
    threadKey,
  });

  await appendArtifactVersionTurn(session, lane, deps);
  await handleRunCopyError(payload.sessionId, session, threadKey, lane, deps);
}

async function markEmptyResponseFailure(
  sessionId: string,
  threadKey: string,
  lane: WorkroomRunLane | undefined,
  completedAt: number,
  deps: WorkroomAgentCompletionDeps
) {
  if (lane?.ledgerRunId) {
    await finalizeRun({
      runId: lane.ledgerRunId,
      status: 'failed',
      errorCode: 'empty_response',
      errorMessage: 'The selected model returned an empty response.',
    }).catch((error) => console.warn('failed to persist empty-response run failure', error));
  }
  const runLog = await buildDurableRunLog(
    useAgentStore.getState().sessions[sessionId],
    lane,
    'failed',
    completedAt
  );
  if (lane?.statusTurnId) {
    deps.updateTurn(lane.statusTurnId, {
      content: runLog
        ? runCompletionText('failed', completedAt - runLog.startedAt)
        : 'Run failed.',
      status: 'failed',
      runLog,
    });
    deps.removeLane(sessionId, lane.statusTurnId);
  } else if (lane) {
    // An empty response is a terminal failure like any other: the lane must go.
    deps.removeLane(sessionId, undefined);
  }
  deps.appendTurn({
    role: 'system',
    content:
      'Run failed: The selected model returned an empty response. Try again or choose another model.',
    threadKey,
  });
}

/** The transcript chip row shows THIS run's written files only, whatever
 * the run's outcome: a failed, stopped, or empty-answer run can still have
 * saved work. The backend stamps each recorded version with the
 * conversation run id (task_id), so the query is run-scoped; a run that
 * recorded nothing shows no chips. Never fall back to session- or
 * project-wide versions — that resurfaces stale files from earlier runs as
 * if this run wrote them. */
export async function appendArtifactVersionTurn(
  session: Session,
  lane: WorkroomRunLane | undefined,
  deps: Pick<WorkroomAgentCompletionDeps, 'activeProjectId' | 'appendTurn'>
) {
  const runId = lane?.ledgerRunId ?? null;
  if (!runId) return;
  const projectId = session.projectId ?? deps.activeProjectId ?? null;
  const lookup = await loadRunArtifactTurns(workroomTurnKey(projectId, session.id), [{
    runId,
    projectId,
    createdAt: Date.now(),
  }]);
  if (lookup.status === 'failed') {
    // No chip is not "no files": a reload looks the run up again.
    console.warn('Could not list the files this run saved', lookup.error);
    return;
  }
  for (const turn of lookup.turns) deps.appendTurn(turn);
}

/** Only a copy still marked running belongs to the run that just ended.
 * Nothing clears the entry once a copy is handled, so a later run in the same
 * session, on a copy or not, would otherwise report the old copy again. */
function isRunCopyOfEndingRun(runCopy: WorkroomRunCopy | undefined): runCopy is WorkroomRunCopy {
  return runCopy?.status === 'running';
}

/** The files a run changed in its copy, or null when git could not say.
 * The run worked in the copy, so that is where to look: the base folder was
 * clean when the copy was prepared. Null keeps the copy, because a failed
 * check is not "no changes". */
async function runCopyChangedFiles(
  sessionId: string,
  runCopy: WorkroomRunCopy,
  threadKey: string,
  deps: WorkroomAgentCompletionDeps
): Promise<FileChange[] | null> {
  try {
    return await deps.fetchRunCopyChangedFiles(runCopy.path, runCopy.baseHead);
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    const message = `Could not check run copy ${runCopy.branch} for changes, so it was kept at ${runCopy.path}: ${reason}`;
    deps.updateRunCopy(sessionId, { status: 'error', message });
    deps.appendTurn({ role: 'system', content: message, threadKey });
    return null;
  }
}

function runCopyCleanupMessage(
  outcome: RunCopyCleanup,
  runCopy: WorkroomRunCopy,
  reason: string
): string {
  switch (outcome) {
    case 'removed':
      return `${reason} Removed run copy ${runCopy.branch}.`;
    case 'kept_changes':
      return `Kept run copy ${runCopy.branch} at ${runCopy.path}: it has uncommitted or git-ignored files, such as build output. Delete that folder when you no longer need it; GlassWork clears its record at the next launch.`;
    case 'kept_branch':
      return `Removed the run copy folder but kept branch ${runCopy.branch}: it has commits that exist nowhere else.`;
    case 'kept_running':
      return `Kept run copy ${runCopy.branch} at ${runCopy.path}: a program the agent started is still running there. Delete that folder when you no longer need it; GlassWork clears its record at the next launch.`;
  }
}

/** Asks the backend to remove a copy that showed no changes. The backend
 * makes the decision, so the transcript reports what it did: a copy it kept
 * stays reviewable, not failed. */
async function requestRunCopyCleanup(
  sessionId: string,
  runCopy: WorkroomRunCopy,
  threadKey: string,
  reason: string,
  deps: WorkroomAgentCompletionDeps
) {
  try {
    const outcome = await deps.cleanupRunCopy(runCopy);
    const message = runCopyCleanupMessage(outcome, runCopy, reason);
    deps.updateRunCopy(sessionId, {
      status: outcome === 'kept_changes' || outcome === 'kept_running' ? 'ready' : 'cleaned',
      message,
    });
    deps.appendTurn({ role: 'system', content: message, threadKey });
  } catch (error) {
    deps.updateRunCopy(sessionId, { status: 'error', message: String(error) });
    deps.appendTurn({
      role: 'system',
      content: `Run copy cleanup failed for ${runCopy.branch}: ${String(error)}`,
      threadKey,
    });
  }
}

async function handleRunCopyDone(
  sessionId: string,
  session: Session,
  threadKey: string,
  lane: WorkroomRunLane | undefined,
  deps: WorkroomAgentCompletionDeps
) {
  const runCopy = useSurfaceSessionStore.getState().runCopies[sessionId];
  if (!isRunCopyOfEndingRun(runCopy)) return;

  const nextFiles = await runCopyChangedFiles(sessionId, runCopy, threadKey, deps);
  if (!nextFiles) return;
  if (nextFiles.length === 0) {
    await requestRunCopyCleanup(sessionId, runCopy, threadKey, 'Run copy produced no file changes.', deps);
    return;
  }

  deps.updateRunCopy(sessionId, {
    status: 'ready',
    message: `${nextFiles.length} file${nextFiles.length === 1 ? '' : 's'} ready to review from the run copy.`,
  });
  deps.appendTurn({
    role: 'agent',
    content: `${nextFiles.length} file${nextFiles.length === 1 ? '' : 's'} changed.`,
    threadKey,
    result: {
      kind: 'changes',
      cwd: runCopy.path,
      baseHead: runCopy.baseHead,
      changedFiles: nextFiles,
    },
  });
  if (lane?.ledgerRunId) {
    await createOutput({
      id: `review_changes:${lane.ledgerRunId}`,
      threadId: session.id,
      runId: lane.ledgerRunId,
      kind: 'review_changes',
      title: 'Run file changes',
      status: 'ready',
      path: runCopy.path,
      content: {
        changedFiles: nextFiles,
        runCopyPath: runCopy.path,
        baseHead: runCopy.baseHead,
        branch: runCopy.branch,
      },
    }).catch((error) => console.warn('failed to persist review output', error));
  }
}

async function handleRunCopyError(
  sessionId: string,
  session: Session,
  threadKey: string,
  lane: WorkroomRunLane | undefined,
  deps: WorkroomAgentCompletionDeps
) {
  const runCopy = useSurfaceSessionStore.getState().runCopies[sessionId];
  if (!isRunCopyOfEndingRun(runCopy)) return;

  const nextFiles = await runCopyChangedFiles(sessionId, runCopy, threadKey, deps);
  if (!nextFiles) return;
  if (nextFiles.length === 0) {
    await requestRunCopyCleanup(
      sessionId,
      runCopy,
      threadKey,
      'Failed run copy produced no file changes.',
      deps
    );
    return;
  }
  deps.updateRunCopy(sessionId, {
    status: 'ready',
    message: `Run failed, but ${nextFiles.length} file${nextFiles.length === 1 ? '' : 's'} changed in the copy.`,
  });
  if (lane?.ledgerRunId) {
    await createOutput({
      id: `review_changes:${lane.ledgerRunId}`,
      threadId: session.id,
      runId: lane.ledgerRunId,
      kind: 'review_changes',
      title: 'Review run copy',
      status: 'failed',
      path: runCopy.path,
      content: {
        changedFiles: nextFiles,
        runCopyPath: runCopy.path,
        baseHead: runCopy.baseHead,
        branch: runCopy.branch,
      },
    }).catch((error) => console.warn('failed to persist failed review output', error));
  }
}

export function buildAttachmentPrompt(task: string, attachments: Attachment[]): string {
  if (attachments.length === 0) return task;
  return `${task}\n\n<attachments>\n${attachments.map(summarizeAttachment).join('\n')}\n</attachments>`;
}

/** Images and files travel natively in AgentConfig; other kinds stay text-only. */
