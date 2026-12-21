import { describe, expect, it } from 'vitest';

import { generalChatAgentSessionId } from './generalChatService';
import {
  isRunInFlightError,
  isRuntimeSessionId,
  liveRuntimeIdForThread,
  runtimeIdsForThread,
} from './threadRuntime';
import { workbenchAgentSessionId } from './workbenchService';

describe('runtimeIdsForThread', () => {
  it('agrees with the id builders each surface actually uses', () => {
    expect(runtimeIdsForThread('t1')).toEqual([
      't1',
      workbenchAgentSessionId('t1'),
      generalChatAgentSessionId('t1'),
    ]);
  });
});

describe('liveRuntimeIdForThread', () => {
  it('finds a run driven from any surface', () => {
    expect(liveRuntimeIdForThread('t1', { t1: { isRunning: true } })).toBe('t1');
    expect(liveRuntimeIdForThread('t1', { 'workmate-run:t1': { isRunning: true } })).toBe(
      'workmate-run:t1'
    );
    expect(liveRuntimeIdForThread('t1', { 'general-chat:t1': { isRunning: true } })).toBe(
      'general-chat:t1'
    );
  });

  it('ignores finished runs and other threads', () => {
    expect(
      liveRuntimeIdForThread('t1', {
        t1: { isRunning: false },
        'workmate-run:t2': { isRunning: true },
      })
    ).toBeNull();
    expect(liveRuntimeIdForThread(null, { t1: { isRunning: true } })).toBeNull();
  });
});

describe('isRunInFlightError', () => {
  it('recognises every runtime channel, and no user session', () => {
    // The Workroom sidebar excludes runtime channels from its thread list.
    // It used to inline these prefixes as literals, twice in one file, while
    // this module held them as constants — so the vocabulary had three owners
    // and adding a surface meant finding all of them.
    expect(isRuntimeSessionId(workbenchAgentSessionId('thread-1'))).toBe(true);
    expect(isRuntimeSessionId(generalChatAgentSessionId('thread-1'))).toBe(true);
    expect(isRuntimeSessionId('thread-1')).toBe(false);
    expect(isRuntimeSessionId('workmate:thread-1')).toBe(false);
  });

  it('recognises the store error by its stable prefix', () => {
    expect(isRunInFlightError(new Error('run_in_flight: thread t1 already has run r1 in flight'))).toBe(true);
    expect(isRunInFlightError('run_in_flight: x')).toBe(true);
    expect(isRunInFlightError(new Error('provider exploded'))).toBe(false);
  });
});
