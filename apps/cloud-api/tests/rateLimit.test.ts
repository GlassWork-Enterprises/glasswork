import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { RateLimiter } from '../src/rateLimit.js';

describe('RateLimiter', () => {
  it('allows up to max attempts inside the window, then blocks with retry-after', () => {
    const limiter = new RateLimiter({ max: 3, windowMs: 60_000 });
    const t0 = 1_000_000;
    assert.equal(limiter.attempt('ip-1', t0), null);
    assert.equal(limiter.attempt('ip-1', t0 + 1), null);
    assert.equal(limiter.attempt('ip-1', t0 + 2), null);
    const retryAfter = limiter.attempt('ip-1', t0 + 3);
    assert.ok(retryAfter !== null && retryAfter >= 1, 'fourth attempt should be limited');
  });

  it('slides the window: old attempts stop counting', () => {
    const limiter = new RateLimiter({ max: 2, windowMs: 1_000 });
    const t0 = 5_000_000;
    assert.equal(limiter.attempt('ip-2', t0), null);
    assert.equal(limiter.attempt('ip-2', t0 + 10), null);
    assert.notEqual(limiter.attempt('ip-2', t0 + 20), null);
    // After the first attempts age out, capacity returns.
    assert.equal(limiter.attempt('ip-2', t0 + 1_500), null);
  });

  it('tracks keys independently', () => {
    const limiter = new RateLimiter({ max: 1, windowMs: 60_000 });
    const t0 = 9_000_000;
    assert.equal(limiter.attempt('a', t0), null);
    assert.equal(limiter.attempt('b', t0), null);
    assert.notEqual(limiter.attempt('a', t0 + 1), null);
  });
});
