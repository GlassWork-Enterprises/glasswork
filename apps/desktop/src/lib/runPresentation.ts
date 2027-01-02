import { recoverableRunStopLabel } from '@/lib/runStopReason';
import type { ConversationRunEvent } from '@/lib/services/conversationService';
import type {
  AgentRunMode,
  WorkroomRunActivityEvent,
  WorkroomRunLane,
  WorkroomRunLog,
  WorkroomTurn,
} from '@/stores/surfaceSessionStore';
import {
  agentSessionToRunLog,
  formatRunDuration,
  runEventsToRunLog,
  workroomRunStatus,
  type AgentRunPresentationSession,
} from '@/lib/workroom/runEventPresentation';
import { runEffortLabel } from '@/lib/effortLevels';
import { modelDisplayName } from '@/lib/modelCatalog';

export interface RunPresentation {
  content: string;
  runLog?: WorkroomRunLog;
}

/** Status line for a run the app quit under (recorded by the backend
 *  startup sweep as errorCode 'app_quit'). Shared text: the rebuild path
 *  writes it and unfinishedRunEnding reads it, like 'Stopped.'. */
export const RUN_INTERRUPTED_TEXT = 'Run interrupted — the app quit before it finished.';

const RUN_STOPPED_TEXT = 'Stopped.';

/** How a finished run's status turn says it did not complete, or null when
 *  it did (or is still running). A stop and an app quit close as `done`, so
 *  the text runCompletionText wrote is the only record of them on the turn. */
export function unfinishedRunEnding(
  turn: Pick<WorkroomTurn, 'status' | 'content' | 'runLog'>,
): 'failed' | 'stopped' | 'interrupted' | 'paused' | null {
  if (turn.status === 'failed') return recoverableRunStopLabel(turn.runLog?.stopReason) ? 'paused' : 'failed';
  if (turn.status !== 'done') return null;
  const text = turn.content.trim();
  if (text === RUN_STOPPED_TEXT) return 'stopped';
  if (text === RUN_INTERRUPTED_TEXT) return 'interrupted';
  return null;
}

type FinishedRunStatus = Exclude<WorkroomRunLog['status'], 'running'>;

interface AgentRunPresentationInput {
  session: AgentRunPresentationSession | undefined;
  lane: WorkroomRunLane | undefined;
  status: WorkroomRunLog['status'];
  completedAt?: number;
  stopped?: boolean;
}

interface LedgerRunPresentationInput {
  events: ConversationRunEvent[];
  lane: WorkroomRunLane;
  status: FinishedRunStatus;
  completedAt?: number;
  durationMs: number;
  stopped?: boolean;
  interrupted?: boolean;
  stopReason?: string | null;
}

export function runCompletionText(
  status: FinishedRunStatus,
  durationMs: number,
  stopped = false,
  interrupted = false,
  stopReason?: string | null,
): string {
  if (stopped) return RUN_STOPPED_TEXT;
  if (interrupted) return RUN_INTERRUPTED_TEXT;
  const pause = recoverableRunStopLabel(stopReason);
  if (status === 'failed' && pause) return `${pause} after ${formatRunDuration(durationMs)}`;
  return status === 'failed'
    ? `Run failed after ${formatRunDuration(durationMs)}`
    : `Worked for ${formatRunDuration(durationMs)}`;
}

/** One entry point for every surface's live agent status and run log. */
export function presentAgentRun(input: AgentRunPresentationInput): RunPresentation {
  const live = agentSessionToRunLog(
    input.session,
    input.lane,
    input.status,
    input.completedAt,
    input.stopped,
  );
  const restored = input.lane?.restoredActivity;
  const runLog = live && restored ? { ...live, events: [...restored, ...live.events] } : live;
  if (input.status === 'running') {
    return {
      content: workroomRunStatus(input.session, input.lane?.runMode),
      runLog,
    };
  }
  const startedAt = runLog?.startedAt ?? input.lane?.startedAt ?? input.completedAt ?? Date.now();
  const completedAt = runLog?.completedAt ?? input.completedAt ?? Date.now();
  return {
    content: runCompletionText(input.status, Math.max(0, completedAt - startedAt), input.stopped, false, runLog?.stopReason),
    runLog,
  };
}

/** One entry point for rebuilding the same presentation from the ledger. */
export function presentLedgerRun(input: LedgerRunPresentationInput): RunPresentation {
  const runLog = runEventsToRunLog(input.events,input.lane,input.status,input.completedAt,Boolean(input.stopped || input.interrupted));
  if (runLog && input.stopReason) runLog.stopReason=input.stopReason;
  return {content:runCompletionText(input.status,input.durationMs,input.stopped,input.interrupted,runLog?.stopReason),runLog};
}

/** Stable headline rules used by the shared disclosure component. */
export function runHeadline(input: {
  status: WorkroomRunLog['status'];
  elapsedMs: number;
  toolUseCount: number;
  providerType?: string;
  model?: string;
  effort?: string;
  stopped?: boolean;
  interrupted?: boolean;
  events?: WorkroomRunActivityEvent[];
  stopReason?: string | null;
  runMode?: AgentRunMode;
}): string {
  const base = input.status === 'running'
    ? `Working for ${formatRunDuration(input.elapsedMs)}`
    : runCompletionText(input.status, input.elapsedMs, input.stopped, input.interrupted, input.stopReason);
  const quietClosure = input.stopped || input.interrupted;
  if (input.status === 'done' && !quietClosure) {
    const events = input.events ?? [];
    const activity = completedRunActivitySummary(events, input.runMode);
    // The activity label augments the completion line. Raw tool counts and
    // per-call durations belong in Technical details, not the headline.
    const completion = activity ? `${activity} · ${formatRunDuration(input.elapsedMs)}` : base;
    // The summary names only steps that worked, so a denied or failed step
    // would stay hidden behind the model's own report. No count: one denial
    // records two failed events, and repeated failures can merge into one.
    const failed = events.some((event) => event.tone === 'error');
    return withModelName(
      failed ? `${completion} · not every step succeeded` : completion,
      input.providerType,
      input.model,
      input.effort,
    );
  }
  return withModelName(base, input.providerType, input.model, input.effort);
}

