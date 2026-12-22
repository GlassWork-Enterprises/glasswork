import type { AgentConfig } from '@/lib/ipc/agent';
import type { AppSettings } from '@/lib/ipc/settings';
import { api, tauriListen } from '@/lib/tauri';
import {
  appendUserMessage,
  buildContextForRun,
  createThread,
  deleteThread,
  finalizeRun,
  listThreadRuns,
  listThreads,
  loadTranscriptWindow,
  renameThread,
  selectThread,
  startRun,
  type ConversationRun,
  type ConversationThread,
} from '@/lib/services/conversationService';
import { runCitationsFromAgentSteps } from '@/lib/services/workroomRunService';
import { CHAT_RUNTIME_PREFIX } from '@/lib/services/threadRuntime';
import { friendlyRunError } from '@/lib/workroom/runEventPresentation';
import { useAgentStore } from '@/stores/agentStore';
import { useGeneralChatStore } from '@/stores/generalChatStore';
import { DEFAULT_PROVIDER, useSettingsStore } from '@/stores/settingsStore';

const CHAT_MODE = 'chat' as const;
const CHAT_MAX_TOOL_CALLS = 4;
const CHAT_HISTORY_RETRY_DELAYS_MS = [0, 150, 400, 800] as const;

let chatToolsPromise: Promise<string[]> | null = null;

export function generalChatAgentSessionId(threadId: string): string {
  return `${CHAT_RUNTIME_PREFIX}${threadId}`;
}

/** General Chat owns its lifecycle inside the popup, so global terminal and
 * Workroom status listeners must leave these runtime sessions alone. */
export function isGeneralChatAgentSession(sessionId: string): boolean {
  return sessionId.startsWith(CHAT_RUNTIME_PREFIX);
}

export function generalChatThreadKey(threadId: string): string {
  return `chat:${threadId}`;
}

function threadIdFromAgentSession(sessionId: string): string | null {
  return isGeneralChatAgentSession(sessionId)
    ? sessionId.slice(CHAT_RUNTIME_PREFIX.length)
    : null;
}

/** The model Chat runs on: its own default, else the app default. */
export function generalChatProvider(
  settings: AppSettings | null | undefined
): { providerType: string; model: string; baseUrl?: string } {
  return settings?.chat?.defaultProvider ?? settings?.defaultProvider ?? DEFAULT_PROVIDER;
}

export function generalChatTitle(content: string): string {
  const compact = content.replace(/\s+/g, ' ').trim();
  if (compact.length <= 64) return compact || 'New chat';
  const prefix = compact.slice(0, 64);
  const lastSpace = prefix.lastIndexOf(' ');
  return `${(lastSpace >= 40 ? prefix.slice(0, lastSpace) : prefix).trim()}...`;
}

