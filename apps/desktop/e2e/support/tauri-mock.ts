/**
 * Tauri command mock for Playwright E2E tests.
 *
 * The frontend invokes Tauri commands via `window.__TAURI_INTERNALS__`
 * (modern Tauri 2) or `window.__TAURI__` (older API). When running
 * against the Vite dev server, neither exists and every command call
 * throws. This module installs a routing mock that maps command names
 * to canned responses, lets individual tests override responses, and
 * records every invocation for assertions.
 *
 * Use the {@link installTauriMock} helper from a test's `beforeEach` to
 * set up a clean mock for each test. Call {@link mockTauriCommand} to
 * override a single command's behavior for the current test.
 */

import type { Page } from '@playwright/test';

export type CommandHandler = (args: Record<string, unknown>) => unknown | Promise<unknown>;

type MockEventWindow = typeof window & {
  __TAURI_MOCK_EMIT__: (event: string, payload: unknown) => void;
};
export type MockConversationWindow = typeof window & {
  __TAURI_MOCK_CONVERSATION_STATE__: () => {
    messages: Record<string, Array<{ id: string; role: string }>>;
  };
};
type MockAgentAnswerWindow = MockEventWindow & {
  __TAURI_MOCK_OVERRIDE__: (command: string, handler: CommandHandler) => void;
  __TAURI_INTERNALS__: {
    invoke: (command: string, args: Record<string, unknown>) => Promise<{ message: { id: string } | null }>;
  };
};

type MockPdfFileRevision = { byte_size: number; modified_millis: number; content_hash: string };
/** The GlassPDF mock host's state, kept on the window (see glass_pdf_open). */
interface MockPdfHost {
  handles: Record<string, string>;
  revisions: Record<string, MockPdfFileRevision>;
  forked: string[];
  changed: string[];
  writes: number;
  /** Each working version's history: the revisions it kept, oldest first,
   *  and which one is current (commands/glass_pdf.rs WorkingVersions). */
  histories: Record<string, { revisions: MockPdfFileRevision[]; cursor: number }>;
}
/** The GlassDocx mock host's state, kept on the window like the PDF one. */
interface MockDocxHost {
  /** The revision a save left at a path; a path it never wrote holds the
   *  fixture's. */
  revisions: Record<string, MockPdfFileRevision>;
  forked: string[];
  writes: number;
  revisionOf: (path: string) => MockPdfFileRevision;
}
type MockDocxWindow = typeof window & { __TAURI_MOCK_DOCX_HOST__: MockDocxHost };
type MockPdfWindow = typeof window & { __TAURI_MOCK_PDF_HOST__: MockPdfHost };
/** What glass_pdf_apply_edits reads of its request. It lives here, not
 *  inline in the handler, so its keys cannot satisfy the PDF EDIT MOCK LOCK
 *  for a response field the handler forgot to send. */
interface MockPdfApplyRequest {
  pdf_id: string;
  transaction: {
    base_revision: { byte_size: number; content_hash: string };
    edits: Array<{ op: string }>;
  };
  save?: string;
}

export interface TauriMockOptions {
  /**
   * Default responses keyed by command name. Tests can override via
   * mockTauriCommand at runtime.
   */
  defaults?: Record<string, CommandHandler>;
  /** Optional Node-side recorder, retaining the IPC trace across page reloads. */
  observeCall?: (call: { cmd: string; args: Record<string, unknown> }) => void;
}

