import type { AgentConfig } from '@/lib/ipc/agent';
import type { LlmProvider, Project, Session } from '@/lib/ipc/core';
import type { GrSource } from '@/lib/ipc/research';
import type { AppSettings } from '@/lib/ipc/settings';
import { showError } from '@/lib/toast';
import type { Attachment } from '@/lib/workroom/attachments';
import { extractPromptSourceUrls, promptSourceAlreadyIndexed } from '@/lib/workroom/promptLinks';
import { persistComposerAttachments } from '@/lib/workroom/attachmentStore';
import { asWorkroomRunMode } from '@/lib/workroom/runModes';
import { AgentRunError } from './threadRuntime';
import {
  appendRunEvent,
  appendUserMessage,
  buildContextForRun,
  ensureThreadForSession,
  finalizeRun,
  setThreadMode,
  startRun as startConversationRun,
} from '@/lib/services/conversationService';
import {
  buildAttachmentPrompt,
  buildDurableRunLog,
  initialWorkroomRunLog,
  launchWorkroomRun,
  type WorkroomRunProvider,
} from '@/lib/services/workroomRunService';
import { preserveContextActivity } from '@/lib/workroom/runEventPresentation';
import { runCompletionText } from '@/lib/runPresentation';
import { modelDisplayName } from '@/lib/models';
import { groundedResearchEmbedderLabel } from '@/lib/grEmbedders';
import { guideToUsableModel } from '@/lib/modelReadiness';
import { api } from '@/lib/tauri';
import type { RoutineRunMode } from '@/lib/tauri';
import { useAgentStore, type AgentSession } from '@/stores/agentStore';
import { useContextUsageStore } from '@/stores/contextUsageStore';
import { useGrStore } from '@/stores/grStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import {
  activeWorkroomTask,
  bindWorkroomRunProvider,
  researchFollowsAppModel,
  useSessionStore,
  workroomComposerKey,
  workroomThreadProvider,
} from '@/stores/sessionStore';
import { useSettingsStore } from '@/stores/settingsStore';
import {
  conversationContextTokenBudget,
  resolveModelContextWindow,
} from '@/lib/modelContext';
import {
  useSurfaceSessionStore,
  workroomTurnKey,
  type WorkroomRunCopy,
  type WorkroomRunLane,
  type WorkroomRunLog,
  type WorkroomRunMode,
  type WorkroomTurn,
} from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';
import { playCompletionChime } from '@/lib/completionSound';

type AppendWorkroomTurn = (
  turn: Omit<WorkroomTurn, 'id' | 'createdAt' | 'threadKey'> & {
    id?: string;
    threadKey?: string;
  }
) => string;

type UpdateWorkroomTurn = (id: string, patch: Partial<WorkroomTurn>) => void;

interface PromptSourceImportSummary {
  discovered: number;
  imported: number;
  skipped: number;
  failed: number;
  errors: string[];
}

interface WorkroomSubmissionContext {
  input: {
    project: Project | null;
    settings?: AppSettings | null;
    provider: WorkroomRunProvider;
    attachments: Attachment[];
    fullAccess: boolean;
    runMode: WorkroomRunMode;
    runOnCopy: boolean;
    autoImportPromptUrls: boolean;
    groundedResearchActive: boolean;
  };
  thread: {
    ensure: (
      task: string,
      provider: WorkroomRunProvider,
      options?: { reuseActive?: boolean; projectOverride?: Project | null }
    ) => Promise<Session>;
    getTurns: () => WorkroomTurn[];
    setActive: (sessionId: string) => void;
    appendTurn: AppendWorkroomTurn;
    updateTurn: UpdateWorkroomTurn;
    /** Take the submitted files, and only those, out of the tray: the tray
     *  is shared by every thread, and may by now hold another thread's. */
    clearAttachments: (submitted: Attachment[]) => void;
    pruneFrom: (threadKey: string, turnId: string) => void;
  };
  research: {
    createWorkspace: () => Promise<Project | null>;
    getSources: (projectId: string) => GrSource[] | undefined;
    fetchSnapshot: (projectId: string) => Promise<void>;
    startTextSourceJob: (projectId: string, title: string, text: string) => Promise<string>;
    startLocalSourceJob: (projectId: string, path: string) => Promise<string>;
    startFolderIndexJob: (
      projectId: string,
      folderPath: string,
      fileLimit?: number | null
    ) => Promise<string>;
    startUrlSourceJob: (projectId: string, url: string, title?: string) => Promise<string>;
    addUrlSource: (projectId: string, url: string, title?: string) => Promise<GrSource>;
    analyze: ReturnType<typeof useGrStore.getState>['analyze'];
  };
  runtime: {
    queueAgentRun: (sessionId: string, task: string, config: AgentConfig) => Promise<void>;
    removeLane: (sessionId: string, statusTurnId?: string) => void;
    addLane: (lane: WorkroomRunLane) => void;
    addRunCopy: (copy: WorkroomRunCopy) => void;
    updateRunCopy: (sessionId: string, patch: Partial<WorkroomRunCopy>) => void;
  };
  view: {
    setComposerText: (text: string) => void;
    setSubmitting: (submitting: boolean) => void;
  };
}

