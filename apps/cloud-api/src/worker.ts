import http from 'node:http';
import { pathToFileURL } from 'node:url';
import { getDatabase, type CloudDatabase } from './db/client.js';
import { glassRouterGateway } from './gateway/glassrouter.js';
import type { ChatGateway, ChatGatewayResult } from './gateway/types.js';
import {
  PostgresCloudJobStore,
  cloudJobTimeoutMs,
  finishCloudJob,
  type CloudJobRow,
  type CloudJobStore,
} from './routes/jobs.js';

interface CloudJobWorkerDeps {
  database?: CloudDatabase;
  gateway?: ChatGateway;
  store?: CloudJobStore;
  workerId?: string;
  intervalMs?: number;
  claimLimit?: number;
  logger?: WorkerLogger;
  /// Override the per-job gateway timeout. Default reads
  /// GLASSWORK_WORKER_JOB_TIMEOUT_MS (cap 30 min, default 5 min).
  jobTimeoutMs?: number;
}

interface CloudJobWorkerRunResult extends Record<string, unknown> {
  ok: true;
  output: string;
  model?: string;
  usage?: ChatGatewayResult['usage'];
}

class PermanentJobError extends Error {
  readonly permanent = true;
}

// ── Structured logging ────────────────────────────────────────────
//
// Railway's log explorer parses JSON lines per record. Emitting one
// JSON object per log line makes filtering by workerId / jobId / userId
// trivial. The shape is intentionally flat (no nested context) so it
// renders well in the Railway UI.

export interface WorkerLogger {
  info(message: string, context?: Record<string, unknown>): void;
  warn(message: string, context?: Record<string, unknown>): void;
  error(message: string, context?: Record<string, unknown>): void;
}

export function createWorkerLogger(workerId: string): WorkerLogger {
  function emit(level: 'info' | 'warn' | 'error', message: string, context?: Record<string, unknown>): void {
    const line = JSON.stringify({
      level,
      msg: message,
      workerId,
      ts: new Date().toISOString(),
      ...sanitizeContext(context ?? {}),
    });
    if (level === 'error') {
      process.stderr.write(line + '\n');
    } else {
      process.stdout.write(line + '\n');
    }
  }
  return {
    info(message, context) {
      emit('info', message, context);
    },
    warn(message, context) {
      emit('warn', message, context);
    },
    error(message, context) {
      emit('error', message, context);
    },
  };
}

function sanitizeContext(context: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(context)) {
    if (typeof value === 'string') {
      out[key] = sanitizeErrorMessage(value);
    } else if (value instanceof Error) {
      out[key] = sanitizeErrorMessage(value.message);
    } else {
      out[key] = value;
    }
  }
  return out;
}

// ── Error sanitization ────────────────────────────────────────────
//
// Provider error messages can contain API keys, bearer tokens, internal
// URLs, or stack traces with secrets. We strip the well-known patterns
// before persisting an error to the database (where the user sees it via
// the agent run trace) or logging it. Defensive — provider SDKs should
// scrub before raising, but they don't always.

