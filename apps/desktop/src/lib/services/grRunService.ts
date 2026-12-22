import type { AgentConfig } from '@/lib/ipc/agent';
import type { LlmProvider, Project, Session } from '@/lib/ipc/core';
import type { ConversationCitation, GrAnalysis, GrMode } from '@/lib/ipc/research';
import type { AppSettings } from '@/lib/ipc/settings';
import { api, tauriListen } from '@/lib/tauri';
import {
  citationFromResolvedEvidence,
  type ResolvedEvidenceCitation,
} from '@/lib/citations';
import { useAgentStore } from '@/stores/agentStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { workroomThreadProvider } from '@/stores/sessionStore';
import type { WorkroomRunProvider } from './workroomRunService';
import {
  chooseGroundedAnswer,
  outputSuggestsPendingImport,
  outputSuggestsUnsupported,
} from '@/lib/grAnswerGuards';
import { suppressAgentCompletionHandling } from './agentCompletionRegistry';
import { ensureSurfaceSession } from './surfaceSessionService';
import { formatSharedContextForPrompt, loadSharedContextSnapshot } from './sharedContextService';
import { loadProjectSpreadsheetSourceBinding } from '@/lib/workroomModelSources';
import { permissionModeForRun } from '@/lib/permissionMode';
import { AgentRunError } from './threadRuntime';

export {
  GR_PENDING_IMPORT_PATTERN,
  GR_UNSUPPORTED_PATTERN,
  outputSuggestsPendingImport,
  outputSuggestsUnsupported,
} from '@/lib/grAnswerGuards';

function groundedAnswerRules(): string[] {
  return [
    'Do not return source-import, ingestion, processing, or queued-status messages as the final answer.',
    'If a newly linked source is still unavailable, answer from currently indexed evidence and state what is not covered yet.',
  ];
}

export function buildGrPrompt(query: string, mode: GrMode): string {
  const cleaned = query.trim();
  switch (mode) {
    case 'analyze':
      return [
        'Analyze the GR book sources for the following question.',
        'Retrieve evidence with `search` (scope corpus) before answering.',
        'Cite every substantive claim with the numbered citations you retrieved.',
        'If the sources do not cover the question, say exactly that instead of filling gaps.',
        ...groundedAnswerRules(),
        '',
        cleaned,
      ].join('\n');
    case 'generate':
      return [
        'Generate a grounded synthesis using only the GR book sources.',
        'Retrieve evidence with `search` (scope corpus) before drafting.',
        'Cite every substantive claim with the numbered citations you retrieved.',
        'If the sources do not cover a point, say so explicitly.',
        ...groundedAnswerRules(),
        '',
        cleaned,
      ].join('\n');
    case 'monitor':
      return [
        'Review the GR book sources for monitoring-relevant changes or gaps.',
        'Retrieve evidence with `search` (scope corpus) before answering.',
        'Cite every substantive claim with the numbered citations you retrieved.',
        'If the sources do not cover the question, say exactly that instead of filling gaps.',
        ...groundedAnswerRules(),
        '',
        cleaned,
      ].join('\n');
    case 'deep_research':
      return [
        'Synthesize the Deep Research source set using only GR book sources imported for this run.',
        'Retrieve evidence with `search` (scope corpus) before answering.',
        'Cite every substantive claim with the numbered citations you retrieved.',
        'Call out contradictions, weak support, and missing evidence instead of filling gaps.',
        ...groundedAnswerRules(),
        '',
        cleaned,
      ].join('\n');
    case 'ask':
    default:
      return [
        'Answer the following question using only the GR book sources.',
        'Retrieve evidence with `search` (scope corpus) before answering.',
        'Cite every substantive claim with the numbered citations you retrieved.',
        'If the sources do not cover the question, say exactly that instead of filling gaps.',
        ...groundedAnswerRules(),
        '',
        cleaned,
      ].join('\n');
  }
}

function withSharedContext(prompt: string, sharedContext: string | null): string {
  if (!sharedContext) return prompt;
  return `${prompt}\n\n${sharedContext}`;
}