export type WorkroomSubmissionRequest =
  | {
      source: 'interactive';
      task: string;
      /** Plan Implement action only; never part of the agent task. */
      displayLabel?: string;
      project: Project | null;
      createResearchWorkspace: () => Promise<Project | null>;
      setComposerText: (text: string) => void;
      setSubmitting: (submitting: boolean) => void;
      /** Called before startup selects a provisioned project or task. */
      onScopeAdopted?: (threadKey: string) => void;
    }
  | {
      source: 'routine';
      task: string;
      project: Project | null;
      threadTitle: string;
      /**
       * The mode the routine was saved with. There is no composer to read
       * it from when a schedule fires, so the routine carries its own.
       */
      mode: RoutineRunMode;
      onSessionReady?: (session: Session) => void | Promise<void>;
    };

/**
 * The mode a submission runs in.
 *
 * A routine states its own — nobody is at the composer when a schedule
 * fires, and the picker holds whatever the user last left it on. Every
 * other submission follows the picker.
 */
export function submissionRunMode(
  request: WorkroomSubmissionRequest,
  composerMode: WorkroomRunMode
): WorkroomRunMode {
  return request.source === 'routine' ? request.mode : composerMode;
}

interface EnsureWorkroomChatThreadArgs {
  task: string;
  provider: WorkroomRunProvider;
  project: Project | null;
  activeSessionId?: string | null;
  reuseActive?: boolean;
  projectOverride?: Project | null;
  getSession: (sessionId: string) => Session | undefined;
  createSession: (
    name: string,
    sessionType: 'chat',
    workingDirectory: string | null,
    provider: LlmProvider,
    surface: 'workroom',
    projectId?: string | null
  ) => Promise<Session>;
  setActiveSession: (sessionId: string) => void;
  renameSession: (sessionId: string, name: string) => Promise<void>;
  onScopeAdopted?: (threadKey: string) => void;
}

/**
 * Append a user message, tolerating an edit target the ledger cannot
 * resolve.
 *
 * A surface turn only carries a ledger id once its message persisted; if
 * that round-trip failed earlier the turn still holds a local uuid, and
 * sending the edit would fail on a message the ledger has never seen.
 * Losing the reworded text to that is worse than losing the branch link,
 * so the message is appended plainly instead.
 */
async function appendEditableUserMessage(
  args: Parameters<typeof appendUserMessage>[0]
) {
  try {
    return await appendUserMessage(args);
  } catch (error) {
    if (!args.editOfMessageId || !/edited message .* was not found/.test(String(error))) {
      throw error;
    }
    console.warn('edited message is not in the ledger; appending it plainly', error);
    return appendUserMessage({ ...args, editOfMessageId: null });
  }
}

function localIsoDate(): string {
  const now = new Date();
  const pad = (value: number) => String(value).padStart(2, '0');
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
}

async function ensureWorkroomChatThread(options: EnsureWorkroomChatThreadArgs): Promise<Session> {
  let sessionProject = options.projectOverride ?? options.project ?? null;
  let scratchWorkspace: string | null = null;
  if (!sessionProject) {
    // No project selected → provision the visible Scratchpad project and a
    // dated workspace under it (product decision, 2026-08-12), so scratch threads
    // show up in the sidebar like any project and their files land in
    // ~/Desktop/GlassWork/Scratchpad/<date> instead of a hidden app-data
    // folder. Provisioning failure falls back to that hidden per-session
    // workspace rather than blocking the send.
    try {
      const scratch = await api.ensureScratchpadProject(localIsoDate());
      sessionProject = scratch.project;
      scratchWorkspace = scratch.workspaceDirectory;
      options.onScopeAdopted?.(workroomTurnKey(scratch.project.id));
      useProjectStore.getState().adoptProject(scratch.project);
      useNavigationStore.getState().setActiveProject('workroom', scratch.project.id);
    } catch (error) {
      console.warn('could not provision the Scratchpad project', error);
    }
  }
  if (options.reuseActive && options.activeSessionId) {
    const existing = options.getSession(options.activeSessionId);
    if (
      existing?.surface === 'workroom' &&
      existing.sessionType === 'chat' &&
      (existing.projectId ?? null) === (sessionProject?.id ?? null)
    ) {
      options.onScopeAdopted?.(workroomTurnKey(existing.projectId, existing.id));
      if (existing.name === 'New thread' && options.task.trim()) {
        const name = options.task.trim().replace(/\s+/g, ' ').slice(0, 64);
        try {
          await options.renameSession(existing.id, name);
          return { ...existing, name };
        } catch (error) {
          showError(error instanceof Error ? error : new Error(String(error)), 'Could not name the thread');
        }
      }
      return existing;
    }
  }

  const trimmedTask = options.task.trim();
  const name = trimmedTask
    ? trimmedTask.slice(0, 40) + (trimmedTask.length > 40 ? '...' : '')
    : 'New thread';
  const provider: LlmProvider = {
    type: options.provider.providerType,
    model: options.provider.model,
    apiKeyId: options.provider.providerType,
    baseUrl: options.provider.baseUrl,
  };
  const created = await options.createSession(
    name,
    'chat',
    scratchWorkspace ?? (sessionProject?.workingDirectory?.trim() || null),
    provider,
    'workroom',
    sessionProject?.id ?? null
  );
  options.onScopeAdopted?.(workroomTurnKey(created.projectId, created.id));
  options.setActiveSession(created.id);
  return created;
}

