import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it } from 'node:test';
import { hashApiToken } from '../src/auth.js';
import type { ApiTokenUser, CloudDatabase } from '../src/db/client.js';
import { fakeApiTokenUser } from './helpers/fakeCloudDatabase.js';
import {
  createCloudJobRoutes,
  type CloudJobRow,
  type CloudJobStore,
  type CompleteCloudJobInput,
  type EnqueueCloudJobInput,
} from '../src/routes/jobs.js';

class FakeDatabase implements Partial<CloudDatabase> {
  private readonly users = new Map<string, ApiTokenUser>([
    [
      hashApiToken('valid-token'),
      fakeApiTokenUser({
        clerkId: 'clerk-user-1',
        tokenHash: hashApiToken('valid-token'),
      }),
    ],
  ]);

  async findUserByApiTokenHash(hash: string): Promise<ApiTokenUser | null> {
    return this.users.get(hash) ?? null;
  }

  async markApiTokenUsed(): Promise<void> {}
}

class FakeCloudJobStore implements CloudJobStore {
  jobs = new Map<string, CloudJobRow>();
  private nextId = 1;

  async list(userId: string, limit: number): Promise<CloudJobRow[]> {
    return [...this.jobs.values()]
      .filter((job) => job.user_id === userId)
      .sort((a, b) => Date.parse(String(b.created_at)) - Date.parse(String(a.created_at)))
      .slice(0, limit);
  }

  async enqueue(input: EnqueueCloudJobInput): Promise<CloudJobRow> {
    const existing = input.idempotencyKey
      ? [...this.jobs.values()].find(
          (job) => job.user_id === input.userId && job.idempotency_key === input.idempotencyKey
        )
      : undefined;
    if (existing) {
      existing.updated_at = new Date();
      return existing;
    }

    const now = new Date();
    const job: CloudJobRow = {
      id: `job-${this.nextId++}`,
      user_id: input.userId,
      kind: input.kind,
      surface: input.surface,
      status: 'queued',
      prompt: input.prompt,
      payload: input.payload,
      result: null,
      error: null,
      attempts: 0,
      max_attempts: input.maxAttempts,
      idempotency_key: input.idempotencyKey ?? null,
      scheduled_for: input.scheduledFor ?? now,
      locked_at: null,
      locked_by: null,
      created_at: now,
      updated_at: now,
      completed_at: null,
    };
    this.jobs.set(job.id, job);
    return job;
  }

  async cancel(id: string, userId: string): Promise<CloudJobRow | null> {
    const job = this.jobs.get(id);
    if (!job || job.user_id !== userId || !['queued', 'running'].includes(job.status)) return null;
    job.status = 'cancelled';
    job.completed_at = new Date();
    job.updated_at = new Date();
    return job;
  }

  async claim(workerId: string, limit: number): Promise<CloudJobRow[]> {
    const now = Date.now();
    const staleBefore = now - 15 * 60 * 1000;
    const claimable = [...this.jobs.values()]
      .filter(
        (job) =>
          (
            (job.status === 'queued' && Date.parse(String(job.scheduled_for)) <= now) ||
            (
              job.status === 'running' &&
              job.locked_at !== null &&
              Date.parse(String(job.locked_at)) <= staleBefore
            )
          ) &&
          job.attempts < job.max_attempts
      )
      .sort((a, b) => Date.parse(String(a.scheduled_for)) - Date.parse(String(b.scheduled_for)))
      .slice(0, limit);

    for (const job of claimable) {
      job.status = 'running';
      job.attempts += 1;
      job.locked_at = new Date();
      job.locked_by = workerId;
      job.updated_at = new Date();
    }
    return claimable;
  }

  async complete(id: string, input: CompleteCloudJobInput): Promise<CloudJobRow | null> {
    const job = this.jobs.get(id);
    if (!job) return null;
    job.status = input.status;
    job.result = input.result ?? job.result;
    job.error = input.error ?? null;
    job.locked_at = null;
    job.locked_by = null;
    job.updated_at = new Date();
    if (input.retryAt) job.scheduled_for = input.retryAt;
    job.completed_at = ['completed', 'failed'].includes(input.status) ? new Date() : null;
    return job;
  }
}

