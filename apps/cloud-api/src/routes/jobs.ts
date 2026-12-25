import { Hono } from 'hono';
import { Pool } from 'pg';
import { z } from 'zod';
import { createCloudAuthMiddleware, type AppVariables } from '../auth.js';
import type { CloudDatabase } from '../db/client.js';
import { resolveDatabaseUrl } from '../db/client.js';

export interface CloudJobsDeps {
  database: CloudDatabase;
  store?: CloudJobStore;
}

export interface CloudJobRow {
  id: string;
  user_id: string;
  kind: string;
  surface: string;
  status: string;
  prompt: string;
  payload: unknown;
  result: unknown | null;
  error: string | null;
  attempts: number;
  max_attempts: number;
  idempotency_key: string | null;
  scheduled_for: string | Date;
  locked_at: string | Date | null;
  locked_by: string | null;
  created_at: string | Date;
  updated_at: string | Date;
  completed_at: string | Date | null;
}

export interface EnqueueCloudJobInput {
  userId: string;
  kind: string;
  surface: 'workroom';
  prompt: string;
  payload: Record<string, unknown>;
  scheduledFor?: string | null;
  maxAttempts: number;
  idempotencyKey?: string | null;
}

/** One claim of a job. Each claim raises `attempts`, so a worker whose claim
 *  went stale and was given to another holds a number that no longer matches. */
export interface CloudJobClaim {
  id: string;
  attempts: number;
}

export interface CompleteCloudJobInput {
  status: 'completed' | 'failed' | 'queued';
  result?: Record<string, unknown> | null;
  error?: string | null;
  retryAt?: string | null;
}

export interface CloudJobStore {
  list(userId: string, limit: number): Promise<CloudJobRow[]>;
  enqueue(input: EnqueueCloudJobInput): Promise<CloudJobRow>;
  cancel(id: string, userId: string): Promise<CloudJobRow | null>;
  claim(workerId: string, limit: number): Promise<CloudJobRow[]>;
  /** End a running claim, or answer null when it is no longer this one's:
   *  cancelled, finished or claimed again. A retry past the job's limit fails. */
  complete(claim: CloudJobClaim, input: CompleteCloudJobInput): Promise<CloudJobRow | null>;
}

const enqueueSchema = z.object({
  kind: z.string().trim().min(1).max(80).default('agent_run'),
  surface: z.string().trim().default('workroom').transform(surfaceFrom),
  prompt: z.string().trim().min(1).max(200_000),
  payload: z.record(z.unknown()).default({}),
  scheduledFor: z.string().datetime().optional(),
  maxAttempts: z.number().int().min(1).max(10).default(3),
  idempotencyKey: z.string().trim().min(1).max(200).optional(),
});

const claimSchema = z.object({
  workerId: z.string().trim().min(1).max(120),
  limit: z.number().int().min(1).max(25).default(1),
});

const completeSchema = z.object({
  /** `attempts` as the claim returned it. */
  attempt: z.number().int().min(1),
  status: z.enum(['completed', 'failed', 'queued']),
  result: z.record(z.unknown()).optional(),
  error: z.string().max(20_000).optional(),
  retryAt: z.string().datetime().optional(),
});

let pool: Pool | null = null;

function getPool(): Pool {
  if (pool) return pool;
  const connectionString = resolveDatabaseUrl();
  if (!connectionString) {
    throw new Error('DATABASE_URL is not configured.');
  }
  pool = new Pool({
    connectionString,
    max: Number(process.env.CLOUD_JOBS_DATABASE_POOL_MAX || 5),
    ssl: connectionString.includes('sslmode=require')
      ? { rejectUnauthorized: false }
      : undefined,
  });
  return pool;
}

export class PostgresCloudJobStore implements CloudJobStore {
  async list(userId: string, limit: number): Promise<CloudJobRow[]> {
    const result = await getPool().query<CloudJobRow>(
      `
        SELECT *
        FROM cloud_jobs
        WHERE user_id = $1
        ORDER BY created_at DESC
        LIMIT $2
      `,
      [userId, limit]
    );
    return result.rows;
  }