async function createWorkroomSubmissionContext(
  request: WorkroomSubmissionRequest,
): Promise<WorkroomSubmissionContext> {
  const navigation = useNavigationStore.getState();
  const sessions = useSessionStore.getState();
  const settingsState = useSettingsStore.getState();
  const surface = useSurfaceSessionStore.getState();
  const runtime = useWorkroomRuntimeStore.getState();
  const research = useGrStore.getState();
  const agent = useAgentStore.getState();
  const routine = request.source === 'routine';
  const project = request.project;
  const activeSession = routine ? undefined : activeWorkroomTask(project?.id);
  const runMode = submissionRunMode(request, routine ? surface.runMode : await restoreWorkroomThreadMode(activeSession, project?.id ?? null));
  const provider = workroomThreadProvider(activeSession, settingsState.settings, runMode);
  let reportedSessionId: string | null = null;

  const ensureChatThread: WorkroomSubmissionContext['thread']['ensure'] = async (
    task,
    provider,
    options = {},
  ) => {
    const session = await ensureWorkroomChatThread({
      task: routine ? `${request.threadTitle}: ${task}` : task,
      provider,
      project,
      activeSessionId: routine ? null : navigation.activeSessionId.workroom,
      reuseActive: routine ? false : options.reuseActive,
      projectOverride: options.projectOverride,
      getSession: sessions.getSession,
      createSession: sessions.createSession,
      renameSession: sessions.renameSession,
      onScopeAdopted: request.source === 'interactive' ? request.onScopeAdopted : undefined,
      setActiveSession: (sessionId) => {
        // A newly created task inherits the submitted mode before hydration can
        // provision its ledger with another task's mode.
        const nextKey = workroomTurnKey(sessions.getSession(sessionId)?.projectId ?? (options.projectOverride ?? project)?.id, sessionId);
        if (runMode === 'plan') {
          // A draft composer has no session yet. Carry its execution mode into
          // the new task before selecting Plan, so Implement can return to Code.
          const sourceKey = workroomTurnKey(project?.id, activeSession?.id);
          surface.setThreadRunMode(nextKey, surface.threadExecutionModes[sourceKey] ?? 'work');
        }
        surface.setThreadRunMode(nextKey, runMode);
        navigation.setActiveSession('workroom', sessionId);
      },
    });
    if (
      request.source === 'routine' &&
      request.onSessionReady &&
      reportedSessionId !== session.id
    ) {
      reportedSessionId = session.id;
      await request.onSessionReady(session);
    }
    return session;
  };

  return {
    input: {
      project,
      settings: settingsState.settings,
      provider,
      attachments: routine ? [] : surface.attachments,
      fullAccess: surface.fullAccess,
      runMode,
      runOnCopy: !routine && runMode !== 'plan' && surface.runOnCopy,
      autoImportPromptUrls:
        routine
          ? false
          : settingsState.settings?.groundedResearch?.autoImportPromptUrls ?? true,
      groundedResearchActive:
        !routine && runMode === 'grounded_research',
    },
    thread: {
      ensure: ensureChatThread,
      getTurns: () => useSurfaceSessionStore.getState().turns,
      setActive: (sessionId) => navigation.setActiveSession('workroom', sessionId),
      appendTurn: surface.appendTurn,
      updateTurn: surface.updateTurn,
      clearAttachments: routine
        ? () => undefined
        : (submitted) => submitted.forEach((attachment) => surface.removeAttachment(attachment.id)),
      pruneFrom: surface.pruneThreadTurnsFrom,
    },
    research: {
      createWorkspace:
        request.source === 'interactive'
          ? request.createResearchWorkspace
          : async () => project,
      getSources: (projectId) =>
        useGrStore.getState().snapshots[projectId]?.sources,
      fetchSnapshot: research.fetchSnapshot,
      startTextSourceJob: research.startTextSourceJob,
      startLocalSourceJob: research.startLocalSourceJob,
      startFolderIndexJob: research.startFolderIndexJob,
      startUrlSourceJob: research.startUrlSourceJob,
      addUrlSource: research.addUrlSource,
      analyze: research.analyze,
    },
    runtime: {
      queueAgentRun: agent.queueAgentRun,
      removeLane: runtime.removeLane,
      addLane: runtime.addLane,
      addRunCopy: surface.addRunCopy,
      updateRunCopy: surface.updateRunCopy,
    },
    view: {
      setComposerText:
        request.source === 'interactive'
          ? request.setComposerText
          : () => undefined,
      setSubmitting:
        request.source === 'interactive'
          ? request.setSubmitting
          : () => undefined,
    },
  };
}

/** Hydrate on every task activation, even when its transcript is cached.
 * An explicit picker change wins over an in-flight load. Submission awaits
 * this same resolver, so a quick Send cannot use the previous task's mode.
 * Restoring is a read: ensuring an existing thread returns it unchanged and
 * writes nothing to the ledger; only a missing thread is created. */