const DEFAULT_HANDLERS: Record<string, CommandHandler> = {
  // Packaged-smoke IPC chain (App mount, src/lib/smokeIpc.ts). False =
  // normal operation: the mount probe returns after this one call. The
  // smoke-ipc-chain spec overrides it to true to run the whole chain.
  smoke_ipc_requested: () => false,
  smoke_ipc_write_marker: () => null,
  // Local crash reports (commands/crash_reports.rs): a clean last session
  // and an empty folder. Frontend errors a spec provokes still get a name.
  crash_report_list: () => ({
    reports: [],
    lastSessionReport: null,
    directory: '~/Library/Logs/com.glasswork.app/crash-reports',
  }),
  crash_report_read: () => '',
  crash_report_reveal: () => null,
  crash_report_delete: () => null,
  crash_report_record_frontend: () => '20261017T000000.000Z-frontend.txt',
  // Settings + provider plumbing.
  get_settings: () => ({
    defaultProvider: { providerType: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
    agent: {},
    extensions: { runTree: true },
  }),
  update_settings: () => null,
  // Every key provider holds a key, so a spec's send reaches agent_start the
  // way a user's would (lib/modelReadiness.ts stops a run with no key).
  // first-run.spec.ts starts from an empty key store instead.
  has_api_key: ({ provider }) => provider !== 'glasswork_pro' && provider !== 'glasswork_cloud',
  set_api_key: () => null,
  delete_api_key: () => null,
  // Defaults are the bundled catalog's default_model_id: a key saved in
  // Settings > Models is tested with exactly this model.
  llm_provider_catalog: () =>
    Object.entries({
      openai: 'gpt-5.5',
      anthropic: 'claude-opus-5',
      openrouter: 'anthropic/claude-opus-5',
      zai: 'glm-5.2',
      ollama: 'llama3.1',
    }).map(([id, defaultModel]) => ({
      id,
      name: id === 'zai' ? 'Z.ai' : id.charAt(0).toUpperCase() + id.slice(1),
      requiresApiKey: id !== 'ollama',
      defaultModel,
      source: 'tauri_mock',
    })),
  // ChatGPT plan (commands/chatgpt.rs): signed out unless a spec says so.
  chatgpt_status: () => ({ state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] }),
  chatgpt_sign_in: () => ({ state: 'signed_out', email: null, planEnabled: false, ended: false, planStopped: false, models: [] }),
  chatgpt_cancel_sign_in: () => null,
  chatgpt_sign_out: () => ({ confirmed: true }),
  chatgpt_models: () => ({ models: [], error: null }),
  // Connect OpenRouter (commands/openrouter.rs): cancelled unless a spec says so.
  openrouter_connect: () => false,
  openrouter_cancel_connect: () => null,
  // The test of a key just saved (llm/key_check.rs): every key works unless a
  // spec overrides this.
  llm_check_api_key: () => ({ outcome: 'ok', detail: null }),
  // Slice of the Rust catalog lookup (commands/llm.rs
  // llm_known_supports_vision): explicit false for the text-only ids
  // specs select, true for claude*, null (unknown) for everything else —
  // so specs never see a warning the backend would not produce.
  llm_known_supports_vision: ({ model }) => {
    if (String(model ?? '').startsWith('claude')) return true;
    // GlassRouter routes are text-only in model_catalog.rs, alias or not.
    const textOnly = ['auto', 'glassrouter/auto', 'glm-5.2', 'z-ai/glm-5.2', 'gpt-oss-120b', 'gemma4:e4b'];
    return textOnly.includes(String(model)) ? false : null;
  },
  // commands/headless.rs: starts the download, which a spec announces itself.
  chromium_allow_download: () => ({ state: 'notInstalled', revision: 1585606, approxMb: 180 }),
  router_catalog_fetch: () => ({
    object: 'glassrouter.catalog',
    default_model: 'glm-5.2',
    models: [
      {
        id: 'glm-5.2',
        display_name: 'GLM-5.2',
        provider_id: 'zai',
        backend_model: 'glm-5.2',
        supports_tools: true,
        supports_embeddings: false,
      },
      {
        id: 'gemma-4-26b-a4b-it',
        display_name: 'Gemma 4 26B A4B IT',
        provider_id: 'deepinfra',
        backend_model: 'google/gemma-4-26B-A4B-it',
        supports_tools: true,
        supports_embeddings: false,
      },
      { id: 'kimi-k2.6', display_name: 'Kimi K2.6', supports_tools: true, supports_embeddings: false },
      {
        id: 'gpt-oss-120b',
        display_name: 'GPT-OSS 120B',
        supports_tools: true,
        supports_embeddings: false,
      },
      {
        id: 'minimax-m2.7',
        display_name: 'MiniMax M2.7',
        supports_tools: true,
        supports_embeddings: false,
      },
      {
        id: 'openai/gpt-5.5',
        display_name: 'OpenAI GPT-5.5',
        provider_id: 'openai',
        backend_model: 'gpt-5.5',
        supports_tools: true,
        supports_embeddings: false,
      },
      {
        id: 'anthropic/claude-opus-4.8',
        display_name: 'Claude Opus 4.8',
        provider_id: 'anthropic',
        backend_model: 'claude-opus-4-8',
        supports_tools: true,
        supports_embeddings: false,
      },
      {
        id: 'anthropic/claude-sonnet-4.6',
        display_name: 'Claude Sonnet 4.6',
        provider_id: 'anthropic',
        backend_model: 'claude-sonnet-4-6',
        supports_tools: true,
        supports_embeddings: false,
      },
      {
        id: 'deepseek/deepseek-chat',
        display_name: 'DeepSeek Chat',
        provider_id: 'deepseek',
        backend_model: 'deepseek-chat',
        supports_tools: true,
        supports_embeddings: false,
      },
    ],
    routes: [],
    tenants: [
      {
        id: 'glasswork',
        free_tier: { models: ['glm-5.2', 'kimi-k2.6', 'gpt-oss-120b'] },
      },
    ],
  }),
  'plugin:shell|open': () => null,
  local_model_catalog: () => ({
    object: 'glasswork.localModelCatalog',
    version: 1,
    defaultModelId: 'gemma4-e4b',
    recommendedModelId: 'gemma4-e4b',
    hardware: {
      os: 'macos',
      arch: 'aarch64',
      cpuThreads: 8,
      memoryBytes: 17179869184,
      hardwareClass: 'balanced',
      supportsManagedSidecar: true,
    },
    runtime: {
      id: 'ollama',
      providerType: 'ollama',
      displayName: 'Ollama',
      endpoint: 'http://127.0.0.1:11434',
      managedState: 'external_or_future_sidecar',
      supportedPlatforms: ['macos', 'windows', 'linux'],
    },
    models: [
      {
        id: 'gemma4-e4b',
        displayName: 'Gemma 4 E4B',
        providerType: 'ollama',
        model: 'gemma4:e4b',
        runtimeId: 'ollama',
        role: 'default',
        requiredMemoryGb: 12,
        contextWindowTokens: 128000,
        supportsTools: true,
        supportsVision: false,
        licenseName: 'Apache-2.0',
        licenseUrl: 'https://www.apache.org/licenses/LICENSE-2.0',
        recommendedFor: ['balanced', 'high'],
      },
    ],
  }),
  local_model_runtime_status: () => ({
    runtimeId: 'ollama',
    endpoint: 'http://127.0.0.1:11434',
    reachable: true,
    version: '0.6.0',
    installedModels: [],
    chatModels: [],
    defaultModelId: 'gemma4-e4b',
    defaultAvailable: false,
    recommendedModelId: 'gemma4-e4b',
    recommendedAvailable: false,
    health: 'missing_recommended_model',
    managedState: 'external_or_future_sidecar',
    sidecarBundled: false,
    installUrl: 'https://ollama.com/download',
    mlx: {
      appleSilicon: false,
      unifiedMemorySufficient: false,
      ollamaVersion: '0.6.0',
      mlxCapableVersion: false,
      envRequested: false,
      supported: false,
      recommendation:
        'The MLX backend is Apple Silicon only; this machine keeps the standard Ollama backend.',
    },
    // One pulled, two not: the embedder picker has to render both states.
    embeddingModels: [
      { id: 'nomic-embed-text', installed: true },
      { id: 'embeddinggemma', installed: false },
      { id: 'qwen3-embedding', installed: false },
    ],
  }),
  local_model_pull: ({ request }) => ({ model: request?.model ?? 'gemma4:e4b', completed: true }),
  local_model_pull_cancel: ({ request }) => ({
    model: request?.model ?? 'gemma4:e4b',
    completed: false,
  }),
  list_sessions: () => [],
  create_session: ({ request }) => {
    const nextId = ((window as any).__TAURI_MOCK_NEXT_SESSION_ID__ ?? 1) as number;
    (window as any).__TAURI_MOCK_NEXT_SESSION_ID__ = nextId + 1;
    const surface = request?.surface ?? 'workroom';
    return {
      id: `${surface}-mock-session-${nextId}`,
      name: request?.name ?? 'Mock session',
      sessionType: request?.sessionType ?? 'terminal',
      surface,
      workingDirectory: request?.workingDirectory ?? null,
      provider: request?.provider ?? { type: 'openai', model: 'gpt-4o-mini', apiKeyId: 'openai' },
      status: 'idle',
      starred: false,
      projectId: request?.projectId ?? null,
      sortOrder: 0,
      pinned: false,
      createdAt: '2026-01-01T00:00:00.000Z',
      lastActivityAt: '2026-01-01T00:00:00.000Z',
    };
  },
  update_session: ({ session }) => session,
  delete_session: () => null,
  list_projects: () => [],
  ensure_scratchpad_project: ({ date }) => ({
    project: {
      id: 'scratchpad',
      name: 'Scratchpad',
      workingDirectory: '/tmp/glasswork-scratchpad',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 99,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: 'workroom',
      createdAt: '2026-01-01T00:00:00Z',
      lastActivityAt: '2026-01-01T00:00:00Z',
    },
    workspaceDirectory: `/tmp/glasswork-scratchpad/${date}`,
  }),
  keep_working_supported: () => false,
  keep_working_now: () => ({ runs: 0, programs: 0 }),
  unsent_save: () => null,
  unsent_take: () => null,
  db_compact_stats: () => ({ fileBytes: 291504128, reclaimableBytes: 161021952 }),
  db_compact: () => ({ freedBytes: 161021952, fileBytes: 130482176 }),
  open_third_party_licenses: () => null,
  default_project_root: () => '/tmp/GlassWork/Projects',
  create_project: ({ name, workingDirectory, projectType }) => {
    const nextId = ((window as any).__TAURI_MOCK_NEXT_PROJECT_ID__ ?? 1) as number;
    (window as any).__TAURI_MOCK_NEXT_PROJECT_ID__ = nextId + 1;
    const now = new Date().toISOString();
    return {
      id: `mock-project-${nextId}`,
      name: name ?? 'Mock Project',
      workingDirectory: workingDirectory ?? '',
      additionalDirectories: [],
      pinned: false,
      sortOrder: 0,
      collapsed: false,
      permissionLevel: 'standard',
      projectType: projectType ?? 'workroom',
      createdAt: now,
      lastActivityAt: now,
    };
  },
  update_project: ({ project }) => project,
  delete_project: () => null,
  reorder_projects: () => null,
  conversation_ensure_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const now = new Date().toISOString();
    const id = request?.threadId ?? (window as any).__TAURI_MOCK_ID__('thread');
    const existing = state.threads[id];
    // Mirrors ensure_thread_conn in the Rust store (the ENSURE THREAD MOCK
    // LOCK in tests/contract_locks.rs reads both): an EXISTING thread keeps
    // its stored mode, keeps its title unless one is given, and comes back
    // unchanged when nothing changes — restoring a task is a read. Only a
    // brand-new thread adopts the requested mode.
    if (existing) {
      if (request?.title && request.title !== existing.title) {
        existing.title = request.title;
        existing.updatedAt = now;
      }
      return existing;
    }
    const thread = {
      id,
      projectId: request?.projectId ?? null,
      title: request?.title ?? 'Mock thread',
      mode: request?.mode ?? 'work',
      pinned: false,
      sortOrder: 0,
      createdAt: now,
      updatedAt: now,
      archivedAt: null,
      activeLeafMessageId: null,
      lastRunId: null,
    };
    state.threads[id] = thread;
    state.messages[id] ??= [];
    return thread;
  },
  conversation_list_threads: ({ request }) => {
    return (window as any).__TAURI_MOCK_LIST_THREADS__(request?.projectId ?? null, request?.mode ?? null);
  },
  conversation_list_threads_for_projects: ({ request }) => {
    return (request as { projectIds: (string | null)[] }).projectIds.map((projectId) => ({
      projectId, threads: (window as any).__TAURI_MOCK_LIST_THREADS__(projectId, null),
    }));
  },
  conversation_select_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    const messages = state.messages[thread.id] ?? [];
    return {
      thread,
      messages: request?.limit ? messages.slice(-Number(request.limit)) : messages,
    };
  },
  conversation_load_transcript: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const all = state.messages[request?.threadId] ?? [];
    const thread = state.threads[request?.threadId];
    // Mirror the real loader: walk the active branch through
    // parentMessageId rather than reading the flat table, so a message
    // replaced by an edit drops out of the transcript here too.
    const byId = new Map(all.map((message: any) => [message.id, message]));
    const branch: any[] = [];
    let cursor = thread?.activeLeafMessageId ?? all.at(-1)?.id ?? null;
    const seen = new Set<string>();
    while (cursor && !seen.has(cursor)) {
      seen.add(cursor);
      const message = byId.get(cursor);
      if (!message) break;
      branch.unshift(message);
      cursor = message.parentMessageId ?? null;
    }
    const messages = branch.length > 0 ? branch : all;
    const limit = request?.limit ? Number(request.limit) : messages.length;
    if (request?.beforeMessageId) {
      const index = messages.findIndex((m: any) => m.id === request.beforeMessageId);
      if (index <= 0) return [];
      return messages.slice(Math.max(0, index - limit), index);
    }
    return messages.slice(-limit);
  },
  conversation_rename_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    thread.title = request?.title ?? thread.title;
    thread.updatedAt = new Date().toISOString();
    return thread;
  },
  // Thread mode persistence. Without this handler the mock threw on every
  // mode change (unregistered command), so nothing could test that the
  // Workroom picker's choice actually reaches the ledger.
  conversation_set_thread_mode: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    if (request?.mode && request.mode !== thread.mode) {
      thread.mode = request.mode;
      thread.updatedAt = new Date().toISOString();
    }
    return thread;
  },
  conversation_pin_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    thread.pinned = Boolean(request?.pinned);
    thread.updatedAt = new Date().toISOString();
    return thread;
  },
  conversation_reorder_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    thread.sortOrder = Number(request?.sortOrder ?? thread.sortOrder);
    thread.updatedAt = new Date().toISOString();
    return thread;
  },
  conversation_delete_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    const messageIds = new Set((state.messages[thread.id] ?? []).map((message: any) => message.id));
    const runIds = new Set(
      Object.values(state.runs)
        .filter((run: any) => run.threadId === thread.id)
        .map((run: any) => run.id),
    );
    const sourceIds = new Set(
      Object.values(state.sources)
        .filter((source: any) => source.threadId === thread.id)
        .map((source: any) => source.id),
    );
    for (const runId of runIds) {
      delete state.runs[runId];
      delete state.events[runId];
    }
    for (const [citationId, citation] of Object.entries(state.citations)) {
      if (
        runIds.has((citation as any).runId) ||
        messageIds.has((citation as any).assistantMessageId) ||
        sourceIds.has((citation as any).sourceRefId)
      ) {
        delete state.citations[citationId];
      }
    }
    for (const sourceId of sourceIds) delete state.sources[sourceId];
    for (const [outputId, output] of Object.entries(state.outputs)) {
      if ((output as any).threadId === thread.id) delete state.outputs[outputId];
    }
    delete state.messages[thread.id];
    delete state.threads[thread.id];
    return thread;
  },
  conversation_fork_thread: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const source = state.threads[request?.threadId];
    if (!source) throw new Error('Thread not found');
    const now = new Date().toISOString();
    const id = request?.targetThreadId ?? (window as any).__TAURI_MOCK_ID__('thread');
    const thread = {
      ...source,
      id,
      title: request?.title ?? `${source.title} copy`,
      createdAt: now,
      updatedAt: now,
      archivedAt: null,
      activeLeafMessageId: null,
      lastRunId: null,
    };
    state.threads[id] = thread;
    state.messages[id] = [...(state.messages[source.id] ?? [])].map((message: any) => ({
      ...message,
      id: (window as any).__TAURI_MOCK_ID__('msg'),
      threadId: id,
    }));
    thread.activeLeafMessageId = state.messages[id].at(-1)?.id ?? null;
    return thread;
  },
  conversation_append_user_message: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const now = new Date().toISOString();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    // An edit branches from where the message it replaces branched, so the
    // replaced wording leaves the active branch (see the editOfMessageId
    // contract in conversation_append_user_message).
    const replaced = request?.editOfMessageId
      ? (state.messages[thread.id] ?? []).find(
          (entry: any) => entry.id === request.editOfMessageId
        )
      : null;
    if (request?.editOfMessageId && !replaced) {
      throw new Error(`edited message ${request.editOfMessageId} was not found`);
    }
    const message = {
      id: (window as any).__TAURI_MOCK_ID__('msg'),
      threadId: thread.id,
      projectId: thread.projectId ?? null,
      parentMessageId: replaced
        ? replaced.parentMessageId ?? null
        : thread.activeLeafMessageId ?? null,
      role: 'user',
      mode: request?.mode ?? thread.mode ?? 'work',
      content: request?.content ?? '',
      contentFormat: 'markdown',
      status: 'complete',
      source: 'user',
      createdAt: now,
      runId: null,
      retryOfMessageId: replaced?.id ?? null,
      metadata: { attachments: request?.attachments ?? [],
        ...(request?.displayLabel === 'Implement approved plan' ? { displayLabel: request.displayLabel } : {}) },
    };
    state.messages[thread.id] ??= [];
    state.messages[thread.id].push(message);
    thread.activeLeafMessageId = message.id;
    thread.updatedAt = now;
    return message;
  },
  conversation_start_run: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const now = new Date().toISOString();
    const thread = state.threads[request?.threadId];
    if (!thread) throw new Error('Thread not found');
    const run = {
      id: (window as any).__TAURI_MOCK_ID__('run'),
      threadId: thread.id,
      projectId: thread.projectId ?? null,
      userMessageId: request?.userMessageId,
      assistantMessageId: null,
      mode: request?.mode ?? thread.mode ?? 'work',
      provider: request?.provider ?? null,
      model: request?.model ?? null,
      status: 'running',
      startedAt: now,
      finishedAt: null,
      durationMs: null,
      errorCode: null,
      errorMessage: null,
      retryOfRunId: null,
      contextSnapshotId: null,
      metadata: request?.metadata ?? {},
    };
    state.runs[run.id] = run;
    thread.lastRunId = run.id;
    thread.updatedAt = now;
    return run;
  },
  conversation_build_context: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const now = new Date().toISOString();
    const messages = state.messages[request?.threadId] ?? [];
    const userMessage = messages.find((message: any) => message.id === request?.userMessageId);
    const snapshot = {
      id: (window as any).__TAURI_MOCK_ID__('ctx'),
      threadId: request?.threadId,
      runId: request?.runId,
      createdAt: now,
      strategy: 'e2e_mock',
      tokenBudget: request?.tokenBudget ?? null,
      messages: { included: messages },
      sources: [],
      omitted: [],
      summary: 'E2E mock context',
    };
    const run = state.runs[request?.runId];
    if (run) run.contextSnapshotId = snapshot.id;
    return {
      snapshot,
      prompt: request?.currentPrompt ?? userMessage?.content ?? '',
    };
  },
  conversation_load_run_trace: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    return (state.events[request?.runId] ?? []).sort((left: any, right: any) => left.sequence - right.sequence);
  },
  conversation_append_run_event: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const run = state.runs[request?.runId];
    const event = {
      id: request?.id ?? (window as any).__TAURI_MOCK_ID__('event'),
      runId: request?.runId,
      threadId: request?.threadId ?? run?.threadId ?? null,
      sequence: (state.events[request?.runId]?.length ?? 0) + 1,
      eventType: request?.eventType ?? 'event',
      summary: request?.summary ?? '',
      detail: request?.detail ?? {},
      groupId: request?.groupId ?? null,
      parentEventId: request?.parentEventId ?? null,
      startedAt: request?.startedAt ?? new Date().toISOString(),
      finishedAt: request?.finishedAt ?? null,
      status: request?.status ?? 'complete',
    };
    state.events[event.runId] ??= [];
    state.events[event.runId].push(event);
    return event;
  },
  conversation_create_output: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const now = new Date().toISOString();
    const output = {
      id: request?.id ?? (window as any).__TAURI_MOCK_ID__('out'),
      threadId: request?.threadId,
      runId: request?.runId ?? null,
      kind: request?.kind ?? 'artifact',
      title: request?.title ?? 'Mock output',
      status: request?.status ?? 'ready',
      path: request?.path ?? null,
      content: request?.content ?? {},
      createdAt: now,
      updatedAt: now,
    };
    state.outputs[output.id] = output;
    return output;
  },
  conversation_list_outputs: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    return Object.values(state.outputs).filter((output: any) => output.threadId === request?.threadId);
  },
  // Read-time anchor re-resolution (the "#REF! repair" path). Specs that
  // exercise the repair override this with resolved payloads.
  conversation_resolve_message_anchors: () => [],
  conversation_list_citations: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    return Object.values(state.citations)
      .filter((citation: any) => citation.assistantMessageId === request?.assistantMessageId)
      .sort((left: any, right: any) => left.displayNumber - right.displayNumber);
  },
  conversation_inspect_citation: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const citation = Object.values(state.citations).find((entry: any) =>
      entry.id === request?.citationId || entry.metadata?.originalCitationId === request?.citationId
    );
    if (!citation) throw new Error('Citation not found');
    const source = state.sources[(citation as any).sourceRefId] ?? {
      id: (citation as any).sourceRefId,
      projectId: null,
      threadId: null,
      sourceType: 'knowledge',
      title: 'Mock source',
      uri: '',
      trustedState: 'unknown',
      metadata: {},
    };
    const citationMetadata = (citation as any).metadata ?? {};
    const sourceMetadata = source.metadata ?? {};
    return {
      citation,
      source,
      passageText:
        citationMetadata.passageText ??
        sourceMetadata.passageText ??
        '',
      excerpt: citationMetadata.excerpt ?? (citation as any).quote ?? '',
      claimText: citationMetadata.claimText ?? null,
      anchorKind: citationMetadata.anchorKind ?? null,
      anchorLabel: citationMetadata.anchorLabel ?? (citation as any).locationLabel ?? null,
      pageNumber: citationMetadata.pageNumber ?? null,
      slideNumber: citationMetadata.slideNumber ?? null,
      timecodeStartSeconds: citationMetadata.timecodeStartSeconds ?? null,
      timecodeEndSeconds: citationMetadata.timecodeEndSeconds ?? null,
      bbox: citationMetadata.bbox ?? null,
      capturedAt: citationMetadata.capturedAt ?? sourceMetadata.capturedAt ?? null,
      snapshotHash: citationMetadata.snapshotHash ?? sourceMetadata.snapshotHash ?? null,
    };
  },
  conversation_finalize_run: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const run = state.runs[request?.runId];
    if (!run) throw new Error('Run not found');
    const existingMessage = run.assistantMessageId
      ? (state.messages[run.threadId] ?? []).find(
          (message: any) => message.id === run.assistantMessageId
        ) ?? null
      : null;
    if (run.finishedAt) {
      return {
        run,
        message: existingMessage,
        citations: existingMessage
          ? Object.values(state.citations).filter(
              (citation: any) => citation.assistantMessageId === existingMessage.id
            )
          : [],
      };
    }
    const finishedAt = new Date().toISOString();
    run.status = request?.status ?? run.status;
    run.finishedAt = finishedAt;
    run.durationMs = Math.max(0, Date.parse(finishedAt) - Date.parse(run.startedAt));
    run.errorCode = request?.errorCode ?? null;
    run.errorMessage = request?.errorMessage ?? null;
    const thread = state.threads[run.threadId];
    const message = request?.message
      ? {
          id: (window as any).__TAURI_MOCK_ID__('msg'),
          threadId: run.threadId,
          projectId: run.projectId ?? null,
          parentMessageId: thread?.activeLeafMessageId ?? null,
          role: 'assistant',
          mode: run.mode ?? thread?.mode ?? 'work',
          content: request.message.content ?? '',
          contentFormat: 'markdown',
          status: request.status,
          source: 'agent',
          createdAt: finishedAt,
          runId: run.id,
          retryOfMessageId: null,
          metadata: request.message.metadata ?? {},
        }
      : null;
    if (message) {
      state.messages[run.threadId] ??= [];
      state.messages[run.threadId].push(message);
      run.assistantMessageId = message.id;
      if (thread) {
        thread.activeLeafMessageId = message.id;
        thread.updatedAt = finishedAt;
      }
    }
    const citations = message
      ? (request?.citations ?? []).map((evidence: any, index: number) => {
          state.sources[evidence.sourceId] ??= {
            id: evidence.sourceId,
            projectId: run.projectId ?? null,
            threadId: run.threadId,
            sourceType: evidence.sourceType,
            title: evidence.sourceTitle,
            uri: evidence.metadata?.uri ?? evidence.location ?? '',
            trustedState: 'unknown',
            metadata: evidence.metadata ?? {},
          };
          const citation = {
            id: evidence.id,
            runId: run.id,
            assistantMessageId: message.id,
            sourceRefId: evidence.sourceId,
            displayNumber: index + 1,
            quote: evidence.excerpt ?? '',
            locationLabel: evidence.location ?? null,
            sourceOffsetStart: evidence.sourceOffsetStart ?? null,
            sourceOffsetEnd: evidence.sourceOffsetEnd ?? null,
            metadata: evidence.metadata ?? {},
          };
          state.citations[citation.id] = citation;
          return citation;
        })
      : [];
    // Match commands/conversation.rs: changed terminal writes notify every
    // projection boundary; idempotent returns above emit nothing.
    const changed = (eventType: string) => (window as MockEventWindow).__TAURI_MOCK_EMIT__?.(
      'conversation:ledger_event_appended', { threadId: run.threadId, runId: run.id, eventType },
    );
    if (message) changed('message.appended');
    if (citations.length > 0) changed('citation.added');
    changed(run.status === 'failed' ? 'run.failed' : run.status === 'cancelled' ? 'run.cancelled' : 'run.finished');
    return { run, message, citations };
  },
  conversation_list_thread_runs: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    return Object.values(state.runs)
      .filter((run: any) => run.threadId === request?.threadId)
      .sort((left: any, right: any) => right.startedAt.localeCompare(left.startedAt));
  },
  conversation_list_tool_calls: () => [],
  workroom_read_text_file: ({ path }) => ({
    path,
    content: `# Mock file\n\nContents of ${path}.`,
    truncated: false,
  }),
  agent_start: ({ sessionId, config }) => {
    if (String(sessionId).startsWith('general-chat:')) {
      const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
      const threadId = config?.conversationThreadId;
      const runId = config?.conversationRunId;
      const content = [
        'This is a mock Chat response [1].',
        'This legacy response repeats the same citation number [1].',
        '',
        '| Team | Titles |',
        '|---|---:|',
        '| Argentina | 3 |',
        '| France | 2 |',
      ].join('\n');
      const citationUrl = 'https://example.com/mock-chat-source';
      const assistantMessageId = (window as any).__TAURI_MOCK_ID__('msg');
      setTimeout(() => {
        const thread = state.threads[threadId];
        const run = state.runs[runId];
        const now = new Date().toISOString();
        if (thread && run) {
          state.messages[threadId] ??= [];
          state.messages[threadId].push({
            id: assistantMessageId,
            threadId,
            projectId: null,
            parentMessageId: thread.activeLeafMessageId ?? null,
            role: 'assistant',
            mode: 'chat',
            content,
            contentFormat: 'markdown',
            status: 'complete',
            source: 'agent',
            createdAt: now,
            runId,
            retryOfMessageId: null,
            metadata: {},
          });
          const sourceId = `source-${assistantMessageId}`;
          const citationId = `citation-${assistantMessageId}`;
          state.sources[sourceId] = {
            id: sourceId,
            projectId: null,
            threadId,
            sourceType: 'web',
            title: 'Mock Chat source',
            uri: citationUrl,
            trustedState: 'unknown',
            metadata: {
              sourceType: 'web',
              uri: citationUrl,
              url: citationUrl,
              passageText: 'Mock evidence from the source. This passage was captured when the tool ran.',
              capturedAt: now,
              snapshotHash: 'mock-chat-snapshot',
            },
          };
          state.citations[citationId] = {
            id: citationId,
            runId,
            assistantMessageId,
            sourceRefId: sourceId,
            displayNumber: 1,
            quote: 'Mock evidence from the source.',
            locationLabel: citationUrl,
            sourceOffsetStart: 0,
            sourceOffsetEnd: 30,
            metadata: {
              sourceType: 'web',
              sourceTitle: 'Mock Chat source',
              title: 'Mock Chat source',
              uri: citationUrl,
              url: citationUrl,
              passageText: 'Mock evidence from the source. This passage was captured when the tool ran.',
              capturedAt: now,
              snapshotHash: 'mock-chat-snapshot',
            },
          };
          thread.activeLeafMessageId = assistantMessageId;
          thread.updatedAt = now;
          state.events[runId] ??= [];
          state.events[runId].push({
            id: (window as any).__TAURI_MOCK_ID__('event'),
            runId,
            threadId,
            sequence: state.events[runId].length + 1,
            eventType: 'model_request',
            summary: 'Completed model turn 1',
            detail: { iteration: 1, toolCallCount: 0, modelDurationMs: 640 },
            groupId: null,
            parentEventId: null,
            startedAt: run.startedAt,
            finishedAt: now,
            status: 'complete',
          });
          run.status = 'complete';
          run.assistantMessageId = assistantMessageId;
          run.finishedAt = now;
          run.durationMs = Math.max(0, Date.parse(now) - Date.parse(run.startedAt));
          (window as any).__TAURI_MOCK_EMIT__?.('conversation:ledger_event_appended', {
            threadId,
            runId,
            eventType: 'run.finished',
          });
        }
        (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
          sessionId,
          content,
          assistantMessageId,
        });
      }, 0);
      return null;
    }
    setTimeout(() => {
      (window as any).__TAURI_MOCK_EMIT__?.('agent:done', {
        sessionId,
        content: '',
      });
    }, 0);
    return null;
  },
  // The engine writes the thread, the message and the run, then starts the run
  // itself (commands/general_chat.rs). The run goes through `agent_start`'s
  // handler here, so a spec that overrides it decides a Chat answer too.
  general_chat_start: async ({ request }) => {
    const invoke = (window as any).__TAURI_INTERNALS__.invoke;
    const threadId = request.threadId;
    const thread = request.newThread
      ? await invoke('conversation_ensure_thread', { request: { threadId, title: request.content, mode: 'chat' } })
      : (await invoke('conversation_select_thread', { request: { threadId } })).thread;
    const message = await invoke('conversation_append_user_message', {
      request: { threadId, content: request.content, mode: 'chat', editOfMessageId: request.editOfMessageId },
    });
    const run = await invoke('conversation_start_run', {
      request: { threadId, userMessageId: message.id, mode: 'chat', provider: request.providerType, model: request.model },
    });
    await invoke('agent_start', {
      sessionId: `general-chat:${threadId}`,
      config: { conversationThreadId: threadId, conversationRunId: run.id },
    });
    return { thread, run };
  },
  agent_stop: () => null,
  // Programs the Code agent left running (commands/programs.rs): none.
  programs_list: () => [],
  programs_left_over: () => [],
  agent_approve: () => null,
  // The engine's record of live runs (agent/live_runs.rs): none.
  agent_live_runs: () => ({ number: 0, runs: [] }),
  agent_runtime_queue_message: () => null,
  agent_runtime_queue_remove: () => true,
  agent_runtime_steer_now: () => true,
  // Both read the mock's version ledger (`artifactVersions`, filled through
  // __TAURI_MOCK_RECORD_ARTIFACT_VERSION__), newest write first like the
  // Rust queries; latest_for_runs keeps one version per path per run.
  artifact_version_list: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    return [...state.artifactVersions]
      .reverse()
      .filter((version: any) => !request?.projectId || version.projectId === request.projectId)
      .filter((version: any) => !request?.sessionId || version.sessionId === request.sessionId)
      .filter((version: any) => !request?.taskId || version.taskId === request.taskId)
      .filter((version: any) => !request?.path || version.path === request.path || version.sourcePath === request.path)
      .slice(0, Number(request?.limit ?? 80));
  },
  artifact_version_latest_for_runs: ({ request }) => {
    const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
    const newestFirst = [...state.artifactVersions].reverse();
    return (request?.runIds ?? []).flatMap((runId: string) => {
      const paths = new Set<string>();
      return newestFirst
        .filter((version: any) => version.taskId === runId && !paths.has(version.path) && Boolean(paths.add(version.path)))
        .slice(0, 12);
    });
  },
  git_file_diff: () => [
    'diff --git a/src/App.tsx b/src/App.tsx',
    '--- a/src/App.tsx',
    '+++ b/src/App.tsx',
    '@@ -1,3 +1,5 @@',
    '-old line',
    '+new line',
  ].join('\n'),
  work_tree_load: ({ surface, projectId, sessionId }) => ({
    surface,
    projectId: projectId ?? null,
    sessionId: sessionId ?? null,
    activeNodeId: null,
    nodes: [],
  }),

  // Gr.
  list_gr_projects: () => [],
  gr_sync_project_documents: () => ({
    discovered: 0,
    indexed: 0,
    unchanged: 0,
    failed: 0,
    errors: [],
  }),
  gr_get_snapshot: ({ projectId }) => ({
    projectId: projectId ?? 'mock',
    sources: [],
    chunks: [],
    sourcePolicy: {
      projectId: projectId ?? 'mock',
      webAccess: 'any_domain',
      connectorAccess: 'connected',
      allowLocalFiles: true,
      allowPastedText: true,
      allowWebSearch: false,
      selectedSourceIds: [],
      allowedDomains: [],
      blockedDomains: [],
      includeDefaultTrusted: true,
      updatedAt: '2026-01-01T00:00:00Z',
    },
    citations: [],
    claims: [],
    pages: [],
  }),
  gr_get_source_policy: ({ projectId }) => ({
    projectId: projectId ?? 'mock',
    webAccess: 'any_domain',
    connectorAccess: 'connected',
    allowLocalFiles: true,
    allowPastedText: true,
    allowWebSearch: false,
    selectedSourceIds: [],
    allowedDomains: [],
    blockedDomains: [],
    includeDefaultTrusted: true,
    updatedAt: '2026-01-01T00:00:00Z',
  }),
  gr_save_source_policy: ({ policy }) => policy,
  gr_source_policy_is_saved: () => true,
  gr_delete_sources: () => null,
  gr_save_page: ({ projectId, pageId, title, body }) => ({
    id: pageId ?? 'mock-page',
    projectId,
    title,
    body,
    status: 'active',
    sourceIds: [],
    claimIds: [],
    updatedAt: '2026-01-01T00:00:00Z',
  }),
  gr_generate_artifact: ({ projectId, title, query, artifactType }) => ({
    id: `mock-${artifactType ?? 'artifact'}`,
    projectId: projectId ?? 'mock',
    title: title ?? 'Mock artifact',
    body: [
      `# ${title ?? 'Mock artifact'}`,
      '',
      `Generated ${artifactType ?? 'artifact'} from ${query ?? 'indexed sources'}.`,
      '',
      '## Citations',
      '- [kc_s1_1] Mock source - p. 1',
    ].join('\n'),
    artifactType: artifactType ?? 'memo',
    citationIds: ['kc_s1_1'],
    sourceIds: ['s1'],
    metadata: { query: query ?? '', artifactType: artifactType ?? 'memo' },
    updatedAt: '2026-01-01T00:00:00Z',
  }),
  gr_start_ingestion: () => 'mock-ingestion-job',
  gr_cancel_ingestion: () => true,
  gr_list_ingestion_jobs: () => [],
  gr_delete_source: () => null,
  'plugin:dialog|open': ({ options }) => {
    const request = options as { directory?: boolean; multiple?: boolean };
    if (request?.directory) return '/tmp/mock-source-folder';
    return request?.multiple ? ['/tmp/mock-source.pdf'] : '/tmp/mock-source.pdf';
  },
  // The native Ok/Cancel dialog `confirm` from @tauri-apps/plugin-dialog
  // shows: the browser's own confirm stands in for it, and the answer is
  // the pressed button's label, as the host returns it.
  'plugin:dialog|message': ({ message, buttons }) => {
    const accepted = (window as any).__TAURI_MOCK_NATIVE_CONFIRM__(String(message)) as boolean;
    const custom = (buttons as { OkCancelCustom?: [string, string] } | undefined)?.OkCancelCustom;
    if (custom) return accepted ? custom[0] : custom[1];
    return accepted ? 'Ok' : 'Cancel';
  },
  native_open_file_or_folder_dialog: () => [
    { path: '/tmp/mock-source.pdf', isDirectory: false },
  ],
  path_kinds: ({ paths }) =>
    (paths as string[]).map((path) => ({ path, isDirectory: !/\.[a-z\d]+$/i.test(path) })),

  // MCP connectors.
  mcp_servers_list: () => [],
  mcp_server_upsert: () => null,
  mcp_server_delete: () => null,
  mcp_server_connect: () => null,
  mcp_server_disconnect: () => null,

  // Routines. `routine_upsert` echoes the saved routine back the way the
  // Rust command does — including `mode`, which decides whether the routine
  // fires on the Work or the Code surface — so a spec can assert what the
  // dialog sent instead of matching against a null.
  routines_list: () => [],
  routine_runs_list: () => [],
  routine_upsert: (args) => {
    const input = (args.input ?? {}) as Record<string, unknown>;
    return {
      id: input.id ?? 'routine-mock',
      name: input.name ?? '',
      prompt: input.prompt ?? '',
      mode: input.mode ?? 'work',
      projectId: input.projectId ?? null,
      cronExpr: input.cronExpr ?? '',
      enabled: input.enabled ?? true,
      nextRunAt: null,
      lastRunAt: null,
      createdAt: 0,
    };
  },
  routine_delete: () => null,
  routine_run_now: () => null,
  routine_run_update: () => null,

  // Trusted sources.
  trusted_sources_list: () => [],
  trusted_sources_get_mode: () => false,
  trusted_sources_set_mode: () => null,
  trusted_sources_add: ({ domain, label }) => ({
    id: `user-${domain}`,
    domain,
    label: label ?? null,
    source: 'user',
  }),
  trusted_sources_remove: () => null,

  // Tool registry (Block 2). GR book tools are cross-profile; runs
  // without a project drop them at resolution time in the backend.
  workroom_tools_for_product: ({ product }) => {
    const lists: Record<string, string[]> = {
      workroom: [
        'shell',
        'text_edit',
        'search',
        'inspect',
        'gr_sources',
      ],
      // Code's exact ceiling in the backend registry: five tools, no Office
      // editors, no python, no connector_call, no gr_sources, and no
      // task-list tool. Pinned against `policy_for` by the PROFILE SURFACE
      // LOCK in src-tauri/tests/contract_locks.rs — do not edit by hand.
      code: [
        'result_slice',
        'shell',
        'inspect',
        'search',
        'text_edit',
      ],
      grounded_research: [
        'search',
        'inspect',
        'gr_sources',
      ],
      // A deliberate SUBSET of the real Workbench manifest — just what the
      // Workbench chat specs exercise. The lock allows a subset here but
      // rejects any name the profile does not actually ship, which is how
      // `shell`, `file_read` and `file_write` were caught: Workbench ships
      // none of the three, and the last two are not registered tools at all.
      workbench: [
        'todo_write',
        'inspect',
        'spreadsheet_edit',
      ],
      chat: ['calculator', 'inspect', 'search'],
    };
    return lists[product as string] ?? [];
  },

  // Workroom.
  workroom_list_tasks: () => [],
  workroom_list_actions: () => [],
  workroom_list_artifacts: () => [],
  workroom_list_task_events: () => [],
  workroom_get_project_instructions: () => ({
    projectId: 'mock',
    tone: '',
    formattingPreferences: '',
    recurringPeople: [],
    approvalRules: [],
    connectorDefaults: {},
    updatedAt: '2026-01-01T00:00:00Z',
  }),
  pty_reconnect: ({ output }) => {
    const snapshot = (window as Window & { __TAURI_MOCK_PTY_SNAPSHOT__?: string }).__TAURI_MOCK_PTY_SNAPSHOT__;
    if (snapshot === undefined) return 'created';
    (output as { onmessage: (bytes: ArrayBuffer) => void }).onmessage(new TextEncoder().encode(snapshot).buffer);
    return 'existing';
  },
  pty_ack: () => null,
  pty_detach: () => null,
  pty_resize: () => null,
  pty_write: () => null,

  // Artifact export. The real command opens a native save dialog, which
  // would hang headless tests — the mock answers instantly with a fake
  // chosen path. Specs can override with { status: 'cancelled', path: null }
  // to exercise the user-cancel branch, or set
  // window.__TAURI_MOCK_REBUILD_LOSES__ to the lost features to get the
  // host's rebuild-consent answer (contract_locks.rs checks its fields
  // against the Rust `RebuildConsent`) until the export is confirmed.
  artifact_mode_export: ({ request }) => {
    const req = request as
      | { kind?: string; title?: string; format?: string; confirmRebuild?: boolean; saveInPlace?: boolean; sourcePath?: string | null }
      | undefined;
    const format = req?.format ?? 'xlsx';
    // A Save goes to the document's own workbook file, as the host does it.
    const inPlace = Boolean(req?.kind === 'spreadsheet' && format === 'xlsx' && req.saveInPlace && req.sourcePath?.match(/\.xls[xm]$/i));
    const path = inPlace ? req!.sourcePath! : `/mock/Downloads/${req?.title ?? 'artifact'}.${format}`;
    const lost = (window as any).__TAURI_MOCK_REBUILD_LOSES__ as string[] | undefined;
    if (lost && !req?.confirmRebuild) {
      return {
        status: 'needs_consent',
        path,
        format,
        message: 'Needs confirmation: mock rebuild. Nothing was written.',
        rebuildConsent: {
          lostFeatures: lost,
          droppedParts: lost.map((_, index) => `xl/mock/part${index + 1}.xml`),
          overwritesOriginal: false,
          reason: 'the in-place patch failed (mock)',
        },
      };
    }
    if (req?.kind === 'spreadsheet' && format === 'xlsx') {
      const saved = ((window as any).__TAURI_MOCK_SAVED_SEQUENCES__ ??= {});
      saved[path] = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__().sequence;
    }
    // The real writer's plain-success message: the toast shows no notes for it.
    return {
      status: 'exported',
      path,
      format,
      message: 'Spreadsheet exported with formulas, formatting, comments, and provenance metadata.',
    };
  },
  artifact_mode_export_cancel: () => null,
  chart_export_png: ({ request }) => {
    const req = request as { title: string; pngBase64: string };
    return { path: `/mock/Downloads/${req.title}.png`, sizeBytes: atob(req.pngBase64).length };
  },
  artifact_export_open: () => null,
  artifact_export_reveal: () => null,

  // GlassPDF boundary. Browser E2E cannot execute PDFium, so
  // these fixtures exercise the real React viewport against the same typed
  // IPC shapes the Rust adapter returns: snake_case, as serde writes them.
  //
  // Markers in the opened path pick the host's other answers, so one spec
  // can drive each without overriding handlers: 'editable' turns on edit
  // mode, 'verify-fails' makes an apply fail verification, 'stale' makes an
  // apply find the file changed, 'xfa' makes a fill_form report the host's
  // XFA form warning, 'encrypted' makes the file need the user password
  // 'mock-pdf-password' (pdf_handles: `password_required` without one,
  // `password_incorrect` for any other) and open with print and change
  // denied. __TAURI_MOCK_PDF_HOST__ is the mock host's
  // state: which path each pdf_id names, and the revision the last verified
  // apply left at a path, which a later open reports.
  glass_pdf_open: ({ request }) => {
    const path = (request as { path?: string } | undefined)?.path ?? '/tmp/mock-source.pdf';
    // Files a spec declared absent from disk: the host's typed refusal
    // (`source_path` in commands/glass_pdf.rs), which the reader keys on.
    if ((((window as any).__TAURI_MOCK_MISSING_FILES__ ?? []) as string[]).includes(path)) {
      throw { kind: 'missing' };
    }
    const password = (request as { password?: string } | undefined)?.password;
    const encrypted = path.includes('encrypted');
    if (encrypted && password === undefined) throw { kind: 'password_required' };
    if (encrypted && password !== 'mock-pdf-password') throw { kind: 'password_incorrect' };
    const host = (window as MockPdfWindow).__TAURI_MOCK_PDF_HOST__;
    const pdfId = 'pdf_mock_1';
    host.handles[pdfId] = path;
    const editable = path.includes('editable');
    const revision = host.revisions[path] ?? { byte_size: 1024, modified_millis: 1, content_hash: 'mock-pdf-v1' };
    // Like the host, a history counts only when the opened revision is the
    // one it is at.
    const kept = host.histories[path];
    const current = kept && kept.revisions[kept.cursor].content_hash === revision.content_hash;
    return {
      path,
      title: path.split('/').pop() ?? 'mock-source.pdf',
      format: 'pdf',
      capabilities: {
        renders_pages: true,
        text_selection: true,
        search: true,
        links: true,
        stable_citations: true,
        annotations: true,
        edits: editable,
      },
      host_capabilities: { versioned_saving: editable },
      permissions: {
        encrypted,
        modify_contents: !encrypted,
        annotate: true,
        fill_forms: true,
        assemble: true,
        extract: true,
        print: !encrypted,
      },
      limits: {
        min_render_width_px: 160,
        max_render_width_px: 3200,
        max_render_pixels: 20_480_000,
        max_search_results: 500,
        max_transaction_edits: 128,
        max_drawn_text_chars: 2000,
        max_inserted_pages: 1000,
        max_redact_areas: 1000,
        max_image_bytes: 8388608,
        max_image_pixels: 25000000,
      },
      revision,
      pages: [1, 2].map((pageNumber) => ({
        page_number: pageNumber,
        label: String(pageNumber),
        width_points: 612,
        height_points: 792,
        intrinsic_rotation_degrees: 0,
      })),
      pdf_id: pdfId,
      preferred_external_app: null,
      history: {
        can_undo: Boolean(current && kept.cursor > 0),
        can_redo: Boolean(current && kept.cursor + 1 < kept.revisions.length),
        limit: null,
      },
    };
  },
  // Raw raster bytes, matching the real command, which returns the encoded
  // image rather than JSON. A one-pixel PNG: the reader wraps whatever
  // arrives in a blob, so the bytes only have to decode. Inlined because
  // handlers are serialized via toString() and cannot close over module scope.
  // Durable attachment store. put returns a content-shaped id (a cheap hash
  // of the payload, padded to the real 64-hex shape) so two different
  // pastes get different ids and the same paste gets the same one; read
  // returns a 1x1 PNG as raw bytes, matching the ipc::Response shape.
  // The webview handed every image over itself; no native fallback needed.
  attachment_clipboard_image: () => null,
  spreadsheet_clipboard_generation: () => String((window as any).__SPREADSHEET_CLIPBOARD_MOCK__?.generation ?? 0),
  spreadsheet_clipboard_write: ({ text, expectedGeneration }) => {
    const before = (window as any).__SPREADSHEET_CLIPBOARD_MOCK__?.generation ?? 0;
    if (String(before) !== expectedGeneration) return null;
    const generation = before + 1;
    (window as any).__SPREADSHEET_CLIPBOARD_MOCK__ = { generation, text };
    return String(generation);
  },
  spreadsheet_clipboard_read: ({ ownedGeneration }) => {
    const board = (window as any).__SPREADSHEET_CLIPBOARD_MOCK__;
    return board && String(board.generation) === ownedGeneration
      ? { owned: true, text: null }
      : { owned: false, text: board?.text ?? null };
  },
  attachment_store_put: ({ request }) => {
    const { dataBase64, mime: requested } = (request ?? {}) as { dataBase64?: string; mime?: string };
    const data = String(dataBase64 ?? '');
    let hash = 0;
    for (let index = 0; index < data.length; index += 1) {
      hash = (hash * 31 + data.charCodeAt(index)) >>> 0;
    }
    const hex = hash.toString(16).padStart(8, '0');
    // Like attachment_blobs.rs: the stored type is the request's.
    const mime = requested === 'image/jpeg' ? 'image/jpeg' : 'image/png';
    const attachmentId = `${hex.repeat(8)}.${mime === 'image/jpeg' ? 'jpg' : 'png'}`;
    return {
      attachmentId,
      path: `/mock/attachment_blobs/${attachmentId}`,
      mime,
      sizeBytes: Math.floor((data.length * 3) / 4),
    };
  },
  attachment_store_read: () =>
    Uint8Array.from(
      atob(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mP4' +
          '//8/AAX+Av4zEpUUAAAAAElFTkSuQmCC',
      ),
      (character) => character.charCodeAt(0),
    ).buffer,
  glass_pdf_render_page: () =>
    Uint8Array.from(
      atob(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR42mP4' +
          '//8/AAX+Av4zEpUUAAAAAElFTkSuQmCC',
      ),
      (character) => character.charCodeAt(0),
    ).buffer,
  glass_pdf_page_content: ({ request }) => ({
    page_number: (request as { page_number?: number } | undefined)?.page_number ?? 1,
    text_spans: [{ text: 'Mock selectable PDF text', bbox: [72, 700, 280, 716] }],
    links: [],
    // One comment and one markup over the text span: the reader lists the
    // comment with its tooltip and must leave the span selectable.
    annotations: [
      {
        id: 'glasswork-mock-note', kind: 'sticky_note', subtype: 'Text', page: 1, index: 0,
        rect: [500, 700, 520, 720], quads: [], contents: 'Check this figure', author: 'Reviewer',
        created: 'D:20260907120000Z', modified: 'D:20260907120000Z', printed: true, hidden: false,
        has_appearance: true,
      },
      {
        id: 'glasswork-mock-highlight', kind: 'highlight', subtype: 'Highlight', page: 1, index: 1,
        rect: [72, 700, 280, 716], quads: [[72, 716, 280, 716, 72, 700, 280, 700]], contents: null,
        author: 'Reviewer', created: null, modified: null, printed: true, hidden: false,
        has_appearance: true,
      },
    ],
  }),
  glass_pdf_search: ({ request }) => {
    const query = String((request as { query?: string } | undefined)?.query ?? '').trim();
    return query
      ? [{ page_number: 2, excerpt: `Result for ${query}`, bboxes: [[72, 680, 240, 696]] }]
      : [];
  },
  // A file an apply found changed stays changed: the hash-based status
  // agrees with that refusal, so the reader keeps its Reload banner.
  glass_pdf_file_status: ({ request }) => {
    const req = request as { path?: string; expected_revision?: Record<string, unknown> } | undefined;
    return (window as MockPdfWindow).__TAURI_MOCK_PDF_HOST__.changed.includes(req?.path ?? '')
      ? { status: 'changed', current_revision: { ...req?.expected_revision, content_hash: 'mock-pdf-external' } }
      : { status: 'unchanged', current_revision: req?.expected_revision ?? null };
  },
  glass_pdf_resolve_anchor: ({ request }) => {
    const anchor = (request as {
      anchor?: { page_number?: number; bbox?: [number, number, number, number] | null };
    } | undefined)?.anchor;
    return {
      page_number: anchor?.page_number ?? 1,
      bboxes: anchor?.bbox ? [anchor.bbox] : [],
      label: `Page ${anchor?.page_number ?? 1}`,
    };
  },
  glass_pdf_open_external: ({ request }) => ({
    app: (request as { app?: string } | undefined)?.app ?? 'default',
  }),
  glass_pdf_close: () => null,
  // Reader editing (commands/glass_pdf.rs apply_edits). The host resolves
  // the pdf_id, refuses a file that changed under it, applies and verifies
  // the transaction, and writes only a verified result: the next `_vNN`, or
  // — in a working-version session — the version it forked earlier, saved
  // in place. The response carries every GlassPdfApplyEditsResponse,
  // PdfEditReceipt, PdfPreservationReport and PdfVerificationSummary field
  // (PDF EDIT MOCK LOCK in tests/contract_locks.rs). `steps` stays empty, which the host never
  // sends (it records one outcome per edit and refuses an empty list): the
  // reader never reads it, and a hand-built step would claim checks nothing
  // ran. A consumer that reads `steps` must give each edit a real outcome
  // here first. Like the host's next_available_versioned_path, a fork takes
  // the next free `_vNN` after the opened name — but "free" knows only the
  // versions this mock wrote, not files on disk.
  glass_pdf_apply_edits: ({ request }) => {
    const req = request as MockPdfApplyRequest;
    const host = (window as MockPdfWindow).__TAURI_MOCK_PDF_HOST__;
    const path: string | undefined = host.handles[req.pdf_id];
    if (!path) throw { kind: 'unknown_handle' };
    if (path.includes('stale')) {
      host.changed.push(path);
      throw { kind: 'changed' };
    }
    // Like the host, a batch composed against any revision but the file's
    // current one is refused.
    const current = host.revisions[path] ?? { byte_size: 1024, content_hash: 'mock-pdf-v1' };
    const base = req.transaction.base_revision;
    if (base.content_hash !== current.content_hash || base.byte_size !== current.byte_size) throw { kind: 'changed' };
    const actor = 'Fixture user';
    const transaction = { ...req.transaction, actor };
    const writes = host.writes + 1;
    const outputRevision = { byte_size: 1024 + writes * 512, content_hash: `mock-pdf-v${writes + 1}` };
    const passed = !path.includes('verify-fails');
    // The host folds each fill step's warnings (form_traits.rs) into the
    // summary; only a fill on a hybrid XFA form carries this one.
    const fills = req.transaction.edits.some((edit) => edit.op === 'fill_form');
    const formWarnings = path.includes('xfa') && fills
      ? ['This is an XFA form (AcroForm + XFA): XFA-aware viewers (Adobe Acrobat/Reader) may show the XFA data instead of the filled AcroForm values.']
      : [];
    const receipt = {
      base_revision: req.transaction.base_revision,
      output_revision: outputRevision,
      base_revision_guarded: true,
      steps: [],
      // A one-page reader edit: nothing left untouched to compare.
      preservation: {
        byte_identical: false,
        byte_identity_reason: 'FPDF_SaveAsCopy rewrites the whole file.',
        untouched_pages: [],
        text_changed_pages: [],
        links_changed_pages: [],
        annotations_changed_pages: [],
        image_count_changed_pages: [],
        geometry_changed_pages: [],
        form_values_changed: [],
        page_count_before: 1,
        page_count_after: 1,
      },
      verification: {
        overlay_texts_missing: [],
        overlay_texts_not_visible: [],
        overlay_texts_unverified: [],
        overlay_collisions: 0,
        fields_not_visible: [],
        fields_unverified: [],
        fields_not_set: [],
        annotations_not_visible: passed ? [] : ['glasswork-mock'],
        annotations_unverified: [],
        annotations_text_clipped: [],
        annotations_without_appearance: [],
        annotations_not_removed: [],
        annotations_not_updated: [],
        pages_mismatched: [],
        watermarks_missing: [],
        stamps_not_visible: [],
        stamps_unverified: [],
        text_occluded: [],
        redaction_leaks: [],
        redaction_unverified: [],
        form_warnings: formWarnings,
        status: passed ? 'passed' : 'failed',
        passed,
      },
    };
    if (!passed) {
      return { output_path: null, saved_in_place: false, revision: null, transaction, receipt, actor };
    }
    const workingVersion = req.save === 'working_version';
    const savedInPlace = workingVersion && host.forked.includes(path);
    let outputPath = path;
    if (!savedInPlace) {
      do {
        const [, base, version] = /^(.*?)(?:_v(\d+))?\.pdf$/i.exec(outputPath) ?? [];
        outputPath = `${base}_v${String(Number(version ?? 1) + 1).padStart(2, '0')}.pdf`;
      } while (host.revisions[outputPath]);
    }
    if (workingVersion && !savedInPlace) host.forked.push(outputPath);
    host.writes = writes;
    const revision = { ...outputRevision, modified_millis: 1 + writes };
    if (workingVersion) {
      // A fork's history starts at the opened file's revision; an edit in
      // place drops what redo could have restored.
      const opened = host.revisions[path] ?? { byte_size: 1024, modified_millis: 1, content_hash: 'mock-pdf-v1' };
      const kept = savedInPlace ? host.histories[outputPath] : undefined;
      const revisions = kept ? kept.revisions.slice(0, kept.cursor + 1) : [opened];
      host.histories[outputPath] = { revisions: [...revisions, revision], cursor: revisions.length };
    }
    host.revisions[outputPath] = revision;
    return { output_path: outputPath, saved_in_place: savedInPlace, revision, transaction, receipt, actor };
  },
  // Undo and redo (commands/glass_pdf.rs WorkingVersions::step): the
  // working version the pdf_id names is rewritten in place with the kept
  // revision one step back or forward; a file with no step that way is
  // refused as the host refuses it.
  glass_pdf_undo_edit: ({ request }) => {
    const host = (window as MockPdfWindow).__TAURI_MOCK_PDF_HOST__;
    const path: string | undefined = host.handles[(request as { pdf_id: string }).pdf_id];
    if (!path) throw { kind: 'unknown_handle' };
    const kept = host.histories[path];
    if (!kept || kept.cursor === 0) {
      throw { kind: 'failed', message: 'This document has no undo history in this session.' };
    }
    kept.cursor -= 1;
    host.writes += 1;
    const { byte_size, content_hash } = kept.revisions[kept.cursor];
    const revision = { byte_size, modified_millis: 1 + host.writes, content_hash };
    host.revisions[path] = revision;
    return { output_path: path, revision };
  },
  glass_pdf_redo_edit: ({ request }) => {
    const host = (window as MockPdfWindow).__TAURI_MOCK_PDF_HOST__;
    const path: string | undefined = host.handles[(request as { pdf_id: string }).pdf_id];
    if (!path) throw { kind: 'unknown_handle' };
    const kept = host.histories[path];
    if (!kept || kept.cursor + 1 >= kept.revisions.length) {
      throw { kind: 'failed', message: 'Nothing to redo.' };
    }
    kept.cursor += 1;
    host.writes += 1;
    const { byte_size, content_hash } = kept.revisions[kept.cursor];
    const revision = { byte_size, modified_millis: 1 + host.writes, content_hash };
    host.revisions[path] = revision;
    return { output_path: path, revision };
  },
  // FormFieldInfo per widget, as write/forms.rs collect_fields reads them.
  // A toggle's value is the string 'true' or 'false'. A single-select combo
  // or list box lists its options and reads its selected option's label
  // (null when none is); a {choice} fills it. A radio group is one row per
  // widget sharing a name, each with its index_in_group; a {group_option}
  // fills it. A lone radio button takes true and is never turned off. A
  // multi-select box is not fillable.
  glass_pdf_form_fields: () => [
    { name: 'Account Number', kind: 'text', page: 1, rect: [72, 600, 300, 620], value: null, fillable: true, max_length: null, options: [], multiselect: false, index_in_group: null, nearby_text: 'Account Number:' },
    { name: 'Agree', kind: 'checkbox', page: 1, rect: [72, 560, 86, 574], value: 'false', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: null, nearby_text: 'I agree' },
    { name: 'State', kind: 'combo_box', page: 1, rect: [72, 520, 200, 540], value: 'NY', fillable: true, max_length: null, options: ['NY', 'NJ'], multiselect: false, index_in_group: null, nearby_text: 'State' },
    { name: 'Size', kind: 'list_box', page: 1, rect: [72, 440, 200, 500], value: null, fillable: true, max_length: null, options: ['Small', 'Medium', 'Large'], multiselect: false, index_in_group: null, nearby_text: 'Size' },
    { name: 'Tags', kind: 'list_box', page: 1, rect: [240, 440, 360, 500], value: 'Urgent', fillable: false, max_length: null, options: ['Urgent', 'Review'], multiselect: true, index_in_group: null, nearby_text: null },
    { name: 'Plan', kind: 'radio_button', page: 1, rect: [72, 410, 86, 424], value: 'false', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: 0, nearby_text: null },
    { name: 'Plan', kind: 'radio_button', page: 1, rect: [132, 410, 146, 424], value: 'true', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: 1, nearby_text: null },
    { name: 'Plan', kind: 'radio_button', page: 1, rect: [192, 410, 206, 424], value: 'false', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: 2, nearby_text: null },
    { name: 'Express', kind: 'radio_button', page: 1, rect: [72, 380, 86, 394], value: 'true', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: 0, nearby_text: 'Express shipping' },
    { name: 'Gift', kind: 'radio_button', page: 1, rect: [132, 380, 146, 394], value: 'false', fillable: true, max_length: null, options: [], multiselect: false, index_in_group: 0, nearby_text: 'Gift wrap' },
  ],
  // AnnotationInfo per /Annots entry (commands/glass_pdf.rs annotations),
  // in page and position order: page 1's note and highlight as
  // glass_pdf_page_content lists them, then a link, a form widget and the
  // note's pop-up, which the comments panel leaves out, and a GlassPDF
  // free_text, which the core lists as a stamp whose text it will not
  // re-word. Every AnnotationInfo field (PDF EDIT MOCK LOCK).
  glass_pdf_annotations: () => [
    {
      id: 'glasswork-mock-note', kind: 'sticky_note', subtype: 'Text', page: 1, index: 0,
      rect: [500, 700, 520, 720], quads: [], contents: 'Check this figure', author: 'Reviewer',
      created: 'D:20260907120000Z', modified: 'D:20260907120000Z', printed: true, hidden: false,
      has_appearance: true,
    },
    {
      id: 'glasswork-mock-highlight', kind: 'highlight', subtype: 'Highlight', page: 1, index: 1,
      rect: [72, 700, 280, 716], quads: [[72, 716, 280, 716, 72, 700, 280, 700]], contents: null,
      author: 'Reviewer', created: null, modified: null, printed: true, hidden: false,
      has_appearance: true,
    },
    {
      id: null, kind: 'link', subtype: 'Link', page: 1, index: 2, rect: [72, 650, 200, 662], quads: [],
      contents: null, author: null, created: null, modified: null, printed: true, hidden: false,
      has_appearance: false,
    },
    {
      id: null, kind: 'widget', subtype: 'Widget', page: 1, index: 3, rect: [72, 600, 300, 620], quads: [],
      contents: null, author: null, created: null, modified: null, printed: true, hidden: false,
      has_appearance: true,
    },
    {
      id: null, kind: 'popup', subtype: 'Popup', page: 1, index: 4, rect: [520, 620, 600, 720], quads: [],
      contents: 'Check this figure', author: 'Reviewer', created: null, modified: null, printed: false,
      hidden: true, has_appearance: false,
    },
    {
      id: 'glasspdf-mock-free-text', kind: 'stamp', subtype: 'Stamp', page: 2, index: 0,
      rect: [72, 400, 300, 440], quads: [], contents: 'Approved for filing', author: 'Fixture user',
      created: null, modified: null, printed: true, hidden: false, has_appearance: true,
    },
  ],

  // GlassSlides real UI, typed core-shaped mock. No PowerPoint fidelity claim.
  glass_slides_open: ({ request }) => {
    const path = String((request as { path?: string })?.path ?? '/tmp/board.pptx');
    // Files a spec declared absent from disk: the host's typed refusal
    // (`open` in commands/glass_slides.rs), which the reader keys on.
    if ((((window as any).__TAURI_MOCK_MISSING_FILES__ ?? []) as string[]).includes(path)) {
      throw { kind: 'missing' };
    }
    // A saved version reopens with the edits glass_slides_apply wrote into
    // it, so specs assert the reopened deck, not only the request.
    type SavedEdit = { op: string; part?: string; anchor?: { part: string; shape_id: string }; text?: string; layout_part?: string; after?: string; title?: string; body?: string[]; notes?: string; rect?: { x: number; y: number; width: number; height: number; rotation: number }; geometry?: string; fill?: string; position?: string; bold?: boolean; italic?: boolean; color?: string; alignment?: string; row?: number; column?: number; rows?: string[][]; header?: boolean; id?: string; assertion?: { id: string };
      chart?: { kind: string; title: string | null; categories: string[]; series: Array<{ name: string; values: number[] }>; number_format: string | null } };
    const saved = (window as unknown as { __TAURI_MOCK_SLIDES_SAVED__?: Record<string, SavedEdit[]> }).__TAURI_MOCK_SLIDES_SAVED__?.[path] ?? [];
    const edited = (op: string, part: string, shapeId?: string) => saved.filter((edit) => edit.op === op
      && (edit.part ?? edit.anchor?.part) === part && (shapeId === undefined || edit.anchor?.shape_id === shapeId)).at(-1);
    const bodies = ['Revenue rose on price and volume', 'Price and volume assumptions', 'Bridge commentary'];
    // Saved set_z_order moves restack a slide's objects, in the order saved.
    const restacked = <T extends { part: string; shapes: Array<{ anchor: { shape_id: string } }> }>(slide: T): T => ({ ...slide, shapes: saved
      .filter((edit) => edit.op === 'set_z_order' && edit.anchor?.part === slide.part)
      .reduce((order, edit) => {
        const from = order.findIndex((shape) => shape.anchor.shape_id === edit.anchor?.shape_id);
        if (from < 0) return order;
        const to = edit.position === 'front' ? order.length - 1 : edit.position === 'back' ? 0
          : edit.position === 'forward' ? Math.min(from + 1, order.length - 1) : Math.max(from - 1, 0);
        const rest = order.filter((_, index) => index !== from);
        return [...rest.slice(0, to), order[from], ...rest.slice(to)];
      }, slide.shapes) });
    // Saved set_text_format edits restyle every run and paragraph of their
    // object, as the core reads them back (Carlito bold is weight 700).
    const alignmentCodes: Record<string, string> = { left: 'l', center: 'ctr', right: 'r', justify: 'just' };
    const formatted = <T extends { anchor: { part: string; shape_id: string }; paragraphs: Array<{ alignment: string; runs: Array<{ weight: number; italic: boolean; color: string; color_source: string }> }> }>(shape: T): T => saved
      .filter((edit) => edit.op === 'set_text_format' && edit.anchor?.part === shape.anchor.part && edit.anchor?.shape_id === shape.anchor.shape_id)
      .reduce((current, edit) => ({ ...current, paragraphs: current.paragraphs.map((paragraph) => ({ ...paragraph,
        alignment: edit.alignment ? alignmentCodes[edit.alignment] : paragraph.alignment,
        runs: paragraph.runs.map((run) => ({ ...run, weight: edit.bold === undefined ? run.weight : edit.bold ? 700 : 400,
          italic: edit.italic ?? run.italic, color: edit.color?.toUpperCase() ?? run.color, color_source: edit.color ? 'run' : run.color_source })) })) }), shape);
    // One table cell as the core reads it: its own fill and edges unset,
    // text at the core's default margins (slides_contract_locks.rs compares
    // these keys with the core's). A cell whose run links somewhere cannot
    // be rewritten by set_table_cell_text.
    const tableEdge = { kind: 'unset', color: null, width: 0 };
    // A read-only member of the third slide's group, placed on the slide.
    // slides_contract_locks.rs compares this literal's keys with the core's
    // SlideShape, so every key is written out (`name: name`, not shorthand).
    const groupMember = (id: string, name: string, x: number) => ({
      anchor: { part: 'ppt/slides/slide3.xml', shape_id: id }, name: name, kind: 'shape', opaque_kind: null, rect: { x, y: 365, width: 60, height: 30, rotation: 0 },
      geometry_source: 'explicit', flip_h: false, flip_v: false, geometry_editable: false, geometry: 'rect', fill: '#1E5A96', media_part: null,
      placeholder: null, editable_text: false, warnings: [], text_body: null, paragraphs: [], table: null, members: [], chart: null, retained_text: '' });
    const tableCell = (text: string, link: string | null) => ({ grid_span: 1, row_span: 1, merged: false,
      text_body: { left_inset: 7.2, top_inset: 3.6, right_inset: 7.2, bottom_inset: 3.6, anchor: 'top', wrap: true, horizontal_single_column: true, autofit: 'none', font_scale: 100, line_spacing_reduction: 0 },
      paragraphs: [{ alignment: 'l', margin_left: 0, indent: 0, bulleted: false, mark: null, line_spacing: { value: 100, unit: 'percent' }, space_before: { value: 0, unit: 'points' }, space_after: { value: 0, unit: 'points' }, end_size: 18, runs: [{ text: text, family: 'Carlito', source_family: 'Calibri', size: 18, size_source: 'master', weight: 400, italic: false, color: link ? '#0000FF' : '#000000', color_source: link ? 'hyperlink' : 'master', letter_spacing: 0, word_spacing: 0, line_height: 21.6, hyperlink: link }] }],
      fill: null, borders: { left: tableEdge, right: tableEdge, top: tableEdge, bottom: tableEdge }, editable_text: link === null });
    // Review comments as the core reads them, read-only. slides_contract_locks.rs
    // compares these literals' keys with the core's SlideComment and
    // SlideCommentReply, so every key is written out.
    const commentReply = (id: string, author: string | null, text: string) => ({ id: id, author: author, created: '2026-09-28T11:00:00.000', text: text });
    const reviewComment = (id: string, format: 'legacy' | 'modern', anchor: { part: string; shape_id: string } | null, status: 'active' | 'resolved' | null, text: string,
      replies: Array<ReturnType<typeof commentReply>>) => ({ id: id, format: format, author: 'Ada Reviewer', created: '2026-09-28T10:15:30.000', text: text, anchor: anchor, status: status, replies: replies });
    // The first slide has an open thread on its body and a resolved note on
    // the slide; the second a legacy comment whose author the deck does not name.
    const slideComments = (part: string, index: number) => index === 0
      ? [reviewComment('{AAAA0001-0000-4000-8000-000000000000}', 'modern', { part, shape_id: '3' }, 'active', 'Check the Q3 number',
        [commentReply('{AAAA0002-0000-4000-8000-000000000000}', 'Bo Analyst', 'Fixed in v2')]),
      reviewComment('{AAAA0003-0000-4000-8000-000000000000}', 'modern', null, 'resolved', 'Tighten the title', [])]
      : index === 1 ? [{ ...reviewComment('0:1', 'legacy', null, null, 'Cite the filing', []), author: null }] : [];
    // Slide 2's table has one column; its last cell links to its source.
    const tableRows: Array<[string, string | null]> = [['Metric', null], ['Gross margin', null], ['41%', null], ['Source: 10-K', 'https://example.com/10-k']];
    // A saved set_table_cell_text rewrites one cell of slide 2's table.
    const cellText = (part: string, row: number, text: string, shapeId = '4', column = 0) => saved.filter((edit) => edit.op === 'set_table_cell_text'
      && edit.anchor?.part === part && edit.anchor?.shape_id === shapeId && edit.row === row && edit.column === column).at(-1)?.text ?? text;
    // A table insert_table added as shape `id`, read back as the core reads
    // it: columns and rows sharing its box, plain cells, and the warnings
    // for its undrawn default style and its edges.
    const insertedTable = (part: string, id: string, edit: SavedEdit) => ({
      anchor: { part, shape_id: id }, name: `Table ${id}`, kind: 'table', opaque_kind: null, rect: edit.rect ?? null, geometry_source: 'explicit',
      flip_h: false, flip_v: false, geometry_editable: true, geometry: 'rect', fill: null, media_part: null, placeholder: null, editable_text: false,
      warnings: [`'Table ${id}' uses table style {5C22544A-7EE6-4342-B048-85BDC9FD1C3A}, which the preview does not apply: its fills, borders and text formatting are not drawn`,
        `'Table ${id}' has cell edges without a solid line of their own; the preview draws them as thin grey lines`],
      text_body: null, paragraphs: [],
      table: { columns: (edit.rows?.[0] ?? []).map(() => (edit.rect?.width ?? 0) / (edit.rows?.[0]?.length ?? 1)),
        rows: (edit.rows ?? []).map((cells, row) => ({ height: (edit.rect?.height ?? 0) / (edit.rows?.length ?? 1),
          cells: cells.map((text, column) => tableCell(cellText(part, row, text, id, column), null)) })) },
      members: [], chart: null, retained_text: (edit.rows ?? []).flat().join('\n'),
    });
    // A chart insert_chart added as shape `id`, read back as the core reads
    // it: kind chart, its table the last one update_chart_data saved for it,
    // and one drawn member standing in for the shapes that draw it.
    // Expression bodies throughout, so the descriptor stays the only object the handler returns.
    const chartTable = (part: string, id: string, edit: SavedEdit) => saved.filter((later) => later.op === 'update_chart_data'
      && later.anchor?.part === part && later.anchor?.shape_id === id).at(-1)?.chart ?? edit.chart ?? null;
    const chartText = (chart: SavedEdit['chart'] | null) => (chart
      ? [chart.title ?? '', ...chart.series.map((series) => series.name), ...chart.categories].filter(Boolean).join('\n') : '');
    const insertedChart = (part: string, id: string, edit: SavedEdit) => ({
      anchor: { part, shape_id: id }, name: `Chart ${id}`, kind: 'chart', opaque_kind: null, rect: edit.rect ?? null, geometry_source: 'explicit',
      flip_h: false, flip_v: false, geometry_editable: true, geometry: 'rect', fill: null, media_part: null, placeholder: null, editable_text: false,
      warnings: [], text_body: null, paragraphs: [], table: null, members: [groupMember(`${id}01`, 'Bar 1.1', edit.rect?.x ?? 0)],
      chart: chartTable(part, id, edit), retained_text: chartText(chartTable(part, id, edit)),
    });
    // Slide `index` (part slide{index + 1}.xml). `added` builds an inserted
    // or duplicated slide from its own title, body, notes and layout. An
    // expression body keeps the descriptor the handler's only `return {`,
    // which slides_contract_locks.rs reads.
    const make = (title: string, index: number, added?: { body: string; notes: string | null; layout: string },
      part = `ppt/slides/slide${index + 1}.xml`, notes = added ? added.notes : index === 2 ? null : 'Original speaker note') => ({
        // Explicit keys: slides_contract_locks.rs compares them with the core Slide.
        part: part, id: String(index + 256), title: title,
        // The second slide's title inherits its size and box from the
        // master, and its notes hold a link, so set_notes cannot rewrite
        // them; the third slide has no notes part until set_notes adds one,
        // a mirrored title, and a body placeholder set_geometry cannot move.
        layout_part: edited('set_layout', part)?.layout_part ?? added?.layout ?? 'ppt/slideLayouts/slideLayout1.xml',
        notes_part: notes === null && !edited('set_notes', part) ? null : `ppt/notesSlides/notesSlide${index + 1}.xml`,
        notes: edited('set_notes', part)?.text ?? notes ?? '', notes_editable: index !== 1, background: '#ffffff',
        // The master's background and, on the first slide, its read-only logo.
        background_fill: { kind: 'solid', part: 'ppt/slideMasters/slideMaster1.xml', color: '#ffffff', gradient: null, image_part: null },
        artwork_parts: index === 0 ? ['ppt/slideMasters/slideMaster1.xml'] : [],
        comments: added ? [] : slideComments(part, index),
        warnings: [],
        // Every shape literal carries exactly the core SlideShape keys and
        // every run the SlideTextRun keys (slides_contract_locks.rs).
        shapes: [{ anchor: { part, shape_id: '2' }, name: 'Title object', kind: 'text', opaque_kind: null, rect: { x: 36, y: 24, width: 648, height: 72, rotation: 0 }, geometry_source: index === 1 || edited('reset_placeholders', part) ? 'master' : 'explicit', flip_h: index === 2, flip_v: false, geometry_editable: true, geometry: 'rect', fill: null, media_part: null, placeholder: 'title:0', editable_text: true, warnings: [], text_body: { left_inset: 7.2, top_inset: 3.6, right_inset: 7.2, bottom_inset: 3.6, anchor: 'middle', wrap: true, horizontal_single_column: true, autofit: 'none', font_scale: 100, line_spacing_reduction: 0 }, paragraphs: [{ alignment: 'l', margin_left: 0, indent: 0, bulleted: false, mark: null, line_spacing: { value: 100, unit: 'percent' }, space_before: { value: 0, unit: 'points' }, space_after: { value: 0, unit: 'points' }, end_size: index === 1 ? 44 : 24, runs: [{ text: edited('set_text', part, '2')?.text ?? title, family: 'Carlito', source_family: 'Calibri', size: index === 1 ? 44 : 24, size_source: index === 1 ? 'master' : 'run', weight: 400, italic: false, color: '#000000', color_source: 'master', letter_spacing: 0, word_spacing: 0, line_height: index === 1 ? 52.8 : 28.8, hyperlink: null }] }], table: null, members: [], chart: null, retained_text: '' },
          { anchor: { part, shape_id: '3' }, name: 'Body text', kind: 'text', opaque_kind: null, rect: { x: 36, y: 120, width: 648, height: 240, rotation: 0 }, geometry_source: edited('reset_placeholders', part) ? 'master' : 'explicit', flip_h: false, flip_v: false, geometry_editable: index !== 2, geometry: 'rect', fill: null, media_part: null, placeholder: 'body:1', editable_text: true, warnings: index === 2 ? ['This object has no shape properties to hold a transform'] : [], text_body: { left_inset: 7.2, top_inset: 3.6, right_inset: 7.2, bottom_inset: 3.6, anchor: 'top', wrap: true, horizontal_single_column: true, autofit: 'none', font_scale: 100, line_spacing_reduction: 0 }, paragraphs: [{ alignment: 'l', margin_left: 0, indent: 0, bulleted: false, mark: null, line_spacing: { value: 100, unit: 'percent' }, space_before: { value: 0, unit: 'points' }, space_after: { value: 0, unit: 'points' }, end_size: 18, runs: [{ text: edited('set_text', part, '3')?.text ?? added?.body ?? bodies[index], family: 'Carlito', source_family: 'Calibri', size: 18, size_source: 'run', weight: 400, italic: false, color: '#000000', color_source: 'master', letter_spacing: 0, word_spacing: 0, line_height: 21.6, hyperlink: null }] }], table: null, members: [], chart: null, retained_text: '' },
          // The table on slide 2: one column of four cells, found by search
          // cell by cell; all but the linked last one are editable with
          // set_table_cell_text.
          { anchor: { part, shape_id: '4' }, name: 'Margin table', kind: 'table', opaque_kind: null, rect: { x: 36, y: 300, width: 648, height: 96, rotation: 0 }, geometry_source: 'explicit', flip_h: false, flip_v: false, geometry_editable: true, geometry: 'rect', fill: null, media_part: null, placeholder: null, editable_text: false, warnings: ["'Margin table' uses table style {5C22544A-7EE6-4342-B048-85BDC9FD1C3A}, which the preview does not apply: its fills, borders and text formatting are not drawn"], text_body: null, paragraphs: [],
            table: { columns: [648], rows: tableRows.map(([text, link], row) => ({ height: 24, cells: [tableCell(cellText(part, row, text), link)] })) },
            members: [], chart: null, retained_text: tableRows.map(([text], row) => cellText(part, row, text)).join('\n') },
          // The group on slide 3: two members the preview draws, which no
          // anchor reaches; set_geometry moves the group whole.
          { anchor: { part, shape_id: '4' }, name: 'Crest group', kind: 'group', opaque_kind: null, rect: { x: 560, y: 365, width: 120, height: 30, rotation: 0 }, geometry_source: 'explicit', flip_h: false, flip_v: false, geometry_editable: true, geometry: 'rect', fill: null, media_part: null, placeholder: null, editable_text: false, warnings: [], text_body: null, paragraphs: [], table: null,
            members: [groupMember('41', 'Crest left', 560), groupMember('42', 'Crest right', 620)], chart: null, retained_text: '' }]
          .filter((shape) => (shape.kind !== 'table' || index === 1) && (shape.kind !== 'group' || index === 2) && !edited('delete_shape', shape.anchor.part, shape.anchor.shape_id))
          // Objects insert_text_box, insert_shape, insert_image,
          // insert_table and insert_chart added on top, ids 5 on (the mock
          // slides use 2 to 4), as the core numbers them. A picture without
          // a box takes a fixed centred one here: the mock never reads the
          // file.
          .concat(saved.filter((edit) => ['insert_text_box', 'insert_shape', 'insert_image', 'insert_table', 'insert_chart'].includes(edit.op) && edit.part === part).map((edit, count) => edit.op === 'insert_table' ? insertedTable(part, String(5 + count), edit)
            : edit.op === 'insert_chart' ? insertedChart(part, String(5 + count), edit) : ({
            anchor: { part, shape_id: String(5 + count) },
            name: `${edit.op === 'insert_image' ? 'Picture' : edit.op === 'insert_text_box' ? 'TextBox' : edit.geometry === 'ellipse' ? 'Oval' : edit.geometry === 'round_rect' ? 'Rounded Rectangle' : 'Rectangle'} ${5 + count}`,
            kind: edit.op === 'insert_image' ? 'image' : 'text', opaque_kind: null, rect: edit.rect ?? (edit.op === 'insert_image' ? { x: 270, y: 142.5, width: 180, height: 120, rotation: 0 } : null), geometry_source: 'explicit', flip_h: false, flip_v: false, geometry_editable: true, geometry: edit.geometry === 'round_rect' ? 'roundRect' : edit.geometry ?? 'rect', fill: edit.op === 'insert_shape' ? (edit.fill ?? '#4F81BD').toUpperCase() : null, media_part: edit.op === 'insert_image' ? `ppt/media/image${count + 1}.png` : null, placeholder: null, editable_text: edit.op !== 'insert_image', warnings: [], text_body: edit.op === 'insert_image' ? null : { left_inset: 7.2, top_inset: 3.6, right_inset: 7.2, bottom_inset: 3.6, anchor: edit.op === 'insert_shape' ? 'middle' : 'top', wrap: true, horizontal_single_column: true, autofit: 'none', font_scale: 100, line_spacing_reduction: 0 }, paragraphs: edit.op === 'insert_image' ? [] : [{ alignment: edit.op === 'insert_shape' ? 'ctr' : 'l', margin_left: 0, indent: 0, bulleted: false, mark: null, line_spacing: { value: 100, unit: 'percent' }, space_before: { value: 0, unit: 'points' }, space_after: { value: 0, unit: 'points' }, end_size: 18, runs: edit.text ? [{ text: edit.text, family: 'Carlito', source_family: 'Calibri', size: 18, size_source: 'presentation', weight: 400, italic: false, color: '#000000', color_source: 'master', letter_spacing: 0, word_spacing: 0, line_height: 21.6, hyperlink: null }] : [] }], table: null, members: [], chart: null, retained_text: '',
          }))).map(formatted),
      });
    // Saved structure edits rearrange the reopened deck the way the core
    // does: by part, `after` naming the preceding slide (first without it).
    // An inserted or duplicated slide takes the next unused part number.
    let added = 3;
    const arranged = (slides: Array<ReturnType<typeof make>>) => saved.reduce((list, edit) => {
      const at = (rest: typeof list) => (edit.after ? rest.findIndex((slide) => slide.part === edit.after) + 1 : 0);
      if (edit.op === 'insert_slide' || edit.op === 'duplicate_slide') {
        const source = list.find((slide) => slide.part === edit.part);
        if (edit.op === 'duplicate_slide' && !source) return list;
        added += 1;
        const slide = source
          ? make(source.title, added - 1, { body: source.shapes[1]?.paragraphs[0].runs[0].text ?? '', notes: source.notes_part ? source.notes : null, layout: source.layout_part })
          : make(edit.title ?? '', added - 1, { body: (edit.body ?? []).join('\n'), notes: edit.notes ?? null, layout: edit.layout_part ?? '' });
        return [...list.slice(0, at(list)), slide, ...list.slice(at(list))];
      }
      const moving = list.find((slide) => slide.part === edit.part);
      if (!moving || (edit.op !== 'delete_slide' && edit.op !== 'move_slide')) return list;
      const rest = list.filter((slide) => slide !== moving);
      if (edit.op === 'delete_slide') return rest;
      return [...rest.slice(0, at(rest)), moving, ...rest.slice(at(rest))];
    }, slides);
    return {
      // One revision per saved edit list: an undo back to none is the source's revision again.
      revision: { byte_size: 2048, content_hash: `slides-v${saved.length + 1}` },
      width: 720, height: 405, part_count: 32, has_macros: false,
      macros: { macro_enabled_content_type: false, vba_relationship: null, unresolved_vba_target: null, vba_parts: [] },
      // The core's own values: slides_contract_locks.rs compares every key.
      capabilities: {
        retained_package: true, semantic_inspection: true, search: true, stable_anchors: true,
        text_edits: true, geometry_edits: true, speaker_notes: true, versioned_saving: false,
        native_powerpoint_rendering: false, font_size_edits: true, shape_deletion: true,
        layout_binding: true, creation: true, png_render: true, measured_text_fit: true,
        edit_session_history: true, text_wrapping: true, resolved_typography: true,
        master_artwork_rendering: true, slide_structure_edits: true, slide_insertion: true, speaker_notes_creation: true,
        shape_authoring: true, text_formatting: true, table_editing: true, group_rendering: true, comments: true, charts: true, deck_assertions: true,
      },
      limits: {
        max_source_bytes: 134217728, max_parts: 20000, max_part_bytes: 33554432,
        max_expanded_bytes: 536870912, max_xml_elements: 250000, max_xml_depth: 128,
        max_slides: 2000, max_shapes_per_slide: 10000, max_deck_shapes: 100000,
        max_slide_edge_points: 10000, max_coordinate_emu: 1270000000,
        max_image_preview_bytes: 8388608, max_image_preview_edge_pixels: 8192,
        max_image_preview_pixels: 16000000, image_preview_budget_bytes: 16777216,
        image_preview_budget_pixels: 32000000, max_gradient_stops: 64, max_transaction_operations: 100,
        max_text_bytes: 100000, min_font_size: 1, max_font_size: 400, font_size_decimals: 2,
        max_geometry_value: 10000, max_created_slides: 32, max_autonumber: 32767, max_mark_chars: 16,
        min_render_width: 320, max_render_width: 1920, max_render_height: 4096,
        max_search_hits: 200, max_search_excerpt_chars: 500, max_retained_text_chars: 20000, max_table_cells: 10000,
        max_deck_comments: 2000, max_comment_chars: 4000,
        max_chart_series: 12, max_chart_points: 200, max_chart_label_chars: 100, max_chart_value: 1e15,
        max_chart_data_bytes: 524288, max_chart_decimals: 6, max_number_format_chars: 32, max_number_format_literal_chars: 8,
        min_chart_width: 144, min_chart_height: 108, max_path_commands: 1024,
        max_assertions: 50, max_assertion_name_chars: 64, max_assertion_scope_items: 50, max_assertion_values: 32,
        max_assertion_data_bytes: 524288, max_assertion_subjects: 50,
      },
      warnings: ['Supported-object preview; native PowerPoint rendering is unverified.'],
      // The deck's stored assertions: each saved add_assertion, less those
      // a later remove_assertion took out, in order.
      assertions: saved.reduce<Array<{ id: string }>>((list, edit) => edit.op === 'add_assertion' && edit.assertion ? [...list, edit.assertion]
        : edit.op === 'remove_assertion' ? list.filter((stored) => stored.id !== edit.id) : list, []),
      layouts: [{ part: 'ppt/slideLayouts/slideLayout1.xml', name: 'Title and Content', placeholders: ['title:0', 'body:1'] }, { part: 'ppt/slideLayouts/slideLayout2.xml', name: 'Title Only', placeholders: ['title:0'] }],
      // Master artwork: drawn in the preview, never offered for selection.
      // Its shape literal carries the core SlideShape keys (slides_contract_locks.rs).
      artwork: { 'ppt/slideMasters/slideMaster1.xml': [{ anchor: { part: 'ppt/slideMasters/slideMaster1.xml', shape_id: '90' }, name: 'Brand logo', kind: 'image', opaque_kind: null, rect: { x: 630, y: 360, width: 60, height: 30, rotation: 0 }, geometry_source: 'explicit', flip_h: false, flip_v: false, geometry_editable: false, geometry: 'rect', fill: null, media_part: 'ppt/media/logo.png', placeholder: null, editable_text: false, warnings: [], text_body: null, paragraphs: [], table: null, members: [], chart: null, retained_text: '' }] },
      // A created blank presentation holds one slide titled after its stem,
      // with an empty body and an empty notes part (artifact_mode_create).
      slides: arranged(path.endsWith('/Untitled presentation.pptx')
        ? [make('Untitled presentation', 0, { body: '', notes: '', layout: 'ppt/slideLayouts/slideLayout1.xml' })]
        : ['Actual quarterly results', 'Model drivers', 'Revenue bridge'].map((title, index) => make(title, index))).map(restacked),
    };
  },
  glass_slides_render: ({ request }) => {
    const req = request as { slide_index?: number; path?: string };
    const title = req.path?.includes('_v02') ? 'Revised source title'
      : req.path?.endsWith('/Untitled presentation.pptx') ? 'Untitled presentation'
        : ['Actual quarterly results', 'Model drivers', 'Revenue bridge'][req.slide_index ?? 0];
    // The core leaves the faces out of the SVG (its empty style slot) and
    // sends each one the request does not list as cached.
    const bundled = ['Carlito-Regular'];
    const cached = (request as { cached_faces?: string[] }).cached_faces ?? [];
    return { svg: `<svg xmlns="http://www.w3.org/2000/svg" width="720" height="405"><rect width="720" height="405" fill="white"/><style></style><text x="36" y="60" font-family="'Carlito'">${title}</text></svg>`, warnings: [], text_fit: [{ shape_id: '2', status: 'fits_preview', measured_width: 300, measured_height: 52, lines: 1, line_widths: [300], measuring_faces: [{ face: 'Carlito', source_family: 'Calibri', metrics: 'metric_compatible' }] }], faces: bundled,
      face_css: Object.fromEntries(bundled.filter((face) => !cached.includes(face)).map((face) => [face, `@font-face{font-family:'Carlito';font-weight:400;font-style:normal;src:local('${face}')}`])) };
  },
  glass_slides_file_status: () => 'unchanged',
  glass_slides_open_external: () => null,
  // The core's resolve over the deck glass_slides_open reports for the path;
  // the refusal is the core's own (slides_contract_locks.rs).
  glass_slides_resolve_anchor: async ({ request }) => {
    const req = request as { path: string; anchor: { part: string; shape_id: string } };
    type Deck = { slides: Array<{ part: string; shapes: Array<{ anchor: { shape_id: string } }> }> };
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args: unknown) => Promise<Deck> } }).__TAURI_INTERNALS__;
    const deck = await internals.invoke('glass_slides_open', { request: { path: req.path } });
    const slideIndex = deck.slides.findIndex((slide) => slide.part === req.anchor.part && slide.shapes.some((shape) => shape.anchor.shape_id === req.anchor.shape_id));
    if (slideIndex < 0) throw new Error('No slide in this revision holds this object');
    return { slide_index: slideIndex, anchor: req.anchor };
  },
  glass_slides_apply: ({ request }) => {
    const req = request as { path: string; transaction: { base_revision: { content_hash: string }; edits: unknown[] }; save?: 'new_version' | 'working_version' };
    const edits = req.transaction.edits as Array<{ op: string; part?: string; after?: string }>;
    const saved = ((window as unknown as { __TAURI_MOCK_SLIDES_SAVED__?: Record<string, unknown[]> }).__TAURI_MOCK_SLIDES_SAVED__ ??= {});
    // The working versions this "process" forked, each with undo and redo
    // stacks of saved edit lists: the first working_version batch forks
    // _v02, later ones save into it.
    const history = ((window as unknown as { __TAURI_MOCK_SLIDES_HISTORY__?: Record<string, { undo: unknown[][]; redo: unknown[][] }> }).__TAURI_MOCK_SLIDES_HISTORY__ ??= {});
    const working = req.save === 'working_version';
    const inPlace = working && Boolean(history[req.path]);
    // Like the host, a batch composed against any revision but the file's
    // current one is refused (in place by the host, otherwise by the core).
    if (req.transaction.base_revision.content_hash !== `slides-v${(saved[req.path] ?? []).length + 1}`) {
      throw new Error(inPlace ? 'Presentation changed outside GlassWork; reload before applying' : 'Slides transaction is stale; reload and inspect the current revision');
    }
    const output = inPlace ? req.path : req.path.replace(/\.pptx$/, '_v02.pptx');
    const adds = (edit: { op: string }) => edit.op === 'insert_slide' || edit.op === 'duplicate_slide';
    const before = saved[req.path] ?? [];
    const prior = (before as typeof edits).filter(adds).length;
    saved[output] = [...before, ...req.transaction.edits];
    const stack = working ? (history[output] = inPlace ? history[output] : { undo: [], redo: [] }) : null;
    if (stack) { stack.undo.push(before); stack.redo = []; }
    return { path: output, saved_in_place: inPlace, can_undo: Boolean(stack?.undo.length), can_redo: false, transaction: { ...req.transaction, actor: 'Fixture user' }, receipt: {
      base_revision: req.transaction.base_revision, output_revision: { byte_size: 2048, content_hash: `slides-v${saved[output].length + 1}` }, actor: 'Fixture user',
      preservation: { parts_patched: ['ppt/slides/slide1.xml'], parts_added: [], parts_removed: [], parts_copied: 31, untouched_parts_byte_identical: true, mismatched_parts: [] },
      verification: { passed: true, checks: ['Saved text matched reopened text'], visual_fidelity: 'unverified_in_powerpoint' }, before: [], after: [],
      removed_slides: edits.filter((edit) => edit.op === 'delete_slide').map((edit) => edit.part ?? ''),
      // Parts this request added, numbered as the open handler numbers them:
      // slide4.xml on, past any the saved source already added.
      created_slides: edits.filter(adds).map((_, count) => `ppt/slides/slide${prior + count + 4}.xml`),
      // Objects this request added, numbered as the open handler numbers
      // them: 5 on per slide, past any the saved source already added there.
      created_shapes: edits.filter((edit) => ['insert_text_box', 'insert_shape', 'insert_image', 'insert_table', 'insert_chart'].includes(edit.op)).map((edit, count, added) => {
        const part = edit.part ?? '';
        const earlier = (before as typeof edits).filter((prior) => ['insert_text_box', 'insert_shape', 'insert_image', 'insert_table', 'insert_chart'].includes(prior.op) && prior.part === part).length;
        return { part, shape_id: String(5 + earlier + added.slice(0, count).filter((other) => other.part === part).length) };
      }),
      retained_unreferenced_parts: [],
      // Each set_layout lists the title (shape 2) and body (shape 3). The
      // mock's Title Only layout (slideLayout2) has no body slot; both keep
      // their own boxes, so nothing is materialized.
      layout_remap: edits.filter((edit) => edit.op === 'set_layout').flatMap((edit) => ['2', '3']
        .map((shapeId) => ({ anchor: { part: edit.part ?? '', shape_id: shapeId },
          matched: shapeId === '2' || (edit as { layout_part?: string }).layout_part !== 'ppt/slideLayouts/slideLayout2.xml',
          materialized_geometry: false }))),
      // The Review tab reads assertion results from glass_slides_check_assertions.
      assertions: [],
      // The saved order, as the core reports it when slides were added,
      // moved or went. Handlers are serialized into the page, so this
      // repeats the open handler's rearrangement over the mock slide parts.
      slide_order: edits.some((edit) => ['delete_slide', 'move_slide', 'insert_slide', 'duplicate_slide'].includes(edit.op))
        ? (saved[output] as typeof edits).reduce((state, edit) => {
          const at = (rest: string[]) => (edit.after ? rest.indexOf(edit.after) + 1 : 0);
          if (adds(edit)) {
            if (edit.op === 'duplicate_slide' && !state.order.includes(edit.part ?? '')) return state;
            const part = `ppt/slides/slide${state.added + 1}.xml`;
            return { added: state.added + 1, order: [...state.order.slice(0, at(state.order)), part, ...state.order.slice(at(state.order))] };
          }
          if (!state.order.includes(edit.part ?? '') || (edit.op !== 'delete_slide' && edit.op !== 'move_slide')) return state;
          const rest = state.order.filter((part) => part !== edit.part);
          if (edit.op === 'delete_slide') return { ...state, order: rest };
          return { ...state, order: [...rest.slice(0, at(rest)), edit.part ?? '', ...rest.slice(at(rest))] };
        }, { added: 3, order: [1, 2, 3].map((index) => `ppt/slides/slide${index}.xml`) }).order : null,
    } };
  },
  // The host reads the picture file and applies insert_image through the
  // same path as glass_slides_apply (so this mock calls it, which records a
  // nested apply call), then returns the transaction with the bytes left
  // out. The mock never reads the file: the edit carries no bytes at all.
  glass_slides_insert_image: async ({ request }) => {
    const req = request as { path: string; base_revision: unknown; part: string; image_path: string; alt_text: string; save?: string };
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    return internals.invoke('glass_slides_apply', { request: { path: req.path, save: req.save, transaction: {
      base_revision: req.base_revision, edits: [{ op: 'insert_image', part: req.part, image: { bytes: [], alt_text: req.alt_text } }],
    } } });
  },
  // The host's undo and redo over the working versions glass_slides_apply
  // forked: a step swaps the saved edit list, so the reopened deck shows
  // the restored state. Refusals quote the host (commands/glass_slides.rs).
  glass_slides_undo: ({ request }) => {
    const req = request as { path: string; expected_revision: { content_hash: string } };
    const saved = ((window as unknown as { __TAURI_MOCK_SLIDES_SAVED__?: Record<string, unknown[]> }).__TAURI_MOCK_SLIDES_SAVED__ ??= {});
    const stack = (window as unknown as { __TAURI_MOCK_SLIDES_HISTORY__?: Record<string, { undo: unknown[][]; redo: unknown[][] }> }).__TAURI_MOCK_SLIDES_HISTORY__?.[req.path];
    if (!stack) throw new Error('Undo and redo work in the version this editing session saved. Earlier files are in Versions');
    if (req.expected_revision.content_hash !== `slides-v${(saved[req.path] ?? []).length + 1}`) throw new Error('Presentation changed outside GlassWork; reload before undoing or redoing');
    const restored = stack.undo.pop();
    if (!restored) throw new Error('No retained revision is available to undo');
    stack.redo.push(saved[req.path] ?? []);
    saved[req.path] = restored;
    return { revision: { byte_size: 2048, content_hash: `slides-v${restored.length + 1}` }, can_undo: stack.undo.length > 0, can_redo: stack.redo.length > 0 };
  },
  glass_slides_redo: ({ request }) => {
    const req = request as { path: string; expected_revision: { content_hash: string } };
    const saved = ((window as unknown as { __TAURI_MOCK_SLIDES_SAVED__?: Record<string, unknown[]> }).__TAURI_MOCK_SLIDES_SAVED__ ??= {});
    const stack = (window as unknown as { __TAURI_MOCK_SLIDES_HISTORY__?: Record<string, { undo: unknown[][]; redo: unknown[][] }> }).__TAURI_MOCK_SLIDES_HISTORY__?.[req.path];
    if (!stack) throw new Error('Undo and redo work in the version this editing session saved. Earlier files are in Versions');
    if (req.expected_revision.content_hash !== `slides-v${(saved[req.path] ?? []).length + 1}`) throw new Error('Presentation changed outside GlassWork; reload before undoing or redoing');
    const restored = stack.redo.pop();
    if (!restored) throw new Error('No retained revision is available to redo');
    stack.undo.push(saved[req.path] ?? []);
    saved[req.path] = restored;
    return { revision: { byte_size: 2048, content_hash: `slides-v${restored.length + 1}` }, can_undo: stack.undo.length > 0, can_redo: stack.redo.length > 0 };
  },
  // Evaluates the saved assertions on the mock deck: text_fits fails for an
  // object whose saved set_text runs past 80 characters; linked figures are
  // stale; colors_within fails unless its list holds #000000, the resolved
  // colour of every mock run (a set_text_format colour is not tracked). The
  // other verdicts (fonts_within, within_safe_margin, has_title) are
  // placeholders, not the core's computation. Result and subject literals carry the core's keys
  // (slides_contract_locks.rs).
  glass_slides_check_assertions: ({ request }) => {
    const req = request as { path: string; expected_revision: { content_hash: string } };
    type Anchor = { part: string; shape_id: string };
    type Stored = { id: string; scope: { kind: string; parts?: string[]; anchors?: Anchor[] }; predicate: { kind: string; colors?: string[] } };
    const saved = ((window as unknown as { __TAURI_MOCK_SLIDES_SAVED__?: Record<string, Array<{ op: string; id?: string; assertion?: Stored; anchor?: Anchor; text?: string }>> }).__TAURI_MOCK_SLIDES_SAVED__ ?? {})[req.path] ?? [];
    if (req.expected_revision.content_hash !== `slides-v${saved.length + 1}`) throw new Error('Presentation changed outside GlassWork; reload before checking its assertions');
    const stored = saved.reduce<Stored[]>((list, edit) => edit.op === 'add_assertion' && edit.assertion ? [...list, edit.assertion]
      : edit.op === 'remove_assertion' ? list.filter((assertion) => assertion.id !== edit.id) : list, []);
    return stored.map((assertion) => {
      const inScope = (anchor: Anchor) => assertion.scope.kind === 'deck' || (assertion.scope.parts ?? []).includes(anchor.part)
        || (assertion.scope.anchors ?? []).some((named) => named.part === anchor.part && named.shape_id === anchor.shape_id);
      const long = assertion.predicate.kind === 'text_fits' ? saved.filter((edit) => edit.op === 'set_text' && edit.anchor && inScope(edit.anchor) && (edit.text ?? '').length > 80) : [];
      const linked = assertion.predicate.kind === 'linked_figure_resolves';
      const offColour = assertion.predicate.kind === 'colors_within' && !(assertion.predicate.colors ?? []).some((colour) => colour.toUpperCase() === '#000000');
      const first = assertion.scope.anchors?.[0] ?? { part: assertion.scope.parts?.[0] ?? 'ppt/slides/slide1.xml', shape_id: '2' };
      const subjects = offColour
        ? [{ part: first.part, anchor: first, name: first.shape_id === '3' ? 'Body text' : 'Title object', status: 'fail', detail: 'uses the colour #000000, outside the list' }]
        : long.map((edit) => ({ part: edit.anchor?.part ?? '', anchor: edit.anchor ?? null, name: 'Body text', status: 'fail', detail: 'overflows: its lines are 312.0 pt tall in 232.8 pt, measured in Carlito for Calibri' }));
      return {
        assertion: assertion, status: linked ? 'stale' : subjects.length > 0 ? 'fail' : 'pass',
        detail: linked ? 'live links to source data are not built, so no linked figure can be resolved: this never passes'
          : subjects.length > 0 ? `${subjects.length} of 3 fail; 0 not checked` : 'all 3 pass',
        passed: linked ? 0 : 3 - subjects.length, failed: subjects.length, stale: 0, subjects: subjects,
        measured_with: assertion.predicate.kind === 'text_fits' ? [{ face: 'Carlito', source_family: 'Calibri', metrics: 'metric_compatible' }] : [],
        browser_agreement: assertion.predicate.kind === 'text_fits' ? 'stale' : null,
      };
    });
  },

  // The host's browser-engine layout check of one slide: the mock has no
  // browser and agrees on the one line its render's text_fit measures.
  // Keys are the host's SlidesOracleReport's (slides_contract_locks.rs).
  glass_slides_layout_oracle: ({ request }) => {
    const req = request as { slide_index: number };
    return {
      status: 'agree', slide_index: req.slide_index, chromium_revision: 1585606, chromium_source: 'pinned-download', tolerance_pt: 0.5,
      detail: "Chromium 1585606 (pinned-download) laid out 1 line of 1 text object in the preview's bundled faces: every one is within 0.5 pt of the preview's width (widest difference 0.012 pt). PowerPoint's layout is not checked",
      lines_compared: 1, objects_skipped: 0, deltas: [{ shape_id: '2', line: 0, core_width: 300, browser_width: 300.012, delta: 0.012 }],
    };
  },

  // The host's File > Export PDF: the mock prints nothing and returns the
  // receipt for the three-slide mock deck, beside it, with no gaps, one
  // object whose text overflows and one preview warning; its first slide's
  // layout check agrees and the rest had no measured text. Keys are the
  // host's SlidesPdfExport's (slides_contract_locks.rs).
  glass_slides_export_pdf: ({ request }) => {
    const req = request as { path: string; expected_revision: { byte_size: number; content_hash: string } };
    const check = (index: number, verdict: string) => ({
      status: verdict, slide_index: index, chromium_revision: 1585606, chromium_source: 'pinned-download', tolerance_pt: 0.5,
      detail: verdict === 'agree' ? 'Chromium 1585606 (pinned-download) laid out 1 line of 1 text object' : `Slide ${index + 1} has no text whose fit the preview measures, so there is nothing to compare`,
      lines_compared: verdict === 'agree' ? 1 : 0, objects_skipped: 0, deltas: [],
    });
    return {
      path: req.path.replace(/\.pptx$/, '.pdf'), source_path: req.path, source_revision: req.expected_revision, fidelity: 'glassslides_preview',
      chromium_revision: 1585606, chromium_source: 'pinned-download', page_width_pt: 720, page_height_pt: 405,
      gaps: [], overflowing_text: [{ slide_index: 0, shape_id: '2', name: 'Title' }], preview_warnings: [{ warning: "'Table 1' uses a table style, which the preview does not apply: its fills, borders and text formatting are not drawn", slide_indices: [1] }],
      layout_checks: [check(0, 'agree'), check(1, 'stale'), check(2, 'stale')],
      verification: { pages: 3, max_page_size_delta_pt: 0.12, page_size_tolerance_pt: 0.5, pages_with_text: 3 },
    };
  },

  // GlassDocx keeps the actual layout adapter in the browser. These mocks
  // stand in only for retained-package/file-policy IPC.
  glass_docx_open: ({ request }) => {
    const TRACKED_CHANGES: Record<string, { kind: string; author: string; date: string }> = {
      AAAA0001: { kind: 'inserted', author: 'Editor', date: '2026-09-08T00:00:00Z' },
      AAAA0002: { kind: 'deleted', author: 'Commenter', date: '2026-09-09T00:00:00Z' },
      AAAA0003: { kind: 'inserted', author: 'Reviewer', date: '2026-09-07T00:00:00Z' },
    };
    const path = String((request as { path?: string } | undefined)?.path ?? '/tmp/mock.docx');
    // Files a spec declared absent from disk. The message is the host's own
    // (commands/glass_docx.rs `docx_path`), verbatim, so the reader
    // classifies the mock exactly as it classifies the real thing.
    if ((((window as any).__TAURI_MOCK_MISSING_FILES__ ?? []) as string[]).includes(path)) {
      throw new Error(`DOCX/DOCM file does not exist: ${path}`);
    }
    const paragraph = (
      id: string,
      ordinal: number,
      text: string,
      partKind: 'main_document' | 'header' | 'footer',
    ) => ({
      anchor: { kind: 'docx', part: partKind === 'main_document' ? 'word/document.xml' : `word/${partKind}1.xml`, paragraph_id: id, text },
      ordinal, parent_paragraph_id: null, part_kind: partKind, text, style_id: null, numbering_id: null, numbering_level: null, list_label: null, alignment: null,
      // The core leaves out an unset layout; one paragraph carries every
      // DocxParagraphLayout, DocxIndent and DocxSpacing field (the wire lock).
      layout: id === 'AAAA0002'
        ? {
            indent: { left_twips: 720, right_twips: 0, first_line_twips: -360 },
            spacing: { before_twips: 0, after_twips: 160, line: { kind: 'multiple', lines_x100: 115 } },
            keep_with_next: true, keep_lines: false, page_break_before: false,
          }
        : {},
      // Three tracked-change authors, as review.docx carries them, each as
      // a full run (every DocxRun/DocxChange field, for the wire lock).
      // The reader reads these to offer the core's `by_author` filter when
      // a whole-document review refuses.
      runs: TRACKED_CHANGES[id]
        ? [{
            index: 0, text, bold: false, italic: false, underline: false, strike: false,
            font_family: null, font_size_half_points: null, color: null, highlight: null, vertical_align: null,
            change: TRACKED_CHANGES[id],
            hyperlink: null,
          }]
        : [],
      mark_change: null,
      bookmarks: [], comment_ids: [], explicit_page_breaks: id === 'AAAA0002' ? 1 : 0,
      in_table: false, table_ordinal: null, alternate: null,
    });
    return {
      path,
      title: 'Quarterly memo',
      format: 'docx',
      tracked_changes: [],
      review_warnings: [],
      paragraph_styles: [
        { id: 'Normal', name: 'Normal', quick: true },
        { id: 'Title', name: 'Title', quick: true },
        { id: 'Heading1', name: 'heading 1', quick: true },
        { id: 'Heading2', name: 'heading 2', quick: true },
        { id: 'Quote', name: 'Quote', quick: true },
      ],
      fonts: ['Calibri', 'Times New Roman'],
      // A spec opens `signed.docx` for the core's signature limitation, as
      // a full DocxLimitation (for the wire lock) in the core's own words.
      limitations: path.endsWith('/signed.docx')
        ? [{
            code: 'digitally_signed',
            detail: 'This document is digitally signed, and editing breaks the signature. The saved version keeps the signature parts unchanged, not renewed, so apps that check signatures should report it as invalid.',
          }]
        : [],
      limitations_complete: true,
      // One picture as the core reports it, every DocxImagePlacement,
      // DocxImageGeometry and DocxImageSizeTwips field (for the wire lock).
      // No mock paragraph is its paragraph, so Change picture stays off here;
      // the real-core ribbon spec changes a real one.
      image_placements: [{
        placement_index: 0,
        anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'gw-figure' },
        paragraph_image_only: true, paragraph_ordinal: 5, part_kind: 'main_document',
        in_table: false, parent_paragraph_id: null, kind: 'inline', relationship_id: 'rId9',
        media: null, external_target: null, alt_text: 'Quarterly chart',
        geometry: {
          width_emu: '914400', height_emu: '457200', status: 'valid',
          edit_size_twips: { width_twips: 1440, height_twips: 720 },
          rounded_to_whole_twips: false, fits_insert_image_size_limits: true,
        },
        position: null,
        warnings: [],
      }],
      // One section as the core reports it, every DocxSection and
      // DocxHeaderFooterRef field (for the wire lock): its own default
      // header and footer, no first-page or even-page ones.
      sections: [{
        ordinal: 0, first_paragraph_ordinal: 0, last_paragraph_ordinal: 2, start: 'next_page',
        page: { size: { width_twips: 12240, height_twips: 15840 } }, title_page: false,
        headers: [
          { variant: 'default', shown: true, part: 'word/header1.xml', inherited_from: null, replaceable: true, text: 'Board materials' },
          { variant: 'first', shown: false, part: null, inherited_from: null, replaceable: false, text: '' },
          { variant: 'even', shown: false, part: null, inherited_from: null, replaceable: false, text: '' },
        ],
        footers: [
          { variant: 'default', shown: true, part: 'word/footer1.xml', inherited_from: null, replaceable: true, text: 'Confidential' },
          { variant: 'first', shown: false, part: null, inherited_from: null, replaceable: false, text: '' },
          { variant: 'even', shown: false, part: null, inherited_from: null, replaceable: false, text: '' },
        ],
      }],
      capabilities: {
        retained_package: true, semantic_inspection: true, search: true, text_selection: true,
        links: true, stable_citations: true, comments: true, tracked_changes: true,
        edits: true, review: true, versioned_saving: false,
      },
      limits: {
        max_source_bytes: 134217728, max_parts: 20000, max_part_bytes: 67108864,
        max_expanded_bytes: 536870912, max_paragraphs: 100000,
      },
      structure: {
        part_count: 10, expanded_bytes: 4096, section_count: 1, paragraph_count: 5,
        run_count: 5, table_count: 0, table_row_count: 0, table_cell_count: 0,
        image_count: 0, link_count: 1, header_count: 1, footer_count: 1,
        // review.docx's 24: the structure counts every element accept/reject
        // resolves, not only the ones the read model hangs on a run.
        comment_count: 1, tracked_change_count: 24, bookmark_count: 0,
        explicit_page_break_count: 1, has_macros: false,
      },
      paragraphs: [
        paragraph('AAAA0001', 0, 'Quarterly performance', 'main_document'),
        paragraph('AAAA0002', 1, 'Quarterly performance improved. Open evidence', 'main_document'),
        paragraph('AAAA0003', 2, 'Cash generation remained strong.', 'main_document'),
        paragraph('gw-header', 3, 'Board materials', 'header'),
        paragraph('gw-footer', 4, 'Confidential', 'footer'),
      ],
      // One table as the core reports it, every DocxTable, DocxTableRow and
      // DocxTableCell field (for the wire lock). No mock paragraph is in it,
      // so the ribbon's Table group stays off here; the real-core ribbon
      // spec edits a real table.
      tables: [{
        ordinal: 0, part: 'word/document.xml', row_count: 1, cell_count: 1, paragraph_ordinals: [],
        rows: [{ ordinal: 0, cells: [{ ordinal: 0, text: '', paragraph_ordinals: [], column_span: 1, vertical_merge: 'restart' }] }],
        header_rows: 1, column_widths_twips: [2880],
      }],
      images: [],
      links: [{
        anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'AAAA0002', run_start: 0, run_end: 1, text: 'Open evidence' },
        run_index: 0,
        target: 'https://example.com',
        kind: 'external',
      }],
      comments: [{ id: '1', author: 'Reviewer', date: null, text: 'Confirm this.' }],
      comment_thread_warning: null,
      history: { can_undo: false, can_redo: false, save: null },
      revision: (window as MockDocxWindow).__TAURI_MOCK_DOCX_HOST__.revisionOf(path),
      reader_compatibility: {
        renderer: 'docx_preview_0_4', pagination: 'source_declared_breaks',
        fidelity_warnings: ['Microsoft Word may paginate differently.'],
      },
      preferred_external_app: 'Microsoft Word',
    };
  },
  // The file's raw bytes, as the host's command returns them.
  glass_docx_read_source: () =>
    Uint8Array.from(
      atob([
        'UEsDBAoAAAAIAIETJF0BuJuQ9QAAAA4DAAATAAAAW0NvbnRlbnRfVHlwZXNdLnhtbLWSvU7DMBSFX8XyWjVOGRhQkg7ACgy8wJVz',
        'nVjEvpavW8rbYzdtB1TIUkb7/HzHkpvtwU1ij5Et+VZuqlpuu+b9KyCLrHhu5ZhSeFCK9YgOuKKAPiuGooOUj3FQAfQHDKju6vpe',
        'afIJfVqn0iG75gkN7KYkng/5eqZEnFiKx9lYWK2EECarIWVd7X3/g7I+EaqcPHp4tIFX2SDVVUJRfgeccq/52dH2KN4gphdw2aU+',
        'KfaqJ71zOVn9XXNlJxljNV7ypS1E0shs/eCm6qI4sH61tGNE6DFubj9jLl7kG6L0L/y5eJGvyZU8337Aufk8QR1/fPcNUEsDBAoA',
        'AAAAAIETJF0AAAAAAAAAAAAAAAAGAAAAX3JlbHMvUEsDBAoAAAAIAIETJF1hey9DiQAAAPIAAAALAAAAX3JlbHMvLnJlbHONzzsO',
        'AiEQBuCrEA6ws1pYGKCy2dZ4AQLDIy6PDBj19lJYrMbCcuaffH9GnHHVPZbcQqyNPdKam+Sh93oEaCZg0m0qFfNIXKGk+xjJQ9Xm',
        'qj3Cfp4PQFuDK7E12WIlp8XuOLs8K/5jF+eiwVMxt4S5/6j4uhiyJo9d8nshC/a9ngbLQQn4eFG9AFBLAwQKAAAAAACBEyRdAAAA',
        'AAAAAAAAAAAABQAAAHdvcmQvUEsDBAoAAAAIAIETJF27ZR9vpgEAALkDAAARAAAAd29yZC9kb2N1bWVudC54bWyNU9uO0zAQ/RXL',
        'H1AnoVwUNZVWixBIIC7LD7jJJLHwTWO3oXw9E7tJu8CKzYM9Y585PnNi76a6c+3RgI3sp9E21FPDxxh9LURoRzAybJwHS3u9QyMj',
        'pTiIyWHn0bUQgrKD0aIqilfCSGX5QlNu/yIyqkUXXB83rTPC9b1qIVFReVmkyOiFAJ+jI3O8vXSQVSBoGZWzYVQ+8P1uqg+uO8+z',
        'Z6Sq9hLlh67hd/QVRVEmiP+CaXqIZw1sqk9SN/y7ihq42O/ECshDjg9555LF/dejxAioz8wDJpW2hRkRMy7zPCmk4usBT3AxZcj0',
        'E3SbR6xTPZ4JpZX9wbBWxIgfKb6l+0zWMTipDv4haa1eCw5IFkRabriXw2LB/xp4kU5UNlDxrKK8VXAvw8gGsIDp5zCE+bZAx0JE',
        'Z4fNn6KI5npcgDZml0eQHeA36AHnVlaZHfTyqCNfDHifcLPwqe6di8+peZdwucYPD78ISI+hrKptwSkeKX75huIL4JNMLjlP69sM',
        'QTWM8ZoeXIzOXHMN/c1ubqXhr6uUZpU5zX4vXYvlBovrY93/BlBLAwQKAAAAAACBEyRdAAAAAAAAAAAAAAAACwAAAHdvcmQvX3Jl',
        'bHMvUEsDBAoAAAAIAIETJF3WyaAlwAAAABUCAAAcAAAAd29yZC9fcmVscy9kb2N1bWVudC54bWwucmVsc63SMQrCMBTG8auUHKBP',
        'HRykdlJR0EW8wCN9bYNJXkii1NsbrJUKHRwcPxJ++Q8pzqQxKrahVS5kndE2rEUbo1sBBNmSwZCzI5tOavYGY5q+AYfyig3BYjZb',
        'gh8boizGZnao1sIflb2K7PJw9AvOda0kbVjeDNk48Qa0SfK6R9E3FHs2JJc6NE5TLtkA3VVFVtJw68RVCth2kbxFLWAqdU9Ykf9r',
        '7CAOpa89zxM0nbBjjv9NqAfxndDvTwJ8/YLyCVBLAwQKAAAACACBEyRdq6Inm2sAAACGAAAAEAAAAHdvcmQvaGVhZGVyMS54bWwd',
        'zUEKAyEMBdCrDHOAZuiiC7EuepMw2lEwJiSCPX51Ng9+Pp/44XLU7Ue1mRvvPfcuDsDOnAjtwZLa7L6shH1GvWCwRlE+k1lpF1V4',
        'HscLCEvbgx9OFrro4cOocZvLpAWreVjHpd7K7Xwf/lBLAwQKAAAACACBEyRdMNl21moAAACDAAAAEAAAAHdvcmQvZm9vdGVyMS54',
        'bWwdzTsOwyAQBNCrRD5A1krhAhGanATZYCOxHy0rkeMb3DxpZorx3WXT1x8rNde/y2UmDqDtV8LY3iyJxpZZMdqIekJnPUR5T60V',
        'OrHCZ103wFhoCb47mejEwo8plyORlVg9zGaqj/I4vsMNUEsDBAoAAAAIAIETJF3yhe8GiQAAAMIAAAARAAAAd29yZC9jb21tZW50',
        'cy54bWxNzM0NwjAMBeBVqgzQFA4corYXNmCDKHWbSHUc2YYwPk2FEJdPzz96Y3WBECGrdG/cs7g6mahanLUSIqCXngrk47YSo9dj',
        '5M1W4qUwBRBJecPdXofhZtGnbObxV9lVl5bJXMwR/FMj8WQe8EpQgc+/0uCGznfKa2LsNCbpR9tWTT4tp9/a/yzzB1BLAQIUAAoA',
        'AAAIAIETJF0BuJuQ9QAAAA4DAAATAAAAAAAAAAAAAAAAAAAAAABbQ29udGVudF9UeXBlc10ueG1sUEsBAhQACgAAAAAAgRMkXQAA',
        'AAAAAAAAAAAAAAYAAAAAAAAAAAAQAAAAJgEAAF9yZWxzL1BLAQIUAAoAAAAIAIETJF1hey9DiQAAAPIAAAALAAAAAAAAAAAAAAAA',
        'AEoBAABfcmVscy8ucmVsc1BLAQIUAAoAAAAAAIETJF0AAAAAAAAAAAAAAAAFAAAAAAAAAAAAEAAAAPwBAAB3b3JkL1BLAQIUAAoA',
        'AAAIAIETJF27ZR9vpgEAALkDAAARAAAAAAAAAAAAAAAAAB8CAAB3b3JkL2RvY3VtZW50LnhtbFBLAQIUAAoAAAAAAIETJF0AAAAA',
        'AAAAAAAAAAALAAAAAAAAAAAAEAAAAPQDAAB3b3JkL19yZWxzL1BLAQIUAAoAAAAIAIETJF3WyaAlwAAAABUCAAAcAAAAAAAAAAAA',
        'AAAAAB0EAAB3b3JkL19yZWxzL2RvY3VtZW50LnhtbC5yZWxzUEsBAhQACgAAAAgAgRMkXauiJ5trAAAAhgAAABAAAAAAAAAAAAAA',
        'AAAAFwUAAHdvcmQvaGVhZGVyMS54bWxQSwECFAAKAAAACACBEyRdMNl21moAAACDAAAAEAAAAAAAAAAAAAAAAACwBQAAd29yZC9m',
        'b290ZXIxLnhtbFBLAQIUAAoAAAAIAIETJF3yhe8GiQAAAMIAAAARAAAAAAAAAAAAAAAAAEgGAAB3b3JkL2NvbW1lbnRzLnhtbFBL',
        'BQYAAAAACgAKAF4CAAAABwAAAAA=',
      ].join('')),
      (character) => character.charCodeAt(0),
    ).buffer,
  glass_docx_search: ({ request }) => {
    const query = String((request as { query?: string } | undefined)?.query ?? '').toLowerCase();
    return query && 'cash generation remained strong.'.includes(query)
      ? [{
          anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: 'AAAA0003', text: query },
          excerpt: 'Cash generation remained strong.',
          paragraph_ordinal: 2,
        }]
      : [];
  },
  glass_docx_file_status: ({ request }) => {
    const { path, expected_revision: expected } = request as { path: string; expected_revision: { content_hash: string } };
    if ((((window as any).__TAURI_MOCK_MISSING_FILES__ ?? []) as string[]).includes(path)) {
      return { status: 'missing', current_revision: null };
    }
    const current = (window as MockDocxWindow).__TAURI_MOCK_DOCX_HOST__.revisionOf(path);
    return { status: current.content_hash === expected.content_hash ? 'unchanged' : 'changed', current_revision: current };
  },
  glass_docx_resolve_anchor: ({ request }) => {
    const anchor = (request as { anchor?: Record<string, unknown> } | undefined)?.anchor ?? {};
    const paragraphId = String(anchor.paragraph_id ?? 'AAAA0003');
    const text = paragraphId === 'AAAA0002'
      ? 'Quarterly performance improved. Open evidence'
      : 'Cash generation remained strong.';
    return {
      anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: paragraphId, text: anchor.text ?? text },
      paragraph: {
        anchor: { kind: 'docx', part: 'word/document.xml', paragraph_id: paragraphId, text },
        ordinal: paragraphId === 'AAAA0002' ? 1 : 2,
        parent_paragraph_id: null, part_kind: 'main_document', text, style_id: null, numbering_id: null, numbering_level: null, list_label: null, alignment: null, layout: {}, runs: [],
        mark_change: null,
        bookmarks: [], comment_ids: [], explicit_page_breaks: paragraphId === 'AAAA0002' ? 1 : 0,
        in_table: false, table_ordinal: null, alternate: null,
      },
      label: paragraphId === 'AAAA0002' ? 'Paragraph 2' : 'Paragraph 3',
    };
  },
  glass_docx_open_external: ({ request }) => ({
    app: (request as { app?: string } | undefined)?.app ?? 'default',
  }),
  // The reader's editing facade: the host writes a verified result to the
  // next `_vNN` sibling (a working version is then saved in place) and
  // stamps the OS login name as author. Like the core, it refuses a batch
  // composed against any revision but the file's current one. The receipt
  // carries the full wire shape so the service's mapper is exercised.
  glass_docx_apply: ({ request }) => {
    const { path, transaction, save } = request as {
      path: string;
      transaction: {
        base_revision?: { byte_size: number; content_hash: string } | null;
        edits: Array<{ op: string; anchor?: Record<string, unknown> }>;
      };
      save?: string;
    };
    const { base_revision: base, edits } = transaction;
    const host = (window as MockDocxWindow).__TAURI_MOCK_DOCX_HOST__;
    if (!base) throw new Error('glass_docx_apply requires base_revision — the revision glass_docx_open reported; reload the document and retry');
    const current = host.revisionOf(path);
    if (base.content_hash !== current.content_hash || base.byte_size !== current.byte_size) {
      throw new Error(`transaction refused: it was composed against revision ${base.content_hash} (${base.byte_size} bytes) but the document is revision ${current.content_hash} (${current.byte_size} bytes). Inspect again and recompose.`);
    }
    const savedInPlace = save === 'working_version' && host.forked.includes(path);
    let outputPath = path;
    if (!savedInPlace) {
      do {
        const [, stem, version, extension] = /^(.*?)(?:_v(\d+))?\.(docx|docm)$/i.exec(outputPath) ?? [];
        outputPath = `${stem}_v${String(Number(version ?? 1) + 1).padStart(2, '0')}.${extension}`;
      } while (host.revisions[outputPath]);
      if (save === 'working_version') host.forked.push(outputPath);
    }
    host.writes += 1;
    const output = { byte_size: 2309 + 91 * host.writes, content_hash: `mock-docx-hash-${host.writes + 1}` };
    host.revisions[outputPath] = { ...output, modified_millis: 1 + host.writes };
    return {
      output_path: outputPath,
      saved_in_place: savedInPlace,
      revision: host.revisions[outputPath],
      transaction: { ...transaction, author: 'mock-user', date: '2026-09-07T00:00:00Z' },
      receipt: {
        base_revision: { byte_size: base.byte_size, content_hash: base.content_hash },
        output_revision: output,
        base_revision_guarded: true,
        steps: edits.map((edit) => ({
          op: edit.op, part: 'word/document.xml', anchor: edit.anchor ?? null, tracked: false,
          warnings: [], verified: true, detail: 'mock: reopened document showed the change',
          changes: null,
        })),
        preservation: {
          parts_patched: ['word/document.xml'], parts_added: [], parts_removed: [], parts_copied: 9,
          untouched_parts_byte_identical: true, mismatched_parts: [],
        },
        verification: {
          reopened: true,
          structure: {
            part_count: 10, expanded_bytes: 4096, section_count: 1, paragraph_count: 5,
            run_count: 5, table_count: 0, table_row_count: 0, table_cell_count: 0,
            image_count: 0, link_count: 1, header_count: 1, footer_count: 1,
            comment_count: 2, tracked_change_count: 0, bookmark_count: 0,
            explicit_page_break_count: 1, has_macros: false,
          },
          checks_run: edits.length, checks_failed: [], passed: true,
        },
      },
    };
  },

  // Workbench artifact import. The real command parses the file on disk and
  // materializes a spreadsheet model; the mock answers with a small
  // imported-rows workbook so the Workroom -> Workbench handoff lands on a
  // rendered grid without a backend.
  artifact_mode_import: ({ request }) => {
    const req = request as { kind?: string; path?: string } | undefined;
    const path = req?.path ?? '/mock/import.xlsx';
    const title = path.split('/').pop() ?? 'import.xlsx';
    const kind = req?.kind ?? 'spreadsheet';
    return {
      kind,
      path,
      title,
      format: 'xlsx',
      summary: `Imported ${title}.`,
      textPreview: '',
      spreadsheet:
        kind === 'spreadsheet'
          ? {
              modelId: null,
              snapshotId: null,
              duckdbPath: null,
              sheets: [
                {
                  name: 'Sheet1',
                  rows: [
                    ['Quarter', 'Revenue'],
                    ['Q1', '100'],
                  ],
                  formulas: {},
                },
              ],
            }
          : null,
      document: null,
      slides: null,
    };
  },
  artifact_mode_import_cancel: () => null,
  // A blank presentation is the host's one-slide GlassSlides deck titled
  // after its file stem; glass_slides_open serves that deck for its path.
  artifact_mode_create: ({ request }) => (request as { kind?: string })?.kind === 'slides' ? {
    kind: 'slides',
    path: '/tmp/model-project/Untitled presentation.pptx',
    title: 'Untitled presentation.pptx',
    format: 'pptx',
    summary: 'Created a blank PPTX presentation in Workbench.',
    textPreview: '[slide 1]\nUntitled presentation\n',
    spreadsheet: null,
    document: null,
    slides: { slides: [{ number: 1, title: 'Untitled presentation', body: '' }] },
  } : {
    kind: 'spreadsheet',
    path: '/tmp/model-project/Untitled spreadsheet.xlsx',
    title: 'Untitled spreadsheet.xlsx',
    format: 'xlsx',
    summary: 'Created a blank XLSX spreadsheet in Workbench.',
    textPreview: '',
    spreadsheet: {
      modelId: 'e2e-blank-spreadsheet-model',
      snapshotId: 'e2e-blank-spreadsheet-model_snapshot_1',
      duckdbPath: '/tmp/e2e-blank-spreadsheet-model.duckdb',
      sheets: [{ name: 'Sheet1', rows: [], formulas: {}, frozenRows: 0, frozenColumns: 0 }],
      namedRanges: [],
    },
    document: null,
    slides: null,
  },

  // Workbench artifact-mode sessions. Empty by default; specs override
  // workbench_list_sessions to seed a session (e.g. a spreadsheet pointing
  // at the mock grid's model).
  workbench_list_sessions: () => [],
  workbench_upsert_session: ({ request }) => (request as any)?.session ?? null,
  workbench_delete_session: ({ request }) => ({ id: (request as any)?.sessionId }),
  project_discover_files: () => [],
  // Version recording is best-effort in the app (the agent run is the
  // source of truth); returning null skips the projection upsert.
  workbench_append_command: () => null,

  // Workbench spreadsheet grid. Served from the mutable mock sheet state
  // (seeded deterministic 60x12, see __TAURI_MOCK_SPREADSHEET_STATE__ in
  // installTauriMock) so apply/undo edits show up on refetch. Mirrors the
  // backend's window clamping (storage/spreadsheet_grid.rs: 512 rows x
  // 128 cols per request) so specs can't drift from the real contract.
  spreadsheet_grid_fetch_range: (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    const sheetIndex = Number(request.sheetIndex ?? 0);
    const sheet = state.sheets[sheetIndex] ?? state.sheets[0];
    const rowStart = Number(request.rowStart);
    const colStart = Number(request.colStart);
    if (rowStart < 1 || colStart < 1) throw new Error('window starts are 1-based');
    const rowEnd = Math.min(Number(request.rowEnd), rowStart + 511);
    const colEnd = Math.min(Number(request.colEnd), colStart + 127);
    if (rowEnd < rowStart || colEnd < colStart) throw new Error('empty window');
    let totalRows = Number(sheet.declaredTotalRows ?? 0);
    let totalCols = Number(sheet.declaredTotalCols ?? 0);
    const cells: Array<{
      r: number;
      c: number;
      v: string;
      f?: string;
      nf?: string;
      t?: string;
      st?: Record<string, unknown>;
      src?: Record<string, unknown>;
    }> = [];
    // Value-type discriminant, mirroring SpreadsheetGridCell.t: specs can
    // pin an explicit `t` on a seeded cell; otherwise PLAIN-number display
    // values are numbers (backend is_plain_number in
    // storage/spreadsheet_grid.rs: -?\d+(\.\d+)? — no exponent, "%", ","
    // or currency) and everything else is text.
    const cellType = (cell: { v: string; f?: string; t?: string }): string | undefined => {
      if (cell.t !== undefined) return cell.t;
      if (cell.v === '') return undefined;
      return /^-?\d+(\.\d+)?$/.test(cell.v.trim()) ? 'n' : 's';
    };
    for (const [key, cell] of Object.entries(sheet.cells) as Array<[string, any]>) {
      const [r, c] = key.split(':').map(Number);
      if (r > totalRows) totalRows = r;
      if (c > totalCols) totalCols = c;
      if (r >= rowStart && r <= rowEnd && c >= colStart && c <= colEnd) {
        const t = cellType(cell);
        cells.push({
          r,
          c,
          v: cell.v,
          ...(cell.f !== undefined ? { f: cell.f } : {}),
          ...(cell.nf !== undefined ? { nf: cell.nf } : {}),
          ...(t !== undefined ? { t } : {}),
          ...(cell.st !== undefined ? { st: cell.st } : {}),
          ...(cell.src !== undefined ? { src: cell.src } : {}),
        });
      }
    }
    cells.sort((left, right) => left.r - right.r || left.c - right.c);
    // The sheet's COMPLETE custom-width and custom-height lists ride on
    // every response, mirroring the backend contract (each response
    // replaces the caches).
    const colWidths = Object.entries(sheet.colWidths ?? {})
      .map(([c, w]) => ({ c: Number(c), w: Number(w) }))
      .sort((left, right) => left.c - right.c);
    const rowHeights = Object.entries(sheet.rowHeights ?? {})
      .map(([r, h]) => ({ r: Number(r), h: Number(h) }))
      .sort((left, right) => left.r - right.r);
    return {
      modelId: request.modelId,
      snapshotId: `mock-snapshot-${state.sequence}`,
      ledgerSeq: state.sequence,
      sheetIndex,
      sheetName: sheet.name,
      totalRows,
      totalCols,
      rowStart,
      rowEnd,
      colStart,
      colEnd,
      cells,
      colWidths,
      rowHeights,
      sheetNames: state.sheets.map((candidate: { name: string }) => candidate.name),
      sheetTabColors: state.sheets.map(
        (candidate: { name: string; tabColor?: string | null }) => ({
          sheetName: candidate.name,
          color: candidate.tabColor ?? null,
        })
      ),
      sheetFreezePanes: state.sheets.map((candidate: any) => ({
        sheetName: candidate.name,
        rows: 0,
        columns: 0,
        ...candidate.freezePanes,
      })),
    };
  },

  // Sheet insertion is a dedicated native command because the backend must
  // allocate the first free SheetN from the canonical live model (and repair
  // any orphan calculation-engine sheet before doing so). Reuse the mock's
  // ordinary ledger command so E2E still exercises the same sheet event,
  // undo stack, and command trace as every other structural operation.
  spreadsheet_add_sheet: async (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    const existing = new Set(
      state.sheets.map((sheet: { name: string }) => sheet.name.toLocaleLowerCase())
    );
    let suffix = 1;
    while (existing.has(`sheet${suffix}`)) suffix += 1;
    const sheetName = `Sheet${suffix}`;
    const apply = await (window as any).__TAURI_INTERNALS__.invoke(
      'spreadsheet_apply_operations',
      {
        request: {
          modelId: request.modelId,
          actor: 'user',
          operations: [{ type: 'add_sheet', name: sheetName, index: request.index }],
          expectedLedgerSeq: request.expectedLedgerSeq,
        },
      }
    );
    return { sheetName, apply };
  },

  // Ctrl/Cmd+Arrow data-edge jump. Same Excel semantics as the backend
  // (storage/spreadsheet_grid.rs edge_jump): run-end when inside a run,
  // else next occupied cell, else foundData:false.
  spreadsheet_grid_data_edge: (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    const sheet = state.sheets[Number(request.sheetIndex ?? 0)] ?? state.sheets[0];
    const row = Number(request.row);
    const col = Number(request.col);
    if (row < 1 || col < 1) throw new Error('row and col are 1-based');
    const direction = String(request.direction);
    const vertical = direction === 'up' || direction === 'down';
    const forward = direction === 'down' || direction === 'right';
    if (!['up', 'down', 'left', 'right'].includes(direction)) {
      throw new Error(`Unknown direction: ${direction}`);
    }
    const line = new Set<number>();
    for (const key of Object.keys(sheet.cells)) {
      const [r, c] = key.split(':').map(Number);
      if (vertical ? c === col : r === row) line.add(vertical ? r : c);
    }
    const from = vertical ? row : col;
    const occupied = [...line].sort((a, b) => a - b);
    const at = (p: number) => line.has(p);
    let target = forward ? from : 1;
    let foundData = false;
    const neighbor = forward ? from + 1 : from - 1;
    if (neighbor >= 1 && at(from) && at(neighbor)) {
      let position = neighbor;
      while (at(forward ? position + 1 : position - 1) && (forward || position - 1 >= 1)) {
        position = forward ? position + 1 : position - 1;
      }
      target = position;
      foundData = true;
    } else {
      const next = forward
        ? occupied.find((p) => p > from)
        : [...occupied].reverse().find((p) => p < from);
      if (next !== undefined) {
        target = next;
        foundData = true;
      }
    }
    return {
      row: vertical ? target : row,
      col: vertical ? col : target,
      foundData,
    };
  },

  // Workbench spreadsheet op ledger. Mutates the same mock sheet state the
  // grid fetch serves from, keeps an in-mock undo/redo stack of cell
  // pre-images, and fires spreadsheet_model:cells_updated after each
  // apply/undo/redo — matching the backend contract in
  // src-tauri/src/spreadsheet/ (one event per batch; refetch:true with
  // empty sheets when a batch changes more than 2000 cells).
  // Like the host, an edit that names any ledger sequence but the current one
  // is refused. A spec that applies edits itself may leave the sequence out.
  // Setting __TAURI_MOCK_SLOW_APPLY_MS__ makes each edit take that long.
  spreadsheet_apply_operations: async (args) => {
    const request = (args as { request: Record<string, unknown> }).request as {
      modelId: string;
      actor: string;
      operations: any[];
      expectedLedgerSeq?: number;
    };
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    const slow = (window as any).__TAURI_MOCK_SLOW_APPLY_MS__ as number | undefined;
    if (slow !== undefined) await new Promise((resolve) => setTimeout(resolve, slow));
    if (request.expectedLedgerSeq !== undefined && request.expectedLedgerSeq !== state.sequence) {
      throw new Error(
        `SPREADSHEET_REVISION_CONFLICT: expected ${request.expectedLedgerSeq}, current ${state.sequence}`
      );
    }
    state.changeBatches = state.changeBatches ?? [];
    const parseRef = (window as any).__TAURI_MOCK_SPREADSHEET_PARSE_REF__;
    const inverse: any[] = [];
    // Internal changed entries also carry `nf` so redo can restore number
    // formats; the EMIT helper strips to the wire shape (st rides, nf does
    // not — the real cells_updated event carries no formats).
    const changed: Array<{
      sheetName: string;
      r: number;
      c: number;
      v: string;
      f?: string;
      st?: Record<string, unknown>;
      nf?: string;
      src?: Record<string, unknown>;
    }> = [];
    let sourceChanged = false;
    const changedWidths: Array<{ sheetName: string; col: number; width: number | null }> = [];
    const changedHeights: Array<{ sheetName: string; row: number; height: number | null }> = [];
    // Column widths and row heights mirror the backend contract minimally:
    // apply mutates the sheet's size map, the event carries the delta, undo
    // restores the pre-image (null = back to default = entry removed).
    const applyWidth = (op: any) => {
      const sheet =
        state.sheets.find((entry: any) => entry.name === op.sheet_name) ?? state.sheets[0];
      const col = Number(op.col);
      const width = Number(op.width);
      if (!Number.isInteger(col) || col < 1) throw new Error('col is 1-based and must be >= 1');
      if (!Number.isFinite(width) || width < 0) throw new Error('width must be non-negative');
      sheet.colWidths = sheet.colWidths ?? {};
      const before = sheet.colWidths[col] ?? null;
      inverse.push({ sheetName: sheet.name, widthCol: col, before });
      sheet.colWidths[col] = width;
      changedWidths.push({ sheetName: sheet.name, col, width });
    };
    const applyHeight = (op: any) => {
      const sheet =
        state.sheets.find((entry: any) => entry.name === op.sheet_name) ?? state.sheets[0];
      const row = Number(op.row);
      const height = Number(op.height);
      if (!Number.isInteger(row) || row < 1) throw new Error('row is 1-based and must be >= 1');
      if (!Number.isFinite(height) || height < 0) throw new Error('height must be non-negative');
      sheet.rowHeights = sheet.rowHeights ?? {};
      const before = sheet.rowHeights[row] ?? null;
      inverse.push({ sheetName: sheet.name, heightRow: row, before });
      // Mirror the engine contract (calc/ironcalc_engine.rs set_row_height):
      // setting exactly the engine default height (IronCalc
      // DEFAULT_ROW_HEIGHT = 28px) clears the custom entry, so the event
      // carries a null delta and the grid falls back to its own default.
      if (height === 28) {
        delete sheet.rowHeights[row];
        changedHeights.push({ sheetName: sheet.name, row, height: null });
      } else {
        sheet.rowHeights[row] = height;
        changedHeights.push({ sheetName: sheet.name, row, height });
      }
    };
    const applyEdit = (
      sheetName: string,
      ref: string,
      value: unknown,
      formula: unknown,
      numberFormat?: unknown
    ) => {
      const pos = parseRef(ref);
      if (!pos) throw new Error(`invalid cell ref "${ref}"`);
      const sheet =
        state.sheets.find((entry: any) => entry.name === sheetName) ?? state.sheets[0];
      const key = `${pos.r}:${pos.c}`;
      // Shallow copy is a safe pre-image: `st` objects are never mutated in
      // place (applyStyles always builds a fresh one).
      const before = sheet.cells[key] ? { ...sheet.cells[key] } : null;
      inverse.push({ sheetName: sheet.name, key, before });
      if (typeof formula === 'string' && formula !== '') {
        sheet.cells[key] = { v: formula, f: formula };
      } else if (value !== undefined && value !== null) {
        sheet.cells[key] = { v: String(value) };
      } else if (before?.st !== undefined || before?.nf !== undefined) {
        // Clearing CONTENT keeps styles and number formats, like the
        // backend: engine cell_clear_contents preserves the cell style,
        // the cell_styles projection row survives, and the event carries
        // v:'' plus the st ride-along — a style-only cell remains.
        sheet.cells[key] = {
          v: '',
          ...(before.st !== undefined ? { st: before.st } : {}),
          ...(before.nf !== undefined ? { nf: before.nf } : {}),
        };
      } else {
        delete sheet.cells[key];
      }
      const after = sheet.cells[key];
      if (after) {
        // Styles and number formats are separate projection state: content
        // edits keep them (matching the backend, where styles change only
        // via set_cell_styles and the engine keeps a cell's format unless
        // the edit carries a directive).
        if (before?.st !== undefined) after.st = before.st;
        if (before?.nf !== undefined) after.nf = before.nf;
        if (numberFormat === 'general') {
          delete after.nf;
        } else if (numberFormat && typeof (numberFormat as any).code === 'string') {
          after.nf = (numberFormat as any).code;
        }
      }
      changed.push({
        sheetName: sheet.name,
        r: pos.r,
        c: pos.c,
        v: after ? after.v : '',
        ...(after?.f !== undefined ? { f: after.f } : {}),
        ...(after?.st !== undefined ? { st: after.st } : {}),
        ...(after?.nf !== undefined ? { nf: after.nf } : {}),
      });
    };
    // set_cell_styles (Track D): each entry sets ONLY the fields present;
    // a present-but-null field clears that aspect. Styling an empty cell
    // creates a style-only cell (v: '') the grid keeps cached. Borders
    // merge EDGE-WISE across entries of one batch (slice-2 contract: an
    // outline is per-edge entries, corners carry two); `border: null` and
    // `edges: 'none'` both clear every edge. Alignment axes are each
    // three-state; `align: null` clears both.
    const applyStyles = (op: any) => {
      const sheet =
        state.sheets.find((entry: any) => entry.name === op.sheet_name) ?? state.sheets[0];
      for (const entry of op.styles ?? []) {
        const pos = parseRef(entry.cell);
        if (!pos) throw new Error(`invalid cell ref "${entry.cell}"`);
        const key = `${pos.r}:${pos.c}`;
        const before = sheet.cells[key] ? { ...sheet.cells[key] } : null;
        inverse.push({ sheetName: sheet.name, key, before });
        const cell = sheet.cells[key] ?? (sheet.cells[key] = { v: '' });
        const st: Record<string, unknown> = { ...(cell.st ?? {}) };
        if ('font_color' in entry) {
          if (entry.font_color === null) delete st.fc;
          else st.fc = entry.font_color;
        }
        if ('bold' in entry) {
          if (entry.bold === null) delete st.b;
          else st.b = entry.bold;
        }
        if ('italic' in entry) {
          if (entry.italic === null) delete st.i;
          else st.i = entry.italic;
        }
        if ('underline' in entry) {
          if (entry.underline === null) delete st.u;
          else st.u = entry.underline;
        }
        if ('fill_color' in entry) {
          if (entry.fill_color === null) delete st.bg;
          else st.bg = entry.fill_color;
        }
        if ('border' in entry) {
          if (entry.border === null || entry.border.edges === 'none') {
            delete st.bd;
          } else {
            // Match validate_border_directive (spreadsheet/apply.rs):
            // `style` is REQUIRED unless edges is 'none' — the backend
            // REJECTS a missing style, so the mock must never paper over
            // it with a default. Only `color` defaults (#000000).
            if (typeof entry.border.style !== 'string') {
              throw new Error(
                `Border directive with edges "${entry.border.edges}" needs a "style": ` +
                  '"thin", "medium", "thick", or "double".'
              );
            }
            // Fresh bd object: pre-images shallow-copy the cell, so the
            // previous st (and its bd) must never be mutated in place.
            const bd: Record<string, unknown> = { ...((st.bd as Record<string, unknown>) ?? {}) };
            const edgeKeys: string[] =
              entry.border.edges === 'all' || entry.border.edges === 'outline'
                ? ['t', 'b', 'l', 'r']
                : [{ top: 't', bottom: 'b', left: 'l', right: 'r' }[
                    entry.border.edges as 'top' | 'bottom' | 'left' | 'right'
                  ]];
            for (const edgeKey of edgeKeys) {
              bd[edgeKey] = {
                s: entry.border.style,
                c: entry.border.color ?? '#000000',
              };
            }
            st.bd = bd;
          }
        }
        if ('align' in entry) {
          if (entry.align === null) {
            delete st.al;
          } else {
            const al: Record<string, unknown> = { ...((st.al as Record<string, unknown>) ?? {}) };
            if ('h' in entry.align) {
              if (entry.align.h === null) delete al.h;
              else al.h = entry.align.h;
            }
            if ('v' in entry.align) {
              if (entry.align.v === null) delete al.v;
              else al.v = entry.align.v;
            }
            if (Object.keys(al).length > 0) st.al = al;
            else delete st.al;
          }
        }
        if (Object.keys(st).length > 0) cell.st = st;
        else delete cell.st;
        // Clearing the last style of an empty cell removes it entirely —
        // no content, no styles, nothing left to project.
        if (cell.v === '' && cell.f === undefined && cell.st === undefined) {
          delete sheet.cells[key];
        }
        changed.push({
          sheetName: sheet.name,
          r: pos.r,
          c: pos.c,
          v: cell.v,
          ...(cell.f !== undefined ? { f: cell.f } : {}),
          ...(cell.st !== undefined ? { st: cell.st } : {}),
          ...(cell.nf !== undefined ? { nf: cell.nf } : {}),
        });
      }
    };
    // Structural row/col edit: remap every cell key across the shift and
    // rewrite A1-style refs inside formulas the way the engine does (refs
    // into a deleted band become #REF!). Undo/redo ride the same per-key
    // pre-image stack as cell edits: every key that differs contributes an
    // inverse entry plus a changed cell for the repaint event.
    const applyStructural = (op: any) => {
      const sheet =
        state.sheets.find((entry: any) => entry.name === op.sheet_name) ?? state.sheets[0];
      const vertical = op.type === 'insert_rows' || op.type === 'delete_rows';
      const removing = op.type === 'delete_rows' || op.type === 'delete_cols';
      const start = Number(vertical ? op.row : op.col);
      const count = Number(op.count);
      if (!Number.isInteger(start) || start < 1) throw new Error('row/col is 1-based and must be >= 1');
      if (!Number.isInteger(count) || count < 1) throw new Error('count must be >= 1');
      const mapIndex = (index: number): number | null => {
        if (removing) {
          if (index >= start && index < start + count) return null;
          return index >= start + count ? index - count : index;
        }
        return index >= start ? index + count : index;
      };
      const colNumber = (letters: string) => {
        let value = 0;
        for (const letter of letters.toUpperCase()) value = value * 26 + (letter.charCodeAt(0) - 64);
        return value;
      };
      const colLabel = (num: number) => {
        let label = '';
        let n = num;
        while (n > 0) {
          label = String.fromCharCode(65 + ((n - 1) % 26)) + label;
          n = Math.floor((n - 1) / 26);
        }
        return label;
      };
      const rewriteFormula = (formula: string) =>
        formula.replace(/(\$?)([A-Za-z]+)(\$?)(\d+)/g, (_ref, dollarCol, letters, dollarRow, digits) => {
          const mapped = mapIndex(vertical ? Number(digits) : colNumber(letters));
          if (mapped === null) return '#REF!';
          return vertical
            ? `${dollarCol}${letters}${dollarRow}${mapped}`
            : `${dollarCol}${colLabel(mapped)}${dollarRow}${digits}`;
        });
      const before = sheet.cells as Record<string, any>;
      const after: Record<string, any> = {};
      for (const [key, existing] of Object.entries(before)) {
        const [r, c] = key.split(':').map(Number);
        const mapped = mapIndex(vertical ? r : c);
        if (mapped === null) continue;
        const cell = { ...(existing as any) };
        if (typeof cell.f === 'string') {
          const rewritten = rewriteFormula(cell.f);
          if (cell.v === cell.f) cell.v = rewritten; // the mock displays formulas verbatim
          cell.f = rewritten;
        }
        after[vertical ? `${mapped}:${c}` : `${r}:${mapped}`] = cell;
      }
      const keys = new Set([...Object.keys(before), ...Object.keys(after)]);
      for (const key of keys) {
        const prev = before[key];
        const next = after[key];
        if (JSON.stringify(prev ?? null) === JSON.stringify(next ?? null)) continue;
        inverse.push({ sheetName: sheet.name, key, before: prev ? { ...prev } : null });
        const [r, c] = key.split(':').map(Number);
        changed.push({
          sheetName: sheet.name,
          r,
          c,
          v: next ? next.v : '',
          ...(next?.f !== undefined ? { f: next.f } : {}),
          ...(next?.st !== undefined ? { st: next.st } : {}),
          ...(next?.nf !== undefined ? { nf: next.nf } : {}),
        });
      }
      sheet.cells = after;
    };
    // Sheet-list events are authoritative for the tab strip. Keep the mock
    // honest for user-created blank sheets and preserve whole-list snapshots
    // so the existing undo/redo handlers can restore sheet structure.
    let sheetsChanged = false;
    let sheetsBefore: unknown = null;
    const applySheetOp = (op: any) => {
      if (!sheetsChanged) sheetsBefore = JSON.parse(JSON.stringify(state.sheets));
      if (op.type === 'add_sheet') {
        const name = String(op.name ?? '').trim();
        if (!name) throw new Error('Sheet name is required.');
        if (state.sheets.some((sheet: any) => sheet.name.toLowerCase() === name.toLowerCase())) {
          throw new Error(`Sheet '${name}' already exists.`);
        }
        sheetsChanged = true;
        const requestedIndex = Number(op.index);
        const position = Number.isInteger(requestedIndex)
          ? Math.max(0, Math.min(state.sheets.length, requestedIndex))
          : state.sheets.length;
        state.sheets.splice(position, 0, {
          name,
          cells: {},
          colWidths: {},
          rowHeights: {},
        });
        return;
      }
      if (op.type === 'rename_sheet') {
        const previousName = String(op.old ?? '');
        const name = String(op.new ?? '').trim();
        const sheet = state.sheets.find((entry: any) => entry.name === previousName);
        if (!sheet) throw new Error(`Sheet '${previousName}' does not exist.`);
        if (!name) throw new Error('Sheet name is required.');
        if (
          state.sheets.some(
            (entry: any) =>
              entry !== sheet && entry.name.toLowerCase() === name.toLowerCase()
          )
        ) {
          throw new Error(`Sheet '${name}' already exists.`);
        }
        sheetsChanged = true;
        sheet.name = name;
        return;
      }
      if (op.type === 'delete_sheet') {
        if (state.sheets.length <= 1) throw new Error('A workbook must contain at least one sheet.');
        const index = state.sheets.findIndex((entry: any) => entry.name === op.name);
        if (index < 0) throw new Error(`Sheet '${op.name}' does not exist.`);
        sheetsChanged = true;
        state.sheets.splice(index, 1);
        return;
      }
      if (op.type === 'move_sheet') {
        const index = state.sheets.findIndex((entry: any) => entry.name === op.name);
        if (index < 0) throw new Error(`Sheet '${op.name}' does not exist.`);
        sheetsChanged = true;
        const [sheet] = state.sheets.splice(index, 1);
        const target = Math.max(0, Math.min(state.sheets.length, Number(op.index)));
        state.sheets.splice(target, 0, sheet);
        return;
      }
      if (op.type === 'copy_sheet') {
        const source = state.sheets.find((entry: any) => entry.name === op.source);
        const name = String(op.name ?? '').trim();
        if (!source) throw new Error(`Sheet '${op.source}' does not exist.`);
        if (state.sheets.some((entry: any) => entry.name.toLowerCase() === name.toLowerCase())) {
          throw new Error(`Sheet '${name}' already exists.`);
        }
        sheetsChanged = true;
        const copy = JSON.parse(JSON.stringify(source));
        copy.name = name;
        const target = Math.max(0, Math.min(state.sheets.length, Number(op.index)));
        state.sheets.splice(target, 0, copy);
        return;
      }
      if (op.type === 'set_sheet_tab_color') {
        const sheet = state.sheets.find((entry: any) => entry.name === op.name);
        if (!sheet) throw new Error(`Sheet '${op.name}' does not exist.`);
        sheetsChanged = true;
        sheet.tabColor = op.color ?? null;
      }
      if (op.type === 'set_freeze_panes') {
        const sheet = state.sheets.find((entry: any) => entry.name === op.sheet_name);
        if (!sheet) throw new Error(`Sheet '${op.sheet_name}' does not exist.`);
        sheetsChanged = true;
        sheet.freezePanes = { rows: op.rows, columns: op.columns };
      }
    };
    // Chart ops mutate the mock chart list; a touched batch snapshots the
    // list before/after (whole-list restore on undo/redo — inverse ops are
    // a backend concern) and rides the full post-batch list on the event,
    // matching the backend's `charts` contract.
    let chartsChanged = false;
    let chartsBefore: unknown = null;
    const applyChartOp = (op: any) => {
      if (!chartsChanged) chartsBefore = JSON.parse(JSON.stringify(state.charts ?? []));
      chartsChanged = true;
      const charts = state.charts as Array<Record<string, any>>;
      if (op.type === 'add_chart') {
        state.chartCounter = (state.chartCounter ?? 0) + 1;
        charts.push({
          id: op.chart_id ?? `chart-${state.chartCounter}`,
          sheetName: op.sheet_name,
          anchorCell: op.anchor_cell,
          widthPx: op.width ?? 480,
          heightPx: op.height ?? 300,
          spec: op.spec,
          createdAt: '2026-01-01T00:00:00Z',
          updatedAt: '2026-01-01T00:00:00Z',
        });
        return;
      }
      const index = charts.findIndex((chart) => chart.id === op.chart_id);
      if (index < 0) throw new Error(`unknown chart_id "${op.chart_id}"`);
      if (op.type === 'delete_chart') {
        charts.splice(index, 1);
        return;
      }
      const chart = charts[index];
      if (op.sheet_name !== undefined) chart.sheetName = op.sheet_name;
      if (op.anchor_cell !== undefined) chart.anchorCell = op.anchor_cell;
      if (op.width !== undefined) chart.widthPx = op.width;
      if (op.height !== undefined) chart.heightPx = op.height;
      if (op.spec !== undefined) chart.spec = op.spec; // whole-spec replacement
      chart.updatedAt = '2026-01-01T00:00:01Z';
    };
    const applySource = (op: any) => {
      const sheet = state.sheets.find((entry: any) => entry.name === op.sheet) ?? state.sheets[0];
      const parsed = parseRef(op.cell);
      if (!parsed) throw new Error(`invalid cell ref "${op.cell}"`);
      const key = `${parsed.r}:${parsed.c}`;
      const before = sheet.cells[key] ? { ...sheet.cells[key] } : null;
      inverse.push({ sheetName: sheet.name, key, before });
      if (!sheet.cells[key]) return;
      sheet.cells[key] = {
        ...sheet.cells[key],
        src: {
          id: `source-${state.sequence + 1}-${parsed.r}-${parsed.c}`,
          title: op.title,
          retrievedAt: '2026-01-01T00:00:01Z',
          ...(op.uri ? { uri: op.uri } : {}),
          ...(op.source_type ? { sourceType: op.source_type } : {}),
          ...(op.anchor ? { anchor: op.anchor } : {}),
          ...(op.excerpt ? { excerpt: op.excerpt } : {}),
        },
      };
      sourceChanged = true;
      changed.push({ sheetName: sheet.name, r: parsed.r, c: parsed.c, ...sheet.cells[key] });
    };
    const removeSource = (op: any) => {
      const sheet = state.sheets.find((entry: any) => entry.name === op.sheet) ?? state.sheets[0];
      const parsed = parseRef(op.cell);
      if (!parsed) throw new Error(`invalid cell ref "${op.cell}"`);
      const key = `${parsed.r}:${parsed.c}`;
      const before = sheet.cells[key] ? { ...sheet.cells[key] } : null;
      inverse.push({ sheetName: sheet.name, key, before });
      if (!sheet.cells[key]?.src) throw new Error(`No source is attached to ${op.sheet}!${op.cell}.`);
      const withoutSource = { ...sheet.cells[key] };
      delete withoutSource.src;
      sheet.cells[key] = withoutSource;
      sourceChanged = true;
      changed.push({ sheetName: sheet.name, r: parsed.r, c: parsed.c, ...sheet.cells[key] });
    };
    for (const op of request.operations ?? []) {
      // Sheet-management/annotation ops are recorded in __TAURI_MOCK_CALLS__
      // but only cell, structural, and chart edits mutate the mock grid.
      if (op.type === 'set_cells') {
        for (const edit of op.cells ?? [])
          applyEdit(op.sheet_name, edit.cell_ref, edit.value, edit.formula, edit.number_format);
      } else if (op.type === 'set_cell') {
        applyEdit(op.sheet, op.cell, op.value, op.formula);
      } else if (op.type === 'set_cell_styles') {
        applyStyles(op);
      } else if (
        op.type === 'insert_rows' ||
        op.type === 'delete_rows' ||
        op.type === 'insert_cols' ||
        op.type === 'delete_cols'
      ) {
        applyStructural(op);
      } else if (op.type === 'set_column_width') {
        applyWidth(op);
      } else if (op.type === 'set_row_height') {
        applyHeight(op);
      } else if (
        op.type === 'add_sheet' ||
        op.type === 'rename_sheet' ||
        op.type === 'delete_sheet' ||
        op.type === 'move_sheet' ||
        op.type === 'copy_sheet' ||
        op.type === 'set_sheet_tab_color' ||
        op.type === 'set_freeze_panes'
      ) {
        applySheetOp(op);
      } else if (op.type === 'add_chart' || op.type === 'update_chart' || op.type === 'delete_chart') {
        applyChartOp(op);
      } else if (op.type === 'attach_source') {
        applySource(op);
      } else if (op.type === 'remove_source') {
        removeSource(op);
      }
    }
    state.sequence += 1;
    state.undoStack.push({
      sequence: state.sequence,
      snapshotId: `mock-snapshot-${state.sequence}`,
      actor: request.actor,
      operations: JSON.parse(JSON.stringify(request.operations ?? [])),
      inverse,
      changed,
      changedWidths,
      changedHeights,
      sourceChanged,
      ...(chartsChanged
        ? { chartsBefore, chartsAfter: JSON.parse(JSON.stringify(state.charts ?? [])) }
        : {}),
      ...(sheetsChanged
        ? { sheetsBefore, sheetsAfter: JSON.parse(JSON.stringify(state.sheets ?? [])) }
        : {}),
    });
    state.changeBatches.push({
      sequence: state.sequence,
      snapshotId: `mock-snapshot-${state.sequence}`,
      actor: request.actor,
      createdAt: new Date().toISOString(),
      operations: JSON.parse(JSON.stringify(request.operations ?? [])),
      active: true,
      canRevert: true,
    });
    for (const batch of state.changeBatches) {
      batch.canRevert = batch.sequence === state.sequence && batch.active;
    }
    state.redoStack = [];
    // Charts ride along as a CLONE, like a real event payload — the live
    // array's identity must never reach React state (see charts_list).
    (window as any).__TAURI_MOCK_SPREADSHEET_EMIT__(request.modelId, request.actor, state.sequence, changed, changedWidths, changedHeights, chartsChanged ? JSON.parse(JSON.stringify(state.charts)) : null, sourceChanged);
    return {
      sequence: state.sequence,
      snapshotId: `mock-snapshot-${state.sequence}`,
      changedCells: changed.length,
      sheetNames: state.sheets.map((sheet: any) => sheet.name),
      sheetTabColors: state.sheets.map((sheet: any) => ({
        sheetName: sheet.name,
        color: sheet.tabColor ?? null,
      })),
      sheetFreezePanes: state.sheets.map((sheet: any) => ({
        sheetName: sheet.name,
        rows: 0,
        columns: 0,
        ...sheet.freezePanes,
      })),
    };
  },
  spreadsheet_undo: (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    const entry = state.undoStack.pop();
    if (!entry) throw new Error('Nothing to undo');
    const changed: Array<{
      sheetName: string;
      r: number;
      c: number;
      v: string;
      f?: string;
      st?: Record<string, unknown>;
      nf?: string;
      src?: Record<string, unknown>;
    }> = [];
    const changedWidths: Array<{ sheetName: string; col: number; width: number | null }> = [];
    const changedHeights: Array<{ sheetName: string; row: number; height: number | null }> = [];
    for (const item of [...entry.inverse].reverse()) {
      const sheet =
        state.sheets.find((candidate: any) => candidate.name === item.sheetName) ?? state.sheets[0];
      if (item.widthCol !== undefined) {
        sheet.colWidths = sheet.colWidths ?? {};
        if (item.before === null) delete sheet.colWidths[item.widthCol];
        else sheet.colWidths[item.widthCol] = item.before;
        changedWidths.push({ sheetName: sheet.name, col: item.widthCol, width: item.before });
        continue;
      }
      if (item.heightRow !== undefined) {
        sheet.rowHeights = sheet.rowHeights ?? {};
        if (item.before === null) delete sheet.rowHeights[item.heightRow];
        else sheet.rowHeights[item.heightRow] = item.before;
        changedHeights.push({ sheetName: sheet.name, row: item.heightRow, height: item.before });
        continue;
      }
      if (item.before) sheet.cells[item.key] = { ...item.before };
      else delete sheet.cells[item.key];
      const [r, c] = item.key.split(':').map(Number);
      const after = sheet.cells[item.key];
      changed.push({
        sheetName: sheet.name,
        r,
        c,
        v: after ? after.v : '',
        ...(after?.f !== undefined ? { f: after.f } : {}),
        ...(after?.st !== undefined ? { st: after.st } : {}),
        ...(after?.nf !== undefined ? { nf: after.nf } : {}),
        ...(after?.src !== undefined ? { src: after.src } : {}),
      });
    }
    if (entry.sheetsBefore !== undefined) {
      state.sheets = JSON.parse(JSON.stringify(entry.sheetsBefore));
    }
    // Chart batches restore the pre-batch snapshot (whole-list) and ride
    // it on the event, like a real backend chart undo.
    let charts: unknown = null;
    if (entry.chartsBefore !== undefined) {
      state.charts = JSON.parse(JSON.stringify(entry.chartsBefore));
      charts = JSON.parse(JSON.stringify(entry.chartsBefore));
    }
    state.redoStack.push(entry);
    state.sequence += 1;
    const reverted = state.changeBatches.find((batch: any) => batch.sequence === entry.sequence);
    if (reverted) reverted.active = false;
    const latestActive = [...state.changeBatches].reverse().find((batch: any) => batch.active);
    for (const batch of state.changeBatches) batch.canRevert = batch === latestActive;
    (window as any).__TAURI_MOCK_SPREADSHEET_EMIT__(request.modelId, 'user', state.sequence, changed, changedWidths, changedHeights, charts, Boolean(entry.sourceChanged));
    return {
      sequence: state.sequence,
      snapshotId: `mock-snapshot-${state.sequence}`,
      changedCells: changed.length,
      sheetNames: state.sheets.map((sheet: any) => sheet.name),
      sheetTabColors: state.sheets.map((sheet: any) => ({
        sheetName: sheet.name,
        color: sheet.tabColor ?? null,
      })),
      sheetFreezePanes: state.sheets.map((sheet: any) => ({
        sheetName: sheet.name,
        rows: 0,
        columns: 0,
        ...sheet.freezePanes,
      })),
    };
  },
  spreadsheet_redo: (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    const entry = state.redoStack.pop();
    if (!entry) throw new Error('Nothing to redo');
    if (entry.sheetsAfter !== undefined) {
      state.sheets = JSON.parse(JSON.stringify(entry.sheetsAfter));
    }
    for (const cell of entry.changed) {
      const sheet =
        state.sheets.find((candidate: any) => candidate.name === cell.sheetName) ?? state.sheets[0];
      const key = `${cell.r}:${cell.c}`;
      // A cell is gone only when content AND styles are empty — a
      // style-only cell (v: '' with st) must survive redo.
      if (cell.v === '' && cell.f === undefined && cell.st === undefined) delete sheet.cells[key];
      else
        sheet.cells[key] = {
          v: cell.v,
          ...(cell.f !== undefined ? { f: cell.f } : {}),
          ...(cell.st !== undefined ? { st: cell.st } : {}),
          ...(cell.nf !== undefined ? { nf: cell.nf } : {}),
          ...(cell.src !== undefined ? { src: cell.src } : {}),
        };
    }
    for (const width of entry.changedWidths ?? []) {
      const sheet =
        state.sheets.find((candidate: any) => candidate.name === width.sheetName) ??
        state.sheets[0];
      sheet.colWidths = sheet.colWidths ?? {};
      if (width.width === null) delete sheet.colWidths[width.col];
      else sheet.colWidths[width.col] = width.width;
    }
    for (const height of entry.changedHeights ?? []) {
      const sheet =
        state.sheets.find((candidate: any) => candidate.name === height.sheetName) ??
        state.sheets[0];
      sheet.rowHeights = sheet.rowHeights ?? {};
      if (height.height === null) delete sheet.rowHeights[height.row];
      else sheet.rowHeights[height.row] = height.height;
    }
    // Chart batches restore the post-batch snapshot, mirroring undo.
    let charts: unknown = null;
    if (entry.chartsAfter !== undefined) {
      state.charts = JSON.parse(JSON.stringify(entry.chartsAfter));
      charts = JSON.parse(JSON.stringify(entry.chartsAfter));
    }
    state.undoStack.push(entry);
    state.sequence += 1;
    const restored = state.changeBatches.find((batch: any) => batch.sequence === entry.sequence);
    if (restored) restored.active = true;
    const latestActive = [...state.changeBatches].reverse().find((batch: any) => batch.active);
    for (const batch of state.changeBatches) batch.canRevert = batch === latestActive;
    (window as any).__TAURI_MOCK_SPREADSHEET_EMIT__(request.modelId, 'user', state.sequence, entry.changed, entry.changedWidths ?? [], entry.changedHeights ?? [], charts, Boolean(entry.sourceChanged));
    return {
      sequence: state.sequence,
      snapshotId: `mock-snapshot-${state.sequence}`,
      changedCells: entry.changed.length,
      sheetNames: state.sheets.map((sheet: any) => sheet.name),
      sheetTabColors: state.sheets.map((sheet: any) => ({
        sheetName: sheet.name,
        color: sheet.tabColor ?? null,
      })),
      sheetFreezePanes: state.sheets.map((sheet: any) => ({
        sheetName: sheet.name,
        rows: 0,
        columns: 0,
        ...sheet.freezePanes,
      })),
    };
  },
  spreadsheet_can_undo: () => {
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    return { undo: state.undoStack.length > 0, redo: state.redoStack.length > 0 };
  },
  spreadsheet_change_batches_list: () => {
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    return JSON.parse(JSON.stringify(state.changeBatches ?? []));
  },
  spreadsheet_revert_batch: (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    return (window as any).__TAURI_INTERNALS__.invoke('spreadsheet_undo', {
      request: { modelId: request.modelId },
    });
  },
  // Session warm-up (hydration reconcile). The mock's sheet state is
  // already calculation truth, so warming never yields a reconcile event.
  spreadsheet_session_warm: () => null,

  // Charts (Track E): the full chart list across all sheets, camelCase —
  // the same shape as the cells_updated `charts` ride-along. Cloned like
  // every real IPC response: handing out the live array would let React
  // state share identity with mock state and skip re-renders on mutation.
  spreadsheet_charts_list: () => {
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    return JSON.parse(JSON.stringify(state.charts ?? []));
  },

  // Workbench code panel (Track M v0). The SQL handler serves a deterministic
  // slice of the seeded mock sheet (column A, rows 1-3) so specs can assert
  // real values without duplicating the backend's DuckDB engine; the script
  // handler returns a canned result — specs assert the request contract
  // (modelId, sheetName, code), not Python behavior.
  spreadsheet_sql_run: (args) => {
    const result = (() => {
    const request = (args as { request: Record<string, unknown> }).request;
    const state = (window as any).__TAURI_MOCK_SPREADSHEET_STATE__();
    // The number-format cycle's raw-content read (lib/numberFormatCycle.ts
    // formatCycleQuery): answer from the LIVE sheet state so repeated
    // presses derive the position from the format the previous press wrote,
    // exactly like the backend projection.
    const cycle =
      /FROM cells WHERE sheet_name = '((?:[^']|'')*)' AND row_index BETWEEN (\d+) AND (\d+) AND column_index BETWEEN (\d+) AND (\d+)/.exec(
        String(request.sql ?? '')
      );
    if (cycle) {
      const sheetName = cycle[1].replace(/''/g, "'");
      const sheet =
        state.sheets.find((entry: any) => entry.name === sheetName) ?? state.sheets[0];
      const rowStart = Number(cycle[2]);
      const rowEnd = Number(cycle[3]);
      const colStart = Number(cycle[4]);
      const colEnd = Number(cycle[5]);
      const colLabel = (num: number) => {
        let label = '';
        let n = num;
        while (n > 0) {
          label = String.fromCharCode(65 + ((n - 1) % 26)) + label;
          n = Math.floor((n - 1) / 26);
        }
        return label;
      };
      const entries = (Object.entries(sheet.cells) as Array<[string, any]>)
        .map(([key, cell]) => {
          const [r, c] = key.split(':').map(Number);
          return { r, c, cell };
        })
        .filter(({ r, c }) => r >= rowStart && r <= rowEnd && c >= colStart && c <= colEnd)
        .sort((left, right) => left.r - right.r || left.c - right.c);
      const rows = entries.map(({ r, c, cell }) => {
        // value_json mirrors the backend: the typed raw as JSON text —
        // numbers for plain-number displays, quoted strings for text,
        // null for formula cells (edits resend the formula instead).
        const valueType = cell.t ?? (/^-?\d+(\.\d+)?$/.test(String(cell.v).trim()) ? 'n' : 's');
        const valueJson =
          cell.f !== undefined
            ? null
            : valueType === 'n'
              ? JSON.stringify(Number(cell.v))
              : valueType === 'b'
                ? JSON.stringify(String(cell.v).toUpperCase() === 'TRUE')
                : JSON.stringify(cell.v);
        return [`${colLabel(c)}${r}`, valueJson, cell.f ?? null, cell.nf ?? null, valueType];
      });
      return {
        modelId: request.modelId,
        columns: ['cell_ref', 'value_json', 'formula', 'number_format', 'value_type'],
        rows,
        rowCount: rows.length,
        truncated: false,
        executionMs: 0.42,
      };
    }
    // Any other SQL: the code panel's canned column-A slice.
    const sheet = state.sheets[0];
    const rows: Array<[string, string]> = [];
    for (let r = 1; r <= 3; r += 1) {
      const cell = sheet.cells[`${r}:1`];
      rows.push([`A${r}`, cell ? cell.v : '']);
    }
    return {
      modelId: request.modelId,
      columns: ['cell_ref', 'display_value'],
      rows,
      rowCount: rows.length,
      truncated: false,
      executionMs: 1.25,
    };

    })();
    const state = (window as unknown as { __TAURI_MOCK_SPREADSHEET_STATE__: () => { sequence: number } }).__TAURI_MOCK_SPREADSHEET_STATE__();
    return { ...result, snapshotId: `mock-snapshot-${state.sequence}`, ledgerSeq: state.sequence };
  },
  // Unsaved = edits after the last write of that file (or after opening it).
  spreadsheet_save_state: ({ request }) => {
    const { path } = request as { path?: string | null };
    const saved = (window as any).__TAURI_MOCK_SAVED_SEQUENCES__?.[path ?? ''] ?? 0;
    return { unsaved: (window as any).__TAURI_MOCK_SPREADSHEET_STATE__().sequence > saved };
  },
  // The checks pill reads a typed command now. It used to send a four-table
  // SQL join from the React component, which put the DuckDB schema in the
  // frontend; this mock emulated that join. One seeded check, anchored on
  // Sheet2 so the cross-sheet jump path stays exercisable end to end.
  spreadsheet_checks_list: () => [
    {
      assertionId: 'assert_tie',
      label: 'Tie check',
      formula: '=1=1',
      status: 'pass',
      message: "Assertion 'Tie check' passed",
      tolerance: null,
      sheetName: 'Sheet2',
      cellRef: 'C7',
    },
  ],
  spreadsheet_script_run: (args) => {
    const request = (args as { request: Record<string, unknown> }).request;
    return {
      stdout: `mock script output for ${request.modelId}`,
      error: null,
      editCount: 2,
      applied: true,
      sequence: 99,
      changedCells: 2,
    };
  },

  // Project memory.
  project_memory_recent_tasks: () => [],

  // Run history + tracing.

  // App version (used by status bar).
  // Tauri's getVersion() goes through @tauri-apps/api which uses
  // __TAURI_INTERNALS__.invoke too; if it routes through here we just
  // return a deterministic dev value.
  plugin_app_get_version: () => '1.0.0-test',
  'plugin:window|start_dragging': () => null,
  'plugin:window|toggle_maximize': () => null,
  'plugin:window|minimize': () => null,
  'plugin:window|maximize': () => null,
  'plugin:window|unmaximize': () => null,
  'plugin:window|close': () => null,
  'plugin:window|is_maximized': () => false,
};

