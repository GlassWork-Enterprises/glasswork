import type { GitWorktreeRunCopy } from './git';
import type { BashRule, PermissionMode } from './settings';

export interface ToolCallRecord {
  id: string;
  runId: string;
  eventId: string;
  toolName: string;
  status: string;
  inputSummary: string;
  inputJson: unknown;
  outputSummary: string | null;
  outputJson: { preview?: string } & Record<string, unknown> | null;
  startedAt: string;
  finishedAt: string | null;
}

/** One native attachment handed to the agent run (Rust AgentConfig.attachments). */
export interface AgentAttachment {
  kind: string;
  label: string;
  mime?: string;
  path?: string;
  dataBase64?: string;
}

export interface AgentConfig {
  providerType: string;
  model: string;
  /** Runtime-resolved context window, especially for local models. */
  contextWindowTokens?: number;
  baseUrl?: string;
  /** Zero means no turn-count cap; positive values retain an explicit ceiling. */
  maxIterations: number;
  /** Optional run-wide ceiling on tool executions. */
  maxToolCalls?: number;
  tools: string[];
  /** Typed tool-approval policy for this run. */
  permissionMode?: PermissionMode;
  workingDirectory?: string;
  /** The copy of the project the run works in. The engine settles it at the end. */
  runCopy?: GitWorktreeRunCopy;
  projectId?: string | null;
  /**
   * Backend AgentRunProfile. `code` is the Workroom's narrow coding profile
   * (six tools, no Office/Grounded-Research surface). `knowledge_lm` is
   * accepted only for legacy saved payloads.
   */
  profile?: 'workroom' | 'code' | 'grounded_research' | 'workbench' | 'chat' | 'knowledge_lm';
  /// Durable conversation allowance; retries/compaction reserve before dispatch, and continuation cannot reset it.
  maxBudgetUsd?: number;
  /// User-extended Bash allowlist. Empty / undefined ⇒ backend defaults apply.
  bashAllowlist?: BashRule[];
  /** Prompt-fragment extensions to apply to this run. */
  promptExtensionIds?: string[];
  /** Backend conversation ledger thread receiving durable run events. */
  conversationThreadId?: string | null;
  /** Backend conversation ledger run receiving durable run events. */
  conversationRunId?: string | null;
  /**
   * The one spreadsheet model this run may touch without approval.
   * Workbench sets it to the open session's modelId; model-backed
   * tool calls against any other unbound modelId require explicit approval
   * in the backend gate.
   */
  spreadsheetModelScope?: string | null;
  /** Project-attached live spreadsheet sources trusted for this run. */
  spreadsheetModelScopes?: string[];
  /** Native attachments (images by bytes or path, files by path). Backend defaults to empty. */
  attachments?: AgentAttachment[];
  /**
   * The files the Workbench session has open (its source and the newest
   * version this conversation saved). The run reads them without asking,
   * wherever they are on disk. Backend defaults to empty.
   */
  workbenchFiles?: string[];
  /** Constraints re-pinned into every iteration. Backend defaults to empty. */
  pinnedConstraints?: string[];
}

export type AgentRuntimeQueueMode = 'steer' | 'follow_up';

export interface AgentStepInfo {
  type: 'thinking' | 'tool_call' | 'tool_result' | 'response' | 'error' | 'approval_needed';
  content?: string;
  toolName?: string;
  toolInput?: string;
  toolResult?: string;
  /** Tool-owned compact presentation metadata; raw result remains available for compatibility. */
  activity?: unknown;
  timestamp: number;
}

// Three-role architecture types
export interface PlanStep {
  index: number;
  toolName: string;
  inputParameters: Record<string, unknown>;
  expectedOutputType: string;
  successCriteria: string;
  dependsOn: number[];
}

export interface Plan {
  steps: PlanStep[];
  originalRequest: string;
}

export interface CriticVerdict {
  approved: boolean;
  confidence: number;
  issues: string[];
  suggestedFix: string | null;
}

export interface ModelInvocation {
  id: string;
  stage: string;
  role: string;
  providerType: string;
  model: string;
  reason: string;
  success: boolean;
  error?: string | null;
  startedAt: string;
  completedAt: string;
  latencyMs: number;
}

export interface PlanCandidate {
  id: string;
  label: string;
  providerType: string;
  model: string;
  plan: Plan;
  generatedAt: string;
}

export interface PlanSelection {
  id: string;
  selectedPlanId: string;
  rejectedPlanIds: string[];
  rationale: string;
  mergedSuggestions: string[];
  confidence: number;
  reviewerProviderType: string;
  reviewerModel: string;
  createdAt: string;
}

export interface UserRunFeedback {
  rating: string;
  comment?: string | null;
  tags: string[];
  createdAt: string;
}

export type VerificationStatus = 'passed' | 'failed' | 'skipped';

export interface VerificationResult {
  id: string;
  kind: string;
  target: string;
  status: VerificationStatus;
  summary: string;
  output: string;
  artifactPath?: string | null;
  startedAt: string;
  completedAt: string;
}

