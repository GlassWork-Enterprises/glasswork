import bundledCatalog from '@/catalog/model-catalog.v1.json';
import type { SlidesAnchor, SlidesAssertionResult, SlidesDescriptor, SlidesRevision, SlidesTransaction, SlidesApplyResponse, SlidesHistoryResponse, SlidesSaveMode, SlidesRenderResponse, SlidesResolvedAnchor, SlidesOracleReport, SlidesPdfExport } from '@/lib/ipc/glassSlides';
import type { ChartExportPngRequest, ChartExportPngResponse } from '@/lib/ipc/chartExport';
import type { DocumentConversionResult, PdfToDocxRequest, DocxToPdfRequest } from '@/lib/ipc/documentConversion';
import type {
  CrashReportListing,
  CrashReportRequest,
  CrashReportRevealRequest,
  FrontendCrashReportRequest,
} from '@/lib/ipc/crashReports';
import type { ChatGptModelList, ChatGptSignedOut, ChatGptStatus } from '@/lib/ipc/chatgpt';
import type { ProgramRequest, ProgramView } from '@/lib/ipc/programs';
import type { LiveRunsSnapshot } from '@/lib/ipc/liveRuns';
import type {
  AgentConfig,
  AgentRuntimeQueueMode,
  RecentProjectTask,
} from '@/lib/ipc/agent';
import type {
  AttachmentStorePutRequest,
  AttachmentStorePutResponse,
  AttachmentStoreReadRequest,
} from '@/lib/ipc/attachments';
import type {
  DocxFileStatus,
  GlassDocxApplyRequest,
  GlassDocxInsertImageRequest,
  GlassDocxReplaceImageRequest,
  GlassDocxSetHeaderFooterImageRequest,
  GlassDocxApplyResponse,
  GlassDocxHistoryResponse,
  GlassDocxRedoRequest,
  GlassDocxUndoRequest,
  GlassDocxFileStatusRequest,
  GlassDocxOpenExternalRequest,
  GlassDocxOpenExternalResponse,
  GlassDocxOpenRequest,
  GlassDocxReadSourceRequest,
  GlassDocxResolveAnchorRequest,
  GlassDocxSearchRequest,
  WireDocxFileRevision,
  WireDocxOpenResponse,
  WireDocxResolvedAnchor,
  WireDocxSearchHit,
} from '@/lib/ipc/glassDocx';
import type {
  ArtifactModeCreateRequest,
  ArtifactModeExportRequest,
  ArtifactModeExportCancelRequest,
  ArtifactModeExportResponse,
  ArtifactModeImportCancelRequest,
  ArtifactModeImportRequest,
  ArtifactModeImportResponse,
  ArtifactModeOpenSourceRequest,
  ArtifactModeOpenSourceResponse,
  ArtifactModeResolveSourceRequest,
  ArtifactModeResolveSourceResponse,
  ArtifactVersionListRequest,
  ArtifactVersionRecord,
  WorkbenchAppendCommandRequest,
  WorkbenchCloseRequest,
  WorkbenchDeleteSessionRequest,
  WorkbenchListSessionsRequest,
  WorkbenchSpreadsheetPreview,
  WorkbenchUpsertSessionRequest,
} from '@/lib/ipc/artifacts';
import type {
  WireGlassPdfAnnotationsRequest,
  WireGlassPdfAnnotationsResponse,
  WireGlassPdfApplyEditsRequest,
  WireGlassPdfApplyEditsResponse,
  WireGlassPdfCloseRequest,
  WireGlassPdfFileStatusRequest,
  WireGlassPdfFormFieldsRequest,
  WireGlassPdfFormFieldsResponse,
  WireGlassPdfHistoryRequest,
  WireGlassPdfHistoryResponse,
  WireGlassPdfOpenExternalRequest,
  WireGlassPdfOpenExternalResponse,
  WireGlassPdfOpenRequest,
  WireGlassPdfOpenResponse,
  WireGlassPdfPageContentRequest,
  WireGlassPdfRenderPageRequest,
  WireGlassPdfResolveAnchorRequest,
  WireGlassPdfSearchRequest,
  WirePdfFileStatus,
} from '@/lib/ipc/glassPdf';
import type {
  WirePdfPageContent,
  WirePdfResolvedAnchor,
  WirePdfSearchHit,
} from '@glasswork/glasspdf/wire';
import type {
  DocumentTableExportRequest,
  DocumentTableExportResponse,
  DocumentTableListRequest,
  DocumentTableListResponse,
} from '@/lib/ipc/documentTables';
import type { CloudAccount } from '@/lib/ipc/account';
import type {
  LlmProvider,
  LocalPathSelection,
  Project,
  ProjectFileDiscovery,
  Session,
  WorkroomTextFile,
} from '@/lib/ipc/core';
import type { PtyReconnectRequest, PtyReconnectResult } from '@/lib/ipc/pty';
import type {
  GitWorktreeRunCopy,
  RunCopyCleanup,
} from '@/lib/ipc/git';
import type {
  ApiKeyCheck,
  LlmCheckApiKeyRequest,
  LocalModelCatalog,
  LocalModelPullResponse,
  LocalModelRuntimeStatus,
  ProviderCatalogEntry,
} from '@/lib/ipc/models';
import type {
  ContextLedgerEvent,
  GrAnalysis,
  GrAnalyzeRequest,
  GrArtifactType,
  GrIngestRequest,
  GrIngestionJobRecord,
  GrMemoDraft,
  GrOpenSourceResponse,
  GrPage,
  GrProjectDocumentSyncReport,
  GrSource,
  GrSourcePolicy,
  GrWorkspaceSnapshot,
} from '@/lib/ipc/research';
import type { AppSettings } from '@/lib/ipc/settings';
import type {
  SpreadsheetAddSheetResponse,
  SpreadsheetApplyOperationsRequest,
  SpreadsheetApplyResponse,
  SpreadsheetChangeBatch,
  SpreadsheetCheckRowWire,
  SpreadsheetChartState,
  SpreadsheetGridDataEdgeRequest,
  SpreadsheetGridEdgeTarget,
  SpreadsheetGridFetchRangeRequest,
  SpreadsheetGridRange,
  SpreadsheetRevertBatchRequest,
  SpreadsheetScriptRunRequest,
  SpreadsheetScriptRunResponse,
  SpreadsheetSqlRunRequest,
  SpreadsheetSqlRunResult,
  SpreadsheetTransferSheetRequest,
  SpreadsheetTransferSheetResponse,
  SpreadsheetSaveState,
  SpreadsheetSaveStateRequest,
  SpreadsheetTransferTarget,
  SpreadsheetUndoStateResponse,
} from '@/lib/ipc/spreadsheet';
import type {
  WorkTreeScopeRequest,
  WorkTreeView,
} from '@/lib/ipc/worktree';
import { invoke, type Channel } from '@tauri-apps/api/core';
import { listen, UnlistenFn } from '@tauri-apps/api/event';
import type { BackendSurfaceId } from './surfaces';