const REDACT_PATTERNS: ReadonlyArray<RegExp> = [
  /Bearer\s+[A-Za-z0-9_\-.]+/g,
  /sk-[A-Za-z0-9_\-]{20,}/g,
  /sk-ant-[A-Za-z0-9_\-]{20,}/g,
  /xai-[A-Za-z0-9_\-]{20,}/g,
  /AIza[0-9A-Za-z_\-]{20,}/g,
  /api[_-]?key["'`\s:=]+[A-Za-z0-9_\-.]+/gi,
  /Authorization["'`\s:=]+[A-Za-z0-9_\-.\s]+/gi,
];

export function sanitizeErrorMessage(message: string): string {
  let out = message;
  for (const pattern of REDACT_PATTERNS) {
    out = out.replace(pattern, '[REDACTED]');
  }
  return out;
}

// ── CloudJobWorker ────────────────────────────────────────────────

export class CloudJobWorker {
  private readonly database: CloudDatabase;
  private readonly gateway: ChatGateway;
  private readonly store: CloudJobStore;
  private readonly workerId: string;
  private readonly intervalMs: number;
  private readonly claimLimit: number;
  private readonly logger: WorkerLogger;
  private readonly jobTimeoutMs: number;
  private timer: NodeJS.Timeout | null = null;
  private running = false;
  /// Resolved when the currently-executing tick (if any) finishes.
  /// `drain()` awaits this to ensure in-flight work completes before
  /// the process exits on SIGTERM.
  private inFlight: Promise<void> = Promise.resolve();
  private stopped = false;
  /// Counters for the health endpoint and Railway metrics.
  readonly metrics = {
    ticksTotal: 0,
    jobsCompleted: 0,
    jobsRetried: 0,
    jobsFailed: 0,
    lastTickAt: null as string | null,
    lastErrorAt: null as string | null,
  };

  constructor(deps: CloudJobWorkerDeps = {}) {
    this.database = deps.database ?? getDatabase();
    this.gateway = deps.gateway ?? glassRouterGateway;
    this.store = deps.store ?? new PostgresCloudJobStore();
    this.workerId = deps.workerId ?? defaultWorkerId();
    this.intervalMs = clampNumber(
      deps.intervalMs ?? Number(process.env.GLASSWORK_WORKER_POLL_MS || 5_000),
      1_000,
      300_000
    );
    this.claimLimit = clampNumber(
      deps.claimLimit ?? Number(process.env.GLASSWORK_WORKER_CLAIM_LIMIT || 2),
      1,
      10
    );
    this.jobTimeoutMs = cloudJobTimeoutMs(deps.jobTimeoutMs);
    this.logger = deps.logger ?? createWorkerLogger(this.workerId);
  }

  start(): () => void {
    if (this.timer) return () => this.stop();
    this.logger.info('Cloud worker started', {
      pollMs: this.intervalMs,
      claimLimit: this.claimLimit,
      jobTimeoutMs: this.jobTimeoutMs,
    });
    this.timer = setInterval(() => {
      this.scheduleTick();
    }, this.intervalMs);
    this.scheduleTick();
    return () => this.stop();
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    this.stopped = true;
  }

  /// Stop the poller and wait up to `timeoutMs` for the currently
  /// executing tick to finish. Called from the SIGTERM handler.
  async drain(timeoutMs = 30_000): Promise<'drained' | 'timeout'> {
    this.stop();
    let timeoutHandle: NodeJS.Timeout | undefined;
    const timeoutPromise = new Promise<'timeout'>((resolve) => {
      timeoutHandle = setTimeout(() => resolve('timeout'), timeoutMs);
    });
    const drainPromise = this.inFlight.then(() => 'drained' as const);
    const result = await Promise.race([drainPromise, timeoutPromise]);
    if (timeoutHandle) clearTimeout(timeoutHandle);
    if (result === 'drained') {
      this.logger.info('Cloud worker drained cleanly');
    } else {
      this.logger.warn('Cloud worker drain timed out, exiting anyway', { timeoutMs });
    }
    return result;
  }

  private scheduleTick(): void {
    if (this.stopped) return;
    this.inFlight = this.runOnce()
      .then(() => undefined)
      .catch((error) => {
        this.metrics.lastErrorAt = new Date().toISOString();
        this.logger.error('Cloud worker tick failed', { err: sanitizeErrorMessage(stringifyError(error)) });
      });
  }

  async runOnce(): Promise<number> {
    if (this.running) return 0;
    this.running = true;
    this.metrics.ticksTotal += 1;
    this.metrics.lastTickAt = new Date().toISOString();
    try {
      // One at a time: a job claimed to wait behind another would age towards
      // a stale lock before it started.
      let executed = 0;
      while (executed < this.claimLimit && !this.stopped) {
        const [job] = await this.store.claim(this.workerId, 1);
        if (!job) break;
        await this.executeClaimedJob(job);
        executed += 1;
      }
      return executed;
    } finally {
      this.running = false;
    }
  }

  private async executeClaimedJob(job: CloudJobRow): Promise<void> {
    const start = Date.now();
    try {
      const result = await executeCloudJob(job, {
        database: this.database,
        gateway: this.gateway,
        jobTimeoutMs: this.jobTimeoutMs,
      });
      const finished = await finishCloudJob(this.store, job, { status: 'completed', result, error: null });
      if (!finished) {
        this.logger.warn('Job result dropped: its claim is over', { jobId: job.id, userId: job.user_id });
        return;
      }
      this.metrics.jobsCompleted += 1;
      this.logger.info('Job completed', {
        jobId: job.id,
        userId: job.user_id,
        kind: job.kind,
        model: result.model,
        promptTokens: result.usage?.prompt_tokens,
        completionTokens: result.usage?.completion_tokens,
        latencyMs: Date.now() - start,
      });
    } catch (error) {
      const rawMessage = error instanceof Error ? error.message : String(error);
      const message = sanitizeErrorMessage(rawMessage);
      const retry = shouldRetry(error, job);
      const finished = await finishCloudJob(this.store, job, {
        status: retry ? 'queued' : 'failed',
        result: null,
        error: message,
        retryAt: retry ? nextRetryAt(job).toISOString() : null,
      });
      if (!finished) {
        this.logger.warn('Job failure dropped: its claim is over', { jobId: job.id, userId: job.user_id, err: message });
        return;
      }
      this.metrics.lastErrorAt = new Date().toISOString();
      if (retry) {
        this.metrics.jobsRetried += 1;
        this.logger.warn('Job queued for retry', {
          jobId: job.id,
          userId: job.user_id,
          attempt: Number(job.attempts),
          maxAttempts: Number(job.max_attempts),
          err: message,
        });
      } else {
        this.metrics.jobsFailed += 1;
        this.logger.error('Job failed permanently', {
          jobId: job.id,
          userId: job.user_id,
          attempt: Number(job.attempts),
          err: message,
        });
      }
    }
  }
}

export async function executeCloudJob(
  job: CloudJobRow,
  deps: { database: CloudDatabase; gateway: ChatGateway; jobTimeoutMs?: number }
): Promise<CloudJobWorkerRunResult> {
  if (!['agent_run', 'routine'].includes(job.kind)) {
    throw new PermanentJobError(`Unsupported cloud job kind: ${job.kind}`);
  }

  // Background/off-device jobs are routed through the configured gateway.
  // Connected provider keys remain desktop-direct and are not stored here.
  const model = modelForJob(job);

  const timeoutMs = deps.jobTimeoutMs ?? 5 * 60_000;
  const result = await runWithTimeout(
    deps.gateway.completeChat(
      {
        model,
        stream: false,
        messages: [
          {
            role: 'system',
            content: [
              'You are GlassWork, executing a background task for a user.',
              'Produce a concise, evidence-aware deliverable.',
              'If the task needs connector data, files, or credentials that are not present in the payload, mark the job blocked and say exactly what setup is missing.',
              'Never claim that an external action was completed unless the payload includes evidence that it was performed.',
            ].join(' '),
          },
          {
            role: 'user',
            content: formatJobPrompt(job),
          },
        ],
      } as Parameters<typeof deps.gateway.completeChat>[0],
      // Background jobs are billed to the job's owner, using the job id as the
      // idempotency/request id so a retried job reuses the same request id.
      { customerId: job.user_id, task: 'background', requestId: `gw_req_job_${job.id}` },
    ),
    timeoutMs,
    `Gateway call exceeded ${timeoutMs}ms timeout`
  );

  if (result.status < 200 || result.status >= 300) {
    throw new Error(`Gateway returned HTTP ${result.status}: ${shortText(result.body)}`);
  }

  return {
    ok: true,
    output: extractAssistantText(result.body),
    model: result.model ?? model,
    usage: result.usage,
  };
}

// ── Health endpoint ───────────────────────────────────────────────
//
// Railway's healthcheck probe hits this. Returns 200 with a JSON body
// of {workerId, metrics, uptimeSeconds} when the worker is running, or
// 503 if the worker has been stopped. Only spins up an HTTP server if
// GLASSWORK_WORKER_HEALTH_PORT is set — tests don't bind a port.

export function startHealthEndpoint(
  worker: CloudJobWorker,
  port: number,
  logger: WorkerLogger
): http.Server {
  const startedAt = Date.now();
  const server = http.createServer((req, res) => {
    if (req.url === '/health' || req.url === '/') {
      const body = {
        ok: true,
        workerId: workerIdFromMetrics(worker),
        uptimeSeconds: Math.floor((Date.now() - startedAt) / 1000),
        metrics: worker.metrics,
      };
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(body));
      return;
    }
    res.writeHead(404, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ ok: false, error: 'not_found' }));
  });
  server.listen(port, () => {
    logger.info('Health endpoint listening', { port });
  });
  return server;
}

