import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { handlers } = vi.hoisted(() => ({
  handlers: new Map<string, (payload: unknown) => void>(),
}));

vi.mock('@/lib/tauri', () => ({
  api: {},
  tauriListen: (event: string, handler: (payload: unknown) => void) => {
    handlers.set(event, handler);
    return Promise.resolve(() => {});
  },
}));

vi.mock('../navigationStore', () => ({
  useNavigationStore: {
    getState: () => ({ activeSessionId: {}, markUnread: () => {} }),
  },
}));

import { installAgentEventListeners } from './events';
import type { AgentSessionsState } from './lifecycle';
import { describeApprovalInput } from '@/components/agent/approvalInput';

// `text_edit` inputs owned by Rust: agent/approval.rs checks this file against
// the tool's own schema and runs each input through the tool (the TEXT_EDIT
// APPROVAL LOCK), so the card below reads keys the tool really takes.
const textEditInputs = JSON.parse(
  readFileSync(resolve(process.cwd(), 'src-tauri/fixtures/approval/text_edit_inputs.json'), 'utf8'),
) as Record<'replace' | 'replace_all' | 'content', Record<string, unknown>> & {
  // Spellings the tool accepts but its schema does not advertise.
  aliases: Record<'replacement' | 'replaceAll', Record<string, unknown>>;
};