// Type-safe wrapper for Tauri invoke
export async function tauriInvoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(command, args);
}

function hasTauriRuntime(): boolean {
  if (typeof window === 'undefined') {
    return false;
  }

  const tauriWindow = window as Window & {
    __TAURI__?: unknown;
    __TAURI_INTERNALS__?: unknown;
  };
  return Boolean(tauriWindow.__TAURI__ || tauriWindow.__TAURI_INTERNALS__);
}

// Event listener wrapper
export async function tauriListen<T>(
  event: string,
  handler: (payload: T) => void
): Promise<UnlistenFn> {
  if (!hasTauriRuntime()) {
    return () => undefined;
  }
  return listen<T>(event, (e) => handler(e.payload));
}

/** What a restart would stop (`commands/keep_working.rs`). */
export interface WorkGoingOn {
  /** Live agent runs, those waiting for approval included. */
  runs: number;
  /** Programs the Code agent left running, and those in a terminal. */
  programs: number;
}

export type ProviderInfo = {
  name: string;
  description: string;
  requiresKey: boolean;
  defaultModel: string;
  source?: string;
};

/** GlassRouter's catalog names each provider's default model. */
function catalogDefaultModel(providerType: string): string {
  const provider = bundledCatalog.catalog_providers.find(
    (entry) => entry.id === providerType || entry.client_aliases.some((alias) => alias === providerType),
  );
  return provider?.default_model_id ?? '';
}

// Fallback provider metadata for UI display. Prefer `loadProviderInfo()` in
// code paths that can resolve the Rust provider catalog asynchronously.
export const PROVIDER_INFO: Record<string, ProviderInfo> = {
  glasswork_pro: { name: 'GlassRouter', description: 'GlassRouter routing through a GlassWork account; this release has no accounts', requiresKey: true, defaultModel: catalogDefaultModel('glasswork_pro') },
  glasswork_cloud: { name: 'GlassRouter (legacy)', description: 'Legacy stored provider id for GlassRouter routing', requiresKey: true, defaultModel: catalogDefaultModel('glasswork_cloud') },
  openrouter: { name: 'OpenRouter', description: 'One key for hosted open and frontier models', requiresKey: true, defaultModel: catalogDefaultModel('openrouter') },
  google: { name: 'Google AI', description: 'Gemini models from Google', requiresKey: true, defaultModel: catalogDefaultModel('google') },
  anthropic: { name: 'Anthropic', description: 'Claude models from Anthropic', requiresKey: true, defaultModel: catalogDefaultModel('anthropic') },
  openai: { name: 'OpenAI', description: 'GPT models from OpenAI', requiresKey: true, defaultModel: catalogDefaultModel('openai') },
  groq: { name: 'GroqCloud', description: 'Ultra-fast hosted open-model inference', requiresKey: true, defaultModel: catalogDefaultModel('groq') },
  xai: { name: 'xAI', description: 'Grok models from xAI', requiresKey: true, defaultModel: catalogDefaultModel('xai') },
  meta: { name: 'Llama / Meta Model API', description: 'Muse models hosted by Meta', requiresKey: true, defaultModel: catalogDefaultModel('meta') },
  deepseek: { name: 'DeepSeek', description: 'DeepSeek models', requiresKey: true, defaultModel: catalogDefaultModel('deepseek') },
  mistral: { name: 'Mistral AI', description: 'Mistral models', requiresKey: true, defaultModel: catalogDefaultModel('mistral') },
  nvidia: { name: 'NVIDIA', description: 'NVIDIA-hosted OpenAI-compatible models', requiresKey: true, defaultModel: catalogDefaultModel('nvidia') },
  zai: { name: 'Z.ai', description: 'Z.ai GLM open models', requiresKey: true, defaultModel: catalogDefaultModel('zai') },
  kimi: { name: 'Kimi', description: 'Moonshot Kimi models', requiresKey: true, defaultModel: catalogDefaultModel('kimi') },
  qwen: { name: 'Qwen', description: 'Alibaba Model Studio Qwen and DeepSeek models (US endpoint; activate Model Studio for that region)', requiresKey: true, defaultModel: catalogDefaultModel('qwen') },
  chatgpt: { name: 'ChatGPT plan', description: 'OpenAI models on your own ChatGPT plan', requiresKey: false, defaultModel: '' },
  ollama: { name: 'Ollama', description: 'Models served by your Ollama app', requiresKey: false, defaultModel: 'llama3.1' },
};

let providerInfoPromise: Promise<Record<string, ProviderInfo>> | null = null;

export async function loadProviderInfo(): Promise<Record<string, ProviderInfo>> {
  if (!providerInfoPromise) {
    providerInfoPromise = api
      .llmProviderCatalog()
      .then((catalog) => {
        const next = { ...PROVIDER_INFO };
        for (const provider of catalog) {
          next[provider.id] = {
            name: provider.name,
            description: PROVIDER_INFO[provider.id]?.description ?? '',
            requiresKey: provider.requiresApiKey,
            defaultModel: provider.defaultModel,
            source: provider.source,
          };
        }
        return next;
      })
      .catch(() => PROVIDER_INFO);
  }
  return providerInfoPromise;
}

/** Managed GlassRouter routing (and its legacy id), off in this build: it
 *  runs on a signed-in account's token, not a provider key. */
export const MANAGED_PROVIDER_IDS: ReadonlySet<string> = new Set(['glasswork_pro', 'glasswork_cloud']);

