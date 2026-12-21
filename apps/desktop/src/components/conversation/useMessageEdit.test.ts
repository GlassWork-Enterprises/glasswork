import { describe, expect, it } from 'vitest';

import { runCompletionText, RUN_INTERRUPTED_TEXT } from '@/lib/runPresentation';
import type { WorkroomTurn } from '@/stores/surfaceSessionStore';
import { editableUserTurn } from './useMessageEdit';

const threadKey = 'project:thread-1';
const user = (id: string): WorkroomTurn => ({ id, role: 'user', content: 'Chart Q3', threadKey, createdAt: 1 });
const status = (content: string, state: WorkroomTurn['status']): WorkroomTurn => ({
  id: `status:${content}`,
  role: 'system',
  content,
  status: state,
  threadKey,
  createdAt: 2,
});

describe('editableUserTurn', () => {
  it('makes Edit prominent when the newest message ended unfinished', () => {
    // The status text comes from the writer, so a reworded line cannot
    // silently hide the retry control.
    const endings = [
      status(runCompletionText('done', 1_000, true), 'done'),
      status(runCompletionText('failed', 1_000), 'failed'),
      status(RUN_INTERRUPTED_TEXT, 'done'),
      status('Stopped.', 'failed'), // Grounded Research closes a stop as failed.
    ];
    for (const ending of endings) {
      expect(editableUserTurn([user('u1'), ending], false)).toEqual({ id: 'u1', prominent: true });
    }
  });

  it('keeps Edit on hover after a finished run or an earlier unfinished one', () => {
    const done = status(runCompletionText('done', 1_000), 'done');
    expect(editableUserTurn([user('u1'), done], false)).toEqual({ id: 'u1', prominent: false });
    const stopped = status(runCompletionText('done', 1_000, true), 'done');
    expect(editableUserTurn([user('u1'), stopped, user('u2'), done], false)).toEqual({
      id: 'u2',
      prominent: false,
    });
  });

  it('offers nothing while a run is live', () => {
    expect(editableUserTurn([user('u1'), status('Working...', 'running')], true)).toBeUndefined();
  });
});
