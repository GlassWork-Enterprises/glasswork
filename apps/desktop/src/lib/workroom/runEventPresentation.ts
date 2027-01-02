import { recoverableRunStopLabel } from '@/lib/runStopReason';
import type { ConversationRunEvent } from '@/lib/services/conversationService';
import type { AgentSession, AgentStep } from '@/stores/agentStore';
import type { ServiceUsage } from '@/stores/agent/types';
import type {
  AgentRunMode,
  WorkroomRunActivityEvent,
  WorkroomRunLane,
  WorkroomRunLog,
  WorkroomRunTechnicalDetail,
} from '@/stores/surfaceSessionStore';
import {
  presentRunTechnicalEvidence,
  type RunTechnicalEvidence,
} from '@/lib/workroom/runTechnicalEvidence';

export const ITERATION_BUDGET_NOTICE_PHASE = 'iteration_budget_notice';
const ITERATION_BUDGET_NOTICE_LABEL = 'Run nearing its turn limit';

/** Every AgentSession field live run presentation reads. The readers below
 *  take the Pick, so a new read is a type error until its key lands here,
 *  and the skip predicate compares exactly these keys. */
export const AGENT_RUN_PRESENTATION_KEYS = [
  'steps',
  'todos',
  'streamingAnswer',
  'streamingReasoning',
  'streamingReasoningIteration',
  'turnReasoning',
] as const satisfies readonly (keyof AgentSession)[];

export type AgentRunPresentationSession = Pick<AgentSession, (typeof AGENT_RUN_PRESENTATION_KEYS)[number]>;

/** The presentation inputs of a live session. The presenter asks only
 *  whether an answer is streaming, so the answer text is reduced to
 *  presence: token deltas then leave the inputs unchanged. */
export function agentRunPresentationInputs(session: AgentRunPresentationSession): AgentRunPresentationSession {
  return {
    steps: session.steps,
    todos: session.todos,
    streamingAnswer: session.streamingAnswer.trim() ? 'answer' : '',
    streamingReasoning: session.streamingReasoning,
    streamingReasoningIteration: session.streamingReasoningIteration,
    turnReasoning: session.turnReasoning,
  };
}

/** True when live run presentation would render the same output for both
 *  sessions, so a store update can skip re-projecting the run. */
export function agentRunPresentationUnchanged(
  previous: AgentRunPresentationSession,
  next: AgentRunPresentationSession,
): boolean {
  const before = agentRunPresentationInputs(previous);
  const after = agentRunPresentationInputs(next);
  return AGENT_RUN_PRESENTATION_KEYS.every((key) => before[key] === after[key]);
}

/** Reverse linear search. The app targets ES2020, so the native
 *  Array.prototype.findLast / findLastIndex (ES2023) are unavailable. */
function findLastIndex<T>(items: readonly T[], predicate: (item: T) => boolean): number {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    if (predicate(items[index])) return index;
  }
  return -1;
}

function findLast<T>(items: readonly T[], predicate: (item: T) => boolean): T | undefined {
  const index = findLastIndex(items, predicate);
  return index >= 0 ? items[index] : undefined;
}

export function isRunNotice(phase: unknown): boolean {
  return phase === 'ledger_write_failed' || phase === ITERATION_BUDGET_NOTICE_PHASE;
}

function progressIsWarning(phase: unknown): boolean {
  return phase === 'provider_retry' || isRunNotice(phase);
}

function eventCategory(event: ConversationRunEvent): WorkroomRunActivityEvent['category'] {
  const eventType = event.eventType;
  if (eventType === 'context_compaction') return 'context';
  if (eventType === 'thinking' || eventType === 'model_usage') return 'thinking';
  if (eventType === 'progress') return 'progress';
  if (eventType === 'model_turn' || eventType === 'model_request' || eventType === 'model_fallback') return 'model';
  if (eventType === 'approval_requested' || eventType === 'approval_resolved') return 'review';
  if (eventType === 'file_read') return 'read';
  if (eventType === 'file_write') return 'review';
  if (eventType === 'search') return 'search';
  if (eventType === 'web_research' || eventType === 'url_fetch') return 'web';
  if (eventType === 'terminal') return 'command';
  if (eventType === 'tool_call' || eventType === 'tool_result') return categoryForToolName(toolNameFromDetail(event.detail));
  if (eventType === 'output_created') return 'result';
  if (eventType === 'error') return 'tool';
  return 'tool';
}

export function runEventsToActivity(events: ConversationRunEvent[]): WorkroomRunActivityEvent[] {
  const activity: WorkroomRunActivityEvent[] = [];
  const lifecycleInputs = new Map<string, string>();
  for (const event of events) {
    if (event.eventType === 'service_usage') {
      activity.push(serviceUsageActivity(event.detail?.usage, event.id,
        Date.parse(event.startedAt) || Date.now(), [event.id]));
      continue;
    }
    if (event.eventType === 'model_usage') continue;
    if (event.eventType === 'model_request' || event.eventType === 'model_turn') continue;
    if (event.eventType === 'citations_resolved') continue;
    if (event.eventType === 'progress' && event.detail?.phase === 'drafting_tool_call') continue;
    const toolName = toolNameFromDetail(event.detail);
    const iterationBudgetNotice = event.eventType === 'progress' &&
      event.detail?.phase === ITERATION_BUDGET_NOTICE_PHASE;
    const lifecycleKey = event.groupId && toolName
      ? `${event.runId}:${event.groupId}:${toolName}`
      : undefined;
    const ownInputPreview = cleanDetailValue(event.detail?.inputPreview) ?? undefined;
    if (lifecycleKey && ownInputPreview) lifecycleInputs.set(lifecycleKey, ownInputPreview);
    if (event.detail?.phase === 'prepared') continue;
    // Executed calls already have their execution-end activity. A rejected
    // attempt has only this result. Its own flag avoids correlating repeated
    // tool names or legacy group IDs across unrelated calls.
    if (event.eventType === 'tool_result' && event.detail?.phase === 'result' &&
        (event.detail?.executed === true || event.status !== 'failed')) continue;
    if (toolNameFromDetail(event.detail) === 'todo_write' && event.status !== 'failed') continue;
    const inputPreview = ownInputPreview ?? (lifecycleKey ? lifecycleInputs.get(lifecycleKey) : undefined);
    const resultPreview = cleanDetailValue(event.detail?.resultPreview) ?? undefined;
    const presentedActivity = presentToolActivity(
      event.detail?.activity,
      toolName,
      resultPreview,
    );
    const failed =
      event.status === 'failed' ||
      event.eventType === 'error' ||
      event.detail?.isError === true ||
      presentedActivity.failed;
    const completed = failed || (
      event.detail?.phase !== 'started' &&
      (event.status === 'complete' || event.status === 'warning')
    );
    if (completed && lifecycleKey) lifecycleInputs.delete(lifecycleKey);
    // Approval is a decision, not execution. An interrupted attempt has no
    // confirmed result, even when its proposed input survived in the ledger.
    const approvalDecision = event.eventType === 'approval_requested' || event.eventType === 'approval_resolved';
    const interrupted = event.status === 'interrupted' || event.detail?.phase === 'interrupted';
    const toolPresentation = toolName && !approvalDecision && !interrupted
      ? presentToolOperation({
          toolName,
          input: parsePreviewJson(inputPreview),
          rawInput: inputPreview,
          rawResult: resultPreview,
          subjectOverride: presentedActivity.subject,
          actionOverride: presentedActivity.action,
          failed,
          completed,
          durationMs: numericDetail(event.detail?.durationMs),
          sourceEventId: event.id,
        })
      : null;
    const groundingReasons = event.eventType === 'grounding_warning' && Array.isArray(event.detail?.reasons)
      ? event.detail.reasons.filter((reason): reason is string => typeof reason === 'string' && reason.trim().length > 0)
      : [];
    const tone: WorkroomRunActivityEvent['tone'] =
      failed
        ? 'error'
        // A ledger row whose status IS a warning renders as one.
        // Grounding failures carried status 'complete' and rendered green.
        : interrupted || event.status === 'warning' || event.eventType === 'grounding_warning'
          ? 'warning'
        : event.eventType === 'model_fallback'
          ? 'warning'
        // Runtime cautions stay visible without implying terminal failure.
        : event.eventType === 'progress' && progressIsWarning(event.detail?.phase)
          ? 'warning'
        : event.eventType === 'output_created' || event.status === 'complete'
          ? 'success'
        : event.eventType === 'context_compaction'
          ? 'warning'
        : 'default';
    const durationMs = numericDetail(event.detail?.durationMs);
    // Preserve reasoning already present in durable traces so rebuilding the
    // immutable ledger loses nothing. The UI presentation boundary combines
    // contiguous fields into chronological, expandable Thinking disclosures.
    const reasoningText =
      event.eventType === 'thinking' && typeof event.detail?.reasoning === 'string'
        ? sanitizeReasoningText(event.detail.reasoning)
        : undefined;
    // The ledger keeps a failure's reason only as errorPreview; it becomes
    // the row's detail, as the live path's friendlyRunError(step.content).
    const errorReason = event.eventType === 'error' ? cleanDetailValue(event.detail?.errorPreview) : null;
    // Decision and interruption receipts must retain their own identity;
    // action aggregation infers execution from command-shaped details.
    const appendActivity = approvalDecision || interrupted
      ? (rows: WorkroomRunActivityEvent[], row: WorkroomRunActivityEvent) => { rows.push(row); }
      : mergeRunActivityEvent;
    appendActivity(activity, {
      id: event.id,
      label: toolPresentation?.label ?? (
        event.eventType === 'error' && recoverableRunStopLabel(event.detail?.errorCode as string | undefined) ? recoverableRunStopLabel(event.detail?.errorCode as string | undefined)!
          : iterationBudgetNotice ? ITERATION_BUDGET_NOTICE_LABEL
          : event.eventType === 'context_compaction' ? compactionLabel(event) : eventLabel(event)
      ),
      timestamp: Date.parse(event.startedAt) || Date.now(),
      category: toolPresentation?.category ?? eventCategory(event),
      tone: event.eventType === 'error' && recoverableRunStopLabel(event.detail?.errorCode as string | undefined) ? 'warning' : tone,
      duration: durationMs > 0 ? formatDurationMs(durationMs) : undefined,
      detail: toolPresentation?.nextStep ?? (
        interrupted
          ? 'Execution and effects are unconfirmed. Check the output before retrying.'
          : errorReason
          ? friendlyRunError(errorReason)
          : iterationBudgetNotice
          ? typeof event.detail?.contentPreview === 'string' ? event.detail.contentPreview : event.summary
          : reasoningText ? reasoningTitle(reasoningText) : presentedActivity.outcome
      ),
      verificationWarnings: event.eventType === 'grounding_warning'
        ? (groundingReasons.length > 0 ? groundingReasons
          : ['Some claims could not be verified against the sources read in this run.'])
        : undefined,
      fullText: reasoningText,
      groupId: event.groupId ?? undefined,
      sourceEventIds: [event.id],
      aggregationKey: toolPresentation?.aggregationKey,
      nextStep: toolPresentation?.nextStep,
      narrativeDetails: presentedActivity.details,
      progressPhase: event.eventType === 'progress'
        ? cleanDetailValue(event.detail?.phase) ?? undefined
        : undefined,
      technicalDetails: toolPresentation?.technicalDetails,
      technicalEvidence: toolPresentation?.technicalEvidence,
      details: reasoningText ? [] : eventDetails(interrupted && inputPreview
        ? { ...event, detail: { ...event.detail, inputPreview } }
        : event),
    });
  }
  const receipts = events.filter((event) => event.eventType === 'service_usage');
  const subtotal = serviceUsageSubtotalActivity(
    receipts.map((event) => event.detail?.usage),
    `${receipts[0]?.runId}:service_usage_subtotal`,
    Date.parse(receipts.at(-1)?.startedAt ?? '') || Date.now(),
    receipts.map((event) => event.id),
  );
  if (subtotal) activity.push(subtotal);
  return activity.filter((event) => event.label.trim().length > 0);
}

/** Keeps the legacy run-log shape compact while retaining reasoning-bearing
 *  rows for the typed presenter to combine into one disclosure. */
export function visibleRunActivityEvents(
  events: WorkroomRunActivityEvent[]
): WorkroomRunActivityEvent[] {
  return events.filter((event) => {
    if (event.tone === 'error' || event.tone === 'warning') return true;
    if (event.category === 'thinking') {
      return Boolean(event.details?.length || event.fullText);
    }
    return event.category !== 'model' && event.category !== 'context';
  });
}

