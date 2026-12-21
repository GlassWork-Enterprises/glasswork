/**
 * In-memory sliding-window rate limiting for abuse-sensitive endpoints
 * (auth starts, token exchange).
 *
 * Keys are caller-supplied (client IP, device id). State lives in process
 * memory: correct for the current single-instance deployment, and the
 * explicit trade-off is that limits reset on restart and are per-instance.
 * Move the window store behind Redis before scaling horizontally.
 */
import type { Context, Next } from 'hono';

export interface RateLimitRule {
  /** Max requests allowed per window. */
  max: number;
  /** Window length in milliseconds. */
  windowMs: number;
}

/** One named limiter with its own keyed windows. */
export class RateLimiter {
  private hits = new Map<string, number[]>();

  constructor(private readonly rule: RateLimitRule) {}

  /**
   * Record an attempt for `key`. Returns retry-after seconds when the
   * key is over the limit, or null when the attempt is allowed.
   */
  attempt(key: string, now = Date.now()): number | null {
    const cutoff = now - this.rule.windowMs;
    const recent = (this.hits.get(key) ?? []).filter((t) => t > cutoff);
    if (recent.length >= this.rule.max) {
      this.hits.set(key, recent);
      const oldest = recent[0] ?? now;
      return Math.max(1, Math.ceil((oldest + this.rule.windowMs - now) / 1000));
    }
    recent.push(now);
    this.hits.set(key, recent);
    // Opportunistic cleanup so long-running processes don't accumulate
    // one entry per IP forever.
    if (this.hits.size > 10_000) {
      for (const [k, times] of this.hits) {
        if (times.every((t) => t <= cutoff)) this.hits.delete(k);
      }
    }
    return null;
  }
}

/** First hop of x-forwarded-for, else a stable placeholder. */
export function clientIp(c: Context): string {
  return c.req.header('x-forwarded-for')?.split(',')[0]?.trim() || 'unknown';
}

/**
 * Hono middleware enforcing a per-IP limit. 429s with Retry-After when
 * exceeded.
 */
export function ipRateLimit(rule: RateLimitRule) {
  const limiter = new RateLimiter(rule);
  return async (c: Context, next: Next) => {
    const retryAfter = limiter.attempt(clientIp(c));
    if (retryAfter !== null) {
      c.header('retry-after', String(retryAfter));
      return c.json({ error: { message: 'Too many requests. Try again shortly.' } }, 429);
    }
    await next();
  };
}