  async enqueue(input: EnqueueCloudJobInput): Promise<CloudJobRow> {
    const result = await getPool().query<CloudJobRow>(
      `
        INSERT INTO cloud_jobs (
          user_id,
          kind,
          surface,
          prompt,
          payload,
          scheduled_for,
          max_attempts,
          idempotency_key
        )
        VALUES ($1, $2, $3, $4, $5::jsonb, COALESCE($6::timestamptz, now()), $7, $8)
        ON CONFLICT (user_id, idempotency_key) WHERE idempotency_key IS NOT NULL DO UPDATE SET
          updated_at = now()
        RETURNING *
      `,
      [
        input.userId,
        input.kind,
        input.surface,
        input.prompt,
        JSON.stringify(input.payload),
        input.scheduledFor ?? null,
        input.maxAttempts,
        input.idempotencyKey ?? null,
      ]
    );
    return result.rows[0]!;
  }

  async cancel(id: string, userId: string): Promise<CloudJobRow | null> {
    const result = await getPool().query<CloudJobRow>(
      `
        UPDATE cloud_jobs
        SET status = 'cancelled',
            locked_at = NULL,
            locked_by = NULL,
            updated_at = now(),
            completed_at = now()
        WHERE id = $1
          AND user_id = $2
          AND status IN ('queued', 'running')
        RETURNING *
      `,
      [id, userId]
    );
    return result.rows[0] ?? null;
  }

  async claim(workerId: string, limit: number): Promise<CloudJobRow[]> {
    const result = await getPool().query<CloudJobRow>(
      `
        WITH claimable AS (
          SELECT id
          FROM cloud_jobs
          WHERE attempts < max_attempts
            AND (
              (status = 'queued' AND scheduled_for <= now())
              OR (
                status = 'running'
                AND locked_at IS NOT NULL
                AND locked_at <= now() - ($3::int * interval '1 second')
              )
            )
          ORDER BY scheduled_for ASC, created_at ASC
          LIMIT $1
          FOR UPDATE SKIP LOCKED
        )
        UPDATE cloud_jobs
        SET status = 'running',
            attempts = attempts + 1,
            locked_at = now(),
            locked_by = $2,
            updated_at = now()
        WHERE id IN (SELECT id FROM claimable)
        RETURNING *
      `,
      [limit, workerId, staleLockSeconds()]
    );
    return result.rows;
  }

  async complete(claim: CloudJobClaim, input: CompleteCloudJobInput): Promise<CloudJobRow | null> {
    const result = await getPool().query<CloudJobRow>(
      `
        UPDATE cloud_jobs
        SET status = ended.status,
            result = COALESCE($3::jsonb, result),
            error = COALESCE($4, CASE WHEN ended.status <> $2 THEN 'Retry limit reached.' END),
            scheduled_for = CASE WHEN ended.status = 'queued' THEN COALESCE($5::timestamptz, scheduled_for) ELSE scheduled_for END,
            locked_at = NULL,
            locked_by = NULL,
            updated_at = now(),
            completed_at = CASE WHEN ended.status = 'queued' THEN NULL ELSE now() END
        FROM (
          SELECT id AS job_id,
                 CASE WHEN $2 = 'queued' AND attempts >= max_attempts THEN 'failed' ELSE $2 END AS status
          FROM cloud_jobs
          WHERE id = $1
        ) AS ended
        WHERE id = ended.job_id AND cloud_jobs.status = 'running' AND attempts = $6
        RETURNING cloud_jobs.*
      `,
      [
        claim.id,
        input.status,
        input.result ? JSON.stringify(input.result) : null,
        input.error ?? null,
        input.retryAt ?? null,
        claim.attempts,
      ]
    );
    return result.rows[0] ?? null;
  }
}

/** End a claim and, when it was a recurring routine that completed, queue its
 *  next run. Every worker finishes jobs through here. */