/** Unwraps the `[{ output, error }]` tool result envelope into a short,
 *  readable preview (first few lines of output; error text when present).
 *  Partial failures (`{ error, output: [...] }`) show the error first, then
 *  one clean line per batched item instead of raw JSON. */
export function cleanToolResultPreview(
  raw?: string | null,
  maxLines = 6
): { text?: string; isError: boolean } {
  const value = raw?.trim();
  if (!value) return { isError: false };
  try {
    const parsed = JSON.parse(value.split('\n\n<system_reminder>', 1)[0]);
    const entry = Array.isArray(parsed) ? parsed[0] : parsed;
    if (entry && typeof entry === 'object' && !Array.isArray(entry) && ('output' in entry || 'error' in entry)) {
      const record = entry as Record<string, unknown>;
      const error = record.error;
      const errorText = typeof error === 'string' && error.trim() ? error.trim() : null;
      if (errorText && Array.isArray(record.output)) {
        const items = record.output
          .map(batchItemLine)
          .filter((line): line is string => Boolean(line))
          .slice(0, maxLines);
        return {
          text: [firstLine(errorText), ...items].join('\n'),
          isError: true,
        };
      }
      const output = typeof record.output === 'string' ? record.output : null;
      const text = errorText ?? output ?? undefined;
      return {
        text: text ? firstLines(text, maxLines) : undefined,
        isError: error != null,
      };
    }
  } catch {
    // not JSON; fall through to the raw text
  }
  return { text: firstLines(value, maxLines), isError: false };
}

interface WebResearchActivitySource {
  title: string;
  url: string;
  outcome: 'fetched' | 'snippet' | 'failed';
  reason?: string;
}

interface WebResearchActivity {
  kind: 'web_research';
  query: string;
  resultCount: number;
  fetchedCount: number;
  snippetCount: number;
  failedCount: number;
  sources: WebResearchActivitySource[];
}

type UserActionVerb =
  | 'review'
  | 'read'
  | 'update'
  | 'verify'
  | 'restore'
  | 'export'
  | 'create'
  | 'research'
  | 'search'
  | 'run'
  | 'calculate';

const USER_ACTION_VERBS = new Set<UserActionVerb>([
  'review', 'read', 'update', 'verify', 'restore', 'export', 'create',
  'research', 'search', 'run', 'calculate',
]);

interface UserActionActivity {
  kind: 'user_action';
  action?: UserActionVerb;
  subject?: string;
  summary?: string;
  details: string[];
  failed: boolean;
}

function userActionActivityFromValue(value: unknown): UserActionActivity | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (record.kind !== 'user_action') return null;
  return {
    kind: 'user_action',
    action: typeof record.action === 'string' && USER_ACTION_VERBS.has(record.action as UserActionVerb)
      ? record.action as UserActionVerb
      : undefined,
    subject: typeof record.subject === 'string' && record.subject.trim()
      ? record.subject.trim()
      : undefined,
    summary: typeof record.summary === 'string' && record.summary.trim()
      ? record.summary.trim()
      : undefined,
    details: Array.isArray(record.details)
      ? record.details.filter(
          (detail): detail is string => typeof detail === 'string' && detail.trim().length > 0,
        )
      : [],
    failed: record.failed === true,
  };
}

function webResearchActivityFromRaw(raw?: string | null): WebResearchActivity | null {
  const value = raw?.trim();
  if (!value) return null;
  try {
    const evidenceMarker = '\n\nCiteable evidence (numbers are stable for this entire run):';
    let root: unknown = JSON.parse(value.split(evidenceMarker, 1)[0]);
    if (Array.isArray(root)) root = root[0];
    if (root && typeof root === 'object' && !Array.isArray(root)) {
      const envelope = root as Record<string, unknown>;
      if (typeof envelope.output === 'string') {
        root = JSON.parse(envelope.output.split(evidenceMarker, 1)[0]);
      }
    }
    if (!root || typeof root !== 'object' || Array.isArray(root)) return null;
    const record = root as Record<string, unknown>;
    const results = record.results;
    if (!Array.isArray(results)) return null;
    let fetchedCount = 0;
    let snippetCount = 0;
    let failedCount = 0;
    const sources = results.flatMap((candidate): WebResearchActivitySource[] => {
      if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) return [];
      const entry = candidate as Record<string, unknown>;
      const title = textField(entry, ['title', 'url', 'canonicalUrl']) ?? 'web result';
      const fetchStatus = typeof entry.fetchStatus === 'string' ? entry.fetchStatus : null;
      const error = typeof entry.error === 'string' ? entry.error : null;
      const hasExtractedText = typeof entry.text === 'string' && entry.text.trim().length > 0;
      const url = textField(entry, ['canonicalUrl', 'finalUrl', 'url', 'requestedUrl']) ?? '';
      if (fetchStatus === 'fetched' || (!error && hasExtractedText)) {
        fetchedCount += 1;
        return [{ title, url, outcome: 'fetched' }];
      }
      const hasSnippet = ['snippet', 'searchSnippet'].some(
        (key) => typeof entry[key] === 'string' && String(entry[key]).trim().length > 0,
      );
      if (hasSnippet) snippetCount += 1;
      else failedCount += 1;
      return [{
        title,
        url,
        outcome: hasSnippet ? 'snippet' : 'failed',
        reason: fetchStatus === 'timeout' || /timed? out/i.test(error ?? '')
          ? 'page timed out'
          : fetchStatus === 'blocked'
            ? 'page blocked'
            : fetchStatus === 'http_error' && typeof entry.status === 'number'
              ? `HTTP ${entry.status}`
              : error ? firstLine(error) : 'page fetch failed',
      }];
    });
    return {
      kind: 'web_research',
      query: typeof record.query === 'string' ? record.query : '',
      resultCount: results.length,
      fetchedCount,
      snippetCount,
      failedCount,
      sources,
    };
  } catch {
    return null;
  }
}

function webResearchActivityFromValue(value: unknown): WebResearchActivity | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (record.kind !== 'web_research') return null;
  const sources = Array.isArray(record.sources)
    ? record.sources.flatMap((candidate): WebResearchActivitySource[] => {
        if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) return [];
        const source = candidate as Record<string, unknown>;
        const outcome = source.outcome;
        if (outcome !== 'fetched' && outcome !== 'snippet' && outcome !== 'failed') return [];
        return [{
          title: typeof source.title === 'string' ? source.title : 'Web result',
          url: typeof source.url === 'string' ? source.url : '',
          outcome,
          reason: typeof source.reason === 'string' ? source.reason : undefined,
        }];
      })
    : [];
  return {
    kind: 'web_research',
    query: typeof record.query === 'string' ? record.query : '',
    resultCount: numericDetail(record.resultCount),
    fetchedCount: numericDetail(record.fetchedCount),
    snippetCount: numericDetail(record.snippetCount),
    failedCount: numericDetail(record.failedCount),
    sources,
  };
}

function toolActivityOutcome(value: unknown): string | undefined {
  const activity = webResearchActivityFromValue(value);
  if (!activity) return undefined;
  const parts = [
    activity.fetchedCount > 0
      ? `${activity.fetchedCount} page${activity.fetchedCount === 1 ? '' : 's'} fetched`
      : null,
    activity.snippetCount > 0
      ? `${activity.snippetCount} snippet${activity.snippetCount === 1 ? '' : 's'} retained`
      : null,
    activity.failedCount > 0
      ? `${activity.failedCount} failed`
      : null,
  ].filter((part): part is string => Boolean(part));
  if (parts.length > 0) return parts.join(' · ');
  return activity.resultCount > 0
    ? `${activity.resultCount} result${activity.resultCount === 1 ? '' : 's'}`
    : undefined;
}

function toolActivityDetails(value: unknown): string[] {
  const activity = webResearchActivityFromValue(value) ?? (
    value && typeof value === 'object' && !Array.isArray(value)
      ? value as WebResearchActivity
      : null
  );
  if (!activity || activity.kind !== 'web_research') return [];
  return activity.sources.map((source) => {
    const host = sourceHost(source.url);
    const identity = host ? `${source.title} (${host})` : source.title;
    if (source.outcome === 'fetched') return `Source: ${identity} — page fetched`;
    if (source.outcome === 'snippet') {
      return `Source: ${identity} — search snippet retained${source.reason ? `; ${source.reason}` : ''}`;
    }
    return `Source: ${identity} — unavailable${source.reason ? `; ${source.reason}` : ''}`;
  });
}

/** One presenter for the tool-owned result summary. Raw-result parsing is a
 * compatibility fallback for ledger rows written before `activity` existed. */
function presentToolActivity(
  value: unknown,
  toolName?: string,
  rawResult?: string | null,
): {
  action?: UserActionVerb;
  subject?: string;
  outcome?: string;
  details: string[];
  failed: boolean;
} {
  const userAction = userActionActivityFromValue(value);
  if (userAction) {
    return {
      action: userAction.action,
      subject: userAction.subject,
      outcome: userAction.summary,
      details: userAction.details,
      failed: userAction.failed,
    };
  }
  const activity = webResearchActivityFromValue(value) ?? (
    toolName === 'web_research' || toolName === 'search'
      ? webResearchActivityFromRaw(rawResult)
      : null
  );
  return {
    subject: activity?.query || undefined,
    outcome: activity ? toolActivityOutcome(activity) : undefined,
    details: activity ? toolActivityDetails(activity) : [],
    failed: false,
  };
}

function sourceHost(url: string): string | null {
  if (!url) return null;
  try {
    return new URL(url).hostname.replace(/^www\./, '');
  } catch {
    return null;
  }
}

const BATCH_ITEM_TARGET_KEYS = ['path', 'filePath', 'url', 'uri', 'query', 'pattern', 'command', 'target'];

function batchItemLine(item: unknown): string | null {
  if (typeof item === 'string') return truncateStatusDetail(firstLine(item));
  if (!item || typeof item !== 'object' || Array.isArray(item)) return null;
  const record = item as Record<string, unknown>;
  const input =
    record.input && typeof record.input === 'object' && !Array.isArray(record.input)
      ? (record.input as Record<string, unknown>)
      : null;
  const target =
    textField(record, BATCH_ITEM_TARGET_KEYS) ??
    (input ? textField(input, BATCH_ITEM_TARGET_KEYS) : null);
  const error = typeof record.error === 'string' && record.error.trim() ? firstLine(record.error) : null;
  if (record.success === false || error) {
    const message = error ?? 'failed';
    return truncateStatusDetail(target ? `${target}: ${message}` : message);
  }
  if (target) return truncateStatusDetail(target);
  const output = typeof record.output === 'string' && record.output.trim() ? firstLine(record.output) : null;
  return output ? truncateStatusDetail(output) : null;
}

function firstLine(value: string): string {
  return value.trim().split('\n')[0].trim();
}

function firstLines(value: string, maxLines: number): string {
  const lines = value.split('\n');
  if (lines.length <= maxLines) return value.trim();
  return `${lines.slice(0, maxLines).join('\n').trimEnd()}\n...`;
}

export function runEventsToRunLog(
  events: ConversationRunEvent[],
  lane: WorkroomRunLane | undefined,
  status: WorkroomRunLog['status'],
  completedAt?: number,
  /** A user stop or app-quit interruption records status 'done' in the
   * ledger, but the run never finished — the rebuilt log must not claim
   * 'Answered directly' under a 'Stopped.' or 'Run interrupted' line
   * (mirrors runHeadline's quiet-closure suppression). */
  quietClosure = false
): WorkroomRunLog | undefined {
  if (!lane) return undefined;
  const modelIdentity = modelIdentityFromRunEvents(events, lane);
  const toolUseCount = events.filter((event) =>
    event.detail?.phase === 'started' && toolNameFromDetail(event.detail) !== 'todo_write'
  ).length;
  const activity = runEventsToActivity(events);
  const modelDurationMs = events.reduce((total, event) => {
    if (
      (event.eventType !== 'model_request' && event.eventType !== 'model_turn') ||
      event.status !== 'complete'
    ) {
      return total;
    }
    return total + numericDetail(event.detail?.modelDurationMs);
  }, 0);
  if (
    !quietClosure &&
    status === 'done' &&
    toolUseCount === 0 &&
    modelDurationMs > 0 &&
    !events.some((event) => event.eventType === 'error' || event.status === 'failed')
  ) {
    activity.push(directAnswerActivity(lane, completedAt, modelDurationMs));
  }
  return {
    startedAt: lane.startedAt,
    completedAt,
    status,
    runMode: lane.runMode,
    ...modelIdentity,
    toolUseCount,
    stopReason: events.filter((event) => event.eventType === 'error').at(-1)?.detail?.errorCode as string | undefined,
    events: compactRunActivityEvents(activity, lane, status, completedAt, quietClosure),
  };
}