export async function restoreWorkroomThreadMode(session: Session | undefined, projectId: string | null): Promise<WorkroomRunMode> {
  const key = workroomTurnKey(projectId, session?.id);
  let mode = useSurfaceSessionStore.getState().threadRunModes[key];
  if (mode === undefined && session) {
    const thread = await ensureThreadForSession(session, 'work', true);
    mode = useSurfaceSessionStore.getState().threadRunModes[key] ?? asWorkroomRunMode(thread.mode) ?? 'work';
    useSurfaceSessionStore.getState().setThreadRunMode(key, mode);
  }
  // Show the mode only when this is the task the composer shows.
  if (workroomComposerKey(useNavigationStore.getState().activeProjectId.workroom) === key) {
    useSurfaceSessionStore.getState().activateThreadRunMode(key);
  }
  return mode ?? 'work';
}

export async function persistWorkroomThreadMode(args: {
  session?: Session | null;
  mode: WorkroomRunMode;
}): Promise<void> {
  if (!args.session) return;
  await setThreadMode({ threadId: args.session.id, mode: args.mode });
}

export function groundedResearchRunLog(
  startedAt: number,
  status: WorkroomRunLog['status'] = 'running',
  linkImport?: PromptSourceImportSummary | null,
  completedAt?: number,
  provider?: Pick<WorkroomRunProvider, 'providerType' | 'model'>,
): WorkroomRunLog {
  const log = initialWorkroomRunLog('grounded_research', startedAt, provider);
  if (linkImport?.discovered && (linkImport.imported > 0 || linkImport.skipped > 0)) {
    const linkedLabel =
      linkImport.imported > 0
        ? `Imported ${linkImport.imported} linked source${linkImport.imported === 1 ? '' : 's'}`
        : 'Linked sources already indexed';
    const skipped =
      linkImport.skipped > 0
        ? `Skipped ${linkImport.skipped} already indexed source${linkImport.skipped === 1 ? '' : 's'}.`
        : undefined;
    // Category "context": these are host-side run-setup milestones, so
    // preserveContextActivity keeps them when the log is rebuilt from
    // live agent steps.
    log.events.push({
      id: `${startedAt}:prompt-links`,
      label: linkedLabel,
      detail: skipped,
      category: 'context',
      tone: linkImport.imported > 0 ? 'success' : 'default',
      timestamp: Date.now(),
    });
  }
  if (linkImport?.failed) {
    log.events.push({
      id: `${startedAt}:prompt-link-errors`,
      label: `Could not import ${linkImport.failed} linked source${linkImport.failed === 1 ? '' : 's'}`,
      detail: linkImport.errors.length > 0 ? linkImport.errors.slice(0, 2).join('\n') : undefined,
      category: 'context',
      tone: 'warning',
      timestamp: Date.now(),
    });
  }

  return {
    ...log,
    status,
    completedAt,
  };
}

function retrievalLineFromAgentSession(session?: AgentSession): string | null {
  if (!session) return null;
  for (const step of [...session.steps].reverse()) {
    // 'search' (corpus scope) is the live retrieval tool; 'query_gr_book'
    // survives for historical traces.
    if ((step.toolName !== 'search' && step.toolName !== 'query_gr_book') || !step.toolResult) continue;
    const match = step.toolResult.match(/^Retrieval used:\s*(.+)$/m);
    if (match?.[1]?.trim()) return `Retrieval used: ${match[1].trim()}`;
  }
  return null;
}

function withGroundedResearchModelProvenance(
  log: WorkroomRunLog,
  session: AgentSession | undefined,
  provider: WorkroomRunProvider,
  settings: AppSettings | null | undefined,
  completedAt: number,
): WorkroomRunLog {
  const providerType = log.providerType ?? provider.providerType;
  const model = log.model ?? provider.model;
  const answerLabel = modelDisplayName(providerType, model) ?? model;
  const configuredEmbedder = groundedResearchEmbedderLabel(settings?.gr?.embeddingModel);
  const retrievalLine = retrievalLineFromAgentSession(session);
  const details = [
    `Configured retrieval embedder: ${configuredEmbedder}.`,
    retrievalLine ?? 'Retrieval used: not reported by the corpus search.',
    `Answer LLM: ${answerLabel} (${providerType}/${model}); it retrieved corpus evidence and produced the final cited answer.`,
  ];
  return {
    ...log,
    providerType,
    model,
    events: [
      ...log.events,
      {
        id: `${completedAt}:grounded-research-models`,
        label: 'Grounded Research models',
        category: 'result',
        tone: 'success',
        timestamp: completedAt,
        details,
      },
    ],
  };
}

async function persistGroundedRunEvent(
  args: Parameters<typeof appendRunEvent>[0]
): Promise<void> {
  await appendRunEvent(args).catch((error) => {
    console.warn('failed to persist Grounded Research run milestone', error);
  });
}

export async function submitWorkroomTask(request: WorkroomSubmissionRequest): Promise<void> {
  const rawTaskInput = request.task.trim();
  if (!rawTaskInput) return;
  const context = await createWorkroomSubmissionContext(request);
  // Before either path writes a thread, a ledger row or a source import.
  if (await guideToUsableModel(context.input.provider, context.input.settings)) {
    context.view.setComposerText(rawTaskInput);
    return;
  }

  if (context.input.groundedResearchActive) {
    await submitGroundedResearchTask(context, rawTaskInput);
    return;
  }

  await submitAgentTask(context, rawTaskInput, request.source === 'interactive' ? request.displayLabel : undefined);
}