export async function listGeneralChatThreads(): Promise<ConversationThread[]> {
  let threads: ConversationThread[] | null = null;
  let lastError: unknown;
  for (const delayMs of CHAT_HISTORY_RETRY_DELAYS_MS) {
    if (delayMs > 0) {
      await new Promise((resolve) => globalThis.setTimeout(resolve, delayMs));
    }
    try {
      threads = await listThreads(null, CHAT_MODE);
      break;
    } catch (cause) {
      lastError = cause;
    }
  }
  if (!threads) {
    throw lastError ?? new Error('Chat history could not be loaded.');
  }
  return threads
    .filter((thread) => thread.mode === CHAT_MODE && !thread.archivedAt)
    .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

export async function loadGeneralChatTranscript(threadId: string) {
  return loadTranscriptWindow({
    threadId,
    threadKey: generalChatThreadKey(threadId),
  });
}

export async function deleteGeneralChatThread(threadId: string): Promise<ConversationThread> {
  const selection = await selectThread({ threadId, limit: 1 });
  if (selection.thread.mode !== CHAT_MODE || selection.thread.projectId != null) {
    throw new Error('Only project-independent Chat threads can be deleted from Chat history.');
  }
  const agentSessionId = generalChatAgentSessionId(threadId);
  const chatState = useGeneralChatStore.getState();
  const agentSession = useAgentStore.getState().sessions[agentSessionId];
  if (chatState.activeRuns[threadId] || agentSession?.isRunning) {
    await stopGeneralChatRun(threadId);
  }
  const deleted = await deleteThread(threadId);
  useGeneralChatStore.getState().forgetThread(threadId);
  return deleted;
}

export async function renameGeneralChatThread(
  threadId: string,
  title: string,
): Promise<ConversationThread> {
  const normalizedTitle = title.replace(/\s+/g, ' ').trim();
  if (!normalizedTitle) {
    throw new Error('Enter a name for this Chat.');
  }
  const selection = await selectThread({ threadId, limit: 1 });
  if (selection.thread.mode !== CHAT_MODE || selection.thread.projectId != null) {
    throw new Error('Only project-independent Chat threads can be renamed from Chat history.');
  }
  return renameThread({ threadId, title: normalizedTitle });
}

async function chatTools(): Promise<string[]> {
  chatToolsPromise ??= api.workroomToolsForProduct('chat');
  return chatToolsPromise;
}

async function resolveThread(threadId: string | null, content: string) {
  if (!threadId) {
    return createThread({
      projectId: null,
      title: generalChatTitle(content),
      mode: CHAT_MODE,
    });
  }
  const selection = await selectThread({ threadId, limit: 1 });
  if (selection.thread.mode !== CHAT_MODE || selection.thread.projectId != null) {
    throw new Error('The selected conversation is not a project-independent Chat thread.');
  }
  return selection.thread;
}

async function persistChatError(
  runId: string,
  error: unknown,
  errorCode: string,
) {
  const detail = error instanceof Error ? error.message : String(error);
  const stopped = errorCode === 'user_stop';
  const message = friendlyRunError(detail);
  await finalizeRun({
    runId,
    status: stopped ? 'cancelled' : 'failed',
    message: stopped ? null : { content: `I could not complete that response: ${message}` },
    errorCode,
    errorMessage: detail,
  }).catch(() => undefined);
}

export async function startGeneralChatTurn(args: {
  threadId: string | null;
  content: string;
  /** Set when this message replaces one the user edited. */
  editOfMessageId?: string | null;
}): Promise<{ thread: ConversationThread; runId: string; agentSessionId: string }> {
  const content = args.content.trim();
  if (!content) throw new Error('Enter a message before sending.');

  const settingsState = useSettingsStore.getState();
  const settings = settingsState.settings;
  const provider = generalChatProvider(settings);
  if (!provider?.providerType || !provider.model) {
    throw new Error('Configure a model in Settings -> Models before starting Chat.');
  }

  const thread = await resolveThread(args.threadId, content);
  const agentSessionId = generalChatAgentSessionId(thread.id);
  const currentAgent = useAgentStore.getState().sessions[agentSessionId];
  if (currentAgent?.isRunning) {
    throw new Error('This Chat is already responding.');
  }

  const userMessage = await appendUserMessage({
    threadId: thread.id,
    content,
    mode: CHAT_MODE,
    editOfMessageId: args.editOfMessageId ?? null,
  });
  const run = await startRun({
    threadId: thread.id,
    userMessageId: userMessage.id,
    mode: CHAT_MODE,
    provider: provider.providerType,
    model: provider.model,
  });
  const startedAt = Date.parse(run.startedAt) || Date.now();
  useGeneralChatStore.getState().selectThread(thread.id);
  useGeneralChatStore.getState().setActiveRun(thread.id, {
    runId: run.id,
    startedAt,
    providerType: provider.providerType,
    model: provider.model,
  });

  try {
    const [tools, builtContext] = await Promise.all([
      chatTools(),
      buildContextForRun({
        threadId: thread.id,
        runId: run.id,
        userMessageId: userMessage.id,
        mode: CHAT_MODE,
        currentPrompt: content,
      }),
    ]);
    const config: AgentConfig = {
      providerType: provider.providerType,
      model: provider.model,
      baseUrl: provider.baseUrl,
      maxIterations: 0, // No turn-count cap; cancellation and budgets remain active.
      maxToolCalls: CHAT_MAX_TOOL_CALLS,
      tools,
      permissionMode: 'dont_ask',
      projectId: null,
      profile: CHAT_MODE,
      conversationThreadId: thread.id,
      conversationRunId: run.id,
      attachments: [],
      pinnedConstraints: [],
    };
    await useAgentStore.getState().queueAgentRun(agentSessionId, builtContext.prompt, config);
  } catch (error) {
    useGeneralChatStore.getState().clearActiveRun(thread.id);
    await persistChatError(run.id, error, 'start_failed');
    throw error;
  }

  return { thread, runId: run.id, agentSessionId };
}

async function activeLedgerRun(threadId: string): Promise<ConversationRun | null> {
  const remembered = useGeneralChatStore.getState().activeRuns[threadId];
  const runs = await listThreadRuns(threadId).catch(() => []);
  if (remembered) {
    const run = runs.find((entry) => entry.id === remembered.runId);
    if (run) return run;
  }
  return (
    [...runs]
      .reverse()
      .find((run) => run.status === 'running' || run.status === 'pending') ?? null
  );
}

export async function stopGeneralChatRun(threadId: string): Promise<void> {
  const agentSessionId = generalChatAgentSessionId(threadId);
  await useAgentStore.getState().stopAgent(agentSessionId);
  const run = await activeLedgerRun(threadId);
  if (run) {
    await finalizeRun({
      runId: run.id,
      status: 'cancelled',
      errorCode: 'user_stop',
      errorMessage: 'Stopped by user.',
    }).catch(() => undefined);
  }
  useGeneralChatStore.getState().clearActiveRun(threadId);
}

async function handleChatDone(payload: {
  sessionId: string;
  content: string;
  assistantMessageId?: string | null;
}) {
  const threadId = threadIdFromAgentSession(payload.sessionId);
  if (!threadId) return;
  const run = await activeLedgerRun(threadId);
  if (!run) {
    useGeneralChatStore.getState().clearActiveRun(threadId);
    return;
  }

  const answer = payload.content.trim();
  if (!answer) {
    await persistChatError(
      run.id,
      new Error('The selected model returned an empty response.'),
      'empty_response',
    );
    useGeneralChatStore.getState().clearActiveRun(threadId);
    return;
  }

  const session = useAgentStore.getState().sessions[payload.sessionId];
  const remembered = useGeneralChatStore.getState().activeRuns[threadId];
  const steps = remembered
    ? (session?.steps ?? []).filter((step) => step.timestamp >= remembered.startedAt)
    : (session?.steps ?? []);
  const citations = runCitationsFromAgentSteps(steps);
  const backendMessageId = payload.assistantMessageId ?? run.assistantMessageId;
  if (!backendMessageId) {
    await finalizeRun({
      runId: run.id,
      status: 'complete',
      message: { content: answer },
      citations,
      citationSourceType: 'web',
    }).catch(() => undefined);
  }
  useGeneralChatStore.getState().clearActiveRun(threadId);
}

interface ChatErrorEvent {
  sessionId: string;
  error: string;
  errorCode?: string | null;
}

async function handleChatError(payload: ChatErrorEvent) {
  const threadId = threadIdFromAgentSession(payload.sessionId);
  if (!threadId) return;
  const run = await activeLedgerRun(threadId);
  if (run) await persistChatError(run.id, payload.error, payload.errorCode ?? 'agent_failed');
  useGeneralChatStore.getState().clearActiveRun(threadId);
}

/** App-lifetime completion handling keeps Chat durable while either surface
 * is hidden or its popup is minimized. */
export function initGeneralChatRunListeners(): () => void {
  const unlistens = [
    tauriListen<{
      sessionId: string;
      content: string;
      assistantMessageId?: string | null;
    }>('agent:done', (payload) => {
      void handleChatDone(payload);
    }),
    tauriListen<ChatErrorEvent>('agent:error', (payload) => {
      void handleChatError(payload);
    }),
  ];
  return () => {
    for (const unlisten of unlistens) void unlisten.then((cleanup) => cleanup());
  };
}