/**
 * Carry context-category events (run setup: prepared context, imported
 * sources) from an earlier log into a rebuilt one. Rebuilds derive from
 * agent steps, which never contain the host-side setup milestones.
 */
export function preserveContextActivity(
  existing: WorkroomRunLog | undefined,
  next: WorkroomRunLog | undefined,
): WorkroomRunLog | undefined {
  if (!existing || !next) return next;
  const existingContext = existing.events.filter((event) => event.category === 'context');
  if (existingContext.length === 0) return next;
  const nextIds = new Set(next.events.map((event) => event.id));
  const preserved = existingContext.filter((event) => !nextIds.has(event.id));
  if (preserved.length === 0) return next;
  return {
    ...next,
    events: [...preserved, ...next.events],
  };
}

const MAX_REASONING_SUMMARY_CHARS = 520;

/** Convert provider reasoning streams into a concise progress note. Raw model
 * scratch text stays ephemeral; only this bounded, privacy-filtered summary is
 * eligible for the durable conversation trace. */
export function summarizeReasoningForDisplay(value: string): string | undefined {
  const normalized = value
    .replace(/\*\*|__|`/g, '')
    .replace(/\s+/g, ' ')
    .trim();
  if (!normalized) return undefined;

  const sentences = normalized
    .split(/(?<=[.!?])\s+/)
    .map((sentence) => sentence.trim())
    .filter(Boolean)
    .filter((sentence) => !looksLikeInferredUserProfile(sentence));
  const actionPattern = /\b(check|verify|inspect|read|search|research|compare|analy|draft|summari|identify|found|need to|will|let me|i'll|i should)\w*/i;
  const candidates = sentences.filter((sentence) => actionPattern.test(sentence));
  const selected = (candidates.length > 0 ? candidates : sentences).slice(-3);
  let summary = selected.join(' ')
    .replace(/(^|[.!?]\s+)The user (?:is asking|wants|asked) (?:me )?to\s+/gi, "$1I'm working to ")
    .replace(/(^|[.!?]\s+)I need to\s+/gi, "$1Next I'll ")
    .replace(/(^|[.!?]\s+)Let me\s+/gi, "$1I'll ");
  if (summary.length <= MAX_REASONING_SUMMARY_CHARS) return summary;
  const clipped = summary.slice(0, MAX_REASONING_SUMMARY_CHARS - 1);
  const boundary = Math.max(clipped.lastIndexOf('. '), clipped.lastIndexOf(' '));
  summary = clipped.slice(0, boundary > 240 ? boundary : clipped.length).trimEnd();
  return `${summary}…`;
}

function looksLikeInferredUserProfile(sentence: string): boolean {
  return (
    /\bthe user (?:appears|seems|may|might) (?:to be|be|have)\b/i.test(sentence) ||
    /\bthe user is (?!asking\b|requesting\b|trying\b|looking\b|working\b)/i.test(sentence) ||
    /\bthe user's (?:name|identity|occupation|employer|job|role|personal preference)s?\b/i.test(
      sentence
    ) ||
    /\bbased on (?:the )?(?:username|home directory|file path|repository author)\b/i.test(sentence)
  );
}

/** Streamed reasoning belongs to a single model turn. Associate it only with
 *  the latest turn so the retained run record cannot mix model turns. */
function currentTurnReasoning(session: AgentRunPresentationSession | undefined): string | undefined {
  if (!session) return undefined;
  const reasoning = session.streamingReasoning.trim();
  if (!reasoning) return undefined;
  const stale = reasoningIterationIsStale(session, session.streamingReasoningIteration);
  return stale ? undefined : sanitizeReasoningText(reasoning);
}

function reasoningIterationIsStale(
  session: AgentRunPresentationSession,
  iteration: number | null
): boolean {
  const latestTurnStart = findLast(session.steps, (step) => step.type === 'turn_start');
  return (
    latestTurnStart?.iteration != null &&
    iteration != null &&
    iteration !== latestTurnStart.iteration
  );
}

/** Normalize provider-emitted reasoning before retaining and presenting it.
 *  The existing inferred-user-profile filter stays in force. */
export function sanitizeReasoningText(value: string): string | undefined {
  const cleaned = value.replace(/\*\*|__|`/g, '').trim();
  if (!cleaned) return undefined;
  const paragraphs = cleaned
    .split(/\n{2,}/)
    .map((paragraph) =>
      paragraph
        .split(/(?<=[.!?])\s+/)
        .filter((sentence) => !looksLikeInferredUserProfile(sentence))
        .join(' ')
        .trim()
    )
    .filter(Boolean);
  const text = paragraphs.join('\n\n').trim();
  return text || undefined;
}

/** Collapsed-row label tail: the first sentence of the reasoning, bounded. */
function reasoningTitle(text: string): string | undefined {
  const firstLine = text
    .split('\n')
    .map((line) => line.trim())
    .find(Boolean);
  if (!firstLine) return undefined;
  const sentence = firstLine.split(/(?<=[.!?])\s+/)[0]?.trim();
  if (!sentence) return undefined;
  return sentence.length <= 80 ? sentence : `${sentence.slice(0, 79).trimEnd()}…`;
}

export function agentSessionToRunLog(
  session: AgentRunPresentationSession | undefined,
  lane: WorkroomRunLane | undefined,
  status: WorkroomRunLog['status'],
  completedAt?: number,
  /** A user stop records status 'done', but the run never finished — the
   * empty-log fallback must say 'Run stopped', not 'Completed run'. */
  stopped?: boolean
): WorkroomRunLog | undefined {
  if (!lane) return undefined;
  const events: WorkroomRunActivityEvent[] = [];
  // Run-scope the live log: Workroom retries reuse the agent session id
  // and agentStore preserves steps across runs, so without this filter
  // every earlier failed run's retry/error rows replay inside the current
  // lane (the Workbench dock has always scoped this way).
  const steps = (session?.steps ?? []).filter(
    (step) => step.timestamp >= lane.startedAt
  );
  const modelIdentity = modelIdentityFromAgentSteps(steps, lane);
  // Retain completed turns' reasoning with their source turn; the typed
  // presentation combines these turn records into one disclosure.
  const archivedReasoning = new Map(
    (session?.turnReasoning ?? []).map((entry) => [entry.iteration, entry.text])
  );
  const reasoningAttached = new Set<number>();
  let currentIteration: number | null = null;
  for (const [index, step] of steps.entries()) {
    if (step.type === 'turn_start' && step.iteration != null) {
      currentIteration = step.iteration;
    }
    // A budget rejection emits a prepared call plus a failed completion but
    // deliberately no execution start. Collapse that lifecycle to the later
    // explicit "Skipped …" row so the live log never claims the tool ran.
    const nextStep = steps[index + 1];
    if (
      step.type === 'tool_call' &&
      nextStep?.type === 'tool_execution_end' &&
      nextStep.toolName === step.toolName &&
      isToolBudgetExhaustion(nextStep.toolResult)
    ) {
      continue;
    }
    const event = runActivityLabel(step, lane.runMode);
    if (!event) continue;
    if (
      step.type === 'thinking' &&
      currentIteration != null &&
      !reasoningAttached.has(currentIteration)
    ) {
      const archived = archivedReasoning.get(currentIteration);
      const text = archived ? sanitizeReasoningText(archived) : undefined;
      if (text) {
        reasoningAttached.add(currentIteration);
        event.fullText = text;
        event.detail = reasoningTitle(text);
      }
    }
    const previous = events[events.length - 1];
    if (
      step.type !== 'service_usage' &&
      // Tool starts and completions can share all visible text. Their typed
      // lifecycle and result evidence must reach the merger below.
      !event.aggregationKey &&
      event.tone !== 'error' &&
      previous?.label === event.label &&
      previous.detail === event.detail &&
      JSON.stringify(previous.details ?? []) === JSON.stringify(event.details ?? [])
    ) {
      continue;
    }
    mergeRunActivityEvent(events, event);
  }
  const receipts = steps.filter((step) => step.type === 'service_usage');
  const subtotal = serviceUsageSubtotalActivity(
    receipts.map((step) => step.serviceUsage),
    `${lane.startedAt}:service_usage_subtotal`,
    receipts.at(-1)?.timestamp ?? lane.startedAt,
  );
  if (subtotal) events.push(subtotal);
  // Retain current streamed reasoning on its source turn. Earlier turns
  // already carry archived text and the presenter combines them at render time.
  const reasoning = currentTurnReasoning(session);
  if (reasoning) {
    // Attach to the newest thinking row only when it has no text yet. An
    // archived row means we walked past the current turn: give the live
    // text its own row instead of clobbering history.
    const targetIndex = findLastIndex(events, (event) => event.category === 'thinking');
    if (targetIndex >= 0 && !events[targetIndex].fullText) {
      events[targetIndex] = {
        ...events[targetIndex],
        fullText: reasoning,
        detail: reasoningTitle(reasoning),
      };
    } else {
      events.push({
        id: `${lane.startedAt}:streaming_reasoning`,
        label: 'Thinking',
        category: 'thinking',
        fullText: reasoning,
        detail: reasoningTitle(reasoning),
        timestamp: Date.now(),
      });
    }
  }
  const toolUseCount = steps.filter((step) =>
    step.type === 'tool_execution_start' && step.toolName !== 'todo_write'
  ).length;
  const modelDurationMs = steps.reduce(
    (total, step) => total + (step.type === 'turn_end' ? (step.durationMs ?? 0) : 0),
    0
  );
  if (
    !stopped &&
    status === 'done' &&
    toolUseCount === 0 &&
    modelDurationMs > 0 &&
    !steps.some((step) => step.type === 'error' || step.type === 'run_stopped')
  ) {
    events.push(directAnswerActivity(lane, completedAt, modelDurationMs));
  }
  return {
    startedAt: lane.startedAt,
    completedAt,
    status,
    runMode: lane.runMode,
    ...modelIdentity,
    toolUseCount,
    stopReason: steps.filter((step) => step.type === 'error').at(-1)?.errorCode,
    events: compactRunActivityEvents(events, lane, status, completedAt, stopped),
  };
}

function modelIdentityFromRunEvents(
  events: ConversationRunEvent[],
  lane: WorkroomRunLane,
): Pick<WorkroomRunLog, 'providerType' | 'model' | 'effort'> {
  let providerType = lane.providerType;
  let model = lane.model;
  let effort: string | undefined;
  for (const event of events) {
    if (event.eventType === 'model_usage') {
      providerType = cleanDetailValue(event.detail?.providerType) ?? providerType;
      model = cleanDetailValue(event.detail?.model) ?? model;
      effort = cleanDetailValue(event.detail?.reasoningEffort) ?? effort;
    } else if (event.eventType === 'model_fallback') {
      providerType = cleanDetailValue(event.detail?.toProviderType) ?? providerType;
      model = cleanDetailValue(event.detail?.toModel) ?? model;
    }
  }
  return { ...modelIdentityFields(providerType, model), ...(effort ? { effort } : {}) };
}

function modelIdentityFromAgentSteps(
  steps: AgentStep[],
  lane: WorkroomRunLane,
): Pick<WorkroomRunLog, 'providerType' | 'model'> {
  let providerType = lane.providerType;
  let model = lane.model;
  for (const step of steps) {
    if (step.type !== 'model_fallback') continue;
    providerType = step.toProviderType?.trim() || providerType;
    model = step.toModel?.trim() || model;
  }
  return modelIdentityFields(providerType, model);
}

function modelIdentityFields(
  providerType?: string,
  model?: string,
): Pick<WorkroomRunLog, 'providerType' | 'model'> {
  return {
    ...(providerType ? { providerType } : {}),
    ...(model ? { model } : {}),
  };
}