/**
 * Install the mock on a fresh page. Call from `beforeEach`. The mock
 * is injected via `addInitScript` so it's present before any
 * application code runs.
 */
export async function installTauriMock(page: Page, opts: TauriMockOptions = {}): Promise<void> {
  const handlers = { ...DEFAULT_HANDLERS, ...(opts.defaults ?? {}) };
  if (opts.observeCall) await page.exposeFunction('__observeTauriMockCall', opts.observeCall);
  await page.addInitScript(({ serializedHandlers, observeCalls }) => {
    const calls: Array<{ cmd: string; args: Record<string, unknown> }> = [];
    type Handler = (args: Record<string, unknown>) => unknown;
    const handlerMap = new Map<string, Handler>();
    const callbacks = new Map<number, (...args: unknown[]) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    // @tauri-apps/api's unlisten removes its JS callback through this hook
    // before invoking the host. Without it, StrictMode cleanup throws and
    // every event is delivered to both the old and current mounted
    // subscriptions. src/lib/tauriEventMock.test.ts reads the installed
    // library and this file, so a changed hook fails there, not here.
    (window as any).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: (event: string, eventId: number) => {
        const listener = listeners.get(eventId);
        if (listener?.event !== event) return;
        callbacks.delete(listener.handler);
        listeners.delete(eventId);
      },
    };
    let nextCallbackId = 1;
    let nextListenerId = 1;

    (window as any).__TAURI_MOCK_CONVERSATION_STATE__ = () => {
      const existing = (window as any).__TAURI_MOCK_CONVERSATION__;
      if (existing) return existing;
      const created = {
        sequence: 1,
        threads: {},
        messages: {},
        runs: {},
        outputs: {},
        sources: {},
        citations: {},
        events: {},
        artifactVersions: [],
      };
      (window as any).__TAURI_MOCK_CONVERSATION__ = created;
      return created;
    };
    (window as any).__TAURI_MOCK_LIST_THREADS__ = (projectId: string | null, mode: string | null) => {
      const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
      return Object.values(state.threads)
        .filter((thread: any) => !thread.archivedAt && (thread.projectId ?? null) === projectId)
        .filter((thread: any) => mode === null || thread.mode === mode)
        .sort((left: any, right: any) => left.sortOrder - right.sortOrder || right.updatedAt.localeCompare(left.updatedAt));
    };
    // The GlassPDF mock host (see glass_pdf_open): pdf_id -> path, path ->
    // the revision a verified apply wrote there, the working versions an
    // apply forked, paths an apply found changed, the write count, and each
    // working version's undo history.
    (window as MockPdfWindow).__TAURI_MOCK_PDF_HOST__ = {
      handles: {},
      revisions: {},
      forked: [],
      changed: [],
      writes: 0,
      histories: {},
    };
    // The GlassDocx mock host (see glass_docx_apply): the revision a save
    // left at a path, the working versions it forked, and the write count.
    const docxRevisions: MockDocxHost['revisions'] = {};
    (window as MockDocxWindow).__TAURI_MOCK_DOCX_HOST__ = {
      revisions: docxRevisions,
      forked: [],
      writes: 0,
      revisionOf: (path) => docxRevisions[path] ?? { byte_size: 2309, modified_millis: 1, content_hash: 'mock-docx-hash' },
    };
    // Records one saved-file version the way record_file_version does. The
    // record carries every serde field of the Rust ArtifactVersionRecord
    // (the ARTIFACT VERSION MOCK LOCK in tests/contract_locks.rs reads both).
    (window as any).__TAURI_MOCK_RECORD_ARTIFACT_VERSION__ = (fields: {
      taskId: string;
      path: string;
      sessionId?: string | null;
      projectId?: string | null;
    }) => {
      const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
      const fileName = fields.path.split('/').pop() ?? fields.path;
      const artifactType = (fileName.split('.').pop() ?? 'file').toLowerCase();
      const record = {
        id: (window as any).__TAURI_MOCK_ID__('artifact-version'),
        projectId: fields.projectId ?? null,
        sessionId: fields.sessionId ?? null,
        taskId: fields.taskId,
        surface: 'workroom',
        artifactType,
        versionType: 'auto',
        title: fileName,
        path: fields.path,
        sourcePath: null,
        versionNumber: 1,
        fileSize: 2048,
        contentHash: 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855',
        previewText: `${artifactType.toUpperCase()} file saved at ${fields.path}`,
        thumbnailPath: null,
        metadataJson: '{}',
        createdAt: Math.floor(Date.now() / 1000),
      };
      state.artifactVersions.push(record);
      return record;
    };
    (window as any).__TAURI_MOCK_ID__ = (prefix: string) => {
      const state = (window as any).__TAURI_MOCK_CONVERSATION_STATE__();
      const next = state.sequence;
      state.sequence += 1;
      return `${prefix}_${next}`;
    };

    // Workbench spreadsheet mock state: a deterministic 60x12 sheet the
    // grid-fetch handler serves from and the apply/undo/redo handlers
    // mutate. Cell (r, c) seeds to String(r * 100 + c) — A1 is "101",
    // B3 is "302" — so specs can assert seeded values without fixtures.
    (window as any).__TAURI_MOCK_SPREADSHEET_STATE__ = () => {
      const existing = (window as any).__TAURI_MOCK_SPREADSHEET__;
      if (existing) return existing;
      // Cells may also carry `nf` (number-format code) and `st` (Track D
      // styles: fc/b/bg plus bd borders and al alignment) once ops set
      // them; the seed leaves both absent.
      const cells: Record<string, { v: string; f?: string; nf?: string; st?: Record<string, unknown>; src?: Record<string, unknown> }> =
        {};
      for (let r = 1; r <= 60; r += 1) {
        for (let c = 1; c <= 12; c += 1) {
          cells[`${r}:${c}`] = { v: String(r * 100 + c) };
        }
      }
      const created = {
        sequence: 0,
        sheets: [
          {
            name: 'Sheet1',
            cells,
            colWidths: {} as Record<number, number>,
            rowHeights: {} as Record<number, number>,
            // A spec whose workbook was imported with frozen panes sets this
            // to the same rows and columns: the host reports them as well.
            freezePanes: (window as any).__TAURI_MOCK_FREEZE_PANES__ as
              | { rows: number; columns: number }
              | undefined,
          },
        ],
        // Chart state (camelCase, the spreadsheet_charts_list shape).
        // Chart batches undo/redo by whole-list snapshot (chartsBefore/
        // chartsAfter on the undo entry) — exact inverse ops stay a
        // backend concern.
        charts: [] as Array<Record<string, unknown>>,
        chartCounter: 0,
        undoStack: [] as unknown[],
        redoStack: [] as unknown[],
        changeBatches: [] as Array<Record<string, any>>,
      };
      (window as any).__TAURI_MOCK_SPREADSHEET__ = created;
      return created;
    };
    // "B3" -> { r: 3, c: 2 } (1-based), null when unparseable.
    (window as any).__TAURI_MOCK_SPREADSHEET_PARSE_REF__ = (ref: unknown) => {
      const match = /^([A-Za-z]+)(\d+)$/.exec(String(ref ?? '').trim());
      if (!match) return null;
      let c = 0;
      for (const letter of match[1].toUpperCase()) c = c * 26 + (letter.charCodeAt(0) - 64);
      return { r: Number(match[2]), c };
    };
    // Fires spreadsheet_model:cells_updated just before the invoke
    // resolves, naming the new snapshot, as the host does: the grid moves on
    // to it, so an edit after an undo or an inserted row is not refused.
    // Grouped by sheet — the same shape and refetch bound
    // (> 2000 cells => refetch:true, sheets empty) as the backend event.
    // `charts` is the full post-batch chart list, riding along ONLY when a
    // batch touched charts (the backend contract: absent = unchanged).
    (window as any).__TAURI_MOCK_SPREADSHEET_EMIT__ = (
      modelId: unknown,
      actor: unknown,
      sequence: number,
      changed: Array<{
        sheetName: string;
        r: number;
        c: number;
        v: string;
        f?: string;
        st?: Record<string, unknown>;
        nf?: string;
      }>,
      changedWidths: Array<{ sheetName: string; col: number; width: number | null }> = [],
      changedHeights: Array<{ sheetName: string; row: number; height: number | null }> = [],
      charts: Array<Record<string, unknown>> | null = null,
      forceRefetch = false
    ) => {
      const refetch = forceRefetch || changed.length > 2000;
      const bySheet = new Map<
        string,
        Array<{ r: number; c: number; v: string; f?: string; st?: Record<string, unknown> }>
      >();
      for (const cell of changed) {
        let list = bySheet.get(cell.sheetName);
        if (!list) {
          list = [];
          bySheet.set(cell.sheetName, list);
        }
        // Wire shape: `st` rides (Track D contract), internal `nf` does not
        // (the real cells_updated event carries no number formats).
        list.push({
          r: cell.r,
          c: cell.c,
          v: cell.v,
          ...(cell.f !== undefined ? { f: cell.f } : {}),
          ...(cell.st !== undefined ? { st: cell.st } : {}),
        });
      }
      const sheets = refetch
        ? []
        : [...bySheet.entries()].map(([sheetName, cells]) => ({ sheetName, cells }));
      const sheetNames = ((window as any).__TAURI_MOCK_SPREADSHEET_STATE__?.()?.sheets ?? []).map(
        (sheet: { name: string }) => sheet.name
      );
      const sheetTabColors = (
        (window as any).__TAURI_MOCK_SPREADSHEET_STATE__?.()?.sheets ?? []
      ).map((sheet: { name: string; tabColor?: string | null }) => ({
        sheetName: sheet.name,
        color: sheet.tabColor ?? null,
      }));
      const sheetFreezePanes = (
        (window as any).__TAURI_MOCK_SPREADSHEET_STATE__?.()?.sheets ?? []
      ).map((sheet: any) => ({
        sheetName: sheet.name,
        rows: 0,
        columns: 0,
        ...sheet.freezePanes,
      }));
      queueMicrotask(() => {
        (window as any).__TAURI_MOCK_EMIT__?.('spreadsheet_model:cells_updated', {
          modelId,
          actor,
          sequence,
          snapshotId: `mock-snapshot-${sequence}`,
          refetch,
          sheets,
          sheetNames,
          sheetTabColors,
          sheetFreezePanes,
          columnWidths: changedWidths,
          rowHeights: changedHeights,
          ...(charts ? { charts } : {}),
        });
      });
    };

    // Restore handlers from JSON-safe form. Tests can replace any
    // handler via window.__TAURI_MOCK_OVERRIDE__('cmd', fn).
    for (const [cmd, fn] of Object.entries(serializedHandlers)) {
      // Reconstruct handler by evaluating the source string. Each
      // handler in DEFAULT_HANDLERS is a small synchronous fn so this
      // is safe.
      // eslint-disable-next-line no-new-func
      const reconstructed = new Function(`return ${fn};`)() as Handler;
      handlerMap.set(cmd, reconstructed);
    }

    const emitMockEvent = (event: string, payload: unknown) => {
      for (const [id, listener] of listeners.entries()) {
        if (listener.event !== event) continue;
        const callback = callbacks.get(listener.handler);
        callback?.({ id, event, payload });
      }
    };

    const tauriInvoke = async (cmd: string, args: Record<string, unknown> = {}) => {
      const call = { cmd, args };
      calls.push(call);
      if (observeCalls) {
        // Deliver the receipt before responding. A Vite reload can discard
        // the document's call array, but not the test runner's history.
        await (window as unknown as { __observeTauriMockCall: (entry: typeof call) => Promise<void> })
          .__observeTauriMockCall(call);
      }
      if (cmd === 'plugin:event|listen') {
        const listenerId = nextListenerId++;
        listeners.set(listenerId, {
          event: String(args.event ?? ''),
          handler: Number(args.handler),
        });
        return listenerId;
      }
      if (cmd === 'plugin:event|unlisten') {
        listeners.delete(Number(args.eventId));
        return null;
      }
      if (cmd === 'plugin:event|emit') {
        emitMockEvent(String(args.event ?? ''), args.payload);
        return null;
      }
      const handler = handlerMap.get(cmd);
      if (!handler) {
        throw new Error(`[tauri-mock] no handler registered for "${cmd}"`);
      }
      return handler(args);
    };

    // Modern Tauri 2 entry point.
    (window as any).__TAURI_INTERNALS__ = {
      invoke: tauriInvoke,
      metadata: { currentWindow: { label: 'main' } },
      transformCallback: (cb: (...a: unknown[]) => void) => {
        const callbackId = nextCallbackId++;
        callbacks.set(callbackId, cb);
        return callbackId;
      },
    };
    // The shell's window.confirm, as tauri-plugin-dialog 2.7.0 installs it
    // (its src/init-iife.js): async, so its Promise is always truthy, and
    // it invokes plugin:dialog|confirm, a command 2.7.0 no longer registers.
    // A bare `if (!window.confirm(...))` guard therefore never stops
    // anything, here as in the app. The real dialog is plugin:dialog|message
    // (lib/confirmAction.ts); its mock below asks the browser's own confirm,
    // so a spec answers it with page.on('dialog') (no listener: Cancel).
    // A spec may install the mock twice: keep the browser's, not ours.
    (window as any).__TAURI_MOCK_NATIVE_CONFIRM__ ??= window.confirm.bind(window);
    window.confirm = (async (message?: string) =>
      await tauriInvoke('plugin:dialog|confirm', { message: String(message) })) as unknown as typeof window.confirm;
    // Older entry point fallback.
    (window as any).__TAURI__ = { invoke: tauriInvoke };
    (window as any).__TAURI_IPC__ = (msg: { cmd: string; [k: string]: unknown }) => {
      tauriInvoke(msg.cmd, msg).catch(() => {});
    };

    // Test inspection / override hooks.
    (window as any).__TAURI_MOCK_CALLS__ = calls;
    (window as any).__TAURI_MOCK_EMIT__ = emitMockEvent;
    (window as any).__TAURI_MOCK_OVERRIDE__ = (cmd: string, fn: Handler) => {
      handlerMap.set(cmd, fn);
    };
  }, {
    serializedHandlers: Object.fromEntries(Object.entries(handlers).map(([cmd, fn]) => [cmd, fn.toString()])),
    observeCalls: !!opts.observeCall,
  });
}