function authed(path: string, method = 'GET', body?: unknown): Request {
  return new Request(`http://localhost${path}`, {
    method,
    headers: {
      authorization: 'Bearer valid-token',
      'content-type': 'application/json',
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

function worker(path: string, body?: unknown, secret = 'worker-secret'): Request {
  return new Request(`http://localhost${path}`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'x-glasswork-worker-secret': secret,
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

describe('cloud job routes', () => {
  let originalWorkerSecret: string | undefined;

  beforeEach(() => {
    originalWorkerSecret = process.env.GLASSWORK_WORKER_SECRET;
    process.env.GLASSWORK_WORKER_SECRET = 'worker-secret';
  });

  afterEach(() => {
    if (originalWorkerSecret === undefined) delete process.env.GLASSWORK_WORKER_SECRET;
    else process.env.GLASSWORK_WORKER_SECRET = originalWorkerSecret;
  });

  it('enqueues and lists authenticated user jobs', async () => {
    const store = new FakeCloudJobStore();
    const app = createCloudJobRoutes({ database: new FakeDatabase() as unknown as CloudDatabase, store });

    const create = await app.fetch(authed('/', 'POST', {
      kind: 'agent_run',
      surface: 'workroom',
      prompt: 'Summarize my week.',
      payload: { connector: 'gmail' },
    }));
    assert.equal(create.status, 201);
    const created = (await create.json()) as { job: { id: string; status: string; surface: string } };
    assert.equal(created.job.status, 'queued');
    assert.equal(created.job.surface, 'workroom');

    const list = await app.fetch(authed('/'));
    assert.equal(list.status, 200);
    const body = (await list.json()) as { jobs: { id: string }[] };
    assert.deepEqual(body.jobs.map((job) => job.id), [created.job.id]);
  });

  it('deduplicates idempotent enqueues per user', async () => {
    const store = new FakeCloudJobStore();
    const app = createCloudJobRoutes({ database: new FakeDatabase() as unknown as CloudDatabase, store });

    const body = {
      prompt: 'Run the same background task once.',
      idempotencyKey: 'same-request',
    };
    const first = (await (await app.fetch(authed('/', 'POST', body))).json()) as { job: { id: string } };
    const second = (await (await app.fetch(authed('/', 'POST', body))).json()) as { job: { id: string } };
    assert.equal(second.job.id, first.job.id);
    assert.equal(store.jobs.size, 1);
  });

  it('claims and completes jobs through the worker channel', async () => {
    const store = new FakeCloudJobStore();
    const app = createCloudJobRoutes({ database: new FakeDatabase() as unknown as CloudDatabase, store });

    await app.fetch(authed('/', 'POST', {
      prompt: 'Ready job.',
      scheduledFor: new Date(Date.now() - 5_000).toISOString(),
    }));
    await app.fetch(authed('/', 'POST', {
      prompt: 'Later job.',
      scheduledFor: new Date(Date.now() + 60_000).toISOString(),
    }));

    const unauthorized = await app.fetch(worker('/claim', { workerId: 'worker-1' }, 'wrong-secret'));
    assert.equal(unauthorized.status, 401);

    const claim = await app.fetch(worker('/claim', { workerId: 'worker-1', limit: 5 }));
    assert.equal(claim.status, 200);
    const claimed = (await claim.json()) as { jobs: { id: string; status: string; attempts: number; lockedBy: string }[] };
    assert.equal(claimed.jobs.length, 1);
    assert.equal(claimed.jobs[0]?.status, 'running');
    assert.equal(claimed.jobs[0]?.attempts, 1);
    assert.equal(claimed.jobs[0]?.lockedBy, 'worker-1');

    const complete = await app.fetch(worker(`/${claimed.jobs[0]!.id}/complete`, {
      status: 'completed',
      result: { ok: true },
    }));
    assert.equal(complete.status, 200);
    const completed = (await complete.json()) as { job: { status: string; result: { ok: boolean } } };
    assert.equal(completed.job.status, 'completed');
    assert.equal(completed.job.result.ok, true);
  });

  it('reclaims stale running jobs when a worker disappears', async () => {
    const store = new FakeCloudJobStore();
    const app = createCloudJobRoutes({ database: new FakeDatabase() as unknown as CloudDatabase, store });

    const created = (await (await app.fetch(authed('/', 'POST', {
      prompt: 'Recover this job.',
      scheduledFor: new Date(Date.now() - 10_000).toISOString(),
      maxAttempts: 3,
    }))).json()) as { job: { id: string } };
    const stale = store.jobs.get(created.job.id)!;
    stale.status = 'running';
    stale.attempts = 1;
    stale.locked_by = 'lost-worker';
    stale.locked_at = new Date(Date.now() - 20 * 60 * 1000);

    const claim = await app.fetch(worker('/claim', { workerId: 'worker-2', limit: 5 }));
    assert.equal(claim.status, 200);
    const body = (await claim.json()) as { jobs: { id: string; status: string; attempts: number; lockedBy: string }[] };
    assert.equal(body.jobs.length, 1);
    assert.equal(body.jobs[0]?.id, created.job.id);
    assert.equal(body.jobs[0]?.status, 'running');
    assert.equal(body.jobs[0]?.attempts, 2);
    assert.equal(body.jobs[0]?.lockedBy, 'worker-2');
  });

  it('finalizes exhausted retries instead of leaving jobs stuck queued', async () => {
    const store = new FakeCloudJobStore();
    const app = createCloudJobRoutes({ database: new FakeDatabase() as unknown as CloudDatabase, store });

    const created = (await (await app.fetch(authed('/', 'POST', {
      prompt: 'Retry once.',
      scheduledFor: new Date(Date.now() - 10_000).toISOString(),
      maxAttempts: 1,
    }))).json()) as { job: { id: string } };

    const claim = await app.fetch(worker('/claim', { workerId: 'worker-1', limit: 1 }));
    assert.equal(claim.status, 200);

    const complete = await app.fetch(worker(`/${created.job.id}/complete`, {
      status: 'queued',
      error: 'temporary failure',
    }));
    assert.equal(complete.status, 200);
    const body = (await complete.json()) as { job: { status: string; error: string; attempts: number; maxAttempts: number } };
    assert.equal(body.job.status, 'failed');
    assert.equal(body.job.error, 'temporary failure');
    assert.equal(body.job.attempts, 1);
    assert.equal(body.job.maxAttempts, 1);
  });

  it('schedules the next recurring routine after a completed routine job', async () => {
    const store = new FakeCloudJobStore();
    const app = createCloudJobRoutes({ database: new FakeDatabase() as unknown as CloudDatabase, store });

    const create = await app.fetch(authed('/', 'POST', {
      kind: 'routine',
      surface: 'workroom',
      prompt: 'Run the weekly digest.',
      scheduledFor: new Date(Date.now() - 10_000).toISOString(),
      idempotencyKey: 'routine:workflow-1:initial',
      payload: {
        workflowId: 'workflow-1',
        cron: '0 * * * *',
        recurring: true,
      },
    }));
    const created = (await create.json()) as { job: { id: string } };

    const complete = await app.fetch(worker(`/${created.job.id}/complete`, {
      status: 'completed',
      result: { ok: true },
    }));
    assert.equal(complete.status, 200);

    const jobs = [...store.jobs.values()].sort((a, b) => Date.parse(String(a.created_at)) - Date.parse(String(b.created_at)));
    assert.equal(jobs.length, 2);
    const next = jobs[1]!;
    assert.equal(next.kind, 'routine');
    assert.equal(next.status, 'queued');
    assert.equal(next.idempotency_key?.startsWith('routine:workflow-1:'), true);
    assert.equal((next.payload as Record<string, unknown>).previousJobId, created.job.id);
    assert(Date.parse(String(next.scheduled_for)) > Date.now());
  });
});
