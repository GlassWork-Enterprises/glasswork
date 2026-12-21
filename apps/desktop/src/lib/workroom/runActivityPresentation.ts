import type { ToolCallRecord } from '@/lib/ipc/agent';
import type {
  WorkroomRunActivityEvent,
  WorkroomRunTechnicalDetail,
} from '@/stores/surfaceSessionStore';
import {
  presentRunTechnicalEvidence,
  type RunTechnicalEvidence,
} from '@/lib/workroom/runTechnicalEvidence';
import { ITERATION_BUDGET_NOTICE_PHASE, spreadsheetConflictPresentation } from './runEventPresentation';

export type RunActivityRowKind = 'milestone' | 'reasoning' | 'status';
export type RunActivityRowState = 'active' | 'success' | 'warning' | 'error';
export type RunActivityDetailKind = 'outcome' | 'scope';

export interface RunActivityDetail {
  kind: RunActivityDetailKind;
  text: string;
}

/** Typed UI contract. Raw run events and live AgentSteps are normalized before
 * reaching this boundary; React renders these rows without knowing tool names. */
export interface RunActivityPresentationRow {
  id: string;
  kind: RunActivityRowKind;
  state: RunActivityRowState;
  label: string;
  icon?: 'edit' | 'command' | 'image' | 'read';
  summary?: string;
  nextStep?: string;
  /** User-facing explanation shown before the nested technical disclosure. */
  details: RunActivityDetail[];
  /** Complete provider-emitted reasoning and model-authored progress text for
   * this contiguous Thinking run. The UI never shortens it. */
  thinkingText?: string;
  sourceEventIds: string[];
  technicalDetails: WorkroomRunTechnicalDetail[];
  technicalEvidence: RunTechnicalEvidence[];
  aggregationKey?: string;
}

export interface RunActivityPresentation {
  verificationWarnings: string[];
  rows: RunActivityPresentationRow[];
  current?: RunActivityPresentationRow;
}

interface PresentRunActivityOptions {
  running: boolean;
  currentStatus?: string | null;
  toolCalls?: ToolCallRecord[] | null;
}

const TRANSIENT_STATUS = /^(?:thinking|working|gathering context|asking model|preparing (?:the )?next step|reviewing (?:the )?(?:tool )?output|writing response|drafting .+|using .+|waiting for approval)(?:…|\.{3})?$/i;

/** The single event-to-row reducer used by every run surface. It keeps
 * provider-emitted reasoning in chronological runs, hides model bookkeeping,
 * groups adjacent repeated calls by semantic action, and produces at most one
 * live status row. */