function directAnswerActivity(
  lane: WorkroomRunLane,
  completedAt: number | undefined,
  modelDurationMs: number
): WorkroomRunActivityEvent {
  return {
    id: `${completedAt ?? Date.now()}:direct_answer`,
    label: 'Answered directly',
    detail: 'No external tools',
    details: [
      'Used the model and conversation context only; no files, web sources, connectors, or other tools were called.',
    ],
    duration: formatDurationMs(modelDurationMs),
    category: 'result',
    tone: 'success',
    timestamp: completedAt ?? lane.startedAt,
  };
}

export function workroomRunStatus(session: AgentRunPresentationSession | undefined, runMode?: AgentRunMode): string {
  if (!session) return runMode === 'plan' ? 'Drafting a plan...' : 'Gathering context...';
  const latest = findLast(
    session.steps,
    (step) => step.type !== 'user_message' && step.type !== 'thinking'
  );
  if (!latest) return runMode === 'plan' ? 'Drafting a plan...' : 'Gathering context...';

  if (latest.type === 'tool_call' || latest.type === 'tool_execution_start') return toolStatus(latest);
  if (latest.type === 'approval_needed') return 'Waiting for your approval';
  if (latest.type === 'model_fallback') return latest.toModel ? `Switched model to ${latest.toModel}...` : 'Switching model...';
  if (latest.type === 'progress') {
    if (latest.phase === 'drafting_tool_call') {
      return activeTodoStatus(session) ?? 'Preparing the next action…';
    }
    if (latest.phase === 'model_waiting') {
      if (session.streamingAnswer.trim()) return 'Writing response...';
      if (currentTurnReasoning(session)) return 'Thinking...';
      return 'Waiting for the model...';
    }
    return latest.content ? truncateStatusDetail(latest.content) : 'Working through the task...';
  }
  if (latest.type === 'tool_execution_end' || latest.type === 'tool_result') return 'Reviewing the result...';
  if (latest.type === 'plan') return 'Planning next steps...';
  if (latest.type === 'critic' || latest.type === 'verification') return 'Checking the answer...';
  if (latest.type === 'turn_start') {
    // The model turn is in flight: streamed deltas say what it is doing.
    if (session.streamingAnswer.trim()) return 'Writing response...';
    if (currentTurnReasoning(session)) return 'Thinking...';
    return runMode === 'plan' ? 'Drafting the plan...' : 'Thinking...';
  }
  if (latest.type === 'turn_end') return 'Preparing the next step...';
  if (latest.type === 'run_stopped') return latest.content ?? 'Run stopped.';
  if (latest.type === 'error') return 'Run failed.';
  if (latest.type === 'response') return 'Final response ready.';

  const todoStatus = activeTodoStatus(session);
  if (todoStatus) return todoStatus;
  return 'Thinking...';
}

export function formatRunDuration(ms: number): string {
  const totalSeconds = Math.max(1, Math.round(ms / 1000));
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const hours = Math.floor(totalSeconds / 3600);
  if (hours > 0) {
    const minutes = Math.floor((totalSeconds % 3600) / 60);
    const seconds = totalSeconds % 60;
    return seconds > 0 ? `${hours}h ${minutes}m ${seconds}s` : `${hours}h ${minutes}m`;
  }
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (seconds === 0) return `${minutes}m`;
  return `${minutes}m ${seconds}s`;
}

export function friendlyRunError(error: string): string {
  const stripped = error
    .replace(/^SimpleLoop run failed:\s*/i, '')
    .replace(/^llm\.chat failed at iteration \d+:\s*/i, '')
    .replace(/^[A-Za-z0-9 ._-]+ API error:\s*/i, '')
    .trim();
  // Limit handoffs are host-classified outcomes, not provider failures.
  if (stripped.startsWith('Run incomplete:') || stripped.includes('\n\nPartial answer:\n')) return stripped;
  // The host already wrote this failure's copy, including whether and why it
  // retried. The rewrites below guess at that, so they must not replace it.
  if (/GlassWork (?:did not retry|stopped after \d+ of \d+ tries)/i.test(stripped)) return stripped;
  if (/fallback model\(s\) also failed/i.test(stripped)) {
    return 'The selected model and fallback model were temporarily unavailable because the provider is overloaded. GlassWork retried both; try again in a moment or choose another provider.';
  }
  if (
    /temporarily unavailable|currently unavailable|high demand|overloaded|status"?\s*:\s*"?UNAVAILABLE|503/i.test(stripped)
  ) {
    return 'The selected model is temporarily unavailable because the provider is overloaded. GlassWork retried the request; try again in a moment or choose another model.';
  }
  if (/empty response|empty final answer|no response/i.test(stripped)) {
    return 'The selected model returned an empty response. Try again or choose another model.';
  }
  return stripped || error;
}

export function cleanActivityText(value?: string | null): string | undefined {
  const trimmed = value?.trim();
  if (!trimmed) return undefined;
  if (trimmed === '0' || trimmed.toLowerCase() === 'undefined' || trimmed.toLowerCase() === 'null') {
    return undefined;
  }
  return trimmed;
}

export function uniqueActivityDetails(details: string[]): string[] {
  const seen = new Set<string>();
  const next: string[] = [];
  for (const detail of details) {
    const value = cleanActivityText(detail);
    if (!value || seen.has(value)) continue;
    seen.add(value);
    next.push(value);
  }
  return next;
}

const HIDDEN_DETAIL_KEYS = new Set([
  'sessionId',
  'runId',
  'threadId',
  'iteration',
  'toolCallCount',
  'toolName',
  'phase',
  'startedAt',
  'finishedAt',
  'contentPreview',
  'inputPreview',
  'resultPreview',
  'durationMs',
  'isError',
]);

function eventLabel(event: ConversationRunEvent): string {
  const failedToolLabel = event.status === 'failed'
    ? toolFailureLabel(toolNameFromDetail(event.detail), cleanDetailValue(event.detail?.resultPreview) ?? cleanDetailValue(event.summary))
    : null;
  if (failedToolLabel) return failedToolLabel;
  const summary = cleanDetailValue(event.summary);
  if (summary && !['model_request', 'model_turn', 'file_write'].includes(event.eventType)) return summary;
  switch (event.eventType) {
    case 'thinking':
      return 'Thinking';
    case 'progress':
      return progressLabel(event);
    case 'model_turn':
    case 'model_request':
      return modelRequestLabel(event);
    case 'model_fallback':
      return modelFallbackLabel(event);
    case 'model_usage':
      return 'Recorded model usage';
    case 'approval_requested':
      return 'Requested approval';
    case 'approval_resolved':
      return event.status === 'failed' ? 'Approval denied' : 'Approval approved';
    case 'file_read':
      return 'Read files';
    case 'file_write':
      return 'Edited files';
    case 'search':
      return 'Searched';
    case 'web_research':
      return 'Researched the web';
    case 'url_fetch':
      return 'Fetched URL';
    case 'terminal':
      return 'Ran command';
    case 'output_created':
      return 'Created output';
    case 'error':
      return 'Run failed';
    default:
      return 'Used tool';
  }
}

function progressLabel(event: ConversationRunEvent): string {
  const content = cleanDetailValue(event.detail?.contentPreview) ?? cleanDetailValue(event.summary);
  return content ?? 'Updated progress';
}

function modelRequestLabel(event: ConversationRunEvent): string {
  const detail = event.detail ?? {};
  const iteration = numericDetail(detail.iteration);
  const summary = cleanDetailValue(event.summary);
  if (summary?.toLowerCase().startsWith('switched model to ')) {
    return summary;
  }
  if (event.status === 'complete') {
    const toolCallCount = numericDetail(detail.toolCallCount);
    if (toolCallCount > 0) {
      return `Model chose ${toolCallCount} tool${toolCallCount === 1 ? '' : 's'}`;
    }
    return 'Model produced the final answer';
  }
  return iteration > 0 ? 'Asked model for next step' : 'Asked model';
}

function modelFallbackLabel(event: ConversationRunEvent): string {
  const detail = event.detail ?? {};
  const toModel = cleanDetailValue(detail.toModel);
  const summary = cleanDetailValue(event.summary);
  return toModel ? `Switched model to ${toModel}` : summary || 'Switched model';
}

function eventDetails(event: ConversationRunEvent): string[] {
  if (event.eventType === 'context_compaction') return compactionDetails(event);
  const detail = event.detail ?? {};
  if (event.eventType === 'thinking') {
    const summary = cleanDetailValue(detail.summary);
    return summary ? [summary] : [];
  }
  if (event.eventType === 'model_request' || event.eventType === 'model_turn') {
    const rows = [
      numericDetail(detail.iteration) > 0 ? `turn: ${numericDetail(detail.iteration)}` : null,
      numericDetail(detail.toolCallCount) > 0 ? `tools requested: ${numericDetail(detail.toolCallCount)}` : null,
    ].filter((value): value is string => Boolean(value));
    return rows;
  }
  const rows = Object.entries(detail)
    .filter(([key]) => !HIDDEN_DETAIL_KEYS.has(key))
    .map(([key, value]) => {
      const cleaned = cleanDetailValue(value);
      if (!cleaned) return null;
      return `${formatDetailKey(key)}: ${cleaned}`;
    })
    .filter((value): value is string => Boolean(value));
  if ((detail.inputPreview || detail.resultPreview) && event.detail) {
    const inputPreview = cleanDetailValue(detail.inputPreview);
    const resultPreview = cleanDetailValue(detail.resultPreview);
    const input = parsePreviewJson(inputPreview);
    const toolName = toolNameFromDetail(event.detail);
    const command = textField(input, ['command', 'cmd', 'script']);
    const cwd = textField(input, ['cwd', 'workingDirectory']);
    const path = textField(input, ['path', 'filePath', 'url', 'uri', 'href', 'target', 'endpoint', 'query', 'pattern']);
    const exitCode = exitCodeFromText(resultPreview);
    const targetDetail = path && !command ? actionTargetDetail(toolName, path) : null;
    const cleanedResult = cleanToolResultPreview(resultPreview);
    const parallelReads = toolName === 'parallel_read' ? parallelReadTargets(input) : [];
    const inspectRequest = toolName === 'inspect' ? inspectRequestKind(input) : null;
    const extras = [
      ...detailList('Read', parallelReads, true),
      command ? `command: ${command}` : null,
      cwd ? `cwd: ${cwd}` : null,
      targetDetail,
      inspectRequest ? `request: ${inspectRequest}` : null,
      exitCode ? `exit code: ${exitCode}` : null,
      toolName !== 'web_research' && toolName !== 'search' && cleanedResult.text
        ? `output: ${cleanedResult.text}`
        : null,
    ].filter((value): value is string => Boolean(value));
    return uniqueActivityDetails([...extras, ...rows]);
  }
  return rows;
}

function cleanDetailValue(value: unknown): string | null {
  if (value == null || typeof value === 'object') return null;
  if (typeof value === 'number') {
    if (!Number.isFinite(value) || value === 0) return null;
    return String(value);
  }
  if (typeof value === 'boolean') return value ? 'yes' : null;
  return cleanActivityText(String(value)) ?? null;
}

function formatDetailKey(key: string): string {
  return key
    .replace(/([a-z])([A-Z])/g, '$1 $2')
    .replace(/_/g, ' ')
    .toLowerCase();
}

function compactionLabel(event: ConversationRunEvent): string {
  const detail = event.detail ?? {};
  const summarized = numericDetail(detail.summarizedMessages);
  const cleared = numericDetail(detail.clearedToolResults);
  if (summarized > 0) {
    return `Compacted context (${summarized} message${summarized === 1 ? '' : 's'} summarized)`;
  }
  if (cleared > 0) {
    return `Pruned context (${cleared} tool result${cleared === 1 ? '' : 's'} cleared)`;
  }
  return event.summary || 'Context compacted';
}

function compactionDetails(event: ConversationRunEvent): string[] {
  const detail = event.detail ?? {};
  const rows: string[] = [];
  const beforeTokens = numericDetail(detail.beforeTokens);
  const afterTokens = numericDetail(detail.afterTokens);
  const beforeCount = numericDetail(detail.beforeCount);
  const afterCount = numericDetail(detail.afterCount);
  const messageId = typeof detail.compactionMessageId === 'string' ? detail.compactionMessageId : null;
  const summaryPreview = typeof detail.summaryPreview === 'string' ? detail.summaryPreview : null;
  if (beforeTokens > 0 || afterTokens > 0) {
    rows.push(`tokens: ${formatTokens(beforeTokens)} -> ${formatTokens(afterTokens)}`);
  }
  if (beforeCount > 0 || afterCount > 0) {
    rows.push(`messages: ${beforeCount} -> ${afterCount}`);
  }
  if (messageId) rows.push(`ledger message: ${messageId}`);
  if (summaryPreview) rows.push(`summary: ${summaryPreview}`);
  return rows;
}