async function submitGroundedResearchTask(
  args: WorkroomSubmissionContext,
  taskInput: string
): Promise<void> {
  const researchProject = args.input.project?.id ? args.input.project : await args.research.createWorkspace();
  if (!researchProject?.id) {
    args.view.setComposerText(taskInput);
    return;
  }
  const sessionProvider = args.input.provider;
  const session = await args.thread.ensure(taskInput, sessionProvider, {
    reuseActive: true,
    projectOverride: researchProject,
  });
  const threadKey = workroomTurnKey(researchProject.id, session.id);
  const ledgerThread = await ensureThreadForSession(session, 'grounded_research', true);
  args.input.attachments = await persistComposerAttachments(args.input.attachments);
  // An edit replaces the message it came from.
  const pendingEdit = useWorkroomRuntimeStore.getState().pendingEdits[threadKey];
  if (pendingEdit) {
    args.thread.pruneFrom(threadKey, pendingEdit.messageId);
    useWorkroomRuntimeStore.getState().clearEdit(threadKey);
  }
  const persistedUser = await appendEditableUserMessage({
    threadId: ledgerThread.id,
    content: taskInput,
    mode: 'grounded_research',
    attachments: args.input.attachments,
    editOfMessageId: pendingEdit?.messageId ?? null,
  });
  const ledgerUserMessageId = persistedUser.id;
  args.thread.appendTurn({ id: persistedUser.id, role: 'user', content: taskInput, threadKey });
  args.view.setComposerText('');

  if (args.input.attachments.length > 0) {
    try {
      await queueGrAttachments(args, threadKey, researchProject);
    } catch (error) {
      args.view.setComposerText(taskInput);
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not queue research sources');
    }
    return;
  }

  args.view.setSubmitting(true);
  const researchStartedAt = Date.now();
  const statusTurnId = args.thread.appendTurn({
    role: 'system',
    content: 'Getting the context...',
    status: 'running',
    runLog: groundedResearchRunLog(
      researchStartedAt,
      'running',
      null,
      undefined,
      sessionProvider,
    ),
    threadKey,
  });
  let ledgerRunId: string | null = null;
  let promptLinkImport: PromptSourceImportSummary | null = null;
  try {
    // Fetching + chunking a fresh link is the longest fixed cost on this
    // path — run it while the ledger run and context build proceed. The
    // agent must not start before it lands (retrieval needs the source),
    // so it is awaited right before analyzeGr.
    const promptLinkImportPromise = args.input.autoImportPromptUrls
      ? importPromptLinksForGroundedResearch(
          args,
          researchProject.id,
          promptLinkImportTextForThread(args.thread.getTurns(), threadKey, taskInput),
          statusTurnId,
          researchStartedAt
        )
      : Promise.resolve(null);
    // Keep a rejection from surfacing as unhandled if setup throws first;
    // the real error still propagates at the await below.
    promptLinkImportPromise.catch(() => undefined);
    const ledgerRun = await startConversationRun({
      threadId: ledgerThread.id,
      userMessageId: ledgerUserMessageId,
      mode: 'grounded_research',
      provider: sessionProvider.providerType,
      model: sessionProvider.model,
      // Persisted metadata value: kept as 'knowledge_analysis' so rows
      // written before the GR rename keep loading.
      metadata: { kind: 'knowledge_analysis' },
    });
    ledgerRunId = ledgerRun.id;
    useContextUsageStore.getState().markRunStarted(
      ledgerThread.id,
      sessionProvider.providerType,
      sessionProvider.model,
    );
    // Registering as a lane opts the status turn into the same live-step
    // presentation Work runs get: WorkPanel streams the agent session's
    // tool/thinking steps into the disclosure while the run works.
    const lane: WorkroomRunLane = {
      sessionId: session.id,
      threadKey,
      label: taskInput.slice(0, 60) + (taskInput.length > 60 ? '...' : ''),
      startedAt: researchStartedAt,
      runMode: 'grounded_research',
      providerType: sessionProvider.providerType,
      model: sessionProvider.model,
      statusTurnId,
      ledgerRunId: ledgerRun.id,
      ledgerUserMessageId,
    };
    args.runtime.addLane(lane);
    const contextWindowTokens = await resolveModelContextWindow(
      sessionProvider.providerType,
      sessionProvider.model,
      sessionProvider.baseUrl,
    );
    const builtContext = await buildContextForRun({
      threadId: ledgerThread.id,
      runId: ledgerRun.id,
      userMessageId: ledgerUserMessageId,
      mode: 'grounded_research',
      currentPrompt: taskInput,
      tokenBudget: conversationContextTokenBudget(contextWindowTokens),
    });
    promptLinkImport = await promptLinkImportPromise;
    await bindWorkroomRunProvider(session.id, sessionProvider, researchFollowsAppModel(session, args.input.settings));
    const analysis = await args.research.analyze(researchProject.id, builtContext.prompt, 'ask', {
      project: researchProject,
      session,
      provider: sessionProvider,
    });
    const answer = analysis.answer.trim();
    if (!answer) {
      throw new AgentRunError('Grounded Research returned an empty answer.', 'empty_response');
    }
    const synced = analysis.projectDocumentSync;
    if (synced?.discovered) {
      await persistGroundedRunEvent({
        runId: ledgerRun.id,
        threadId: ledgerThread.id,
        eventType: 'file_read',
        summary:
          synced.indexed > 0
            ? `Indexed ${synced.indexed} project document${synced.indexed === 1 ? '' : 's'}`
            : `Checked ${synced.discovered} project document${synced.discovered === 1 ? '' : 's'}`,
        detail: {
          discovered: synced.discovered,
          indexed: synced.indexed,
          unchanged: synced.unchanged,
          failed: synced.failed,
          errors: synced.errors.join('\n'),
        },
      });
    }
    const sourceTitles = [...new Set(analysis.citations.map((citation) => citation.sourceTitle))];
    await persistGroundedRunEvent({
      runId: ledgerRun.id,
      threadId: ledgerThread.id,
      eventType: 'search',
      summary: 'Searched Grounded Research sources',
      detail: {
        citationCount: analysis.citations.length,
        sourceCount: sourceTitles.length,
        sources: sourceTitles.slice(0, 8),
      },
    });
    await persistGroundedRunEvent({
      runId: ledgerRun.id,
      threadId: ledgerThread.id,
      eventType: 'progress',
      summary: analysis.unsupported ? 'Checked source coverage' : 'Prepared grounded answer',
      detail: {
        unsupported: analysis.unsupported,
        answerCharacters: answer.length,
      },
    });
    const completedAt = Date.now();
    const durableLog = await buildDurableRunLog(
      useAgentStore.getState().sessions[session.id],
      lane,
      'done',
      completedAt
    );
    const agentSession = useAgentStore.getState().sessions[session.id];
    const finalLogBase =
      preserveContextActivity(
        groundedResearchRunLog(
          researchStartedAt,
          'done',
          promptLinkImport,
          completedAt,
          sessionProvider,
        ),
        durableLog
      ) ?? groundedResearchRunLog(
        researchStartedAt,
        'done',
        promptLinkImport,
        completedAt,
        sessionProvider,
      );
    const finalLog = withGroundedResearchModelProvenance(
      finalLogBase,
      agentSession,
      sessionProvider,
      args.input.settings,
      completedAt,
    );
    const finalized = await finalizeRun({
      runId: ledgerRunId,
      status: 'complete',
      message: {
        content: answer,
        metadata: {
          outputKind: 'grounded_answer',
          citationCount: analysis.citations.length,
          analysis: { ...analysis, answer },
          runLog: finalLog,
        },
      },
      citations: analysis.citations,
      citationSourceType: 'knowledge',
    });
    const persistedAssistant = finalized.message;
    if (finalized.run.status !== 'complete') {
      throw new AgentRunError(
        finalized.run.errorMessage ?? 'Grounded Research did not complete.',
        finalized.run.errorCode ?? null,
      );
    }
    if (!persistedAssistant) {
      throw new Error('Grounded Research completed without a durable assistant message.');
    }
    args.thread.updateTurn(statusTurnId, {
      runId: ledgerRunId,
      content: runCompletionText('done', completedAt - researchStartedAt),
      status: 'done',
      runLog: finalLog,
    });
    args.runtime.removeLane(session.id, statusTurnId);
    playCompletionChime();
    args.thread.appendTurn({
      id: persistedAssistant.id,
      role: 'agent',
      content: answer,
      grAnalysis: analysis,
      citations: finalized.citations.length > 0 ? finalized.citations : analysis.citations,
      threadKey,
      result: {
        kind: 'gr',
        projectId: researchProject.id,
        analysis: { ...analysis, answer },
      },
    });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const errorCode = (error instanceof AgentRunError && error.errorCode) || 'grounded_research_failed';
    const stopped = errorCode === 'user_stop';
    const status = stopped ? 'done' : 'failed';
    const completedAt = Date.now();
    const runLog = groundedResearchRunLog(researchStartedAt, status, promptLinkImport, completedAt, sessionProvider);
    runLog.stopReason = errorCode;
    // GR owns the ledger for this run. Keep the handoff on the transcript so
    // its partial findings survive a reload and can inform a follow-up.
    const finalized = ledgerRunId ? await finalizeRun({
      runId: ledgerRunId,
      status: stopped ? 'cancelled' : 'failed',
      errorCode,
      errorMessage: message,
      message: stopped ? null : { content: message },
    }).catch(() => undefined) : undefined;
    args.thread.updateTurn(statusTurnId, {
      runId: ledgerRunId ?? undefined,
      content: runCompletionText(status, completedAt - researchStartedAt, stopped, false, errorCode),
      status,
      runLog,
    });
    args.runtime.removeLane(session.id, statusTurnId);
    if (!stopped) {
      args.thread.appendTurn({
        id: finalized?.message?.id,
        role: finalized?.message ? 'agent' : 'system',
        content: finalized?.message?.content ?? message,
        threadKey,
      });
    }
  } finally {
    args.view.setSubmitting(false);
  }
}