function withModelName(
  headline: string,
  providerType?: string,
  model?: string,
  effort?: string,
): string {
  const label = modelDisplayName(providerType, model);
  if (!label) return headline;
  const effortLabel = runEffortLabel(providerType, model, effort);
  return `${label}${effortLabel ? ` (${effortLabel})` : ''}: ${headline}`;
}

type RunSummaryFacet = 'research' | 'inspection' | 'changes' | 'plan' | 'answer';

interface RunSummarySignal {
  facet: RunSummaryFacet;
  phrase: string;
  priority: number;
  order: number;
}

const CODE_ACTIVITY_PATTERN = /\bcode(?:base)?\b|\.(?:c|cc|cpp|cs|css|go|h|hpp|html|java|js|jsx|kt|kts|php|py|rb|rs|scss|sh|sql|swift|ts|tsx|vue)\b|\b(?:cargo\.toml|package\.json|pyproject\.toml)\b/i;

/** Reduce normalized run events into a few semantic facets. The presentation
 * composes facets rather than enumerating combinations of modes and tasks. */
export function completedRunActivitySummary(
  events: WorkroomRunActivityEvent[],
  runMode?: AgentRunMode,
): string | null {
  const visible = events.filter((event) => event.tone !== 'error');
  const eventText = visible
    .flatMap((event) => [event.label, event.detail, ...(event.details ?? [])])
    .filter((value): value is string => Boolean(value))
    .join(' ');
  const has = (category: WorkroomRunActivityEvent['category']) =>
    visible.some((event) => event.category === category);
  const hasEdits = visible.some((event) =>
    event.category === 'review' &&
    [event.label, ...(event.details ?? [])].some((value) => /^(?:Edited|Wrote|Created|Updated|Applied)\b/i.test(value))
  );
  const signals: RunSummarySignal[] = [];
  const add = (signal: RunSummarySignal) => {
    if (!signals.some((candidate) => candidate.facet === signal.facet)) signals.push(signal);
  };
  // The recorded run mode is authoritative. Only logs saved before run
  // modes existed (runMode undefined) may infer Grounded Research from the
  // transcript text — a Work run whose events merely mention grounded
  // wording must never be labeled as a Grounded Research run.
  const groundedResearch = runMode
    ? runMode === 'grounded_research'
    : /\bGrounded Research\b|\bgrounded answer\b/i.test(eventText);

  if (groundedResearch) {
    add({
      facet: 'research',
      phrase: 'Researched sources using Grounded Research mode',
      priority: 80,
      order: 10,
    });
  } else {
    if (has('web') || has('browser')) {
      add({ facet: 'research', phrase: 'Researched the web', priority: 70, order: 10 });
    }
    if (has('read') || has('search')) {
      add({
        facet: 'inspection',
        phrase: CODE_ACTIVITY_PATTERN.test(eventText)
          ? 'Reviewed codebase'
          : 'Reviewed project files',
        priority: 90,
        order: 10,
      });
    }
  }
  if (hasEdits) {
    add({ facet: 'changes', phrase: 'Implemented changes', priority: 100, order: 20 });
  }
  if (runMode === 'plan' || visible.some((event) => /\b(?:drafted|prepared|created) (?:a )?plan\b/i.test(event.label))) {
    add({ facet: 'plan', phrase: 'Prepared a plan', priority: 90, order: 30 });
  }
  if (
    signals.length === 0 &&
    visible.some((event) => event.category === 'result' && event.label === 'Answered directly')
  ) {
    add({ facet: 'answer', phrase: 'Answered directly', priority: 50, order: 10 });
  }

  if (signals.length === 0) return null;
  return signals
    .sort((left, right) => right.priority - left.priority)
    .slice(0, 2)
    .sort((left, right) => left.order - right.order)
    .map((signal, index) => index === 0 ? signal.phrase : lowercaseInitial(signal.phrase))
    .join(' & ');
}

function lowercaseInitial(value: string): string {
  return `${value.charAt(0).toLowerCase()}${value.slice(1)}`;
}

/**
 * The host's answer-retention protocol wraps a re-drafted final answer in
 * <verified_answer> tags; they are plumbing, never user-facing. Streaming
 * shows text before finalize strips them, so displays sanitize here —
 * complete tags anywhere, plus a partial tag still being typed at the end.
 */
export function stripVerifiedAnswerTags(text: string): string {
  const cleaned = text.replace(/<\/?verified_answer>/g, '');
  for (const tag of ['</verified_answer>', '<verified_answer>']) {
    for (let length = tag.length - 1; length > 0; length -= 1) {
      if (cleaned.endsWith(tag.slice(0, length))) {
        return cleaned.slice(0, cleaned.length - length);
      }
    }
  }
  return cleaned;
}
