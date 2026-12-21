import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import type { CloudDatabase } from '../src/db/client.js';
import type { ChatGateway, ChatGatewayResult } from '../src/gateway/types.js';
import type { CloudJobRow, CloudJobStore, CompleteCloudJobInput } from '../src/routes/jobs.js';
import {
  CloudJobWorker,
  executeCloudJob,
  sanitizeErrorMessage,
} from '../src/worker.js';

class FakeDatabase implements Partial<CloudDatabase> {
  async recordProductEvents() {}
  async recordDownloadEvent() {}
  async getAdminAnalyticsSummary(): Promise<never> { throw new Error('not used'); }
}

class FakeGateway implements ChatGateway {
  calls: unknown[] = [];
  result: ChatGatewayResult = {
    status: 200,
    model: 'anthropic/claude-sonnet-4.5',
    usage: {
      prompt_tokens: 20,
      completion_tokens: 10,
      total_tokens: 30,
    },
    body: {
      choices: [
        {
          message: {
            role: 'assistant',
            content: 'done from worker',
          },
        },
      ],
    },
  };

  async completeChat(payload: unknown): Promise<ChatGatewayResult> {
    this.calls.push(payload);
    return this.result;
  }
}

class FakeStore implements CloudJobStore {
  readonly jobs = new Map<string, CloudJobRow>();
  completed: Array<{ id: string; input: CompleteCloudJobInput }> = [];

  async list(): Promise<CloudJobRow[]> {
    return [...this.jobs.values()];
  }

  async enqueue(): Promise<CloudJobRow> {
    throw new Error('enqueue not used');
  }

  async cancel(): Promise<CloudJobRow | null> {
    return null;
  }

  async claim(workerId: string, limit: number): Promise<CloudJobRow[]> {
    return [...this.jobs.values()]
      .filter((job) => job.status === 'queued')
      .slice(0, limit)
      .map((job) => {
        job.status = 'running';
        job.attempts += 1;
        job.locked_by = workerId;
        job.locked_at = new Date();
        return job;
      });
  }

  async complete(id: string, input: CompleteCloudJobInput): Promise<CloudJobRow | null> {
    const job = this.jobs.get(id);
    if (!job) return null;
    this.completed.push({ id, input });
    job.status = input.status;
    job.result = input.result ?? job.result;
    job.error = input.error ?? null;
    job.locked_by = null;
    job.locked_at = null;
    if (input.retryAt) job.scheduled_for = input.retryAt;
    job.completed_at = ['completed', 'failed'].includes(input.status) ? new Date() : null;
    return job;
  }
}

function job(overrides: Partial<CloudJobRow> = {}): CloudJobRow {
  const now = new Date();
  return {
    id: 'job-1',
    user_id: 'user-1',
    kind: 'routine',
    surface: 'workroom',
    status: 'queued',
    prompt: 'Summarize my week.',
    payload: { workflowId: 'workflow-1', connectors: ['Gmail'] },
    result: null,
    error: null,
    attempts: 0,
    max_attempts: 3,
    idempotency_key: null,
    scheduled_for: now,
    locked_at: null,
    locked_by: null,
    created_at: now,
    updated_at: now,
    completed_at: null,
    ...overrides,
  };
}