export function presentRunActivity(
  events: WorkroomRunActivityEvent[],
  options: PresentRunActivityOptions,
): RunActivityPresentation {
  const rows: RunActivityPresentationRow[] = [];
  let activeThinkingIndex: number | undefined;
  let activeThinkingSegments: string[] = [];

  const closeThinking = () => {
    if (activeThinkingIndex == null) return;
    rows[activeThinkingIndex] = {
      ...rows[activeThinkingIndex],
      state: 'success',
    };
    activeThinkingIndex = undefined;
    activeThinkingSegments = [];
  };

  const appendThinking = (event: WorkroomRunActivityEvent, text: string) => {
    const normalized = text.trim();
    if (!normalized || activeThinkingSegments.at(-1) === normalized) return;
    const sourceEventIds = uniqueStrings(event.sourceEventIds ?? [event.id]);
    if (activeThinkingIndex == null) {
      activeThinkingSegments = [normalized];
      activeThinkingIndex = rows.length;
      rows.push({
        id: `reasoning:${event.id}`,
        kind: 'reasoning',
        state: options.running ? 'active' : 'success',
        label: 'Thinking',
        summary: firstSentence(normalized),
        details: [],
        thinkingText: normalized,
        sourceEventIds,
        technicalDetails: progressTechnicalDetails(event),
        technicalEvidence: [],
      });
      return;
    }
    activeThinkingSegments.push(normalized);
    const existing = rows[activeThinkingIndex];
    rows[activeThinkingIndex] = {
      ...existing,
      state: options.running ? 'active' : 'success',
      thinkingText: activeThinkingSegments.join('\n\n'),
      sourceEventIds: uniqueStrings([...existing.sourceEventIds, ...sourceEventIds]),
      technicalDetails: [
        ...existing.technicalDetails,
        ...progressTechnicalDetails(event),
      ],
      technicalEvidence: existing.technicalEvidence,
    };
  };

  for (const event of events) {
    if (event.category === 'thinking') {
      const text = event.fullText?.trim();
      if (text) appendThinking(event, text);
      continue;
    }
    if (!isServiceUsage(event) && event.category === 'progress' && event.tone !== 'warning' && event.tone !== 'error') {
      if (!isInfrastructureProgress(event)) appendThinking(event, event.label);
      continue;
    }
    if (!shouldShowMilestone(event, options.running)) continue;
    closeThinking();
    const row = eventToPresentationRow(event);
    const canAggregate = event.category !== 'command' && row.aggregationKey && row.state !== 'error' && row.state !== 'warning';
    const previous = rows.at(-1);
    // A retry must not turn the preceding failure into a successful card.
    const existingIndex = canAggregate && previous?.kind === 'milestone'
      && previous.state !== 'error' && previous.state !== 'warning'
      && previous.aggregationKey === row.aggregationKey
      ? rows.length - 1
      : undefined;
    if (existingIndex == null) {
      rows.push(row);
      continue;
    }

    const existing = rows[existingIndex];
    rows[existingIndex] = {
      ...existing,
      state: row.state,
      summary: row.summary ?? existing.summary,
      details: uniqueActivityDetails([...existing.details, ...row.details]),
      sourceEventIds: uniqueStrings([...existing.sourceEventIds, ...row.sourceEventIds]),
      // Do not deduplicate mechanics from repeated calls: identical retries
      // are still distinct evidence in the immutable run ledger.
      technicalDetails: [...existing.technicalDetails, ...row.technicalDetails],
      technicalEvidence: uniqueTechnicalEvidence([
        ...existing.technicalEvidence,
        ...row.technicalEvidence,
      ]),
    };
  }

  // Older cached rows may predate specific failure copy. Prefer the immutable
  // receipt when available; formatting must not depend on when the row was cached.
  for (const row of rows) {
    if (row.state !== 'error') continue;
    const details = technicalDetailsForRow(row, options.toolCalls ?? null);
    const tool = details.find((detail) => detail.kind === 'tool')?.value;
    const result = details.filter((detail) => detail.kind === 'error' || detail.kind === 'result').map((detail) => detail.value).join('\n');
    const conflict = spreadsheetConflictPresentation(tool, result);
    if (conflict) { row.label = conflict.label; row.nextStep = conflict.nextStep; }
  }
  if (!options.running) closeThinking();

  const currentStatus = options.running
    ? userFacingCurrentStatus(options.currentStatus)
    : undefined;
  const reasoningOwnsThinkingStatus = activeThinkingIndex != null && (
    /^Thinking(?:…|\.\.\.)?$/i.test(currentStatus ?? '') ||
    thinkingIncludesStatus(activeThinkingSegments, currentStatus)
  );
  return {
    verificationWarnings: uniqueStrings(events.flatMap((event) => event.verificationWarnings ?? [])),
    rows,
    current: currentStatus && !reasoningOwnsThinkingStatus
      && !rows.some((row) => row.state === 'active'
        && row.technicalEvidence.some((entry) => entry.kind === 'command_result' && entry.running))
      ? {
          id: 'current-run-status',
          kind: 'status',
          state: 'active',
          label: currentStatus,
          details: [],
          sourceEventIds: [],
          technicalDetails: [],
          technicalEvidence: [],
        }
      : undefined,
  };
}

