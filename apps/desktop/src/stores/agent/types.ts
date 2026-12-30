/**
 * Shared types for the agent store (Block 6c). Splitting agentStore.ts
 * into typed slices made room for parallel evolution of the lifecycle
 * (start/approve/stop) and event-listener layers without one half of
 * the file ballooning into the other.
 */
import type {
  AgentRuntimeQueueMode,
  CriticVerdict,
  EscalationPayload,
  Plan,
  PlanCandidate,
  PlanSelection,
  VerificationResult,
} from '@/lib/ipc/agent';
import type { PendingApproval as EngineApproval } from '@/lib/ipc/liveRuns';
import type { ConversationCitation } from '@/lib/ipc/research';
/** Auxiliary paid services never replace the task's primary model usage. */
export interface ServiceUsage {
  provider: string;
  service: string;
  model?: string | null;
  accountId?: string | null;
  requestId?: string | null;
  inputTokens?: number | null;
  cachedInputTokens?: number | null;
  cacheWriteInputTokens?: number | null;
  outputTokens?: number | null;
  totalTokens?: number | null;
  searchCalls?: number | null;
  estimatedCostUsd?: number | null;
  pricingBasis?: string | null;
  usageStatus: 'estimated' | 'knownNoCharge' | 'unknown';
}

export interface AgentStep {
  type:
    | 'user_message'
    | 'thinking'
    | 'progress'
    | 'model_fallback'
    | 'service_usage'
    | 'turn_start'
    | 'turn_end'
    | 'tool_execution_start'
    | 'tool_execution_end'
    | 'tool_call'
    | 'tool_result'
    | 'response'
    | 'run_stopped'
    | 'token'
    | 'error'
    | 'approval_needed'
    | 'plan'
    | 'critic'
    | 'escalation'
    | 'verification';
  serviceUsage?: ServiceUsage;
  content?: string;
  iteration?: number;
  reason?: string;
  errorCode?: string | null;
  isError?: boolean;
  /** ToolResult only: false when rejected before execution; absent on legacy events. */
  executed?: boolean;
  queueMode?: AgentRuntimeQueueMode;
  toolCallCount?: number;
  toolName?: string;
  toolInput?: string;
  toolResult?: string;
  /** Tool-owned compact result summary shared by live and durable logs. */
  activity?: Record<string, unknown>;
  durationMs?: number;
  phase?: string;
  fromProviderType?: string;
  fromModel?: string;
  toProviderType?: string;
  toModel?: string;
  plan?: Plan;
  verdict?: CriticVerdict;
  escalation?: EscalationPayload;
  criticStage?: string;
  stepIndex?: number;
  verification?: VerificationResult;
  /// When a response is unverified (stage-4 critic gate tripped), the
  /// final verdict travels on the response step so the UI can render a
  /// warning banner and the critic's issues inline with the output.
  verified?: boolean;
  finalVerdict?: CriticVerdict | null;
  /** Durable assistant message created before agent:done, when available. */
  assistantMessageId?: string | null;
  timestamp: number;
}

export interface TodoItem {
  /** Imperative form: "Run tests". */
  content: string;
  /** Present-continuous form rendered while in_progress: "Running tests". */
  activeForm?: string;
  status: 'pending' | 'in_progress' | 'completed';
}

/** The card on screen, from an `agent:approval_needed` event or, after a
 *  reload, from the engine's record of live runs. */
export interface PendingApproval {
  requestId: string;
  toolName: string;
  toolInput: string;
  /** Why the gate asks: the same reason the run ledger records. */
  reason: string;
}

/** The engine sends the input as JSON, unlike the string inputs on tool_call
 *  and tool_execution_start. Normalize it at the IPC boundary, so the card
 *  and the step log both receive text. */
export function approvalCard(
  approval: Pick<EngineApproval, 'requestId' | 'toolName' | 'toolInput' | 'reason'>
): PendingApproval {
  const { requestId, toolName, toolInput, reason } = approval;
  return {
    // Sent back with the decision so the backend can tell this answer from
    // one meant for an earlier card.
    requestId,
    toolName,
    toolInput: typeof toolInput === 'string' ? toolInput : JSON.stringify(toolInput) ?? '',
    reason,
  };
}

export interface AgentSession {
  /** Identifies this local launch so delayed IPC acknowledgements cannot change a later run. */
  runtimeGeneration?: string;
  steps: AgentStep[];
  isRunning: boolean;
  pendingApproval: PendingApproval | null;
  planCandidates: PlanCandidate[];
  planSelection: PlanSelection | null;
  /// Live progress checklist published by the agent via `todo_write`
  /// (Commit 6 of the SDK-ideas push). Replaced wholesale on each
  /// `agent:todos` event.
  todos: TodoItem[];
  /// Preview text of an in-progress streamed answer (`agent:answer_delta`).
  /// Cleared when the turn calls a tool or errors; the authoritative text
  /// arrives via `agent:done`, after which the transcript owner clears it.
  streamingAnswer: string;
  /// Model-turn iteration the preview belongs to, so a new turn's deltas
  /// replace the previous turn's text instead of appending to it.
  streamingAnswerIteration: number | null;
  /// Full text of the current turn's in-progress reasoning
  /// (`agent:reasoning_delta`). Retained for the run record and shown only in
  /// the single expandable Thinking disclosure; tail-capped against
  /// pathological streams.
  streamingReasoning: string;
  /// Model-turn iteration the reasoning belongs to; a new turn's deltas
  /// archive the previous turn's text instead of appending to it.
  streamingReasoningIteration: number | null;
  /// Completed turns' full reasoning text, one entry per turn. Kept for the
  /// run record and combined into one Thinking disclosure in the activity UI.
  turnReasoning: { iteration: number; text: string }[];
  /// Sources the engine resolved for the final answer, just before it. Read
  /// only for a Grounded Research run restored after a reload.
  resolvedCitations?: ConversationCitation[];
}

export function emptyAgentSession(): AgentSession {
  return {
    steps: [],
    isRunning: false,
    pendingApproval: null,
    planCandidates: [],
    planSelection: null,
    todos: [],
    streamingAnswer: '',
    streamingAnswerIteration: null,
    streamingReasoning: '',
    streamingReasoningIteration: null,
    turnReasoning: [],
  };
}

export function getOrCreateSession(
  sessions: Record<string, AgentSession>,
  id: string
): AgentSession {
  return sessions[id] ?? emptyAgentSession();
}