export function failedStartTurnPatch(
  mode: WorkroomRunMode,
  startedAt: number,
  provider: WorkroomRunProvider,
  error: unknown,
  failedAt: number,
): Partial<WorkroomTurn> {
  const baseRunLog = initialWorkroomRunLog(mode, startedAt || failedAt, provider);
  return {
    content: 'Run could not start.',
    status: 'failed',
    runLog: {
      ...baseRunLog,
      status: 'failed',
      completedAt: failedAt,
      events: [
        ...baseRunLog.events,
        {
          id: `${startedAt || failedAt}:start-failed`,
          label: 'Run startup failed',
          detail: error instanceof Error ? error.message : String(error),
          category: 'result',
          tone: 'error',
          timestamp: failedAt,
        },
      ],
    },
  };
}

async function submitAgentTask(
  args: WorkroomSubmissionContext,
  taskInput: string,
  displayLabel?: string,
): Promise<void> {
  const provider = args.input.provider;

  let statusTurnId: string | null = null;
  let statusStartedAt = 0;
  try {
    const session = await args.thread.ensure(taskInput, provider, { reuseActive: true });
    const threadKey = workroomTurnKey(args.input.project?.id ?? null, session.id);
    const ledgerThread = await ensureThreadForSession(session, args.input.runMode, true);
    let task = taskInput;
    // Make pasted images durable before anything reads them: the prompt
    // block, the ledger record and the agent payload all take the store
    // path from here on. args.input is this submission's own object.
    args.input.attachments = await persistComposerAttachments(args.input.attachments);
    const projectFolderAttachments: Attachment[] = (args.input.project?.additionalDirectories ?? []).map(
      (dir) => ({
        id: `project-folder:${dir}`,
        kind: 'directory_secondary',
        label: dir.split('/').filter(Boolean).pop() ?? dir,
        locator: dir,
      })
    );
    const runAttachments = [...projectFolderAttachments, ...args.input.attachments];
    task = buildAttachmentPrompt(task, runAttachments);

    // An edit replaces the message it came from: drop that turn and
    // everything under it before the reworded one takes its place.
    const pendingEdit = useWorkroomRuntimeStore.getState().pendingEdits[threadKey];
    if (pendingEdit) {
      args.thread.pruneFrom(threadKey, pendingEdit.messageId);
      useWorkroomRuntimeStore.getState().clearEdit(threadKey);
    }
    const optimisticUserTurnId = args.thread.appendTurn({
      role: 'user',
      content: taskInput,
      displayLabel,
      threadKey,
    });

    statusStartedAt = Date.now();
    statusTurnId = args.thread.appendTurn({
      role: 'system',
      content: args.input.runMode === 'plan' ? 'Preparing plan...' : 'Preparing workspace...',
      status: 'running',
      runLog: initialWorkroomRunLog(args.input.runMode, statusStartedAt, provider),
      threadKey,
    });
    args.view.setComposerText('');
    args.thread.clearAttachments(args.input.attachments);

    const persistedUser = await appendEditableUserMessage({
      threadId: ledgerThread.id,
      content: taskInput,
      mode: args.input.runMode,
      displayLabel,
      attachments: runAttachments,
      editOfMessageId: pendingEdit?.messageId ?? null,
    });
    const persistedCreatedAt = Date.parse(persistedUser.createdAt);
    args.thread.updateTurn(optimisticUserTurnId, {
      id: persistedUser.id,
      ...(Number.isFinite(persistedCreatedAt)
        ? { createdAt: persistedCreatedAt }
        : {}),
    });
    // The status turn was appended before this persist round-trip, so
    // its click-time createdAt predates the durable message timestamp
    // the user turn just adopted — any sorted hydration would then
    // float the run log above its own question. Keep it strictly after.
    if (Number.isFinite(persistedCreatedAt)) {
      args.thread.updateTurn(statusTurnId, { createdAt: persistedCreatedAt + 1 });
    }

    await launchSubmittedRun(args, task, provider, session, statusTurnId, taskInput, {
      userMessageId: persistedUser.id,
    });
  } catch (error) {
    if (!statusTurnId) {
      args.view.setComposerText(taskInput);
    } else {
      args.thread.updateTurn(
        statusTurnId,
        failedStartTurnPatch(
          args.input.runMode,
          statusStartedAt,
          provider,
          error,
          Date.now(),
        ),
      );
    }
    showError(error instanceof Error ? error : new Error(String(error)), 'Failed to start session');
  }
}