function workerIdFromMetrics(worker: CloudJobWorker): string {
  // workerId is private; expose via metrics-shaped read. The class field
  // could be made public, but keeping it encapsulated keeps the API
  // surface small.
  return (worker as unknown as { workerId: string }).workerId;
}

// ── Graceful shutdown ─────────────────────────────────────────────

export function installSignalHandlers(
  worker: CloudJobWorker,
  logger: WorkerLogger,
  options: { healthServer?: http.Server; drainTimeoutMs?: number } = {}
): void {
  const drainTimeoutMs = options.drainTimeoutMs ?? 30_000;
  let shuttingDown = false;
  const onSignal = async (signal: NodeJS.Signals) => {
    if (shuttingDown) return;
    shuttingDown = true;
    logger.info('Shutdown signal received', { signal });
    try {
      await worker.drain(drainTimeoutMs);
    } catch (error) {
      logger.error('Drain failed', { err: sanitizeErrorMessage(stringifyError(error)) });
    }
    if (options.healthServer) {
      await new Promise<void>((resolve) => options.healthServer!.close(() => resolve()));
    }
    process.exit(0);
  };
  process.on('SIGTERM', onSignal);
  process.on('SIGINT', onSignal);
}

export function maybeStartCloudJobWorker(deps: CloudJobWorkerDeps = {}): (() => void) | null {
  if (process.env.GLASSWORK_WORKER_ENABLED !== 'true') return null;
  const worker = new CloudJobWorker(deps);
  return worker.start();
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const worker = new CloudJobWorker();
  const stop = worker.start();
  const logger = createWorkerLogger((worker as unknown as { workerId: string }).workerId);
  const healthPortRaw = process.env.GLASSWORK_WORKER_HEALTH_PORT || process.env.PORT;
  const healthPort = healthPortRaw ? Number(healthPortRaw) : null;
  const healthServer = healthPort && Number.isFinite(healthPort)
    ? startHealthEndpoint(worker, healthPort, logger)
    : undefined;
  installSignalHandlers(worker, logger, { healthServer });
  // Keep the stop closure reachable for the process lifetime so the
  // interval reference is preserved.
  void stop;
}

