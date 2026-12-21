import { describe, expect, it, vi } from 'vitest';
import {
  checkEarlierVersion,
  type EarlierVersion,
  type EarlierVersionRecovery,
} from './useEarlierVersionRecovery';

const v1: EarlierVersion = { label: 'v1', path: '/tmp/review.pdf', open: () => undefined };

/** A host answer the test settles by hand, so it can land before or after
 *  the reader moves on. */
function deferred() {
  let settle!: { resolve: (version: EarlierVersion | null) => void; reject: (error: Error) => void };
  const promise = new Promise<EarlierVersion | null>((resolve, reject) => {
    settle = { resolve, reject };
  });
  return { promise, ...settle };
}

/** Lets the finder's `.then`/`.catch` chain run. */
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

function run(missingPath: string | null, answer: Promise<EarlierVersion | null>) {
  const shown: EarlierVersionRecovery[] = [];
  const find = vi.fn(() => answer);
  const cancel = checkEarlierVersion(missingPath, find, (recovery) => shown.push(recovery));
  return { shown, find, cancel };
}

describe('checkEarlierVersion', () => {
  it('asks nothing while the file is not missing', async () => {
    const { shown, find } = run(null, Promise.resolve(v1));
    await flush();
    expect(find).not.toHaveBeenCalled();
    expect(shown).toEqual([{ status: 'idle' }]);
  });

  it('says it is looking, then offers the version the host confirmed', async () => {
    const { shown, find } = run('/tmp/review_v02.pdf', Promise.resolve(v1));
    expect(shown).toEqual([{ status: 'searching' }]);
    await flush();
    expect(find).toHaveBeenCalledWith('/tmp/review_v02.pdf');
    expect(shown).toEqual([{ status: 'searching' }, { status: 'offer', version: v1 }]);
  });

  it('says plainly that nothing survived when the host found no version', async () => {
    const { shown } = run('/tmp/review_v02.pdf', Promise.resolve(null));
    await flush();
    expect(shown.at(-1)).toEqual({ status: 'none' });
  });

  // "Nobody could look" must never read as "nothing survived".
  it('reports a failed check as failed, never as none', async () => {
    const { shown } = run('/tmp/review_v02.pdf', Promise.reject(new Error('probe failed')));
    await flush();
    expect(shown.at(-1)).toEqual({ status: 'failed' });
  });

  // The reader moved to another file (or unmounted) before the host
  // answered: that answer is about a file nobody is looking at any more.
  it('drops an answer that lands after the check was cancelled', async () => {
    const answer = deferred();
    const { shown, cancel } = run('/tmp/review_v02.pdf', answer.promise);
    cancel();
    answer.resolve(v1);
    await flush();
    expect(shown).toEqual([{ status: 'searching' }]);

    const failing = deferred();
    const second = run('/tmp/review_v02.pdf', failing.promise);
    second.cancel();
    failing.reject(new Error('probe failed'));
    await flush();
    expect(second.shown).toEqual([{ status: 'searching' }]);
  });
});
