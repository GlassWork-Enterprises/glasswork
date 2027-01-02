import type { AgentConfig, AgentRuntimeQueueMode } from '@/lib/ipc/agent';
/**
 * Agent runtime store. Originally one 447-line monolith; split in
 * Block 6c into:
 *
 *   - `agent/types.ts`       — AgentStep, AgentSession, factories
 *   - `agent/lifecycle.ts`   — queueAgentRun/startRun/approveAction/stopAgent
 *   - `agent/events.ts`      — Tauri event listener wiring
 *
 * This file is the public API: it composes the slices into a single
 * zustand store and re-exports the types so existing call sites keep
 * working.
 */
import { create } from 'zustand';
import {
  AgentSession,
  AgentStep,
  emptyAgentSession,
} from './agent/types';
import {
  approveActionAction,
  queueAgentMessageAction,
  queueAgentRunAction,
  startRunAction,
  stopAgentAction,
} from './agent/lifecycle';
import { installAgentEventListeners } from './agent/events';

export type { AgentSession, AgentStep };
export { emptyAgentSession };

interface AgentState {
  sessions: Record<string, AgentSession>;
  queueAgentRun: (sessionId: string, task: string, config: AgentConfig) => Promise<void>;
  startRun: <T>(sessionId: string, displayTask: string, start: () => Promise<T>) => Promise<T>;
  approveAction: (
    sessionId: string,
    approved: boolean,
    editedInput?: string | null
  ) => Promise<void>;
  stopAgent: (sessionId: string) => Promise<void>;
  queueAgentMessage: (
    sessionId: string,
    mode: AgentRuntimeQueueMode,
    prompt: string
  ) => Promise<void>;
  initListeners: () => () => void;
}

export const useAgentStore = create<AgentState>((set, get) => ({
  sessions: {},
  queueAgentRun: queueAgentRunAction(set),
  startRun: startRunAction(set),
  approveAction: approveActionAction(set, get),
  stopAgent: stopAgentAction(set, get),
  queueAgentMessage: queueAgentMessageAction(set),
  initListeners: () => installAgentEventListeners(set),
}));