export async function finishCloudJob(
  store: CloudJobStore,
  claim: CloudJobClaim,
  input: CompleteCloudJobInput
): Promise<CloudJobRow | null> {
  const job = await store.complete(claim, input);
  if (job?.status === 'completed') {
    await enqueueNextRoutineRun(store, job).catch((error) => {
      console.warn('Failed to enqueue next routine run', error);
    });
  }
  return job;
}

export function createCloudJobRoutes({ database, store = new PostgresCloudJobStore() }: CloudJobsDeps): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();
  const auth = createCloudAuthMiddleware(database);

  app.use('*', async (c, next) => {
    if (c.req.path.endsWith('/claim') || /\/complete$/.test(c.req.path)) {
      const expected = process.env.GLASSWORK_WORKER_SECRET;
      const received = c.req.header('x-glasswork-worker-secret') || c.req.header('authorization')?.replace(/^Bearer\s+/i, '');
      if (!expected || received !== expected) {
        return c.json({ error: { message: 'Worker authorization required.' } }, 401);
      }
      await next();
      return;
    }
    return auth(c, next);
  });

  app.get('/', async (c) => {
    const user = c.get('user');
    const limit = Math.min(100, Math.max(1, Number(c.req.query('limit') || 50)));
    const jobs = await store.list(user.id, limit);
    return c.json({ jobs: jobs.map(serializeJob) });
  });

  app.post('/', async (c) => {
    const user = c.get('user');
    const body = enqueueSchema.parse(await c.req.json().catch(() => ({})));
    const job = await store.enqueue({
      userId: user.id,
      kind: body.kind,
      surface: body.surface,
      prompt: body.prompt,
      payload: body.payload,
      scheduledFor: body.scheduledFor ?? null,
      maxAttempts: body.maxAttempts,
      idempotencyKey: body.idempotencyKey ?? null,
    });
    return c.json({ job: serializeJob(job) }, 201);
  });

  app.post('/:id/cancel', async (c) => {
    const user = c.get('user');
    const job = await store.cancel(c.req.param('id'), user.id);
    if (!job) {
      return c.json({ error: { message: 'Job not found or cannot be cancelled.' } }, 404);
    }
    return c.json({ job: serializeJob(job) });
  });

  app.post('/claim', async (c) => {
    const body = claimSchema.parse(await c.req.json().catch(() => ({})));
    const jobs = await store.claim(body.workerId, body.limit);
    return c.json({ jobs: jobs.map(serializeJob) });
  });

  app.post('/:id/complete', async (c) => {
    const body = completeSchema.parse(await c.req.json().catch(() => ({})));
    const status = body.status;
    const retryAt = status === 'queued' ? body.retryAt ?? new Date(Date.now() + 60_000).toISOString() : null;
    const job = await finishCloudJob(store, { id: c.req.param('id'), attempts: body.attempt }, {
      status,
      result: body.result ?? null,
      error: body.error ?? null,
      retryAt,
    });
    if (!job) {
      return c.json({ error: { message: 'This claim is over: the job was cancelled, finished or claimed again.' } }, 409);
    }
    return c.json({ job: serializeJob(job) });
  });

  return app;
}

/** How long a worker may spend on one job (default 5 minutes, at most 30). */
export function cloudJobTimeoutMs(configured = Number(process.env.GLASSWORK_WORKER_JOB_TIMEOUT_MS || 5 * 60_000)): number {
  if (!Number.isFinite(configured)) return 10_000;
  return Math.min(30 * 60_000, Math.max(10_000, Math.round(configured)));
}

/** A lock is never stale while its worker may still be on the job. */
export function staleLockSeconds(): number {
  const parsed = Number(process.env.CLOUD_JOBS_STALE_LOCK_SECONDS || 15 * 60);
  const configured = !Number.isFinite(parsed) || parsed < 30 ? 15 * 60 : Math.min(Math.round(parsed), 24 * 60 * 60);
  return Math.max(configured, Math.ceil(cloudJobTimeoutMs() / 1000) + 60);
}