function thinkingIncludesStatus(segments: string[], status?: string): boolean {
  const normalized = status?.trim();
  if (!normalized) return false;
  const prefix = normalized.endsWith('...') ? normalized.slice(0, -3).trimEnd() : normalized;
  return segments.some((segment) => segment === normalized || (
    prefix.length >= 24 && segment.startsWith(prefix)
  ));
}

function isServiceUsage(event: WorkroomRunActivityEvent): boolean {
  return event.progressPhase === 'service_usage' || event.progressPhase === 'service_usage_subtotal';
}

function shouldShowMilestone(event: WorkroomRunActivityEvent, running: boolean): boolean {
  if (isServiceUsage(event)) return event.label.trim().length > 0;
  if (event.category === 'thinking' || event.category === 'context') return false;
  if (event.category === 'model' && event.tone !== 'warning' && event.tone !== 'error') return false;
  // An incomplete tool lifecycle belongs exclusively in the one current
  // status row. It becomes a milestone only after success or failure.
  if (event.category !== 'command' && event.aggregationKey && (!event.tone || event.tone === 'default')) return false;
  if (/^Prepared\b/i.test(event.label)) return false;
  if (running && /^Waiting for approval/i.test(event.label)) return false;
  if (event.category === 'progress' && event.tone !== 'warning' && event.tone !== 'error') return false;
  return event.label.trim().length > 0;
}

function eventToPresentationRow(event: WorkroomRunActivityEvent): RunActivityPresentationRow {
  const sourceEventIds = uniqueStrings(event.sourceEventIds ?? []);
  const internalWarning = !isServiceUsage(event) &&
    event.progressPhase !== ITERATION_BUDGET_NOTICE_PHASE && event.tone === 'warning' && (
    event.category === 'progress' || event.category === 'model'
  );
  const technicalDetails = [
    ...(event.technicalDetails ?? []),
    ...(internalWarning
      ? [{
          kind: 'retry' as const,
          label: 'Retry',
          value: [event.label, event.detail].filter(Boolean).join(' — '),
        }]
      : []),
    ...(event.details ?? []).map((value): WorkroomRunTechnicalDetail => ({
      kind: 'evidence',
      label: 'Evidence',
      value,
    })),
    ...(event.duration && !event.technicalDetails?.some((detail) => detail.kind === 'duration')
      ? [{ kind: 'duration' as const, label: 'Duration', value: event.duration }]
      : []),
    ...sourceEventIds.map((value): WorkroomRunTechnicalDetail => ({
      kind: 'evidence',
      label: 'Ledger event',
      value,
      sourceEventId: value,
    })),
  ];
  const state: RunActivityRowState = event.tone === 'error'
    ? 'error'
    : event.tone === 'warning'
      ? 'warning'
      : event.tone === 'success' || isServiceUsage(event)
        ? 'success'
        : 'active';
  return {
    id: event.id,
    kind: 'milestone',
    icon: activityIcon(event),
    state,
    label: state === 'active' && event.category === 'command'
      ? primaryLabel(event).replace(/^Ran\b/, 'Running') : primaryLabel(event),
    summary: undefined,
    details: state === 'error' || internalWarning
      ? []
      : userFacingDetails(event),
    // Intermediate command failures are evidence for the agent to handle,
    // not automatically an instruction for the user to repair the project.
    nextStep: state === 'error' && event.category !== 'command'
      ? event.nextStep ?? event.detail ?? 'Review the technical details, correct the issue, and try again.'
      : undefined,
    sourceEventIds,
    technicalDetails,
    technicalEvidence: event.technicalEvidence ?? [],
    aggregationKey: event.aggregationKey,
  };
}

