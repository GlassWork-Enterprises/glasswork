import { describe, expect, it } from 'vitest';

import { resolveThreadComposerRuntime } from './threadComposerRuntime';

describe('resolveThreadComposerRuntime', () => {
  it('finds nothing when nothing runs', () => {
    expect(resolveThreadComposerRuntime('t1', ['t1'], {})).toEqual({
      liveRuntimeId: null,
      foreignRuntimeId: null,
    });
  });

  it("prefers the surface's own runtime, even one whose id is not the thread id", () => {
    // A Workroom run-on-copy lane: its session is not the thread, but it
    // is this surface's loop and the queue must reach it.
    const runtime = resolveThreadComposerRuntime('t1', ['copy-session-7'], {
      'copy-session-7': { isRunning: true },
      'workmate-run:t1': { isRunning: true },
    });
    expect(runtime).toEqual({ liveRuntimeId: 'copy-session-7', foreignRuntimeId: null });
  });

  it('reports a run another surface started as foreign', () => {
    const fromDock = resolveThreadComposerRuntime('t1', ['t1'], {
      'workmate-run:t1': { isRunning: true },
    });
    expect(fromDock).toEqual({
      liveRuntimeId: 'workmate-run:t1',
      foreignRuntimeId: 'workmate-run:t1',
    });
    const fromWorkroom = resolveThreadComposerRuntime('t1', ['workmate-run:t1'], {
      t1: { isRunning: true },
    });
    expect(fromWorkroom).toEqual({ liveRuntimeId: 't1', foreignRuntimeId: 't1' });
  });

  it('ignores finished runs and threads that do not exist yet', () => {
    expect(
      resolveThreadComposerRuntime('t1', ['t1'], { t1: { isRunning: false } })
    ).toEqual({ liveRuntimeId: null, foreignRuntimeId: null });
    expect(resolveThreadComposerRuntime(null, [], { t1: { isRunning: true } })).toEqual({
      liveRuntimeId: null,
      foreignRuntimeId: null,
    });
  });
});
