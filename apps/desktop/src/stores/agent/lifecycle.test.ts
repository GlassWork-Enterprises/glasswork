import { describe, expect, it, vi } from 'vitest';
import { approveActionAction, queueAgentRunAction, startRunAction, stopAgentAction, type AgentSessionsState, type SetState } from './lifecycle';
import type { AgentConfig } from '@/lib/ipc/agent';
import { emptyAgentSession } from './types';

const { approve, stop, start } = vi.hoisted(() => ({ approve: vi.fn(), stop: vi.fn(), start: vi.fn() }));
vi.mock('@/lib/tauri', () => ({ api: { agentApprove: approve, agentStop: stop, agentStart: start } }));

describe('approval acknowledgement', () => {
  const pending = (requestId: string) => ({ requestId, toolName: 'shell', toolInput: '{}', reason: 'destructive tool call' });
  it('does not dismiss a new request that arrives before the previous acknowledgement', async () => {
    let state: AgentSessionsState = { sessions: { s: { ...emptyAgentSession(), pendingApproval: pending('first') } } };
    const set: SetState = (update) => { state = { ...state, ...(typeof update === 'function' ? update(state) : update) }; };
    approve.mockImplementation(async () => {
      state.sessions.s = { ...state.sessions.s, pendingApproval: pending('next') };
    });
    await approveActionAction(set, () => state)('s', true);
    expect(approve).toHaveBeenCalledWith('s', 'first', true, null);
    expect(state.sessions.s.pendingApproval?.requestId).toBe('next');
  });

  it('preserves the current card when delivery fails', async () => {
    let state: AgentSessionsState = { sessions: { s: { ...emptyAgentSession(), pendingApproval: pending('first') } } };
    const set: SetState = (update) => { state = { ...state, ...(typeof update === 'function' ? update(state) : update) }; };
    approve.mockRejectedValue(new Error('channel unavailable'));
    await expect(approveActionAction(set, () => state)('s', false)).rejects.toThrow('channel unavailable');
    expect(state.sessions.s.pendingApproval?.requestId).toBe('first');
  });
});

describe('run acknowledgements', () => {
  function harness() {
    let state: AgentSessionsState = { sessions: { s: { ...emptyAgentSession(), isRunning: true, runtimeGeneration: 'first' } } };
    const set: SetState = (update) => { state = { ...state, ...(typeof update === 'function' ? update(state) : update) }; };
    return { get: () => state, set };
  }

  it('publishes a user-stop outcome only after successful acknowledgement', async () => {
    const { get, set } = harness();
    stop.mockRejectedValueOnce(new Error('stop unavailable'));
    await expect(stopAgentAction(set, get)('s')).rejects.toThrow('stop unavailable');
    expect(get().sessions.s.isRunning).toBe(true);
    expect(get().sessions.s.steps).toEqual([]);
    stop.mockResolvedValueOnce(undefined);
    await stopAgentAction(set, get)('s');
    expect(get().sessions.s.isRunning).toBe(false);
    expect(get().sessions.s.steps).toEqual([expect.objectContaining({ type: 'run_stopped', reason: 'user_stop' })]);
  });

  it('ignores a stop acknowledgement after a newer launch starts', async () => {
    const { get, set } = harness();
    let acknowledge!: () => void;
    stop.mockImplementationOnce(() => new Promise<void>((resolve) => { acknowledge = resolve; }));
    const pending = stopAgentAction(set, get)('s');
    start.mockResolvedValueOnce(undefined);
    await queueAgentRunAction(set)('s', 'Next run', {} as AgentConfig);
    acknowledge();
    await pending;
    expect(get().sessions.s.isRunning).toBe(true);
    expect(get().sessions.s.steps.some((step) => step.type === 'run_stopped')).toBe(false);
  });

  it('ignores a start rejection after a newer launch starts', async () => {
    const { get, set } = harness();
    let reject!: (error: Error) => void;
    start.mockImplementationOnce(() => new Promise<void>((_resolve, fail) => { reject = fail; }));
    const first = queueAgentRunAction(set)('s', 'First run', {} as AgentConfig);
    const rejection = expect(first).rejects.toThrow('late failure');
    start.mockResolvedValueOnce(undefined);
    await queueAgentRunAction(set)('s', 'Next run', {} as AgentConfig);
    reject(new Error('late failure'));
    await rejection;
    expect(get().sessions.s.isRunning).toBe(true);
  });

  it('shows a run as live before the engine answers, and keeps an end that came first', async () => {
    const { get, set } = harness();
    const answer = await startRunAction(set)('s', 'Hello', async () => {
      expect(get().sessions.s).toMatchObject({ isRunning: true, pendingApproval: null });
      expect(get().sessions.s.steps.at(-1)).toMatchObject({ type: 'user_message', content: 'Hello' });
      // `agent:done` of a short run.
      get().sessions.s = { ...get().sessions.s, isRunning: false };
      return 'run-1';
    });
    expect(answer).toBe('run-1');
    expect(get().sessions.s.isRunning).toBe(false);
  });
});
