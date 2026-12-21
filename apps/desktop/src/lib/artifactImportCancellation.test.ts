import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { ModuleKind, ScriptTarget, transpileModule } from 'typescript';
import { describe, expect, it } from 'vitest';

// Execute the actual callback with controlled service dependencies. This does
// not mount React or claim real IPC ordering/rollback coverage.
const host = readFileSync(new URL('../components/workbench/ArtifactModeHost.tsx', import.meta.url), 'utf8');
const start = host.indexOf('  const importArtifactPath = async (');
const end = host.indexOf('\n  const importArtifactPaths', start);
if (start < 0 || end < 0) throw new Error('Import callback source boundary changed.');
const callback = transpileModule(`${host.slice(start, end)}\nglobalThis.run = importArtifactPath;`, {
  compilerOptions: { target: ScriptTarget.ES2022, module: ModuleKind.None },
}).outputText;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

async function exercise(mode: 'valid' | 'already-aborted' | 'during-setup' | 'after-registration' | 'listener-failure') {
  const setup = deferred<void>();
  const response = deferred<{ summary: string }>();
  const events: string[] = [];
  const controller = new AbortController();
  const context: Record<string, unknown> = {
    crypto: { randomUUID: () => 'synthetic-import-id' }, Error,
    workbenchModeForPath: () => 'spreadsheet',
    unsupportedWorkbenchFileTypeMessage: () => 'unsupported',
    tauriListen: async () => {
      events.push('listen-start');
      await setup.promise;
      events.push('listen-ready');
      return () => { events.push('unlisten'); };
    },
    api: {
      artifactModeImportCancel: async () => { events.push('cancel'); },
      artifactModeImport: async () => { events.push('dispatch'); return response.promise; },
    },
    onKindChange: () => { events.push('kind'); },
    createSession: async () => { events.push('session'); },
    showWarning: () => { events.push('warning'); },
    showSuccess: () => { events.push('success'); },
  };
  runInNewContext(callback, context);
  const run = context.run as (path: string, control: { signal: AbortSignal; onProgress: () => void }) => Promise<void>;
  if (mode === 'already-aborted') controller.abort();
  const pending = run('/synthetic/book.xlsx', { signal: controller.signal, onProgress: () => undefined })
    .then(() => 'ok', (error: Error) => error.message);
  await Promise.resolve();
  if (mode === 'during-setup') controller.abort();
  if (mode === 'listener-failure') setup.reject(new Error('synthetic listener failure'));
  else setup.resolve();
  await new Promise<void>((resolve) => { setImmediate(resolve); });
  if (mode === 'after-registration') controller.abort();
  response.resolve({ summary: 'synthetic import' });
  return { events, result: await pending, controller };
}

describe('actual artifact import callback cancellation', () => {
  it('aborting during listener setup prevents dispatch and releases the acquired listener', async () => {
    const { events, result } = await exercise('during-setup');
    expect(events).toEqual(['listen-start', 'listen-ready', 'unlisten']);
    expect(result).toBe('Import cancelled.');
  });
  it('already-aborted input makes no service calls', async () => {
    const { events, result } = await exercise('already-aborted');
    expect(events).toEqual([]);
    expect(result).toBe('Import cancelled.');
  });
  it('valid input still imports and creates its session', async () => {
    const { events, result, controller } = await exercise('valid');
    expect(events).toEqual(['listen-start', 'listen-ready', 'dispatch', 'kind', 'session', 'success', 'unlisten']);
    expect(result).toBe('ok');
    controller.abort();
    expect(events).not.toContain('cancel');
  });
  it('abort after registration requests cooperative cancellation and prevents session creation', async () => {
    const { events, result } = await exercise('after-registration');
    expect(events).toEqual(['listen-start', 'listen-ready', 'dispatch', 'cancel', 'unlisten']);
    expect(result).toBe('Import cancelled.');
  });
  it('listener failure prevents import and creates no session', async () => {
    const { events, result } = await exercise('listener-failure');
    expect(events).toEqual(['listen-start']);
    expect(result).toBe('synthetic listener failure');
  });
});