async function enqueueNextRoutineRun(store: CloudJobStore, job: CloudJobRow): Promise<void> {
  if (job.kind !== 'routine') return;
  const payload = recordPayload(job.payload);
  if (!payload || payload.recurring !== true) return;
  const cron = typeof payload.cron === 'string' ? payload.cron : null;
  const workflowId = typeof payload.workflowId === 'string' ? payload.workflowId : null;
  if (!cron || !workflowId) return;

  const scheduledFor = nextRunFromCron(cron);
  if (!scheduledFor) return;

  await store.enqueue({
    userId: job.user_id,
    kind: job.kind,
    surface: surfaceFrom(job.surface),
    prompt: job.prompt,
    payload: {
      ...payload,
      previousJobId: job.id,
    },
    scheduledFor: scheduledFor.toISOString(),
    maxAttempts: Number(job.max_attempts) || 3,
    idempotencyKey: `routine:${workflowId}:${scheduledFor.toISOString()}`,
  });
}

function recordPayload(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function surfaceFrom(value: string): EnqueueCloudJobInput['surface'] {
  if (value === 'workroom') return value;
  // Compatibility-only for jobs created before these modes were folded into Workroom.
  if (
    value === 'grounded_research' ||
    value === 'knowledge' ||
    value === 'knowledge_lm' ||
    value === 'local_coding' ||
    value === 'cody'
  ) {
    return 'workroom';
  }
  return 'workroom';
}

function nextRunFromCron(expr: string, after = new Date()): Date | null {
  const parts = expr.trim().split(/\s+/);
  if (parts.length !== 5) return null;
  const [minutePart, hourPart, dayOfMonthPart, monthPart, dayOfWeekPart] = parts;
  if (dayOfMonthPart !== '*' || monthPart !== '*') return null;

  const minute = parseCronNumber(minutePart, 0, 59);
  if (minute == null) return null;

  if (hourPart === '*') {
    const next = new Date(after);
    next.setSeconds(0, 0);
    if (next.getMinutes() >= minute) {
      next.setHours(next.getHours() + 1);
    }
    next.setMinutes(minute);
    return next;
  }

  const hour = parseCronNumber(hourPart, 0, 23);
  if (hour == null) return null;

  const next = new Date(after);
  next.setHours(hour, minute, 0, 0);
  for (let days = 0; days <= 8; days += 1) {
    if (days > 0) next.setDate(next.getDate() + 1);
    if (next <= after) continue;
    if (cronDayMatches(next.getDay(), dayOfWeekPart)) {
      return next;
    }
  }
  return null;
}

function parseCronNumber(value: string, min: number, max: number): number | null {
  if (!/^\d+$/.test(value)) return null;
  const parsed = Number(value);
  return parsed >= min && parsed <= max ? parsed : null;
}

function cronDayMatches(day: number, part: string): boolean {
  if (part === '*') return true;
  if (part === '1-5') return day >= 1 && day <= 5;
  const parsed = parseCronNumber(part, 0, 7);
  if (parsed == null) return false;
  return day === (parsed === 7 ? 0 : parsed);
}

function serializeJob(row: CloudJobRow) {
  return {
    id: row.id,
    userId: row.user_id,
    kind: row.kind,
    surface: row.surface,
    status: row.status,
    prompt: row.prompt,
    payload: row.payload ?? {},
    result: row.result,
    error: row.error,
    attempts: Number(row.attempts),
    maxAttempts: Number(row.max_attempts),
    idempotencyKey: row.idempotency_key,
    scheduledFor: dateString(row.scheduled_for),
    lockedAt: dateString(row.locked_at),
    lockedBy: row.locked_by,
    createdAt: dateString(row.created_at),
    updatedAt: dateString(row.updated_at),
    completedAt: dateString(row.completed_at),
  };
}

function dateString(value: string | Date | null): string | null {
  if (!value) return null;
  return value instanceof Date ? value.toISOString() : value;
}