/** Providers that take a user's own API key: Settings > Models lists them. */
export function apiKeyProviders(providerInfo: Record<string, ProviderInfo>) {
  return Object.entries(providerInfo)
    .filter(([id, info]) => info.requiresKey && !MANAGED_PROVIDER_IDS.has(id))
    .map(([id, info]) => ({ id, name: info.name, defaultModel: info.defaultModel }));
}

// API functions
export const api = {
  // Sessions
  createSession: (
    name: string,
    sessionType: 'terminal' | 'chat' | 'document',
    workingDirectory: string | null,
    provider: LlmProvider,
    surface: BackendSurfaceId,
    projectId?: string | null,
    /** Forks only: carry the source task's explicit model pick. */
    providerPinned = false,
    providerFollowsApp = false
  ) => tauriInvoke<Session>('create_session', {
    request: {
      name,
      sessionType,
      workingDirectory,
      provider,
      surface,
      projectId: projectId ?? null,
      providerPinned,
      providerFollowsApp,
    },
  }),

  listSessions: () => tauriInvoke<Session[]>('list_sessions'),

  deleteSession: (sessionId: string, thread?: 'archive' | 'purge') => tauriInvoke<void>('delete_session', { sessionId, thread }),

  updateSession: (session: Session) => tauriInvoke<Session>('update_session', { session }),

  // PTY
  ptyWrite: (sessionId: string, data: string) =>
    tauriInvoke<void>('pty_write', { sessionId, data }),

  ptyResize: (sessionId: string, cols: number, rows: number) =>
    tauriInvoke<void>('pty_resize', { sessionId, cols, rows }),

  ptyReconnect: (request: PtyReconnectRequest, output: Channel<ArrayBuffer>) =>
    tauriInvoke<PtyReconnectResult>('pty_reconnect', { request, output }),

  ptyAck: (sessionId: string, viewId: string, bytes: number) =>
    tauriInvoke<void>('pty_ack', { sessionId, viewId, bytes }),

  ptyDetach: (sessionId: string, viewId: string) =>
    tauriInvoke<void>('pty_detach', { sessionId, viewId }),

  // LLM
  llmProviderCatalog: () => tauriInvoke<ProviderCatalogEntry[]>('llm_provider_catalog'),

  /** One short chat with a pasted key; never stores it (see `setApiKey`). */
  llmCheckApiKey: (request: LlmCheckApiKeyRequest) =>
    tauriInvoke<ApiKeyCheck>('llm_check_api_key', { request }),

  /** true/false when the backend catalog knows the model; null when unknown. */
  llmKnownSupportsVision: (providerType: string, model: string) =>
    tauriInvoke<boolean | null>('llm_known_supports_vision', { providerType, model }),

  llmModelContextLength: (providerType: string, model: string, baseUrl?: string) =>
    tauriInvoke<number | null>('llm_model_context_length', {
      providerType,
      model,
      baseUrl: baseUrl ?? null,
    }),

  routerCatalogFetch: (url?: string) =>
    tauriInvoke<unknown>('router_catalog_fetch', { url: url ?? null }),

  localModelCatalog: () =>
    tauriInvoke<LocalModelCatalog>('local_model_catalog'),

  localModelRuntimeStatus: () =>
    tauriInvoke<LocalModelRuntimeStatus>('local_model_runtime_status'),

  localModelPull: (model: string) =>
    tauriInvoke<LocalModelPullResponse>('local_model_pull', { request: { model } }),

  localModelPullCancel: (model: string) =>
    tauriInvoke<LocalModelPullResponse>('local_model_pull_cancel', { request: { model } }),

  // Settings
  getSettings: () => tauriInvoke<AppSettings>('get_settings'),

  updateSettings: (settings: AppSettings) => tauriInvoke<void>('update_settings', { settings }),

  /** Whether this computer can keep working with the window closed (macOS 14.6+). */
  keepWorkingSupported: () => tauriInvoke<boolean>('keep_working_supported'),

  /** What a restart would stop. */
  keepWorkingNow: () => tauriInvoke<WorkGoingOn>('keep_working_now'),

  /** Keep unsent text across the restart that finishes an update. */
  unsentSave: (content: string) => tauriInvoke<void>('unsent_save', { content }),

  /** The text kept by `unsentSave`, once. */
  unsentTake: () => tauriInvoke<string | null>('unsent_take'),

  spreadsheetGridFetchRange: (request: SpreadsheetGridFetchRangeRequest) =>
    tauriInvoke<SpreadsheetGridRange>('spreadsheet_grid_fetch_range', { request }),

  chartExportPng: (request: ChartExportPngRequest) =>
    tauriInvoke<ChartExportPngResponse | null>('chart_export_png', { request }),

  /** The user's yes to the one-time Chromium download that charts and PDF
   *  printing need (`headless::chromium`); nothing downloads before it. */
  chromiumAllowDownload: () => tauriInvoke<{ state: string }>('chromium_allow_download'),

  spreadsheetGridDataEdge: (request: SpreadsheetGridDataEdgeRequest) =>
    tauriInvoke<SpreadsheetGridEdgeTarget>('spreadsheet_grid_data_edge', { request }),

  spreadsheetApplyOperations: (request: SpreadsheetApplyOperationsRequest) =>
    tauriInvoke<SpreadsheetApplyResponse>('spreadsheet_apply_operations', { request }),

  spreadsheetAddSheet: (modelId: string, index: number | undefined, expectedSnapshotId: string, expectedLedgerSeq: number) =>
    tauriInvoke<SpreadsheetAddSheetResponse>('spreadsheet_add_sheet', {
      request: { modelId, index, expectedSnapshotId, expectedLedgerSeq },
    }),

  spreadsheetTransferSheet: (request: SpreadsheetTransferSheetRequest) =>
    tauriInvoke<SpreadsheetTransferSheetResponse>('spreadsheet_transfer_sheet', { request }),

  spreadsheetTransferTargets: (modelId: string) =>
    tauriInvoke<SpreadsheetTransferTarget[]>('spreadsheet_transfer_targets', {
      request: { modelId },
    }),

  spreadsheetSaveState: (request: SpreadsheetSaveStateRequest) =>
    tauriInvoke<SpreadsheetSaveState>('spreadsheet_save_state', { request }),

  spreadsheetUndo: (modelId: string, expectedSnapshotId: string, expectedLedgerSeq: number) =>
    tauriInvoke<SpreadsheetApplyResponse>('spreadsheet_undo', { request: { modelId, expectedSnapshotId, expectedLedgerSeq } }),

  spreadsheetRedo: (modelId: string, expectedSnapshotId: string, expectedLedgerSeq: number) =>
    tauriInvoke<SpreadsheetApplyResponse>('spreadsheet_redo', { request: { modelId, expectedSnapshotId, expectedLedgerSeq } }),

  spreadsheetCanUndo: (modelId: string) =>
    tauriInvoke<SpreadsheetUndoStateResponse>('spreadsheet_can_undo', { request: { modelId } }),

  spreadsheetChangeBatchesList: (modelId: string) =>
    tauriInvoke<SpreadsheetChangeBatch[]>('spreadsheet_change_batches_list', {
      request: { modelId },
    }),

  spreadsheetRevertBatch: (request: SpreadsheetRevertBatchRequest) =>
    tauriInvoke<SpreadsheetApplyResponse>('spreadsheet_revert_batch', { request }),

  spreadsheetSessionWarm: (modelId: string) =>
    tauriInvoke<void>('spreadsheet_session_warm', { request: { modelId } }),

  spreadsheetChartsList: (modelId: string) =>
    tauriInvoke<SpreadsheetChartState[]>('spreadsheet_charts_list', { request: { modelId } }),

  spreadsheetChecksList: (modelId: string) =>
    tauriInvoke<SpreadsheetCheckRowWire[]>('spreadsheet_checks_list', {
      request: { modelId },
    }),

  spreadsheetSqlRun: (request: SpreadsheetSqlRunRequest) =>
    tauriInvoke<SpreadsheetSqlRunResult>('spreadsheet_sql_run', { request }),

  spreadsheetScriptRun: (request: SpreadsheetScriptRunRequest) =>
    tauriInvoke<SpreadsheetScriptRunResponse>('spreadsheet_script_run', { request }),

  artifactModeExport: (request: ArtifactModeExportRequest) =>
    tauriInvoke<ArtifactModeExportResponse>('artifact_mode_export', { request }),

  artifactModeExportCancel: (request: ArtifactModeExportCancelRequest) =>
    tauriInvoke<void>('artifact_mode_export_cancel', { request }),

  artifactExportOpen: (path: string) =>
    tauriInvoke<void>('artifact_export_open', { request: { path } }),

  artifactExportReveal: (path: string) =>
    tauriInvoke<void>('artifact_export_reveal', { request: { path } }),

  workbookRecoverCopy: (request: { path: string; confirmRecovery: boolean }) =>
    tauriInvoke<{ path: string; changedParts: string[]; sourceSha256: string; disclosure: string; durabilityUncertain: boolean } | null>('workbook_recover_copy', { request }),

  artifactModeImport: (request: ArtifactModeImportRequest) =>
    tauriInvoke<ArtifactModeImportResponse>('artifact_mode_import', { request }),

  artifactModeImportCancel: (request: ArtifactModeImportCancelRequest) =>
    tauriInvoke<void>('artifact_mode_import_cancel', { request }),

  artifactModeCreate: (request: ArtifactModeCreateRequest) =>
    tauriInvoke<ArtifactModeImportResponse | null>('artifact_mode_create', { request }),

  artifactModeOpenSource: (request: ArtifactModeOpenSourceRequest) =>
    tauriInvoke<ArtifactModeOpenSourceResponse>('artifact_mode_open_source', { request }),

  artifactModeResolveSource: (request: ArtifactModeResolveSourceRequest) =>
    tauriInvoke<ArtifactModeResolveSourceResponse>('artifact_mode_resolve_source', { request }),

  glassPdfOpen: (request: WireGlassPdfOpenRequest) =>
    tauriInvoke<WireGlassPdfOpenResponse>('glass_pdf_open', { request }),

  // Raw raster bytes, not JSON: see `commands::glass_pdf::glass_pdf_render_page`.
  glassPdfRenderPage: (request: WireGlassPdfRenderPageRequest) =>
    tauriInvoke<ArrayBuffer>('glass_pdf_render_page', { request }),

  glassPdfPageContent: (request: WireGlassPdfPageContentRequest) =>
    tauriInvoke<WirePdfPageContent>('glass_pdf_page_content', { request }),

  glassPdfSearch: (request: WireGlassPdfSearchRequest) =>
    tauriInvoke<WirePdfSearchHit[]>('glass_pdf_search', { request }),

  glassPdfFileStatus: (request: WireGlassPdfFileStatusRequest) =>
    tauriInvoke<WirePdfFileStatus>('glass_pdf_file_status', { request }),

  // Durable attachment store. `read` returns raw bytes, not JSON — see
  // `commands::attachments::attachment_store_read`.
  attachmentStorePut: (request: AttachmentStorePutRequest) =>
    tauriInvoke<AttachmentStorePutResponse>('attachment_store_put', { request }),
  attachmentStoreRead: (request: AttachmentStoreReadRequest) =>
    tauriInvoke<ArrayBuffer>('attachment_store_read', { request }),
  /** The clipboard's image as base64 PNG (macOS), for a paste the webview
   *  hands over as an empty file list; null when there is none. */
  attachmentClipboardImage: () => tauriInvoke<string | null>('attachment_clipboard_image'),

  workbenchImageRead: (request: { path: string }) =>
    tauriInvoke<ArrayBuffer>('workbench_image_read', { request }),

  workbenchSpreadsheetPreview: (request: { path: string; sheetIndex?: number }) =>
    tauriInvoke<WorkbenchSpreadsheetPreview>('workbench_spreadsheet_preview', { request }),

  glassPdfResolveAnchor: (request: WireGlassPdfResolveAnchorRequest) =>
    tauriInvoke<WirePdfResolvedAnchor>('glass_pdf_resolve_anchor', { request }),

  glassPdfOpenExternal: (request: WireGlassPdfOpenExternalRequest) =>
    tauriInvoke<WireGlassPdfOpenExternalResponse>('glass_pdf_open_external', { request }),

  glassPdfClose: (request: WireGlassPdfCloseRequest) =>
    tauriInvoke<void>('glass_pdf_close', { request }),

  glassPdfApplyEdits: (request: WireGlassPdfApplyEditsRequest) =>
    tauriInvoke<WireGlassPdfApplyEditsResponse>('glass_pdf_apply_edits', { request }),

  glassPdfFormFields: (request: WireGlassPdfFormFieldsRequest) =>
    tauriInvoke<WireGlassPdfFormFieldsResponse>('glass_pdf_form_fields', { request }),

  glassPdfAnnotations: (request: WireGlassPdfAnnotationsRequest) =>
    tauriInvoke<WireGlassPdfAnnotationsResponse>('glass_pdf_annotations', { request }),

  glassPdfUndoEdit: (request: WireGlassPdfHistoryRequest) =>
    tauriInvoke<WireGlassPdfHistoryResponse>('glass_pdf_undo_edit', { request }),

  glassPdfRedoEdit: (request: WireGlassPdfHistoryRequest) =>
    tauriInvoke<WireGlassPdfHistoryResponse>('glass_pdf_redo_edit', { request }),

  documentTableList: (request: DocumentTableListRequest) =>
    tauriInvoke<DocumentTableListResponse>('document_table_list', { request }),

  documentTableExport: (request: DocumentTableExportRequest) =>
    tauriInvoke<DocumentTableExportResponse>('document_table_export', { request }),

  glassDocxOpen: (request: GlassDocxOpenRequest) =>
    tauriInvoke<WireDocxOpenResponse>('glass_docx_open', { request }),

  // The file's raw bytes, not JSON: see `commands::glass_docx::glass_docx_read_source`.
  glassDocxSaveAs: (request: GlassDocxReadSourceRequest) =>
    tauriInvoke<string | null>('glass_docx_save_as', { request }),
  glassDocxWordSnapshot: (request: GlassDocxReadSourceRequest) =>
    tauriInvoke<string>('glass_docx_word_snapshot', { request }),
  glassDocxReadSource: (request: GlassDocxReadSourceRequest) =>
    tauriInvoke<ArrayBuffer>('glass_docx_read_source', { request }),

  glassDocxSearch: (request: GlassDocxSearchRequest) =>
    tauriInvoke<WireDocxSearchHit[]>('glass_docx_search', { request }),

  glassDocxFileStatus: (request: GlassDocxFileStatusRequest) =>
    tauriInvoke<{
      status: DocxFileStatus['status'];
      current_revision?: WireDocxFileRevision | null;
    }>('glass_docx_file_status', { request }),

  glassDocxResolveAnchor: (request: GlassDocxResolveAnchorRequest) =>
    tauriInvoke<WireDocxResolvedAnchor>('glass_docx_resolve_anchor', { request }),

  glassDocxOpenExternal: (request: GlassDocxOpenExternalRequest) =>
    tauriInvoke<GlassDocxOpenExternalResponse>('glass_docx_open_external', { request }),

  glassDocxApply: (request: GlassDocxApplyRequest) =>
    tauriInvoke<GlassDocxApplyResponse>('glass_docx_apply', { request }),

  glassDocxInsertImage: (request: GlassDocxInsertImageRequest) =>
    tauriInvoke<GlassDocxApplyResponse>('glass_docx_insert_image', { request }),

  glassDocxReplaceImage: (request: GlassDocxReplaceImageRequest) =>
    tauriInvoke<GlassDocxApplyResponse>('glass_docx_replace_image', { request }),

  glassDocxSetHeaderFooterImage: (request: GlassDocxSetHeaderFooterImageRequest) =>
    tauriInvoke<GlassDocxApplyResponse>('glass_docx_set_header_footer_image', { request }),

  glassDocxUndo: (request: GlassDocxUndoRequest) =>
    tauriInvoke<GlassDocxHistoryResponse>('glass_docx_undo', { request }),

  glassDocxRedo: (request: GlassDocxRedoRequest) =>
    tauriInvoke<GlassDocxHistoryResponse>('glass_docx_redo', { request }),

  glassDocxExportPdf: (request: DocxToPdfRequest) =>
    tauriInvoke<DocumentConversionResult>('glass_docx_export_pdf', { request }),

  documentConvertPdfToDocx: (request: PdfToDocxRequest) =>
    tauriInvoke<DocumentConversionResult>('document_convert_pdf_to_docx', { request }),

  glassSlidesOpen: (request: { path: string }) => tauriInvoke<SlidesDescriptor>('glass_slides_open', { request }),
  glassSlidesRender: (request: { path: string; expected_revision: SlidesRevision; slide_index: number; cached_faces: string[] }) => tauriInvoke<SlidesRenderResponse>('glass_slides_render', { request }),
  glassSlidesResolveAnchor: (request: { path: string; expected_revision: SlidesRevision; anchor: SlidesAnchor }) => tauriInvoke<SlidesResolvedAnchor>('glass_slides_resolve_anchor', { request }),
  glassSlidesFileStatus: (request: { path: string; expected_revision: SlidesRevision }) => tauriInvoke<'unchanged' | 'changed' | 'missing'>('glass_slides_file_status', { request }),
  glassSlidesOpenExternal: (request: { path: string }) => tauriInvoke<void>('glass_slides_open_external', { request }),
  glassSlidesApply: (request: { path: string; transaction: SlidesTransaction; save: SlidesSaveMode }) => tauriInvoke<SlidesApplyResponse>('glass_slides_apply', { request }),
  glassSlidesInsertImage: (request: { path: string; base_revision: SlidesRevision; part: string; image_path: string; alt_text: string; save: SlidesSaveMode }) => tauriInvoke<SlidesApplyResponse>('glass_slides_insert_image', { request }),
  glassSlidesUndo: (request: { path: string; expected_revision: SlidesRevision }) => tauriInvoke<SlidesHistoryResponse>('glass_slides_undo', { request }),
  glassSlidesRedo: (request: { path: string; expected_revision: SlidesRevision }) => tauriInvoke<SlidesHistoryResponse>('glass_slides_redo', { request }),
  glassSlidesCheckAssertions: (request: { path: string; expected_revision: SlidesRevision }) => tauriInvoke<SlidesAssertionResult[]>('glass_slides_check_assertions', { request }),
  glassSlidesLayoutOracle: (request: { path: string; expected_revision: SlidesRevision; slide_index: number }) => tauriInvoke<SlidesOracleReport>('glass_slides_layout_oracle', { request }),
  glassSlidesExportPdf: (request: { path: string; expected_revision: SlidesRevision; allow_gaps: boolean }) => tauriInvoke<SlidesPdfExport>('glass_slides_export_pdf', { request }),

  workbenchOpenWindow: (request: { sessionId: string; windowId?: string }) =>
    tauriInvoke<void>('workbench_open_window', { request }),

  workbenchTabDragTargets: () =>
    tauriInvoke<Array<{ label: string; x: number; y: number; width: number; height: number; scale: number }>>('workbench_tab_drag_targets'),

  workbenchTrackWindowDrag: (request: { dragId: number; sessionId?: string }) =>
    tauriInvoke<void>('workbench_track_window_drag', { request }),

  workbenchCloseWindow: (request: WorkbenchCloseRequest) =>
    tauriInvoke<void>('workbench_close_window', { request }),

  workbenchListSessions: <T = unknown>(request: WorkbenchListSessionsRequest) =>
    tauriInvoke<T[]>('workbench_list_sessions', { request }),

  workbenchUpsertSession: <T = unknown>(request: WorkbenchUpsertSessionRequest) =>
    tauriInvoke<T>('workbench_upsert_session', { request }),

  workbenchAppendCommand: <T = unknown>(request: WorkbenchAppendCommandRequest) =>
    tauriInvoke<T>('workbench_append_command', { request }),

  workbenchDeleteSession: <T = unknown>(request: WorkbenchDeleteSessionRequest) =>
    tauriInvoke<T>('workbench_delete_session', { request }),

  // Packaged-app smoke IPC (CI only; both commands are inert without
  // GLASSWORK_SMOKE_IPC=1 in the app process environment).
  smokeIpcRequested: () => tauriInvoke<boolean>('smoke_ipc_requested'),

  smokeIpcWriteMarker: (content: string) =>
    tauriInvoke<void>('smoke_ipc_write_marker', { content }),

  hasApiKey: (provider: string) => tauriInvoke<boolean>('has_api_key', { provider }),

  setApiKey: (provider: string, apiKey: string) =>
    tauriInvoke<void>('set_api_key', { provider, apiKey }),

  deleteApiKey: (provider: string) => tauriInvoke<void>('delete_api_key', { provider }),

  // ChatGPT plan sign-in (Settings > Models)
  chatgptStatus: () => tauriInvoke<ChatGptStatus>('chatgpt_status'),

  /** Answers once the browser part has ended, however it ended. */
  chatgptSignIn: () => tauriInvoke<ChatGptStatus>('chatgpt_sign_in'),

  chatgptCancelSignIn: () => tauriInvoke<void>('chatgpt_cancel_sign_in'),

  chatgptSignOut: () => tauriInvoke<ChatGptSignedOut>('chatgpt_sign_out'),

  chatgptModels: () => tauriInvoke<ChatGptModelList>('chatgpt_models'),

  /** Get an OpenRouter key through the browser. Answers once that has ended:
   *  true when a key is saved, false when it was cancelled. Never the key. */
  openrouterConnect: () => tauriInvoke<boolean>('openrouter_connect'),

  openrouterCancelConnect: () => tauriInvoke<void>('openrouter_cancel_connect'),

  // GlassWork account (dormant: PRODUCT_AVAILABILITY.cloudAccountUi)
  cloudSaveToken: (token: string) =>
    tauriInvoke<CloudAccount>('cloud_save_token', { token }),

  cloudSignOut: () => tauriInvoke<void>('cloud_sign_out'),

  cloudGetAccount: () => tauriInvoke<CloudAccount>('cloud_get_account'),

  // Agent
  agentStart: (sessionId: string, task: string, config: AgentConfig) =>
    tauriInvoke<void>('agent_start', { sessionId, task, config }),

  agentApprove: (
    sessionId: string,
    requestId: string,
    approved: boolean,
    editedInput?: string | null
  ) =>
    tauriInvoke<void>('agent_approve', {
      sessionId,
      requestId,
      approved,
      editedInput: editedInput ?? null,
    }),

  /** Every run the engine has live, with the approval it waits for. */
  agentLiveRuns: () => tauriInvoke<LiveRunsSnapshot>('agent_live_runs'),

  agentStop: (sessionId: string) =>
    tauriInvoke<void>('agent_stop', { sessionId }),

  // Programs the Code agent left running
  programsList: (threadId: string) =>
    tauriInvoke<ProgramView[]>('programs_list', { threadId }),

  programsLeftOver: () => tauriInvoke<ProgramView[]>('programs_left_over'),

  programOutput: (request: ProgramRequest) =>
    tauriInvoke<string>('program_output', { request }),

  programStop: (request: ProgramRequest) =>
    tauriInvoke<ProgramView>('program_stop', { request }),

  programDismiss: (request: ProgramRequest) =>
    tauriInvoke<void>('program_dismiss', { request }),

  agentRuntimeQueueMessage: (
    sessionId: string,
    mode: AgentRuntimeQueueMode,
    prompt: string
  ) => tauriInvoke<void>('agent_runtime_queue_message', { sessionId, mode, prompt }),

  agentRuntimeQueueRemove: (
    sessionId: string,
    mode: AgentRuntimeQueueMode,
    prompt: string
  ) => tauriInvoke<boolean>('agent_runtime_queue_remove', { sessionId, mode, prompt }),
  /** Interrupt the model turn in flight so waiting steer messages land now.
   *  False when no steer message waits on a live run. */
  agentRuntimeSteerNow: (sessionId: string) =>
    tauriInvoke<boolean>('agent_runtime_steer_now', { sessionId }),

  artifactVersionList: (request: ArtifactVersionListRequest = {}) =>
    tauriInvoke<ArtifactVersionRecord[]>('artifact_version_list', { request }),
  /** The newest version of each file each run saved: one query per page.
   *  `chips` honors each run's output selection; `saved` lists every file. */
  artifactVersionLatestForRuns: (request: { runIds: string[]; files: 'chips' | 'saved' }) =>
    tauriInvoke<ArtifactVersionRecord[]>('artifact_version_latest_for_runs', { request }),
  workTreeLoad: (request: WorkTreeScopeRequest) =>
    tauriInvoke<WorkTreeView>('work_tree_load', { request }),




  // Projects
  createProject: (name: string, workingDirectory: string, projectType?: string) =>
    tauriInvoke<Project>('create_project', { name, workingDirectory, projectType: projectType ?? null }),

  defaultProjectRoot: () => tauriInvoke<string>('default_project_root'),

  projectDiscoverFiles: (projectId: string) =>
    tauriInvoke<ProjectFileDiscovery[]>('project_discover_files', { projectId }),

  listProjects: () => tauriInvoke<Project[]>('list_projects'),

  ensureScratchpadProject: (date: string) =>
    tauriInvoke<{ project: Project; workspaceDirectory: string }>('ensure_scratchpad_project', {
      date,
    }),

  dbCompactStats: () =>
    tauriInvoke<{ fileBytes: number; reclaimableBytes: number }>('db_compact_stats'),

  dbCompact: () => tauriInvoke<{ freedBytes: number; fileBytes: number }>('db_compact'),

  openThirdPartyLicenses: () => tauriInvoke<void>('open_third_party_licenses'),
  // Local crash reports (Settings -> Feedback -> Crash reports). Nothing is uploaded.
  crashReportList: () => tauriInvoke<CrashReportListing>('crash_report_list'),
  crashReportRead: (request: CrashReportRequest) =>
    tauriInvoke<string>('crash_report_read', { request }),
  crashReportReveal: (request: CrashReportRevealRequest) =>
    tauriInvoke<void>('crash_report_reveal', { request }),
  crashReportDelete: (request: CrashReportRequest) =>
    tauriInvoke<void>('crash_report_delete', { request }),
  crashReportRecordFrontend: (request: FrontendCrashReportRequest) =>
    tauriInvoke<string>('crash_report_record_frontend', { request }),

  updateProject: (project: Project) =>
    tauriInvoke<Project>('update_project', { project }),

  deleteProject: (projectId: string) =>
    tauriInvoke<void>('delete_project', { projectId }),

  reorderProjects: (orders: [string, number][]) =>
    tauriInvoke<void>('reorder_projects', { orders }),

  // Grounded Research compatibility API
  grGetSnapshot: (projectId: string) =>
    tauriInvoke<GrWorkspaceSnapshot>('gr_get_snapshot', { projectId }),

  grGetSourcePolicy: (projectId: string) =>
    tauriInvoke<GrSourcePolicy>('gr_get_source_policy', { projectId }),

  grSaveSourcePolicy: (policy: GrSourcePolicy) =>
    tauriInvoke<GrSourcePolicy>('gr_save_source_policy', { policy }),

  grSourcePolicyIsSaved: (projectId: string) =>
    tauriInvoke<boolean>('gr_source_policy_is_saved', { projectId }),

  grStartIngestion: (request: GrIngestRequest) =>
    tauriInvoke<string>('gr_start_ingestion', { request }),

  grCancelIngestion: (jobId: string) =>
    tauriInvoke<boolean>('gr_cancel_ingestion', { jobId }),

  grListIngestionJobs: (projectId?: string | null) =>
    tauriInvoke<GrIngestionJobRecord[]>('gr_list_ingestion_jobs', { projectId: projectId ?? null }),

  grAddTextSource: (projectId: string, title: string, text: string) =>
    tauriInvoke<GrSource>('gr_add_text_source', { projectId, title, text }),

  grAddLocalSource: (projectId: string, path: string) =>
    tauriInvoke<GrSource>('gr_add_local_source', { projectId, path }),

  grSyncProjectDocuments: (projectId: string) =>
    tauriInvoke<GrProjectDocumentSyncReport>('gr_sync_project_documents', { projectId }),

  nativeOpenFileOrFolderDialog: () =>
    tauriInvoke<LocalPathSelection[]>('native_open_file_or_folder_dialog'),

  pathKinds: (paths: string[]) =>
    tauriInvoke<LocalPathSelection[]>('path_kinds', { paths }),

  grAddUrlSource: (projectId: string, url: string, title?: string) =>
    tauriInvoke<GrSource>('gr_add_url_source', { projectId, url, title: title ?? null }),

  grDeleteSource: (projectId: string, sourceId: string) =>
    tauriInvoke<void>('gr_delete_source', { projectId, sourceId }),

  grDeleteSources: (projectId: string, sourceIds: string[]) =>
    tauriInvoke<void>('gr_delete_sources', { projectId, sourceIds }),

  grOpenSource: (projectId: string, sourceId: string) =>
    tauriInvoke<GrOpenSourceResponse>('gr_open_source', { projectId, sourceId }),

  grAnalyze: (request: GrAnalyzeRequest) => tauriInvoke<GrAnalysis>('gr_analyze', { request }),

  grSavePage: (projectId: string, pageId: string | null, title: string, body: string) =>
    tauriInvoke<GrPage>('gr_save_page', { projectId, pageId, title, body }),

  grGenerateArtifact: (projectId: string, title: string, query: string, artifactType: GrArtifactType) =>
    tauriInvoke<GrMemoDraft>('gr_generate_artifact', { projectId, title, query, artifactType }),

  // Git
  gitIsRepo: (cwd: string) => tauriInvoke<boolean>('git_is_repo', { cwd }),

  gitFileDiff: (cwd: string, path: string) =>
    tauriInvoke<string>('git_file_diff', { cwd, path }),

  gitWorktreePrepareRunCopy: (cwd: string, sessionId?: string | null) =>
    tauriInvoke<GitWorktreeRunCopy>('git_worktree_prepare_run_copy', {
      cwd,
      sessionId: sessionId ?? null,
    }),

  gitWorktreeRunCopyFileDiff: (cwd: string, path: string, baseHead: string) =>
    tauriInvoke<string>('git_worktree_run_copy_file_diff', { cwd, path, baseHead }),

  gitWorktreeCleanupRunCopy: (cwd: string, path: string, branch: string) =>
    tauriInvoke<RunCopyCleanup>('git_worktree_cleanup_run_copy', { cwd, path, branch }),

  // Workroom
  workroomToolsForProduct: (
    // Mirrors AgentConfig['profile']: one manifest per backend run profile.
    // `knowledge_lm` is accepted only for legacy callers.
    product: 'workroom' | 'code' | 'grounded_research' | 'workbench' | 'chat' | 'knowledge_lm'
  ) => tauriInvoke<string[]>('workroom_tools_for_product', { product }),

  workroomReadTextFile: (path: string, projectId: string | null, sessionId: string | null) =>
    tauriInvoke<WorkroomTextFile>('workroom_read_text_file', { path, projectId, sessionId }),

  // Project-scoped memory (cross-surface carryover)
  projectMemoryRecentTasks: (projectId: string) =>
    tauriInvoke<RecentProjectTask[]>('project_memory_recent_tasks', { projectId }),
  contextLedgerRecentForProject: (projectId: string, limit?: number) =>
    tauriInvoke<ContextLedgerEvent[]>('context_ledger_recent_for_project', {
      projectId,
      limit: limit ?? null,
    }),
  contextLedgerRecentForSession: (sessionId: string, limit?: number) =>
    tauriInvoke<ContextLedgerEvent[]>('context_ledger_recent_for_session', {
      sessionId,
      limit: limit ?? null,
    }),

  // Trusted sources
  trustedSourcesList: () => tauriInvoke<TrustedSource[]>('trusted_sources_list'),

  trustedSourcesAdd: (domain: string, label?: string) =>
    tauriInvoke<TrustedSource>('trusted_sources_add', { domain, label: label ?? null }),

  trustedSourcesRemove: (id: string) =>
    tauriInvoke<void>('trusted_sources_remove', { id }),

  trustedSourcesGetMode: () => tauriInvoke<boolean>('trusted_sources_get_mode'),

  trustedSourcesSetMode: (trustedOnly: boolean) =>
    tauriInvoke<void>('trusted_sources_set_mode', { trustedOnly }),

  // MCP connectors (Settings -> Connectors)
  mcpServersList: () => tauriInvoke<McpServerView[]>('mcp_servers_list'),
  mcpServerUpsert: (input: McpServerUpsertInput) =>
    tauriInvoke<McpServerView>('mcp_server_upsert', { input }),
  mcpServerDelete: (id: string) => tauriInvoke<void>('mcp_server_delete', { id }),
  mcpServerConnect: (id: string) => tauriInvoke<McpServerView>('mcp_server_connect', { id }),
  mcpServerDisconnect: (id: string) =>
    tauriInvoke<McpServerView>('mcp_server_disconnect', { id }),

  // Routines (recurring agent runs)
  routinesList: () => tauriInvoke<Routine[]>('routines_list'),
  routineUpsert: (input: RoutineUpsertInput) =>
    tauriInvoke<Routine>('routine_upsert', { input }),
  routineDelete: (id: string) => tauriInvoke<void>('routine_delete', { id }),
  routineRunNow: (id: string) => tauriInvoke<RoutineRun>('routine_run_now', { id }),
  routineRunsList: (routineId?: string, limit?: number) =>
    tauriInvoke<RoutineRun[]>('routine_runs_list', {
      routineId: routineId ?? null,
      limit: limit ?? null,
    }),
  routineRunUpdate: (input: RoutineRunUpdateInput) =>
    tauriInvoke<void>('routine_run_update', { input }),
};