async function queueGrAttachments(
  args: WorkroomSubmissionContext,
  threadKey: string,
  targetProject: Project | null
): Promise<void> {
  if (!targetProject?.id) {
    throw new Error('Create or select a Workroom project before adding GR book sources.');
  }

  let queued = 0;
  let skippedConnectedFiles = 0;
  let skippedPastedImages = 0;
  for (const attachment of args.input.attachments) {
    switch (attachment.kind) {
      case 'text':
        await args.research.startTextSourceJob(targetProject.id, attachment.label || 'Pasted note', attachment.locator);
        queued += 1;
        break;
      case 'url':
      case 'youtube':
        await args.research.startUrlSourceJob(targetProject.id, attachment.locator, attachment.label);
        queued += 1;
        break;
      case 'image':
        // A pasted image now has a store path, but research ingestion has
        // no image extractor: indexing it would create a hash-named source
        // that fails extraction. Skip it with the same message as before.
        if (attachment.locator && !attachment.attachmentId) {
          await args.research.startLocalSourceJob(targetProject.id, attachment.locator);
          queued += 1;
        } else {
          skippedPastedImages += 1;
        }
        break;
      case 'file':
        await args.research.startLocalSourceJob(targetProject.id, attachment.locator);
        queued += 1;
        break;
      case 'directory':
      case 'directory_secondary':
        await args.research.startFolderIndexJob(targetProject.id, attachment.locator);
        queued += 1;
        break;
      case 'cloud_file':
        skippedConnectedFiles += 1;
        break;
    }
  }

  args.thread.clearAttachments(args.input.attachments);

  if (queued > 0) {
    args.thread.appendTurn({
      role: 'system',
      content: `Queued ${queued} source${queued === 1 ? '' : 's'} for Grounded Research indexing. Ask again once the import queue clears.`,
      threadKey,
    });
  }
  if (skippedConnectedFiles > 0) {
    args.thread.appendTurn({
      role: 'system',
      content: `${skippedConnectedFiles} connected file${skippedConnectedFiles === 1 ? '' : 's'} still need to be imported from the source menu.`,
      threadKey,
    });
  }
  if (skippedPastedImages > 0) {
    args.thread.appendTurn({
      role: 'system',
      content: `${skippedPastedImages} pasted image${skippedPastedImages === 1 ? '' : 's'} cannot be indexed for Grounded Research. Save the image to disk and add it as a local file.`,
      threadKey,
    });
  }
}