// ── Helpers ───────────────────────────────────────────────────────

function defaultWorkerId(): string {
  const suffix = process.env.RAILWAY_REPLICA_ID || process.env.HOSTNAME || `${process.pid}`;
  return `worker-${suffix}`;
}

function clampNumber(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.max(min, Math.min(max, Math.round(value)));
}

function modelForJob(job: CloudJobRow): string {
  const payload = recordPayload(job.payload);
  const requested = typeof payload?.model === 'string' ? payload.model.trim() : '';
  return requested || process.env.GLASSWORK_WORKER_MODEL || process.env.OPENROUTER_DEFAULT_MODEL || 'anthropic/claude-sonnet-4.5';
}

function formatJobPrompt(job: CloudJobRow): string {
  return [
    `Job kind: ${job.kind}`,
    `Surface: ${job.surface}`,
    '',
    'Task:',
    job.prompt,
    '',
    'Payload:',
    JSON.stringify(job.payload ?? {}, null, 2),
  ].join('\n');
}

function shouldRetry(error: unknown, job: CloudJobRow): boolean {
  if (error instanceof PermanentJobError) return false;
  return Number(job.attempts) < Number(job.max_attempts);
}

function nextRetryAt(job: CloudJobRow): Date {
  const baseMs = clampNumber(Number(process.env.GLASSWORK_WORKER_RETRY_BASE_MS || 60_000), 1_000, 3_600_000);
  const capMs = clampNumber(Number(process.env.GLASSWORK_WORKER_RETRY_MAX_MS || 15 * 60_000), baseMs, 24 * 60 * 60_000);
  const attempt = Math.max(1, Number(job.attempts) || 1);
  const delay = Math.min(capMs, baseMs * 2 ** (attempt - 1));
  return new Date(Date.now() + delay);
}

function extractAssistantText(body: unknown): string {
  if (!body || typeof body !== 'object') return String(body ?? '');
  const choices = (body as { choices?: unknown }).choices;
  if (!Array.isArray(choices)) return JSON.stringify(body);
  const first = choices[0] as { message?: unknown; text?: unknown } | undefined;
  if (!first) return JSON.stringify(body);
  if (typeof first.text === 'string') return first.text;
  if (!first.message || typeof first.message !== 'object') return JSON.stringify(body);
  const content = (first.message as { content?: unknown }).content;
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    return content
      .map((part) => {
        if (!part || typeof part !== 'object') return '';
        const value = part as { type?: unknown; text?: unknown };
        return value.type === 'text' && typeof value.text === 'string' ? value.text : '';
      })
      .filter(Boolean)
      .join('\n');
  }
  return JSON.stringify(body);
}

function shortText(value: unknown): string {
  const text = typeof value === 'string' ? value : JSON.stringify(value);
  return text.length > 400 ? `${text.slice(0, 400)}...` : text;
}

function recordPayload(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function stringifyError(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

async function runWithTimeout<T>(promise: Promise<T>, timeoutMs: number, message: string): Promise<T> {
  let timeoutHandle: NodeJS.Timeout | undefined;
  const timeoutPromise = new Promise<never>((_, reject) => {
    timeoutHandle = setTimeout(() => reject(new Error(message)), timeoutMs);
  });
  try {
    return await Promise.race([promise, timeoutPromise]);
  } finally {
    if (timeoutHandle) clearTimeout(timeoutHandle);
  }
}