/** A new task records the Grounded Research default; it does not pin it. */
function groundedResearchSessionProvider(settings?: AppSettings | null): LlmProvider {
  const selected = workroomThreadProvider(undefined, settings, 'grounded_research');
  return { type: selected.providerType, model: selected.model, apiKeyId: selected.providerType, baseUrl: selected.baseUrl };
}

/** What a grounded agent run resolves with: the final answer text plus the
 * citation records the run's ledger resolved for that answer's markers
 * (emitted by the backend as `agent:citations_resolved` just before done). */
export interface GroundedRunResult {
  originNodeId?: string | null;
  content: string;
  citations: ConversationCitation[];
}

interface GroundedCitationEventEntry {
  number: number;
  citation: ResolvedEvidenceCitation;
}

async function createAgentCompletionWaiter(sessionId: string) {
  let doneUnlisten: (() => void) | null = null;
  let errorUnlisten: (() => void) | null = null;
  let citationsUnlisten: (() => void) | null = null;
  let settled = false;
  let citations: ConversationCitation[] = [];

  const cleanup = () => {
    if (settled) return;
    settled = true;
    doneUnlisten?.();
    errorUnlisten?.();
    citationsUnlisten?.();
  };

  let resolvePromise: ((value: GroundedRunResult) => void) | undefined;
  let rejectPromise: ((reason?: unknown) => void) | undefined;
  const promise = new Promise<GroundedRunResult>((resolve, reject) => {
    resolvePromise = resolve;
    rejectPromise = reject;
  });

  try {
    citationsUnlisten = await tauriListen<{
      sessionId: string;
      citations: GroundedCitationEventEntry[];
    }>('agent:citations_resolved', (payload) => {
      if (payload.sessionId !== sessionId) return;
      citations = (payload.citations ?? []).map((entry) =>
        citationFromResolvedEvidence(entry.citation, entry.number)
      );
    });

    doneUnlisten = await tauriListen<{ sessionId: string; content: string }>(
      'agent:done',
      (payload) => {
        if (payload.sessionId !== sessionId) return;
        cleanup();
        resolvePromise?.({ content: payload.content, citations });
      }
    );

    errorUnlisten = await tauriListen<{
      sessionId: string;
      error: string;
      errorCode?: string | null;
    }>('agent:error', (payload) => {
      if (payload.sessionId !== sessionId) return;
      cleanup();
      // Carry the backend's reason through the rejection. Callers decide what
      // a stop means; they should not have to read the message to find out.
      rejectPromise?.(new AgentRunError(payload.error, payload.errorCode ?? null));
    });
  } catch (error) {
    cleanup();
    rejectPromise?.(error instanceof Error ? error : new Error(String(error)));
  }

  return { promise, cleanup };
}

export type AwaitGrCompletion = (
  sessionId: string,
  startAgentRun: () => Promise<void>
) => Promise<GroundedRunResult>;

async function awaitGrCompletionWithEvents(
  sessionId: string,
  startAgentRun: () => Promise<void>
): Promise<GroundedRunResult> {
  const waiter = await createAgentCompletionWaiter(sessionId);
  try {
    await startAgentRun();
    return await waiter.promise;
  } finally {
    waiter.cleanup();
  }
}

async function runGrLoop(
  project: Project,
  session: Session,
  runProvider: WorkroomRunProvider,
  prompt: string,
  awaitCompletion: AwaitGrCompletion = awaitGrCompletionWithEvents
): Promise<GroundedRunResult> {
  const settingsStore = useSettingsStore.getState();
  const agentSettings = settingsStore.settings?.agent;
  const sharedContext = await loadSharedContextSnapshot({
    surface: 'workroom',
    projectId: project.id,
    sessionId: session.id,
  });
  const originNodeId = sharedContext.workTree?.activeNodeId ?? null;
  const spreadsheetBinding = await loadProjectSpreadsheetSourceBinding(project.id);
  const config: AgentConfig = {
    providerType: runProvider.providerType,
    model: runProvider.model,
    baseUrl: runProvider.baseUrl ?? undefined,
    maxIterations: 0, // No turn-count cap; Stop and spending controls still apply.
    tools: [],
    permissionMode: permissionModeForRun(
      agentSettings?.permissionMode,
      project.permissionLevel === 'full_access'
    ),
    workingDirectory: project.workingDirectory ?? session.workingDirectory ?? undefined,
    projectId: project.id,
    profile: 'grounded_research',
    spreadsheetModelScopes: spreadsheetBinding.modelIds,
    bashAllowlist: agentSettings?.bashAllowlist,
  };

  // This flow owns the run's completion: the generic workroom done-handler
  // must not also append/persist the final assistant message.
  const releaseCompletionSuppression = suppressAgentCompletionHandling(session.id);
  try {
    const run = await awaitCompletion(session.id, async () => {
      await useAgentStore.getState().queueAgentRun(
        session.id,
        withSharedContext(
          spreadsheetBinding.promptContext
            ? `${prompt}\n\n${spreadsheetBinding.promptContext}`
            : prompt,
          formatSharedContextForPrompt(sharedContext)
        ),
        config
      );
    });
    return { ...run, originNodeId };
  } finally {
    releaseCompletionSuppression();
  }
}

