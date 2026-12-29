/** An approval card as the engine holds it (`live_runs::PendingApproval`). */
export interface PendingApproval {
  requestId: string;
  toolName: string;
  toolInput: unknown;
  sideEffects: string;
  category: 'read' | 'write' | 'destructive';
  /** Why the gate asks. */
  reason: string;
}

export type LiveRunState = 'working' | 'waiting_for_approval' | 'stopping';

/** One run the engine has live (`live_runs::LiveRun`). */
export interface LiveRun {
  sessionId: string;
  /** The ledger thread, and with it `runId` as the ledger run. Null when the
   *  page keeps the ledger itself (Grounded Research). */
  threadId: string | null;
  runId: string;
  surface: 'workroom' | 'workbench' | 'chat';
  mode: 'work' | 'plan' | 'code' | 'grounded_research' | 'workmate' | 'chat';
  startedAt: number;
  state: LiveRunState;
  pendingApproval: PendingApproval | null;
}

/** Every live run, oldest first, as of change `number`. */
export interface LiveRunsSnapshot {
  number: number;
  runs: LiveRun[];
}