export interface TrustedSource {
  id: string;
  domain: string;
  label: string;
  source: 'default' | 'user';
  addedAt: number;
}

// MCP connectors ---------------------------------------------------------

export type McpTransport = 'http' | 'stdio';

export interface McpToolInfo {
  name: string;
  description?: string | null;
  inputSchema?: Record<string, unknown> | null;
}

/** Connector status contract: Connected / Disconnected / Error. */
export type ConnectorStatus =
  | { state: 'connected'; toolCount: number }
  | { state: 'disconnected' }
  | { state: 'error'; message: string };

export interface McpServerView {
  id: string;
  name: string;
  transport: McpTransport;
  endpoint: string;
  enabled: boolean;
  status: ConnectorStatus;
  tools: McpToolInfo[];
  hasBearerToken: boolean;
  /** Names (never values) of the stdio env vars set for this connector. */
  envKeys: string[];
  /** A bring-your-own OAuth client id is configured. */
  hasOauthClient: boolean;
}

export interface McpServerUpsertInput {
  id?: string | null;
  name: string;
  transport: McpTransport;
  endpoint: string;
  /** '' clears the stored token; undefined leaves it untouched. */
  bearerToken?: string | null;
  /** Replaces the stored stdio env set ({} clears it); undefined leaves it. */
  env?: Record<string, string> | null;
  /** Bring-your-own OAuth app (servers without dynamic registration, e.g.
   *  Slack). '' clears a field; undefined leaves it untouched. */
  oauthClientId?: string | null;
  oauthClientSecret?: string | null;
  oauthScope?: string | null;
}