/** Presentation only: reuse recorded operations, never infer actions from shell text. */
function activityIcon(event: WorkroomRunActivityEvent): RunActivityPresentationRow['icon'] {
  if (event.category === 'command') return 'command';
  const tool = event.technicalDetails?.find((detail) => detail.kind === 'tool')?.value ?? '';
  if (/^(?:text_edit|file_write|file_edit|edit|write_file|edit_file|spreadsheet_edit|apply_(?:docx|pptx|pdf)_edits|save_(?:docx|pptx|pdf))$/.test(tool)) return 'edit';
  if (event.technicalEvidence?.some((entry) => entry.kind === 'spreadsheet_changes'
    || (entry.kind === 'file_activity' && entry.action === 'write'))) return 'edit';
  if (tool === 'view_image') return 'image';
  if (event.category === 'read') {
    const raw = event.technicalDetails?.find((detail) => detail.kind === 'arguments')?.value;
    try {
      const input = raw ? JSON.parse(raw) : {};
      const target = input?.target ?? input?.path ?? input?.filePath;
      const request = input?.request;
      if ((typeof target === 'string' && /\.(?:png|jpe?g|gif|webp|bmp|tiff?|svg)(?:[?#].*)?$/i.test(target))
        || request === 'render' || request?.type === 'render' || request?.kind === 'render') return 'image';
    } catch { /* Older truncated arguments still retain the read category. */ }
    return 'read';
  }
  return undefined;
}

function userFacingDetails(event: WorkroomRunActivityEvent): RunActivityDetail[] {
  const values = uniqueStrings([
    ...(event.detail ? [event.detail] : []),
    ...(event.narrativeDetails ?? []),
  ]);
  return values.map((text, index) => ({
    kind: index === 0 ? 'outcome' : 'scope',
    text,
  }));
}

function uniqueActivityDetails(details: RunActivityDetail[]): RunActivityDetail[] {
  const seen = new Set<string>();
  return details.filter((detail) => {
    const key = `${detail.kind}\u0000${detail.text}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function isInfrastructureProgress(event: WorkroomRunActivityEvent): boolean {
  return event.progressPhase === 'model_waiting' || TRANSIENT_STATUS.test(event.label);
}

function progressTechnicalDetails(
  event: WorkroomRunActivityEvent,
): WorkroomRunTechnicalDetail[] {
  if (event.category !== 'progress' || !event.progressPhase) return [];
  return [{
    kind: 'evidence',
    label: 'Progress phase',
    value: event.progressPhase.replace(/_/g, ' '),
    sourceEventId: event.sourceEventIds?.[0] ?? event.id,
  }];
}

function firstSentence(value: string): string | undefined {
  const firstLine = value.split('\n').map((line) => line.trim()).find(Boolean);
  if (!firstLine) return undefined;
  const sentence = firstLine.split(/(?<=[.!?])\s+/)[0]?.trim();
  if (!sentence) return undefined;
  return sentence.length <= 120 ? sentence : `${sentence.slice(0, 119).trimEnd()}…`;
}

function primaryLabel(event: WorkroomRunActivityEvent): string {
  if (isServiceUsage(event) || event.progressPhase === ITERATION_BUDGET_NOTICE_PHASE) return event.label;
  if (event.category === 'model' && event.tone === 'warning') return 'Switched models to continue';
  if (event.category === 'progress' && event.tone === 'warning') {
    return 'Recovered from a temporary model issue';
  }
  return event.label;
}

function isApprovalWait(value?: string | null): boolean {
  return /^Waiting for approval(?::|\.{3}|$)/i.test(value?.trim() ?? '');
}

function userFacingCurrentStatus(value?: string | null): string {
  const status = value?.trim();
  if (!status) return 'Working…';
  if (isApprovalWait(status)) return 'Waiting for your approval';
  if (/accepted the request; waiting for the first model output/i.test(status)) {
    return 'Waiting for the model…';
  }
  if (/^Drafting [a-z0-9_-]+/i.test(status) || /^Using [a-z0-9_-]+/i.test(status)) {
    return 'Preparing the next action…';
  }
  if (/^Asking model/i.test(status)) return 'Thinking…';
  if (/^Reviewing tool output/i.test(status)) return 'Reviewing the result…';
  return status;
}

/** Enrich a row with the durable tool-call table when it is available. This
 * recovers fuller arguments/results without changing or copying ledger data. */
export function technicalDetailsForRow(
  row: RunActivityPresentationRow,
  toolCalls: ToolCallRecord[] | null,
): WorkroomRunTechnicalDetail[] {
  if (!toolCalls || row.sourceEventIds.length === 0) return row.technicalDetails;
  const sourceIds = new Set(row.sourceEventIds);
  const records = toolCalls.filter((record) => sourceIds.has(record.eventId));
  if (records.length === 0) return row.technicalDetails;

  const durable = records.flatMap((record): WorkroomRunTechnicalDetail[] => {
    const input = formatJson(record.inputJson) ?? record.inputSummary;
    const result = record.outputJson?.preview ?? record.outputSummary ?? undefined;
    const duration = durationBetween(record.startedAt, record.finishedAt);
    return [
      { kind: 'tool', label: 'Tool', value: record.toolName, sourceEventId: record.eventId },
      ...(input ? [{ kind: 'arguments' as const, label: 'Arguments', value: input, sourceEventId: record.eventId }] : []),
      ...(duration ? [{ kind: 'duration' as const, label: 'Duration', value: duration, sourceEventId: record.eventId }] : []),
      ...(result
        ? [{
            kind: record.status === 'failed' ? 'error' as const : 'result' as const,
            label: record.status === 'failed' ? 'Error' : 'Result',
            value: result,
            sourceEventId: record.eventId,
          }]
        : []),
    ];
  });
  return uniqueTechnicalDetails([...durable, ...row.technicalDetails]);
}

export interface RunTechnicalPresentation {
  evidence: RunTechnicalEvidence[];
  rawDetails: WorkroomRunTechnicalDetail[];
}

/** Adds durable tool-call evidence when available while leaving the raw
 * detail list complete for audit and debugging. */
export function technicalPresentationForRow(
  row: RunActivityPresentationRow,
  toolCalls: ToolCallRecord[] | null,
): RunTechnicalPresentation {
  const records = toolCalls && row.sourceEventIds.length > 0
    ? toolCalls.filter((record) => row.sourceEventIds.includes(record.eventId))
    : [];
  // Only confirmed outcomes may create result evidence. Prepared, running,
  // interrupted and unknown records retain raw arguments without inventing
  // a successful result from the absence of a failure flag.
  const durableEvidence = records.filter((record) => record.status === 'complete' || record.status === 'failed')
    .flatMap((record) => presentRunTechnicalEvidence({
    toolName: record.toolName,
    input: record.inputJson,
    result: record.outputJson ?? record.outputSummary,
    failed: record.status === 'failed',
    sourceEventId: record.eventId,
  }));
  return {
    evidence: uniqueTechnicalEvidence([...row.technicalEvidence, ...durableEvidence]),
    rawDetails: technicalDetailsForRow(row, toolCalls),
  };
}

function formatJson(value: unknown): string | undefined {
  if (value == null) return undefined;
  if (typeof value === 'string') return value.trim() || undefined;
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return undefined;
  }
}

function durationBetween(startedAt: string, finishedAt: string | null): string | undefined {
  if (!finishedAt) return undefined;
  const durationMs = Date.parse(finishedAt) - Date.parse(startedAt);
  if (!Number.isFinite(durationMs) || durationMs < 0) return undefined;
  if (durationMs < 1_000) return `${Math.round(durationMs)}ms`;
  return durationMs < 10_000 ? `${(durationMs / 1_000).toFixed(1)}s` : `${Math.round(durationMs / 1_000)}s`;
}

function uniqueStrings(values: string[]): string[] {
  return [...new Set(values.filter(Boolean))];
}

function uniqueTechnicalDetails(
  details: WorkroomRunTechnicalDetail[],
): WorkroomRunTechnicalDetail[] {
  const seen = new Set<string>();
  return details.filter((detail) => {
    const key = `${detail.sourceEventId ?? ''}\u0000${detail.kind}\u0000${detail.label}\u0000${detail.value}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function uniqueTechnicalEvidence(evidence: RunTechnicalEvidence[]): RunTechnicalEvidence[] {
  const seen = new Set<string>();
  return evidence.filter((entry) => {
    const key = JSON.stringify(entry);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}