/**
 * Override a single Tauri command for the current page. Useful for
 * setting up the canned response for one specific test without
 * polluting other tests.
 */
export async function mockTauriCommand<T>(
  page: Page,
  cmd: string,
  handler: (args: Record<string, unknown>) => T | Promise<T>
): Promise<void> {
  await page.evaluate(
    ({ cmd, fn }) => {
      // eslint-disable-next-line no-new-func
      const reconstructed = new Function(`return ${fn};`)();
      (window as any).__TAURI_MOCK_OVERRIDE__(cmd, reconstructed);
    },
    { cmd, fn: handler.toString() }
  );
}

/** Complete the canonical mock run before announcing its answer, as the
 * production host does. A terminal message id must identify a stored message;
 * an event-only answer disappears correctly when the ledger is reloaded. */
export async function mockAgentAnswer(page: Page, content: string): Promise<void> {
  await page.evaluate((answer) => {
    const host = window as MockAgentAnswerWindow;
    host.__TAURI_MOCK_OVERRIDE__('agent_start', ({ sessionId, config }) => {
      const runId = (config as { conversationRunId: string }).conversationRunId;
      setTimeout(async () => {
        const finished = await host.__TAURI_INTERNALS__.invoke('conversation_finalize_run', {
          request: { runId, status: 'complete', message: { content: answer } },
        });
        if (!finished.message) throw new Error('The mock completed run has no persisted answer.');
        host.__TAURI_MOCK_EMIT__('agent:done', {
          sessionId, content: answer, assistantMessageId: finished.message.id,
        });
      }, 20);
      return null;
    });
  }, content);
}

/** Read the recorded list of Tauri command calls for the current page. */
export async function getTauriCalls(
  page: Page
): Promise<Array<{ cmd: string; args: Record<string, unknown> }>> {
  return page.evaluate(() => (window as any).__TAURI_MOCK_CALLS__ ?? []);
}

/**
 * The value the mock's seeded 60x12 spreadsheet holds at 1-based (row, col).
 * Mirrors the seeding in __TAURI_MOCK_SPREADSHEET_STATE__ (A1 = "101").
 */
export function seededSpreadsheetCellValue(row: number, col: number): string {
  return String(row * 100 + col);
}

/** `FIRST_RUN_KEY` in src/lib/firstRun.ts (contract_locks.rs checks they agree). */
export const FIRST_RUN_STORAGE_KEY = 'glasswork:first-run';

/**
 * Mark the app as past its first run before navigating, so a spec whose
 * mock stores no provider key opens in Workroom instead of on the
 * "Connect a model" screen.
 */
export async function bypassOnboarding(page: Page): Promise<void> {
  await page.addInitScript((key) => {
    localStorage.setItem(key, 'connected');
  }, FIRST_RUN_STORAGE_KEY);
}