export interface ActionRevision {
  retry: number;
  reason: string;
  previousToolName: string;
  previousToolInput: Record<string, unknown>;
  revisedToolName: string;
  revisedToolInput: Record<string, unknown>;
  criticIssues: string[];
  suggestedFix: string | null;
}

export interface SkippedRubberDuckCheck {
  stage: string;
  reason: string;
}

export interface HookOutcomeRecord {
  hookName: string;
  eventKind: string;
  outcome: Record<string, unknown>;
  error?: string | null;
}

export interface StepTrace {
  stepIndex: number;
  toolName: string;
  toolInput: Record<string, unknown>;
  preCheckStage?: string | null;
  preCheck: CriticVerdict | null;
  toolResult: string | null;
  toolSuccess: boolean;
  postCheckStage?: string | null;
  postCheck: CriticVerdict | null;
  stuckCheck?: CriticVerdict | null;
  actionRevisions?: ActionRevision[];
  skippedRubberDuckChecks?: SkippedRubberDuckCheck[];
  retries: number;
  userConfirmation: { wasRequired: boolean; approved: boolean } | null;
  summary: string | null;
  verifications: VerificationResult[];
  hookOutcomes?: HookOutcomeRecord[];
  startedAt: string;
  completedAt: string | null;
}

export interface RunUsage {
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
  estimatedCostUsd: number;
}

export type AgentRunStatus =
  | 'success'
  | 'error_max_iterations'
  | 'error_budget'
  | 'error_during_execution'
  | 'rejected'
  | 'stopped'
  | 'unverified';

export interface AgentRunResult {
  status: AgentRunStatus;
  stopReason: string;
  turns: number;
  usage: RunUsage;
}

export interface ContextUsageEntry {
  category: string;
  label: string;
  estimatedTokens: number;
  charCount: number;
}

export interface ContextUsageSnapshot {
  entries: ContextUsageEntry[];
  estimatedTokens: number;
  maxTokens?: number | null;
  utilization?: number | null;
  compacted: boolean;
}

export interface AgentHookRecord {
  id: string;
  hook: string;
  action: string;
  summary: string;
  createdAt: string;
}

export type BudgetStatus = 'within' | 'iterations_hit' | 'budget_hit';

export interface CompactBoundary {
  at: string;
  messagesBefore: number;
  messagesAfter: number;
  tokensBefore: number;
  tokensAfter: number;
}

export interface ExecutionTrace {
  id: string;
  sessionId: string;
  originalRequest: string;
  taskType?: string | null;
  planCandidates: PlanCandidate[];
  planSelection?: PlanSelection | null;
  modelInvocations: ModelInvocation[];
  plan: Plan | null;
  planVerdict: CriticVerdict | null;
  stepTraces: StepTrace[];
  finalVerdict: CriticVerdict | null;
  finalOutput: string | null;
  userFeedback?: UserRunFeedback | null;
  runResult?: AgentRunResult | null;
  usage?: RunUsage;
  contextUsage?: ContextUsageSnapshot | null;
  hookRecords?: AgentHookRecord[];
  budgetStatus?: BudgetStatus;
  parentSessionId?: string | null;
  children?: string[];
  compactBoundaries?: CompactBoundary[];
  startedAt: string;
  completedAt: string | null;
}

export interface EscalationPayload {
  reason: string;
  plan: Plan | null;
  critique: CriticVerdict | null;
  stepIndex: number | null;
}

export interface AgentSettings {
  autoRubberDuck: boolean;
  /// Halt a run after accumulated model spend exceeds this. Undefined
  /// disables the cap.
  maxBudgetUsd?: number;
  /// User-extended Bash allowlist. Empty list = backend defaults
  /// apply; non-empty list replaces the defaults entirely.
  bashAllowlist?: BashRule[];
  /// Context-window management for long runs: mid-run stale-tool-result
  /// squashing plus LLM summarization near the window limit. The backend
  /// defaults this on when absent.
  contextCompaction?: boolean;
  /// The Glass Box auto ↔ ask switch. Absent or false (default): runs
  /// launch in promptless `auto` mode (hard denials and the workbook
  /// scope guard stay live). True: runs launch in default mode where
  /// the backend per-tool trust policies ask before ledger writes,
  /// connector calls, and risky shell commands. Runtime face:
  /// `surfaceSessionStore.fullAccess`.
  askBeforeActing?: boolean;
  /// The effort level chosen for a model, by `provider/model`
  /// (`lib/effortLevels.ts`). No entry: the provider's default.
  reasoningEfforts?: Record<string, string>;
}

/**
 * One task this project has run, newest first.
 *
 * Written by the agent loop through `project_memory::append_recent_task`.
 * The Prompt Gallery reads these for its "Recent" list; it used to read
 * ExecutionTrace rows, which nothing has ever written, so the list was
 * always empty.
 */
export interface RecentProjectTask {
  surface: string;
  request: string;
  summary?: string | null;
  at: number;
}