async function importPromptLinksForGroundedResearch(
  args: WorkroomSubmissionContext,
  projectId: string,
  prompt: string,
  statusTurnId: string,
  startedAt: number
): Promise<PromptSourceImportSummary> {
  const promptSources = extractPromptSourceUrls(prompt);
  const summary: PromptSourceImportSummary = {
    discovered: promptSources.length,
    imported: 0,
    skipped: 0,
    failed: 0,
    errors: [],
  };
  if (promptSources.length === 0) return summary;

  args.thread.updateTurn(statusTurnId, {
    content:
      promptSources.length === 1
        ? 'Importing linked source...'
        : `Importing ${promptSources.length} linked sources...`,
    runLog: groundedResearchRunLog(startedAt),
  });

  if (!args.research.getSources(projectId)) {
    await args.research.fetchSnapshot(projectId);
  }

  for (const promptSource of promptSources) {
    const currentSources = args.research.getSources(projectId) ?? [];
    if (promptSourceAlreadyIndexed(currentSources, promptSource)) {
      summary.skipped += 1;
      continue;
    }
    try {
      await args.research.addUrlSource(projectId, promptSource.url);
      summary.imported += 1;
    } catch (error) {
      summary.failed += 1;
      const message = error instanceof Error ? error.message : String(error);
      summary.errors.push(`${promptSource.url}: ${message}`);
      console.warn('failed to import prompt source URL', promptSource.url, error);
    }
  }

  args.thread.updateTurn(statusTurnId, {
    content: 'Getting the context...',
    runLog: groundedResearchRunLog(startedAt, 'running', summary),
  });
  return summary;
}

async function launchSubmittedRun(
  args: WorkroomSubmissionContext,
  task: string,
  provider: WorkroomRunProvider,
  sessionOverride?: Session,
  existingStatusTurnId?: string,
  visibleTask = task,
  ledger?: { userMessageId?: string | null; runId?: string | null }
): Promise<void> {
  await launchWorkroomRun({
    task,
    provider,
    sessionOverride,
    existingStatusTurnId,
    visibleTask,
    ledger,
    settings: args.input.settings,
    project: args.input.project,
    attachments: args.input.attachments,
    fullAccess: args.input.fullAccess,
    runMode: args.input.runMode,
    runOnCopy: args.input.runOnCopy,
    ensureChatThread: (prompt, selectedProvider) => args.thread.ensure(prompt, selectedProvider),
    setActiveSession: args.thread.setActive,
    queueAgentRun: args.runtime.queueAgentRun,
    appendTurn: args.thread.appendTurn,
    updateTurn: args.thread.updateTurn,
    removeLane: args.runtime.removeLane,
    addLane: args.runtime.addLane,
    addRunCopy: args.runtime.addRunCopy,
    updateRunCopy: args.runtime.updateRunCopy,
  });
}

function promptLinkImportTextForTurn(turn: WorkroomTurn): string {
  const parts = [turn.content];
  if (turn.result?.kind === 'gr') {
    parts.push(turn.result.analysis.answer);
  } else if (turn.grAnalysis) {
    parts.push(turn.grAnalysis.answer);
  }
  return parts.filter(Boolean).join('\n');
}

function promptLinkImportTextForThread(
  turns: WorkroomTurn[],
  threadKey: string,
  currentPrompt: string
): string {
  const recentThreadText = turns
    .filter((turn) => turn.threadKey === threadKey && turn.role !== 'system')
    .slice(-8)
    .map(promptLinkImportTextForTurn)
    .filter((value) => value.trim().length > 0)
    .join('\n\n');
  return [recentThreadText, currentPrompt].filter(Boolean).join('\n\n');
}