// The analysis for a grounded run is built from the run itself: the loop's
// answer plus the citation records its ledger resolved for that answer's
// markers. No second retrieval happens — pairing a loop answer with a
// separate one-shot's citations mislabels every chip.
function analysisFromRun(
  query: string,
  mode: GrMode,
  run: GroundedRunResult
): GrAnalysis {
  const answer = run.content.trim();
  return {
    query,
    mode,
    answer,
    citations: run.citations,
    claims: [],
    contradictions: [],
    unsupported: outputSuggestsUnsupported(answer),
  };
}

// Rescue path: despite the profile rules, the loop occasionally ends on a
// "your source is still importing" status message — or dies with an empty
// answer. Fall back to the one-shot indexed analysis — whose citations
// match its own answer — rather than persisting a useless status line. It
// answers on the run's provider, never another one (POL-03).
async function rescueUngroundedAnswer(
  sessionId: string,
  projectId: string,
  query: string,
  mode: GrMode,
  run: GroundedRunResult,
  provider: WorkroomRunProvider
): Promise<GrAnalysis | null> {
  const trimmed = run.content.trim();
  if (trimmed && !outputSuggestsPendingImport(trimmed)) return null;
  // A failed rescue cannot promote the original pending status to an answer.
  const fallback = await api.grAnalyze({
    sessionId,
    projectId,
    query,
    mode,
    provider,
    originNodeId: run.originNodeId,
  });
  const answer = chooseGroundedAnswer(run.content, fallback.answer);
  if (answer !== trimmed) {
    return {
      ...fallback,
      answer,
      unsupported: fallback.unsupported || outputSuggestsUnsupported(answer),
    };
  }
  return null;
}

/** Captured by the composer together with the model recorded on the ledger run. */
export interface SubmittedResearchRun {
  project: Project;
  session: Session;
  provider: WorkroomRunProvider;
}

export async function runGrAnalysis(args: {
  projectId: string;
  query: string;
  mode: GrMode;
  submittedRun?: SubmittedResearchRun;
}, dependencies: {
  awaitCompletion?: AwaitGrCompletion;
} = {}): Promise<GrAnalysis> {
  // A selected project folder is already an explicit user trust boundary.
  // Keep its document-like files synchronized with the GR book so users do
  // not have to import the same Word/PDF/Office files a second time.
  let projectDocumentSync: GrAnalysis['projectDocumentSync'];
  try {
    projectDocumentSync = await api.grSyncProjectDocuments(args.projectId);
  } catch (error) {
    console.warn('failed to synchronize project documents for Grounded Research', error);
  }
  const { project, session } = args.submittedRun ?? await ensureSurfaceSession({
    surface: 'workroom',
    projectId: args.projectId,
    sessionType: 'chat',
    provider: groundedResearchSessionProvider(useSettingsStore.getState().settings),
  });
  const runProvider = args.submittedRun?.provider ?? workroomThreadProvider(
    session,
    useSettingsStore.getState().settings,
    'grounded_research'
  );
  const run = await runGrLoop(
    project,
    session,
    runProvider,
    buildGrPrompt(args.query, args.mode),
    dependencies.awaitCompletion
  );
  const rescued = await rescueUngroundedAnswer(session.id, args.projectId, args.query, args.mode, run, runProvider);
  return {
    ...(rescued ?? analysisFromRun(args.query, args.mode, run)),
    projectDocumentSync,
  };
}
