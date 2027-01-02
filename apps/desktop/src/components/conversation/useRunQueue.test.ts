import { beforeEach, describe, expect, it, vi } from 'vitest';
import { draftWithReturnedText } from './returnedText';
import { takeQueuedText, withdrawQueuedMessage } from './useRunQueue';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';

const { remove } = vi.hoisted(() => ({ remove: vi.fn() }));
vi.mock('@/lib/tauri', () => ({ api: { agentRuntimeQueueRemove: remove }, tauriListen: vi.fn() }));
vi.mock('@/stores/agentStore', () => ({ useAgentStore: vi.fn() }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn() }));

describe('withdrawing queued prompts', () => {
  beforeEach(() => useWorkroomRuntimeStore.getState().reset());
  it('keeps a failed withdrawal visible and allows a successful retry', async () => {
    const state = useWorkroomRuntimeStore.getState();
    state.addQueuedMessage('t', { text: 'Make the change', mode: 'follow_up' });
    const chip = useWorkroomRuntimeStore.getState().queuedMessages.t[0];
    remove.mockRejectedValueOnce(new Error('connection lost'));
    await expect(withdrawQueuedMessage('t', 'runtime', chip)).rejects.toThrow('connection lost');
    expect(useWorkroomRuntimeStore.getState().queuedMessages.t).toEqual([chip]);
    remove.mockResolvedValueOnce(true);
    await withdrawQueuedMessage('t', 'runtime', chip);
    expect(useWorkroomRuntimeStore.getState().queuedMessages.t).toEqual([]);
  });
});

describe('returning undelivered queue text', () => {
  beforeEach(() => useWorkroomRuntimeStore.getState().reset());

  it('takes every chip on the thread, oldest first, and leaves other threads alone', () => {
    const state = useWorkroomRuntimeStore.getState();
    state.addQueuedMessage('t', { text: 'Use the FY25 tab', mode: 'steer' });
    state.addQueuedMessage('t', { text: 'Then export a PDF', mode: 'follow_up' });
    state.addQueuedMessage('other', { text: 'Not mine', mode: 'follow_up' });

    expect(takeQueuedText('t')).toEqual(['Use the FY25 tab', 'Then export a PDF']);
    expect(useWorkroomRuntimeStore.getState().queuedMessages.t).toBeUndefined();
    expect(useWorkroomRuntimeStore.getState().queuedMessages.other).toHaveLength(1);
    expect(takeQueuedText('t')).toEqual([]);
  });

  it('puts the text back in front of the draft without losing what was typed since', () => {
    expect(draftWithReturnedText(['Use the FY25 tab', 'Then export a PDF'], '')).toBe(
      'Use the FY25 tab\nThen export a PDF'
    );
    expect(draftWithReturnedText(['Use the FY25 tab'], 'and chart it')).toBe(
      'Use the FY25 tab\nand chart it'
    );
    expect(draftWithReturnedText([], 'unchanged')).toBe('unchanged');
  });
});