function numericDetail(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0;
}

function formatTokens(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`;
  if (value >= 1_000) return `${Math.round(value / 1_000)}k`;
  return `${value}`;
}

function truncateStatusDetail(value: string): string {
  const compact = value.replace(/\s+/g, ' ').trim();
  return compact.length > 72 ? `${compact.slice(0, 69)}...` : compact;
}

function readToolInput(toolInput?: string): Record<string, unknown> {
  if (!toolInput) return {};
  try {
    const parsed = JSON.parse(toolInput);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

function textField(input: Record<string, unknown>, keys: string[]): string | null {
  for (const key of keys) {
    const value = input[key];
    if (typeof value === 'string' && value.trim()) {
      return value.trim();
    }
  }
  return null;
}

function parallelReadTargets(input: Record<string, unknown>): string[] {
  const calls = Array.isArray(input.calls) ? input.calls : [];
  return calls.map((call) => {
    const record =
      call && typeof call === 'object' && !Array.isArray(call)
        ? (call as Record<string, unknown>)
        : {};
    const callInput =
      record.input && typeof record.input === 'object' && !Array.isArray(record.input)
        ? (record.input as Record<string, unknown>)
        : {};
    return textField(callInput, ['path', 'filePath', 'pattern', 'query', 'glob']) ?? 'file';
  });
}

function toolNameFromDetail(detail?: Record<string, unknown> | null): string | undefined {
  const toolName = detail?.toolName;
  return typeof toolName === 'string' && toolName.trim() ? toolName.trim() : undefined;
}

function categoryForToolName(toolName?: string): WorkroomRunActivityEvent['category'] {
  const normalized = (toolName ?? '').toLowerCase();
  if (normalized === 'file_read' || normalized === 'read_file' || normalized === 'parallel_read' || normalized === 'open_docx' || normalized === 'inspect_docx' || normalized === 'open_pptx' || normalized === 'inspect_pptx' || normalized === 'open_pdf' || normalized === 'inspect_pdf' || normalized === 'inspect') return 'read';
  if (
    normalized === 'file_write' ||
    normalized === 'file_edit' ||
    normalized === 'edit' ||
    normalized === 'write_file' ||
    normalized === 'edit_file' ||
    normalized === 'text_edit' ||
    normalized === 'spreadsheet_edit' ||
    normalized === 'docx_edit' ||
    normalized === 'apply_docx_edits' ||
    normalized === 'verify_docx_edits' ||
    normalized === 'save_docx' ||
    normalized === 'pptx_edit' ||
    normalized === 'apply_pptx_edits' ||
    normalized === 'verify_pptx_edits' ||
    normalized === 'save_pptx' ||
    normalized === 'pdf_edit' ||
    normalized === 'apply_pdf_edits' ||
    normalized === 'verify_pdf_edits' ||
    normalized === 'save_pdf' ||
    normalized === 'pdf_export' ||
    normalized === 'artifact_verify'
  ) return 'review';
  if (normalized === 'url_fetch' || normalized === 'web_research') return 'web';
  if (normalized === 'grep' || normalized === 'list_directory' || normalized.includes('search')) return 'search';
  if (normalized === 'bash' || normalized === 'shell' || normalized.includes('command')) return 'command';
  if (normalized === 'browser' || normalized.startsWith('browser_')) return 'browser';
  return 'tool';
}

function actionTargetDetail(toolName: string | undefined, target: string): string {
  const normalized = (toolName ?? '').toLowerCase();
  if (normalized === 'url_fetch') return `Fetched ${target}`;
  if (normalized === 'web_research' || normalized === 'search') return `Researched ${target}`;
  if (normalized === 'inspect') return `Inspected ${target}`;
  return `target: ${target}`;
}

interface ToolOperationInput {
  toolName: string;
  input: Record<string, unknown>;
  rawInput?: string;
  rawResult?: string;
  failed: boolean;
  completed: boolean;
  durationMs?: number;
  sourceEventId?: string;
  subjectOverride?: string;
  actionOverride?: UserActionVerb;
}

interface ToolOperationPresentation {
  label: string;
  category: WorkroomRunActivityEvent['category'];
  aggregationKey: string;
  nextStep?: string;
  technicalDetails: WorkroomRunTechnicalDetail[];
  technicalEvidence: RunTechnicalEvidence[];
}

/** Central tool-to-user-action map shared by durable run events and live
 * AgentSteps. Tool mechanics are emitted separately as technical details. */
function presentToolOperation(input: ToolOperationInput): ToolOperationPresentation {
  const toolName = input.toolName.toLowerCase();
  // SearchTool::scope_of defaults absent/blank/non-string scope to web.
  // A structured query establishes that contract; legacy rows with missing
  // arguments do not provide enough evidence to infer a search location.
  const searchScope = typeof input.input.scope === 'string' ? input.input.scope.trim().toLowerCase() : '';
  const hasSearchQuery = typeof input.input.query === 'string' && input.input.query.trim().length > 0;
  const webSearch = toolName === 'search' && (searchScope === 'web' || (!searchScope && hasSearchQuery));
  const target = textField(input.input, [
    'target', 'path', 'filePath', 'source', 'destination', 'url', 'uri', 'href', 'query', 'pattern', 'command', 'cmd',
  ]);
  const requestKind = toolName === 'inspect' ? inspectRequestKind(input.input) : null;
  const subject = input.subjectOverride ?? operationSubject(toolName, input.input, target);
  let label: string;

  if (input.actionOverride) {
    label = userActionLabel(input.actionOverride, subject);
  } else if (toolName === 'inspect') {
    if (requestKind === 'verify' || requestKind === 'check') {
      label = isSpreadsheetTarget(target)
        ? 'Verified formulas and balances'
        : `Verified ${withArticle(subject ?? 'the artifact')}`;
    } else if (isPdfTarget(target)) {
      label = `Read ${withArticle(subject ?? 'the PDF')}`;
    } else {
      label = `Reviewed ${withArticle(subject ?? (
        isSpreadsheetTarget(target) ? 'the workbook' : 'the requested material'
      ))}`;
    }
  } else if (toolName === 'spreadsheet_edit') {
    label = `Updated ${withArticle(subject ?? 'the spreadsheet')}`;
  } else if (toolName === 'verify_docx_edits') {
    label = 'Verified retained document edits';
  } else if (toolName === 'apply_docx_edits') {
    label = 'Updated retained document';
  } else if (toolName === 'save_docx') {
    label = `Saved ${withArticle(subject ?? 'the document')}`;
  } else if (toolName === 'verify_pdf_edits') {
    label = 'Verified retained PDF edits';
  } else if (toolName === 'apply_pdf_edits') {
    label = 'Updated retained PDF';
  } else if (toolName === 'save_pdf') {
    label = `Saved ${withArticle(subject ?? 'the PDF')}`;
  } else if (toolName === 'open_pdf' || toolName === 'inspect_pdf') {
    label = `Read ${withArticle(subject ?? 'the PDF')}`;
  } else if (toolName === 'open_docx' || toolName === 'inspect_docx') {
    label = `Read ${withArticle(subject ?? 'the document')}`;
  } else if (toolName === 'verify_pptx_edits') {
    label = 'Verified retained deck edits';
  } else if (toolName === 'apply_pptx_edits') {
    label = 'Updated retained deck';
  } else if (toolName === 'save_pptx') {
    label = `Saved ${withArticle(subject ?? 'the deck')}`;
  } else if (toolName === 'open_pptx' || toolName === 'inspect_pptx') {
    label = `Read ${withArticle(subject ?? 'the deck')}`;
  } else if (toolName === 'artifact_verify') {
    label = isSpreadsheetTarget(target)
      ? 'Verified formulas and balances'
      : `Verified ${withArticle(subject ?? 'the artifact')}`;
  } else if (toolName === 'pdf_export') {
    label = pdfExportLabel(input.input, subject);
  } else if (toolName === 'pdf_edit' || toolName === 'docx_edit' || toolName === 'pptx_edit') {
    label = `Updated ${withArticle(subject ?? 'the document')}`;
  } else if (['file_read', 'read_file', 'document_read', 'parallel_read'].includes(toolName)) {
    label = isPdfTarget(target)
      ? `Read ${withArticle(subject ?? 'the PDF')}`
      : `Reviewed ${withArticle(subject ?? 'the project files')}`;
  } else if (
    ['file_write', 'file_edit', 'edit', 'write_file', 'edit_file', 'text_edit'].includes(toolName)
  ) {
    label = `Updated ${withArticle(subject ?? 'the project files')}`;
  } else if (webSearch) {
    label = target ? `Searched the web for ${truncateStatusDetail(target)}` : 'Searched the web';
  } else if (toolName === 'web_research') {
    const query = target ?? subject;
    label = query ? `Researched ${truncateStatusDetail(query)}` : 'Researched the web';
  } else if (toolName === 'url_fetch') {
    label = subject ? `Read ${withArticle(subject)}` : 'Reviewed a web source';
  } else if (toolName === 'search' && !searchScope && !hasSearchQuery) {
    label = 'Searched';
  } else if (toolName === 'grep' || toolName === 'list_directory' || toolName === 'search') {
    const query = textField(input.input, ['query', 'pattern']);
    label = query
      ? `Searched the project for ${truncateStatusDetail(query)}`
      : target && target !== '.' && target !== './'
        ? `Searched ${truncateStatusDetail(target)}`
        : 'Searched the project';
  } else if (toolName === 'shell' && programActionLabel(input.input)) {
    label = programActionLabel(input.input) ?? '';
  } else if (toolName === 'bash' || toolName === 'shell' || toolName.includes('command')) {
    label = target ? `Ran ${commandPreview(target)}` : 'Ran a shell command';
  } else if (toolName === 'browser' || toolName.startsWith('browser_')) {
    label = target ? `Reviewed ${truncateStatusDetail(target)}` : 'Reviewed a page in the browser';
  } else if (toolName === 'calculator') {
    label = 'Calculated the result';
  } else if (toolName === 'python') {
    label = 'Ran Python';
  } else {
    label = subject ? `Updated ${withArticle(subject)}` : 'Completed the requested action';
  }

  const auditFailed = parsePreviewJson(input.rawResult).completion_state === 'audit_failed';
  const actionLabel = auditFailed
    ? `${label} · audit needs attention`
    : input.failed
      ? spreadsheetConflictPresentation(toolName, input.rawResult)?.label ?? commandExitLabel(toolName, input.rawResult, label) ?? failedActionLabel(label)
      : label;
  return {
    label: actionLabel,
    category: webSearch ? 'web' : categoryForToolName(toolName),
    aggregationKey: `${input.actionOverride ?? toolName}:${requestKind ?? (webSearch ? 'web' : '')}:${(subject ?? target ?? 'project').toLowerCase()}`,
    nextStep: input.failed ? toolFailureNextStep(toolName, input.rawResult) : undefined,
    technicalDetails: toolTechnicalDetails(input),
    // A start records intent, not an outcome. Otherwise merging its lifecycle
    // with a failed completion retains a contradictory success evidence card.
    technicalEvidence: input.completed || categoryForToolName(toolName) === 'command' ? presentRunTechnicalEvidence({
      toolName,
      input: input.input,
      result: input.rawResult,
      failed: input.failed,
      sourceEventId: input.sourceEventId,
    }).map((entry) => !input.completed && entry.kind === 'command_result'
      ? { ...entry, running: true } : entry) : [],
  };
}

function userActionLabel(action: UserActionVerb, subject?: string | null): string {
  const target = withArticle(subject ?? (
    action === 'review' ? 'the requested material'
      : action === 'read' ? 'the document'
        : action === 'update' ? 'the artifact'
          : action === 'verify' ? 'the artifact'
            : action === 'restore' || action === 'export' || action === 'create'
              ? 'the workbook'
              : 'the requested result'
  ));
  switch (action) {
    case 'review': return `Reviewed ${target}`;
    case 'read': return `Read ${target}`;
    case 'update': return `Updated ${target}`;
    case 'verify': return `Verified ${target}`;
    case 'restore': return `Restored ${target}`;
    case 'export': return `Exported ${target}`;
    case 'create': return `Created ${target}`;
    case 'research': return `Researched ${target}`;
    case 'search': return `Searched ${target}`;
    case 'run': return `Ran ${target}`;
    case 'calculate': return `Calculated ${target}`;
  }
}

/** pdf_export never edits an existing PDF: each action makes a new file
 * around one, or reads one, and its label says which. The call is the raw
 * one the model sent, so the action and output are read under every alias
 * the tool folds (its PDF_FIELD_ALIASES; a Rust LABEL LOCK checks this list)
 * and the action name is folded as the tool folds it (`createTextPdf` is
 * `create_text_pdf`). */
function pdfExportLabel(input: Record<string, unknown>, subject: string | null): string {
  const action = (textField(input, ['action', 'operation', 'op']) ?? '')
    .replace(/([a-z])([A-Z])/g, '$1_$2').replace(/[-\s]+/g, '_').toLowerCase();
  const output = textField(
    input,
    ['outputPath', 'output_path', 'output', 'output_file', 'outputFile', 'manifestPath'],
  );
  const made = operationSubject('pdf_export', input, output);
  const source = withArticle(subject ?? 'the PDF');
  switch (action) {
    case 'runtime_info': return 'Checked PDF renderer readiness';
    case 'ocr': return `Read ${source} with OCR`;
    case 'split': return `Split ${source} into pages`;
    case 'publish_manifest': return `Published ${withArticle(made ?? 'the PDF batch manifest')}`;
    default: return `Created ${made ? withArticle(made) : 'a PDF file'}`;
  }
}

function operationSubject(
  toolName: string,
  input: Record<string, unknown>,
  target: string | null,
): string | null {
  if (toolName === 'parallel_read') {
    const targets = parallelReadTargets(input);
    if (targets.length === 1) return humanizeSubject(basename(targets[0]));
    if (targets.length > 1) return `${targets.length} project files`;
  }
  if (['file_read', 'read_file', 'document_read'].includes(toolName)) {
    const targets = stringListField(input, ['paths', 'files', 'path', 'filePath']);
    if (targets.length === 1) return humanizeSubject(basename(targets[0]));
    if (targets.length > 1) return `${targets.length} project files`;
  }
  if (toolName === 'spreadsheet_edit') {
    const sheets = spreadsheetOperationSheets(input);
    if (sheets.length === 1) return humanizeSubject(sheets[0]);
  }
  if (target?.includes('!')) {
    const [, sheet] = target.split('!');
    if (sheet?.trim()) return humanizeSubject(sheet);
  }
  if (!target) return null;
  if (isOpaqueSpreadsheetResource(target)) return null;
  if (/^https?:\/\//i.test(target)) {
    try {
      return new URL(target).hostname.replace(/^www\./, '');
    } catch {
      return null;
    }
  }
  if (target === '.' || target === './') return 'the project root';
  if (target === 'runs') return 'the run history';
  if (target === 'sources') return 'the project sources';
  const name = basename(target);
  const withoutArtifactExtension = /\.(?:xlsx|xlsm|xls|xlsb|ods|csv|pdf|docx|pptx)$/i.test(name)
    ? name.replace(/\.[A-Za-z0-9]{1,8}$/u, '')
    : name;
  return humanizeSubject(withoutArtifactExtension);
}

function spreadsheetOperationSheets(input: Record<string, unknown>): string[] {
  const operations = Array.isArray(input.operations) ? input.operations : [];
  const sheets = operations.flatMap((operation): string[] => {
    if (!operation || typeof operation !== 'object' || Array.isArray(operation)) return [];
    const record = operation as Record<string, unknown>;
    const sheet = textField(record, ['sheet_name', 'sheet', 'name']);
    return sheet ? [sheet] : [];
  });
  return [...new Set(sheets)];
}

function stringListField(input: Record<string, unknown>, keys: string[]): string[] {
  for (const key of keys) {
    const value = input[key];
    if (Array.isArray(value)) {
      return value.filter((item): item is string => typeof item === 'string' && item.trim().length > 0);
    }
    if (typeof value === 'string' && value.trim()) return [value.trim()];
  }
  return [];
}

function humanizeSubject(value: string): string {
  return value.replace(/[_-]+/g, ' ').replace(/\s+/g, ' ').trim();
}

function withArticle(subject: string): string {
  if (/^the\b/i.test(subject) || /^\d+\b/.test(subject) || /\.[A-Za-z0-9]{1,8}$/u.test(subject)) {
    return subject;
  }
  return `the ${subject}`;
}

function isPdfTarget(target: string | null): boolean {
  return Boolean(target && /\.pdf(?:!|$)/i.test(target));
}

function isSpreadsheetTarget(target: string | null): boolean {
  return Boolean(
    target && (
      /\.(?:xlsx|xlsm|xls|xlsb|ods|csv)(?:!|$)/i.test(target) ||
      target.startsWith('sheet_model_') ||
      isOpaqueSpreadsheetResource(target) ||
      target.includes('!')
    )
  );
}

function isOpaqueSpreadsheetResource(target: string): boolean {
  const resource = target.split(/[!#/:]/, 1)[0]?.trim() ?? '';
  return /^(?:sheet_model_)?[a-f0-9]{24,}$/i.test(resource)
    || /^sheet_model_[a-z0-9_-]+$/i.test(resource);
}

/** A literal preview, not a shell parser or a claim about what a script did.
 * Keep the full command in the expandable evidence, not the timeline title. */
/** The shell tool's calls on a program that keeps running. Null for a command. */
function programActionLabel(input: Record<string, unknown>): string | null {
  const action = textField(input, ['action']);
  if (action === 'start') return `Started ${textField(input, ['label']) ?? 'a program'}`;
  if (action === 'check') return 'Checked a running program';
  if (action === 'stop') return 'Stopped a running program';
  return null;
}

function commandPreview(command: string): string {
  const firstLine = command.trim().split(/\r?\n/, 1)[0];
  const preview = firstLine.replace(/\s+/g, ' ');
  return preview.length > 100 ? `${preview.slice(0, 99)}…`
    : command.trim().includes('\n') ? `${preview} …` : preview;
}

/** The shell tool's own words for a command that ran and ended in failure
 *  (shell_tools.rs `failed_command_ending`): "Command exited with code N.",
 *  "Command was killed by signal N." or "Command ended without an exit
 *  code.". Rows recorded before the signal was named say "Command exited
 *  with code unknown.". EXIT LOCK in tests/contract_locks.rs checks every
 *  ending that function writes against this pattern. */
const COMMAND_EXIT_PATTERN =
  /^(?:error:\s*)?Command (?:exited with code (-?\d+)\b|was killed by signal (\d+)\b|exited with code unknown\b|ended without an exit code\b)/;

/** A command that ran and ended in failure did run: its row says how it
 *  ended, never "Couldn't run". Null for any other tool or result. */
function commandExitLabel(toolName: string | undefined, result: string | undefined, actionLabel?: string): string | null {
  const normalized = (toolName ?? '').toLowerCase();
  if (normalized !== 'bash' && normalized !== 'shell' && !normalized.includes('command')) return null;
  const match = result?.trim().match(COMMAND_EXIT_PATTERN);
  if (!match) return null;
  const [, code, signal] = match;
  const command = actionLabel?.startsWith('Ran ') && actionLabel !== 'Ran a shell command'
    ? `: ${actionLabel.slice(4)}` : '';
  if (code) return `Command failed${command}`;
  if (signal) return `Command terminated${command}`;
  return `Command ended unexpectedly${command}`;
}

/** {@link commandExitLabel} for a row, read from the tool and error it records. */
function rowCommandExitLabel(row: WorkroomRunActivityEvent, actionLabel?: string): string | null {
  const technical = (kind: WorkroomRunTechnicalDetail['kind']) =>
    row.technicalDetails?.find((detail) => detail.kind === kind)?.value;
  return commandExitLabel(technical('tool'), technical('error'), actionLabel);
}

function failedActionLabel(label: string): string {
  const replacements: [RegExp, string][] = [
    [/^Reviewed\b/, 'Couldn’t review'],
    [/^Read\b/, 'Couldn’t read'],
    [/^Updated\b/, 'Couldn’t update'],
    [/^Verified\b/, 'Couldn’t verify'],
    [/^Researched\b/, 'Couldn’t research'],
    [/^Searched\b/, 'Couldn’t search'],
    [/^Ran\b/, 'Couldn’t run'],
    [/^Calculated\b/, 'Couldn’t calculate'],
    [/^Restored\b/, 'Couldn’t restore'],
    [/^Exported\b/, 'Couldn’t export'],
    [/^Created\b/, 'Couldn’t create'],
    [/^Split\b/, 'Couldn’t split'],
    [/^Checked\b/, 'Couldn’t check'],
    [/^Started\b/, 'Couldn’t start'],
    [/^Stopped\b/, 'Couldn’t stop'],
    [/^Published\b/, 'Couldn’t publish'],
    [/^Completed\b/, 'Couldn’t complete'],
  ];
  for (const [pattern, replacement] of replacements) {
    if (pattern.test(label)) return label.replace(pattern, replacement);
  }
  return `Couldn’t complete: ${label}`;
}

function toolFailureNextStep(toolName: string, result?: string): string {
  const error = result?.toLowerCase() ?? '';
  const conflict = spreadsheetConflictPresentation(toolName, result);
  if (conflict) return conflict.nextStep;
  if (toolName === 'text_edit' && error.includes('could not find old_text')) {
    return 'The expected text no longer matches. Re-read the file, then apply the change to its current content.';
  }
  if (toolName === 'artifact_verify' || (
    toolName === 'inspect' && /"ok"\s*:\s*false/i.test(result ?? '')
  )) {
    return 'Fix the failed checks or report the mismatch, then verify the artifact again.';
  }
  if (toolName === 'bash' || toolName === 'shell' || toolName.includes('command')) {
    return 'Review the command output, fix the reported issue, then rerun the check.';
  }
  if (/not found|does not exist|no such file/.test(error)) {
    return 'Check that the file or resource still exists, then try again.';
  }
  if (/permission|not allowed|denied|outside/.test(error)) {
    return 'Review access to the target, then try the action again.';
  }
  if (/missing|invalid|required/.test(error)) {
    return 'Correct the target or input, then try the action again.';
  }
  return 'Review the technical error, correct the issue, and try the action again.';
}

function toolTechnicalDetails(input: ToolOperationInput): WorkroomRunTechnicalDetail[] {
  const sourceEventId = input.sourceEventId;
  return [
    { kind: 'tool', label: 'Tool', value: input.toolName, sourceEventId },
    ...(input.rawInput
      ? [{ kind: 'arguments' as const, label: 'Arguments', value: input.rawInput, sourceEventId }]
      : []),
    ...(input.durationMs && input.durationMs > 0
      ? [{
          kind: 'duration' as const,
          label: 'Duration',
          value: formatDurationMs(input.durationMs),
          sourceEventId,
        }]
      : []),
    ...(input.rawResult
      ? [{
          kind: input.failed ? 'error' as const : 'result' as const,
          label: input.failed ? 'Error' : 'Result',
          value: input.rawResult,
          sourceEventId,
        }]
      : []),
  ];
}

/** The inspect facade's request discriminator, for trace rows: a bare
 * string, an object with type/kind, or a distinctive-field shape. */
function inspectRequestKind(input: Record<string, unknown>): string | null {
  const request = input.request;
  if (typeof request === 'string') return request;
  if (request && typeof request === 'object' && !Array.isArray(request)) {
    const record = request as Record<string, unknown>;
    const typed = record.type ?? record.kind;
    if (typeof typed === 'string') return typed;
    if ('sql' in record || 'template' in record) return 'query';
    if ('expectedText' in record) return 'verify';
    if ('rules' in record || 'maxFindings' in record) return 'check';
    if ('highlight' in record || 'scale' in record) return 'render';
    return null;
  }
  return request == null ? 'summary' : null;
}

function parsePreviewJson(value?: string | null): Record<string, unknown> {
  if (!value) return {};
  try {
    const parsed = JSON.parse(value.split('\n\n<system_reminder>', 1)[0]);
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

function exitCodeFromText(value?: string | null): string | null {
  if (!value) return null;
  const match = value.match(/(?:exit(?:ed)?(?:\s+with)?\s+code|exit code)\s*[: ]\s*(-?\d+)/i);
  return match?.[1] ?? null;
}

export function spreadsheetConflictPresentation(toolName: string | undefined, result: string | null | undefined): { label: string; nextStep: string } | null {
  if (toolName?.toLowerCase() !== 'spreadsheet_edit' || !/\bSPREADSHEET_REVISION_CONFLICT\b/.test(result ?? '')) return null;
  return {
    label: 'Workbook changed — edit not applied',
    nextStep: 'Newer workbook edits were kept. Re-read the current cells and review the intended change before trying again.',
  };
}

function toolFailureLabel(toolName?: string, result?: string | null): string | null {
  const normalized = (toolName ?? '').toLowerCase();
  const lower = (result ?? '').toLowerCase();
  const conflict = spreadsheetConflictPresentation(toolName, result);
  if (conflict) return conflict.label;
  if (isToolBudgetExhaustion(result)) {
    return `Skipped ${(toolName ?? 'tool').replace(/_/g, ' ')}: tool-call budget exhausted`;
  }
  if (normalized === 'web_research' && lower.includes('missing non-empty')) {
    return 'Web research input was invalid';
  }
  if (normalized === 'url_fetch' && lower.includes("missing 'url' parameter")) {
    return 'URL fetch input was invalid';
  }
  return null;
}

function isToolBudgetExhaustion(result?: string | null): boolean {
  const lower = (result ?? '').toLowerCase();
  return lower.includes('tool-call budget') && lower.includes('is exhausted');
}

function formatDurationMs(value: number): string {
  if (!Number.isFinite(value) || value < 0) return '0ms';
  if (value < 1_000) return `${Math.round(value)}ms`;
  const seconds = value / 1_000;
  return seconds < 10 ? `${seconds.toFixed(1)}s` : `${Math.round(seconds)}s`;
}

function basename(value: string): string {
  return value.split(/[\\/]/).filter(Boolean).pop() ?? value;
}

function toolStatus(step: AgentStep): string {
  const input = readToolInput(step.toolInput);
  const presentation = presentToolOperation({
    toolName: step.toolName ?? 'tool',
    input,
    rawInput: step.toolInput,
    failed: false,
    completed: false,
  });
  return inProgressActionLabel(presentation.label);
}

function inProgressActionLabel(label: string): string {
  const replacements: [RegExp, string][] = [
    [/^Reviewed\b/, 'Reviewing'],
    [/^Read\b/, 'Reading'],
    [/^Updated\b/, 'Updating'],
    [/^Verified\b/, 'Verifying'],
    [/^Researched\b/, 'Researching'],
    [/^Searched\b/, 'Searching'],
    [/^Ran\b/, 'Running'],
    [/^Restored\b/, 'Restoring'],
    [/^Exported\b/, 'Exporting'],
    [/^Created\b/, 'Creating'],
    [/^Completed\b/, 'Completing'],
  ];
  for (const [pattern, replacement] of replacements) {
    if (pattern.test(label)) return `${label.replace(pattern, replacement)}…`;
  }
  return 'Working on the next action…';
}

function activeTodoStatus(session: AgentRunPresentationSession): string | null {
  const todo = session.todos.find((item) => item.status === 'in_progress');
  if (!todo) return null;
  const label = todo.activeForm ?? todo.content;
  return label.endsWith('...') ? label : `${label}...`;
}

function finalizeRunActivityEvent(event: WorkroomRunActivityEvent): WorkroomRunActivityEvent {
  const details = uniqueActivityDetails(event.details ?? []);
  const actionCount = countActionDetails(event.category, details);
  const single = actionCount <= 1 ? singleActionLabel(event.category, details) : null;
  let label = event.label;

  if (event.aggregationKey) {
    // A centralized semantic tool mapping already chose the user action.
    label = event.label;
  } else if (event.tone === 'error' && event.category === 'web' && event.label.includes('input was invalid')) {
    label = event.label;
  } else if (event.category === 'read') {
    label = event.label.startsWith('Prepared ')
      ? event.label
      : actionCount > 1
        ? `Read ${actionCount} files`
        : single ?? 'Read file';
  } else if (event.category === 'model') {
    label = event.label;
  } else if (event.category === 'review') {
    label = actionCount > 1 ? `Edited ${actionCount} files` : single ?? event.label;
  } else if (event.category === 'command') {
    label = actionCount > 1 ? `Ran ${actionCount} commands` : single ?? 'Ran command';
  } else if (event.category === 'search') {
    const hasExplicitSearchLabel = !['Search', 'Searched', 'Searched code'].includes(event.label);
    label = actionCount === 0 && hasExplicitSearchLabel
      ? event.label
      : actionCount > 1
        ? 'Searched code and listed files'
        : single ?? 'Searched code';
  } else if (event.category === 'web') {
    const fetchedCount = details.filter((detail) => detail.startsWith('Fetched ')).length;
    const fetched = fetchedCount > 0;
    const researched = details.some((detail) => detail.startsWith('Researched '));
    if (fetched) {
      label = fetchedCount > 1 ? `Fetched ${fetchedCount} web pages` : 'Fetched web page';
    } else if (researched) {
      label = actionCount > 1 ? `Researched ${actionCount} web results` : single ?? 'Researched the web';
    } else {
      label = actionCount > 1 ? `Searched ${actionCount} web results` : single ?? 'Searched the web';
    }
  } else if (event.category === 'browser') {
    label = actionCount > 1 ? `Used browser ${actionCount} times` : single ?? 'Used browser';
  } else if (event.category === 'context') {
    label = event.label || 'Compacted context';
  }

  return {
    ...event,
    label,
    detail: cleanActivityText(event.detail),
    details: details.length > 0 ? details : undefined,
  };
}

/** Expanded work-log details without repeating the row's primary label. */
export function runActivityDetailsForDisplay(event: WorkroomRunActivityEvent): string[] {
  const label = cleanActivityText(event.label);
  return uniqueActivityDetails(event.details ?? []).filter(
    (detail) => cleanActivityText(detail) !== label
  );
}

const ACTION_DETAIL_PREFIXES: Record<string, RegExp> = {
  read: /^(Read|Inspected)\b/,
  review: /^Edited\b/,
  command: /^Ran\b/,
  search: /^(Searched|Listed)\b/,
  web: /^(Searched|Fetched|Researched)\b/,
  browser: /^Used browser\b/,
};

function countActionDetails(
  category: WorkroomRunActivityEvent['category'],
  details: string[]
): number {
  const pattern = category ? ACTION_DETAIL_PREFIXES[category] : undefined;
  if (!pattern) return 0;
  return details.filter((detail) => pattern.test(detail)).length;
}

/** Codex-style "<Verb> <primaryArg>" label when the row covers exactly one
 *  action; falls back to the command/target details on the durable path. */
function singleActionLabel(
  category: WorkroomRunActivityEvent['category'],
  details: string[]
): string | null {
  const pattern = category ? ACTION_DETAIL_PREFIXES[category] : undefined;
  const action = pattern ? details.find((detail) => pattern.test(detail)) : undefined;
  if (action) return action;
  const prefixed = (prefix: string) =>
    details.find((detail) => detail.startsWith(`${prefix}: `))?.slice(prefix.length + 2);
  if (category === 'command') {
    const command = prefixed('command');
    if (command) return `Ran ${truncateStatusDetail(command)}`;
  }
  const target = prefixed('target');
  if (!target) return null;
  if (category === 'read') return `Read ${truncateStatusDetail(basename(target))}`;
  if (category === 'review') return `Edited ${truncateStatusDetail(basename(target))}`;
  if (category === 'search') return `Searched ${truncateStatusDetail(target)}`;
  if (category === 'web') return `Fetched ${truncateStatusDetail(target)}`;
  return null;
}

function compactRunActivityEvents(
  events: WorkroomRunActivityEvent[],
  lane: WorkroomRunLane,
  status: WorkroomRunLog['status'],
  completedAt?: number,
  /** A user stop (or app-quit interruption) records status 'done', but the
   * run never finished — an empty log must not claim 'Completed run'. */
  stopped?: boolean
): WorkroomRunActivityEvent[] {
  const meaningful = visibleRunActivityEvents(events).filter((event) => {
    if (event.tone === 'error' || event.tone === 'warning') return true;
    if (
      event.category === 'result' &&
      event.tone === 'success' &&
      event.label !== 'Answered directly'
    ) {
      return false;
    }
    return true;
  });
  if (meaningful.length > 0) return meaningful;

  if (status === 'running') {
    return [{
      id: `${lane.startedAt}:thinking`,
      label: lane.runMode === 'plan' ? 'Thinking through the plan' : 'Thinking',
      category: 'progress',
      timestamp: lane.startedAt,
    }];
  }

  if (status === 'failed') {
    return [{
      id: `${completedAt ?? Date.now()}:failed`,
      label: 'Run failed',
      tone: 'error',
      timestamp: completedAt ?? Date.now(),
    }];
  }

  if (stopped) {
    return [{
      id: `${completedAt ?? Date.now()}:stopped`,
      label: 'Run stopped',
      category: 'result',
      tone: 'warning',
      timestamp: completedAt ?? Date.now(),
    }];
  }

  return [{
    id: `${completedAt ?? Date.now()}:completed`,
    label: 'Completed run',
    category: 'result',
    tone: 'success',
    timestamp: completedAt ?? Date.now(),
  }];
}

function mergeRunActivityEvent(
  events: WorkroomRunActivityEvent[],
  event: WorkroomRunActivityEvent
) {
  const toneBlocksMerge = (candidate?: WorkroomRunActivityEvent) =>
    candidate?.tone === 'error' || candidate?.tone === 'warning';
  let groupIndex = -1;
  // A durable group id identifies one lifecycle on new traces, but older
  // traces grouped every invocation of the same tool together. Only a
  // completed event may reach back to its running row; a new running event
  // always starts a fresh visible tool use.
  if (event.groupId && (event.tone === 'success' || event.tone === 'error')) {
    groupIndex = findLastIndex(
      events,
      (candidate) => candidate.groupId === event.groupId && !toneBlocksMerge(candidate)
        && !(event.category === 'command' && candidate.tone === 'success')
    );
  }
  const previous = events[events.length - 1];
  const terminalFailureCompletesPrevious =
    event.tone === 'error' &&
    previous?.tone !== 'success' &&
    previous?.tone !== 'error' &&
    previous?.tone !== 'warning';
  const startsAfterCompleted = previous?.tone === 'success' && event.tone !== 'success';
  const mergeIndex =
    groupIndex >= 0
      ? groupIndex
      : previous &&
          previous.category &&
          previous.category === event.category &&
          event.category !== 'model' &&
          event.category !== 'progress' &&
          event.category !== 'thinking' &&
          !startsAfterCompleted &&
          !(event.category === 'command' && previous.tone === 'success') &&
          !toneBlocksMerge(previous) &&
          (!toneBlocksMerge(event) || terminalFailureCompletesPrevious)
        ? events.length - 1
        : -1;
  if (mergeIndex < 0) {
    events.push(finalizeRunActivityEvent(event));
    return;
  }

  const target = events[mergeIndex];
  const merged = finalizeRunActivityEvent({
    ...target,
    label: event.tone === 'error'
      ? (target.aggregationKey
        ? rowCommandExitLabel(event, target.label) ?? failedActionLabel(target.label)
        : event.label)
      : event.detail || event.narrativeDetails?.length
        ? event.label
        : target.label || event.label,
    detail: event.detail ?? target.detail,
    tone: event.tone ?? target.tone,
    duration: event.duration ?? target.duration,
    timestamp: event.timestamp,
    aggregationKey: target.aggregationKey ?? event.aggregationKey,
    nextStep: event.nextStep ?? target.nextStep,
    sourceEventIds: uniqueActivityDetails([
      ...(target.sourceEventIds ?? []),
      ...(event.sourceEventIds ?? []),
    ]),
    details: uniqueActivityDetails([...(target.details ?? []), ...(event.details ?? [])]),
    technicalDetails: uniqueTechnicalDetails([
      ...(target.technicalDetails ?? []),
      ...(event.technicalDetails ?? []),
    ]),
    technicalEvidence: mergeTechnicalEvidence(target, event),
    narrativeDetails: uniqueActivityDetails([
      ...(target.narrativeDetails ?? []),
      ...(event.narrativeDetails ?? []),
    ]),
    progressPhase: event.progressPhase ?? target.progressPhase,
  });
  events[mergeIndex] = merged;
}

function uniqueTechnicalDetails(
  details: WorkroomRunTechnicalDetail[],
): WorkroomRunTechnicalDetail[] {
  const seen = new Set<string>();
  return details.filter((detail) => {
    const key = `${detail.kind}\u0000${detail.label}\u0000${detail.value}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function uniqueTechnicalEvidence(
  evidence: RunTechnicalEvidence[],
): RunTechnicalEvidence[] {
  const seen = new Set<string>();
  return evidence.filter((entry) => {
    const key = JSON.stringify(entry);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** Live completion has the result but no input. A merged start/end pair
 * must carry its command identity into the result card, not show two cards
 * with the final one labelled "Command". Never borrow from a finished call. */
function mergeTechnicalEvidence(startEvent: WorkroomRunActivityEvent, endEvent: WorkroomRunActivityEvent): RunTechnicalEvidence[] {
  const previous = (startEvent.technicalEvidence ?? []).filter((entry) =>
    !(entry.kind === 'command_result' && entry.running));
  const incoming = endEvent.technicalEvidence ?? [];
  const argumentsRows = (startEvent.technicalDetails ?? []).filter((item) => item.kind === 'arguments');
  const result = incoming.length === 1 ? incoming[0] : undefined;
  if (!['success', 'error', 'warning'].includes(startEvent.tone ?? '') && argumentsRows.length === 1
    && result?.kind === 'command_result' && result.command === 'Command') {
    const input = readToolInput(argumentsRows[0].value);
    const command = textField(input, ['command', 'cmd']);
    if (command) {
      return uniqueTechnicalEvidence([
        ...previous,
        { ...result, command, cwd: result.cwd ?? textField(input, ['cwd', 'workingDirectory']) ?? undefined },
      ]);
    }
  }
  return uniqueTechnicalEvidence([...previous, ...incoming]);
}

function detailList(prefix: string, values: string[], useBasename = false): string[] {
  return values.map((value) => `${prefix} ${truncateStatusDetail(useBasename ? basename(value) : value)}`);
}

function toolRunActivity(step: AgentStep): WorkroomRunActivityEvent | null {
  const timestamp = step.timestamp || Date.now();
  const input = readToolInput(step.toolInput);
  const rawToolName = step.toolName ?? 'tool';
  const toolName = rawToolName.toLowerCase();

  if (toolName === 'todo_write' && !step.isError) {
    return null;
  }

  // document_read may wait for approval after the call is drafted. Keep that
  // preflight visible, but never label it as executed before the gate opens.
  if (step.type === 'tool_call' && toolName === 'document_read') {
    const path = textField(input, ['path', 'filePath']);
    return {
      id: `${timestamp}:prepared:${rawToolName}`,
      label: 'Prepared document read',
      category: 'read',
      details: path ? [`Will read ${truncateStatusDetail(basename(path))}`] : undefined,
      timestamp,
    };
  }

  const resultActivity = presentToolActivity(step.activity, toolName, step.toolResult);
  const cleanedResult = cleanToolResultPreview(step.toolResult);
  const isError = Boolean((step.isError ?? cleanedResult.isError) || resultActivity.failed);
  const presentation = presentToolOperation({
    toolName: rawToolName,
    input,
    rawInput: step.toolInput,
    rawResult: step.toolResult,
    failed: isError,
    completed: step.type === 'tool_execution_end' || step.type === 'tool_result',
    durationMs: step.durationMs,
    subjectOverride: resultActivity.subject,
    actionOverride: resultActivity.action,
  });
  const readTargets = toolName === 'parallel_read'
    ? parallelReadTargets(input)
    : ['file_read', 'read_file', 'document_read'].includes(toolName)
      ? stringListField(input, ['paths', 'files', 'path', 'filePath'])
      : [];
  const supportingDetails = readTargets.length > 0
    ? detailList('Read', readTargets, true)
    : [];
  return {
    id: `${timestamp}:${step.type}:${rawToolName}`,
    label: presentation.label,
    category: presentation.category,
    aggregationKey: presentation.aggregationKey,
    nextStep: presentation.nextStep,
    detail: isError ? presentation.nextStep : resultActivity.outcome,
    narrativeDetails: resultActivity.details,
    details: supportingDetails.length > 0 ? supportingDetails : undefined,
    technicalDetails: presentation.technicalDetails,
    technicalEvidence: presentation.technicalEvidence,
    duration: step.durationMs != null ? formatDurationMs(step.durationMs) : undefined,
    tone: step.type === 'tool_execution_end' || step.type === 'tool_result'
      ? (isError ? 'error' : 'success') : undefined,
    timestamp,
  };
}

function serviceCost(value: unknown): { usage: Partial<ServiceUsage>; cost?: number; unknown: boolean; noCharge: boolean } {
  const usage = value && typeof value === 'object' ? value as Partial<ServiceUsage> : {};
  const cost = typeof usage.estimatedCostUsd === 'number' && Number.isFinite(usage.estimatedCostUsd) &&
    usage.estimatedCostUsd >= 0 ? usage.estimatedCostUsd : undefined;
  const noCharge = usage.usageStatus === 'knownNoCharge' && cost === 0;
  return { usage, cost, noCharge, unknown: !noCharge && (usage.usageStatus !== 'estimated' || cost === undefined) };
}

function serviceAmount(cost: number): string {
  if (cost > 0 && cost < 0.000001) return '<$0.000001';
  return `$${cost.toFixed(6).replace(/0+$/, '').replace(/\.$/, '.00')}`;
}

/** Derived only from raw service receipts, never from displayed activity rows.
 * Rebuilding the log cannot count its own subtotal or primary model metrics. */
function serviceUsageSubtotalActivity(
  values: unknown[], id: string, timestamp: number, sourceEventIds?: string[],
): WorkroomRunActivityEvent | undefined {
  if (values.length < 2) return undefined;
  const costs = values.map(serviceCost);
  const known = costs.reduce((sum, item) => sum + (item.cost ?? 0), 0);
  const unknown = costs.some((item) => item.unknown);
  const label = unknown
    ? `cost unknown${known > 0 ? `; partial estimate ${serviceAmount(known)}` : ''}`
    : `${serviceAmount(known)} estimated`;
  return {
    id, timestamp, sourceEventIds,
    progressPhase: 'service_usage_subtotal', category: 'progress',
    label: `Service subtotal: ${label}`,
    tone: unknown ? 'warning' : 'default',
    detail: `${values.length} service receipts; excludes primary model spend. Estimates are not an invoice.`,
    details: unknown ? ['One or more service charges are unknown; they are not treated as zero.'] : [],
  };
}

/** One presentation path for live events and replayed service receipts. Unknown
 * spend is visible even when the service failed or returned no usable sources. */
function serviceUsageActivity(
  value: unknown,
  id: string,
  timestamp: number,
  sourceEventIds?: string[],
): WorkroomRunActivityEvent {
  const { usage, cost, noCharge, unknown } = serviceCost(value);
  const provider = typeof usage.provider === 'string' ? usage.provider : 'Provider';
  const service = typeof usage.service === 'string' ? usage.service : 'service';
  const amount = cost === undefined ? undefined : serviceAmount(cost);
  const costLabel = noCharge ? '$0.00 (no charge)' : unknown
    ? `cost unknown${cost && amount ? `; partial estimate ${amount}` : ''}`
    : `${amount} estimated`;
  const details = [
    usage.model ? `Auxiliary model: ${usage.model}` : undefined,
    usage.searchCalls != null ? `Search calls: ${usage.searchCalls}` : 'Search call count unknown',
    usage.inputTokens != null ? `Input tokens: ${usage.inputTokens}` : undefined,
    usage.outputTokens != null ? `Output tokens: ${usage.outputTokens}` : undefined,
    usage.cachedInputTokens != null ? `Cached input tokens: ${usage.cachedInputTokens}` : undefined,
    usage.cacheWriteInputTokens != null ? `Cache write input tokens: ${usage.cacheWriteInputTokens}` : undefined,
    usage.totalTokens != null ? `Total service tokens: ${usage.totalTokens}` : undefined,
    usage.requestId ? `Request: ${usage.requestId}` : undefined,
    usage.accountId ? `Account reference: ${usage.accountId}` : undefined,
    usage.pricingBasis ? `Estimate basis: ${usage.pricingBasis}` : undefined,
  ].filter((line): line is string => Boolean(line));
  return {
    id, timestamp, sourceEventIds,
    progressPhase: 'service_usage',
    label: `${provider} ${service}: ${costLabel}`,
    category: 'progress',
    tone: unknown ? 'warning' : 'default',
    detail: unknown ? 'The service may have charged. This amount is not included as zero.' : 'Additional service usage; separate from the primary model.',
    details,
  };
}

function runActivityLabel(step: AgentStep, runMode?: AgentRunMode): WorkroomRunActivityEvent | null {
  const timestamp = step.timestamp || Date.now();
  switch (step.type) {
    case 'service_usage':
      return serviceUsageActivity(step.serviceUsage, `${timestamp}:service_usage:${step.serviceUsage?.requestId ?? 'request'}`, timestamp);
    case 'thinking':
      return {
        id: `${timestamp}:thinking`,
        label: runMode === 'plan' ? 'Thinking through the plan' : 'Thinking',
        category: 'thinking',
        timestamp,
      };
    case 'progress':
      if (step.phase === 'drafting_tool_call') return null;
      return {
        id: `${timestamp}:progress:${step.iteration ?? 'turn'}`,
        label: step.phase === ITERATION_BUDGET_NOTICE_PHASE
          ? ITERATION_BUDGET_NOTICE_LABEL : cleanActivityText(step.content) ?? 'Updated progress',
        detail: step.phase === ITERATION_BUDGET_NOTICE_PHASE ? step.content : undefined,
        category: 'progress',
        progressPhase: step.phase,
        tone: progressIsWarning(step.phase) ? 'warning' : undefined,
        details: step.phase ? [`phase: ${step.phase.replace(/_/g, ' ')}`] : undefined,
        timestamp,
      };
    case 'turn_start':
      return {
        id: `${timestamp}:model_request:${step.iteration ?? 'turn'}`,
        label: runMode === 'plan' ? 'Asked model for a plan' : 'Asked model for next step',
        category: 'model',
        detail: step.iteration ? `turn ${step.iteration}` : undefined,
        timestamp,
      };
    case 'turn_end':
      return {
        id: `${timestamp}:model_response:${step.iteration ?? 'turn'}`,
        label: step.toolCallCount && step.toolCallCount > 0
          ? `Model chose ${step.toolCallCount} tool${step.toolCallCount === 1 ? '' : 's'}`
          : 'Model produced the final answer',
        category: 'model',
        detail: step.iteration ? `turn ${step.iteration}` : undefined,
        tone: 'success',
        timestamp,
      };
    case 'model_fallback':
      return {
        id: `${timestamp}:model_fallback:${step.toModel ?? 'model'}`,
        label: step.toModel ? `Switched model to ${step.toModel}` : 'Switched model',
        category: 'model',
        detail: step.fromModel ? `Fallback from ${step.fromModel}` : undefined,
        tone: 'warning',
        timestamp,
      };
    case 'tool_call':
    case 'tool_execution_start':
    case 'tool_execution_end':
      return toolRunActivity(step);
    case 'tool_result':
      return step.executed === false && step.isError === true ? toolRunActivity(step) : null;
    case 'approval_needed':
      return {
        id: `${timestamp}:approval:${step.toolName ?? 'tool'}`,
        label: step.toolName
          ? `Waiting for approval: ${step.toolName.replace(/_/g, ' ')}`
          : 'Waiting for approval',
        category: 'review',
        tone: 'warning',
        timestamp,
      };
    case 'plan':
      return { id: `${timestamp}:plan`, label: 'Drafted a plan', category: 'result', timestamp };
    case 'critic':
      return { id: `${timestamp}:critic`, label: 'Checked the answer', category: 'review', timestamp };
    case 'verification':
      return { id: `${timestamp}:verification`, label: 'Verified the result', category: 'review', timestamp };
    case 'token':
      return null;
    case 'response':
      return { id: `${timestamp}:response`, label: 'Response ready', category: 'result', tone: 'success', timestamp };
    case 'error':
      return {
        id: `${timestamp}:error`,
        label: recoverableRunStopLabel(step.errorCode) ?? 'Run failed',
        detail: step.content ? friendlyRunError(step.content) : undefined,
        tone: recoverableRunStopLabel(step.errorCode) ? 'warning' : 'error',
        timestamp,
      };
    case 'run_stopped':
      return {
        id: `${timestamp}:stopped`,
        label: step.content ?? 'Run stopped',
        tone: 'warning',
        timestamp,
      };
    default:
      return null;
  }
}