describe('agent event listeners', () => {
  let state: AgentSessionsState;

  const set = (
    partial:
      | Partial<AgentSessionsState>
      | ((current: AgentSessionsState) => Partial<AgentSessionsState>)
  ) => {
    const next = typeof partial === 'function' ? partial(state) : partial;
    state = { ...state, ...next };
  };

  const emit = (event: string, payload: unknown) => {
    const handler = handlers.get(event);
    if (!handler) throw new Error(`no listener registered for ${event}`);
    handler(payload);
  };

  beforeEach(() => {
    handlers.clear();
    state = { sessions: {} };
    installAgentEventListeners(set);
  });

  it('keeps auxiliary usage on its own step without altering primary model state', () => {
    const usage = { provider: 'kimi', service: 'search_pro', model: null,
      usageStatus: 'unknown', estimatedCostUsd: null, searchCalls: 1, requestId: 'search-1' };
    emit('agent:service_usage', { sessionId: 's1', toolName: 'search', usage });
    expect(state.sessions.s1.steps).toEqual([expect.objectContaining({
      type: 'service_usage', toolName: 'search', serviceUsage: usage,
    })]);
    expect(state.sessions.s1.streamingAnswer).toBe('');
    expect(state.sessions.s1.streamingReasoning).toBe('');
    expect(state.sessions.s1.steps[0]).not.toHaveProperty('toModel');
  });

  it('keeps explicit tool-result errors and accepts legacy payloads without guessing from text', () => {
    for (const payload of [
      { result: 'Invalid inspect request', isError: true, executed: false },
      { result: 'Permission was denied', isError: true, executed: false },
      { result: 'error: is quoted document content', isError: false, executed: true },
      { result: 'Legacy result without an outcome' },
    ]) {
      emit('agent:tool_result', { sessionId: 's1', toolName: 'inspect', ...payload });
    }
    expect(state.sessions.s1.steps.map((step) => step.isError)).toEqual([
      true, true, false, undefined,
    ]);
    expect(state.sessions.s1.steps.map((step) => step.executed)).toEqual([
      false, false, true, undefined,
    ]);
    expect(state.sessions.s1.steps.every((step) => step.type === 'tool_result')).toBe(true);
  });

  it.each([
    { toolName: 'spreadsheet_edit', input: { target: '/project/Event.xlsx', operations: [] },
      lines: ['{"target":"/project/Event.xlsx","operations":[]}'] },
    { toolName: 'shell', input: { command: 'pwd', cwd: '/project' },
      lines: ['pwd', 'in /project'] },
    { toolName: 'text_edit', input: textEditInputs.replace,
      lines: ['notes/plan.md', '- Ship on Friday', '+ Ship on Monday'] },
    { toolName: 'text_edit', input: textEditInputs.replace_all,
      lines: ['notes/plan.md', '- Monday  (every occurrence)', '+ Tuesday'] },
    { toolName: 'text_edit', input: textEditInputs.content,
      lines: ['notes/launch.md', '+ # Launch notes'] },
    { toolName: 'text_edit', input: textEditInputs.aliases.replacement,
      lines: ['notes/alias.md', '- Ship on Friday', '+ Ship on Monday'] },
    { toolName: 'text_edit', input: textEditInputs.aliases.replaceAll,
      lines: ['notes/alias.md', '- Monday  (every occurrence)', '+ Tuesday'] },
    { toolName: 'shell', input: '{"command":"pwd"}', lines: ['pwd'] },
    { toolName: 'shell', input: 'pwd', lines: ['pwd'] },
    { toolName: 'other', input: null, lines: ['null'] },
    { toolName: 'other', input: undefined, lines: [] },
    { toolName: 'other', input: [1, 'two'], lines: ['[1,"two"]'] },
    { toolName: 'other', input: false, lines: ['false'] },
  ])('renders approval input from the wire: $toolName / $input', ({ toolName, input, lines }) => {
    emit('agent:approval_needed', {
      sessionId: 's1', requestId: 'approval-1', toolName, toolInput: input,
      reason: 'destructive tool call',
    });

    const approval = state.sessions.s1.pendingApproval!;
    expect(approval.requestId).toBe('approval-1');
    // Why the gate asks reaches the card.
    expect(approval.reason).toBe('destructive tool call');
    expect(typeof approval.toolInput).toBe('string');
    expect(state.sessions.s1.steps.at(-1)?.toolInput).toBe(approval.toolInput);
    expect(describeApprovalInput(approval.toolName, approval.toolInput)).toEqual(lines);
  });

  it('a resolved approval clears the card even when the user did not answer', () => {
    // An approval that timed out, or landed with a Stop, is resolved by the
    // backend alone; the card must not outlive the wait it asked about.
    emit('agent:approval_needed', {
      sessionId: 's1', requestId: 'approval-1', toolName: 'shell', toolInput: { command: 'rm -rf x' },
      reason: 'destructive tool call',
    });
    expect(state.sessions.s1.pendingApproval?.requestId).toBe('approval-1');

    emit('agent:approval_resolved', {
      sessionId: 's1', toolName: 'shell', approved: false, edited: false,
      reason: 'approval timed out',
    });

    expect(state.sessions.s1.pendingApproval).toBeNull();
    // A resolution for a session with no card leaves it alone.
    emit('agent:approval_resolved', {
      sessionId: 's2', toolName: 'shell', approved: true, edited: false, reason: null,
    });
    expect(state.sessions.s2).toBeUndefined();
  });

  it('accumulates reasoning deltas within the same model turn', () => {
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'weighing ' });
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'options' });

    expect(state.sessions.s1.streamingReasoning).toBe('weighing options');
    expect(state.sessions.s1.streamingReasoningIteration).toBe(1);
  });

  it('replaces reasoning text when a new turn starts streaming', () => {
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'first turn' });
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 2, delta: 'second turn' });

    expect(state.sessions.s1.streamingReasoning).toBe('second turn');
    expect(state.sessions.s1.streamingReasoningIteration).toBe(2);
  });

  it('keeps a long reasoning stretch whole in the live buffer', () => {
    const longThought = 'I need to check the assumptions data. '.repeat(80);
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: longThought });
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'fresh tail' });

    const session = state.sessions.s1;
    expect(session.streamingReasoning).toBe(`${longThought}fresh tail`);
    expect(session.turnReasoning).toEqual([]);
  });

  it('archives the finished turn full text when a new turn starts streaming', () => {
    const turnOne = 'I need to check the assumptions data. '.repeat(80).trim();
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: turnOne });
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 2, delta: 'second turn' });

    const session = state.sessions.s1;
    expect(session.turnReasoning).toEqual([{ iteration: 1, text: turnOne }]);
    expect(session.streamingReasoning).toBe('second turn');
  });

  it('archives reasoning at the next turn start even before its first delta', () => {
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'turn one thoughts' });
    emit('agent:turn_start', { sessionId: 's1', iteration: 2 });

    const session = state.sessions.s1;
    expect(session.turnReasoning).toEqual([{ iteration: 1, text: 'turn one thoughts' }]);
    expect(session.streamingReasoning).toBe('');
  });

  it('keeps reasoning through its own turn tools and clears it at the next turn start', () => {
    emit('agent:turn_start', { sessionId: 's1', iteration: 1 });
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'first turn' });
    emit('agent:turn_end', {
      sessionId: 's1',
      iteration: 1,
      toolCallCount: 1,
      modelDurationMs: 1_250,
    });
    emit('agent:tool_execution_end', {
      sessionId: 's1',
      toolName: 'file_read',
      result: 'ok',
      isError: false,
    });

    // Reasoning survives tool execution of its own turn...
    expect(state.sessions.s1.streamingReasoning).toBe('first turn');
    expect(state.sessions.s1.streamingReasoningIteration).toBe(1);
    expect(state.sessions.s1.steps.at(-2)?.durationMs).toBe(1_250);

    // ...and clears when the next turn starts (pre-delta gap stays clean).
    emit('agent:turn_start', { sessionId: 's1', iteration: 2 });
    expect(state.sessions.s1.streamingReasoning).toBe('');
    expect(state.sessions.s1.streamingReasoningIteration).toBeNull();
  });

  it('retains the tool-owned activity summary on live result steps', () => {
    const activity = {
      kind: 'web_research',
      resultCount: 1,
      fetchedCount: 1,
      snippetCount: 0,
      failedCount: 0,
      sources: [],
    };
    emit('agent:tool_execution_end', {
      sessionId: 's1',
      toolName: 'web_research',
      result: 'opaque',
      activity,
      isError: false,
    });

    expect(state.sessions.s1.steps.at(-1)?.activity).toEqual(activity);
  });

  it.each([undefined, false, true])('does not invent verification evidence when done carries %s', (verified) => {
    emit('agent:done', { sessionId: 'verification', content: 'Response', verified });
    expect(state.sessions.verification.steps.at(-1)?.verified).toBe(verified);
  });

  it('keeps reasoning visible when the run completes', () => {
    emit('agent:turn_start', { sessionId: 's1', iteration: 1 });
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'final thoughts' });
    emit('agent:done', {
      sessionId: 's1',
      content: 'Answer',
      assistantMessageId: 'message-answer',
    });

    expect(state.sessions.s1.streamingReasoning).toBe('final thoughts');
    expect(state.sessions.s1.streamingReasoningIteration).toBe(1);
    expect(state.sessions.s1.isRunning).toBe(false);
    expect(state.sessions.s1.steps.at(-1)?.assistantMessageId).toBe('message-answer');
  });

  it('records a blank legacy completion as a typed failure', () => {
    emit('agent:done', { sessionId: 'empty', content: '  \n' });
    expect(state.sessions.empty.isRunning).toBe(false);
    expect(state.sessions.empty.steps.at(-1)).toMatchObject({ type: 'error', errorCode: 'empty_response' });
  });

  it('keeps reasoning independent of the answer stream and clears both on error', () => {
    emit('agent:reasoning_delta', { sessionId: 's1', iteration: 1, delta: 'thinking' });
    emit('agent:answer_delta', { sessionId: 's1', iteration: 1, delta: 'Answer text' });

    expect(state.sessions.s1.streamingReasoning).toBe('thinking');
    expect(state.sessions.s1.streamingAnswer).toBe('Answer text');

    emit('agent:error', { sessionId: 's1', error: 'boom', errorCode: 'no_progress' });
    expect(state.sessions.s1.steps.at(-1)?.errorCode).toBe('no_progress');

    expect(state.sessions.s1.streamingReasoning).toBe('');
    expect(state.sessions.s1.streamingReasoningIteration).toBeNull();
    expect(state.sessions.s1.streamingAnswer).toBe('');
    expect(state.sessions.s1.streamingAnswerIteration).toBeNull();
  });
});