// Routines ----------------------------------------------------------------

/**
 * The Workroom modes a routine may run in. Plan mode would produce a plan
 * nobody reads, and Grounded Research launches through its own service, so
 * `routine_upsert` rejects everything but these two.
 *
 * The same pair the store calls `WorkroomExecutionMode`, spelled here as a
 * wire type: this module is the IPC boundary and must not depend on a
 * store. Assigning a routine's mode to a `WorkroomRunMode` in
 * `workroomSubmitService` is what keeps the two from drifting apart.
 */
export type RoutineRunMode = 'work' | 'code';

export interface Routine {
  id: string;
  name: string;
  prompt: string;
  mode: RoutineRunMode;
  projectId: string | null;
  cronExpr: string;
  enabled: boolean;
  nextRunAt: number | null;
  lastRunAt: number | null;
  createdAt: number;
}

export interface RoutineRun {
  id: string;
  routineId: string;
  firedAt: number;
  catchUp: boolean;
  status: 'fired' | 'started' | 'completed' | 'failed' | 'skipped';
  detail: string | null;
  sessionId: string | null;
}

export interface RoutineUpsertInput {
  id?: string | null;
  name: string;
  prompt: string;
  /** Required: every caller states the mode rather than inheriting a default. */
  mode: RoutineRunMode;
  projectId?: string | null;
  cronExpr: string;
  enabled: boolean;
}

export interface RoutineRunUpdateInput {
  runId: string;
  status: 'started' | 'completed' | 'failed' | 'skipped';
  detail?: string | null;
  sessionId?: string | null;
}

/** Payload of the backend's `routines:due` event. */
export interface RoutineDuePayload {
  runId: string;
  routineId: string;
  name: string;
  prompt: string;
  mode: RoutineRunMode;
  projectId: string | null;
  catchUp: boolean;
}