describe('cloud job worker', () => {
  it('executes prompt jobs through the gateway without local payment accounting', async () => {
    const database = new FakeDatabase();
    const gateway = new FakeGateway();

    const result = await executeCloudJob(job(), {
      database: database as unknown as CloudDatabase,
      gateway,
    });

    assert.equal(result.ok, true);
    assert.equal(result.output, 'done from worker');
    assert.equal(gateway.calls.length, 1);
    assert.equal((gateway.calls[0] as { userApiKey?: string }).userApiKey, undefined);
  });

  it('claims and completes queued jobs', async () => {
    const store = new FakeStore();
    store.jobs.set('job-1', job());
    const worker = new CloudJobWorker({
      database: new FakeDatabase() as unknown as CloudDatabase,
      gateway: new FakeGateway(),
      store,
      workerId: 'test-worker',
      claimLimit: 1,
      logger: silentLogger(),
    });

    const count = await worker.runOnce();

    assert.equal(count, 1);
    const completed = store.completed.at(-1);
    assert.equal(completed?.input.status, 'completed');
    assert.equal((completed?.input.result as { output?: string } | undefined)?.output, 'done from worker');
  });

  it('per-job timeout converts a hanging gateway into a retryable error', async () => {
    const database = new FakeDatabase();
    // Gateway that never returns — simulate a hung provider.
    const hangingGateway: ChatGateway = {
      async completeChat(): Promise<ChatGatewayResult> {
        return await new Promise(() => undefined);
      },
    };
    const store = new FakeStore();
    store.jobs.set('job-1', job({ max_attempts: 5 }));
    const worker = new CloudJobWorker({
      database: database as unknown as CloudDatabase,
      gateway: hangingGateway,
      store,
      workerId: 'test-worker',
      claimLimit: 1,
      logger: silentLogger(),
      jobTimeoutMs: 100, // tiny so the test finishes
    });

    await worker.runOnce();

    const completed = store.completed.at(-1);
    // Timeout is a transient error, so the job should be requeued.
    assert.equal(completed?.input.status, 'queued');
    assert.match(completed?.input.error ?? '', /timeout/i);
  });

  it('drains in-flight work on graceful shutdown', async () => {
    const database = new FakeDatabase();
    let gatewayResolver: (result: ChatGatewayResult) => void = () => undefined;
    const slowGateway: ChatGateway = {
      completeChat(): Promise<ChatGatewayResult> {
        return new Promise<ChatGatewayResult>((resolve) => {
          gatewayResolver = resolve;
        });
      },
    };
    const store = new FakeStore();
    store.jobs.set('job-1', job());
    const worker = new CloudJobWorker({
      database: database as unknown as CloudDatabase,
      gateway: slowGateway,
      store,
      workerId: 'test-worker',
      claimLimit: 1,
      logger: silentLogger(),
      jobTimeoutMs: 10_000,
    });

    // Start a tick but don't await it; the gateway hangs.
    const runPromise = worker.runOnce();
    // Give the runOnce a tick to claim the job and reach the gateway call.
    await new Promise((resolve) => setTimeout(resolve, 20));
    // Resolve the gateway so the test doesn't hang.
    gatewayResolver({
      status: 200,
      model: 'test-model',
      usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
      body: { choices: [{ message: { content: 'done' } }] },
    });
    await runPromise;
    const result = await worker.drain(100);
    assert.equal(result, 'drained');
  });

  it('sanitizes provider error messages before persisting', async () => {
    const database = new FakeDatabase();
    const leakyGateway: ChatGateway = {
      async completeChat(): Promise<ChatGatewayResult> {
        throw new Error(
          'OpenRouter returned 401 with Authorization: Bearer sk-abcd1234567890abcdef1234567890abcd. Check api_key=sk-leak1234567890abcd in your config.'
        );
      },
    };
    const store = new FakeStore();
    store.jobs.set('job-1', job());
    const worker = new CloudJobWorker({
      database: database as unknown as CloudDatabase,
      gateway: leakyGateway,
      store,
      workerId: 'test-worker',
      claimLimit: 1,
      logger: silentLogger(),
    });

    await worker.runOnce();

    const completed = store.completed.at(-1);
    const err = completed?.input.error ?? '';
    assert.doesNotMatch(err, /sk-abcd1234567890/);
    assert.doesNotMatch(err, /sk-leak1234567890/);
    assert.match(err, /\[REDACTED\]/);
  });
});

describe('sanitizeErrorMessage', () => {
  it('redacts bearer tokens', () => {
    assert.equal(
      sanitizeErrorMessage('Bearer abc.def.ghi failed'),
      '[REDACTED] failed'
    );
  });

  it('redacts OpenAI sk- keys', () => {
    const out = sanitizeErrorMessage('Auth: sk-proj-abcdefghijklmnopqrstuvwxyz123456');
    assert.match(out, /\[REDACTED\]/);
    assert.doesNotMatch(out, /sk-proj-abc/);
  });

  it('redacts Anthropic sk-ant- keys', () => {
    const out = sanitizeErrorMessage('Got sk-ant-api03-abcdefghijklmnopqrstuvwxyz1234567890');
    assert.match(out, /\[REDACTED\]/);
    assert.doesNotMatch(out, /sk-ant-api03-abc/);
  });

  it('redacts Google AIza keys', () => {
    const out = sanitizeErrorMessage('AIzaSyABCDEFGHIJKLMNOPQRSTUVWXYZ1234567 rejected');
    assert.match(out, /\[REDACTED\]/);
    assert.doesNotMatch(out, /AIzaSyABCDEF/);
  });

  it('leaves non-secret error text alone', () => {
    const out = sanitizeErrorMessage('Connection timeout after 5000ms');
    assert.equal(out, 'Connection timeout after 5000ms');
  });
});

function silentLogger() {
  return {
    info() {},
    warn() {},
    error() {},
  };
}
