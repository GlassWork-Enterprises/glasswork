import { beforeEach, describe, expect, it, vi } from 'vitest';
import { listThreadRuns, loadRunTrace } from '@/lib/services/conversationService';
import {
  contextModelKey,
  useContextUsageStore,
  type ContextMetrics,
} from './contextUsageStore';

vi.mock('@/lib/services/conversationService', () => ({
  listThreadRuns: vi.fn(),
  loadRunTrace: vi.fn(),
}));

const metrics = (
  providerType: string,
  model: string,
  promptTokens: number,
): ContextMetrics => ({
  sessionId: 'thread-1',
  providerType,
  model,
  promptTokens,
  completionTokens: 10,
  totalTokens: promptTokens + 10,
  maxContextTokens: 128_000,
});

describe('contextUsageStore', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useContextUsageStore.setState({
      readings: {},
      activeRunModels: {},
      hydratedThreads: {},
    });
  });

  it('restores a prior model when selection changes without launching a run', () => {
    const store = useContextUsageStore.getState();
    store.markRunStarted('thread-1', 'openrouter', 'model-a');
    store.recordMetrics(metrics('openrouter', 'model-a', 1200));

    const readings = useContextUsageStore.getState().readings['thread-1'];
    expect(readings[contextModelKey('openrouter', 'model-b')]).toBeUndefined();
    expect(readings[contextModelKey('openrouter', 'model-a')]?.promptTokens).toBe(1200);
  });

  it('invalidates every other model when the selected model launches', () => {
    const store = useContextUsageStore.getState();
    store.markRunStarted('thread-1', 'openrouter', 'model-a');
    store.recordMetrics(metrics('openrouter', 'model-a', 1200));
    store.markRunStarted('thread-1', 'anthropic', 'model-b');

    const readings = useContextUsageStore.getState().readings['thread-1'];
    expect(readings[contextModelKey('openrouter', 'model-a')]).toBeUndefined();
    expect(readings[contextModelKey('anthropic', 'model-b')]).toBeUndefined();
  });

  it('rehydrates only the latest run generation from durable model usage', async () => {
    vi.mocked(listThreadRuns).mockResolvedValue([
      {
        id: 'run-a', threadId: 'thread-1', userMessageId: 'user-a', mode: 'work',
        provider: 'openrouter', model: 'model-a', status: 'complete',
        startedAt: '2026-01-01T00:00:00Z',
      },
      {
        id: 'run-b', threadId: 'thread-1', userMessageId: 'user-b', mode: 'work',
        provider: 'anthropic', model: 'model-b', status: 'complete',
        startedAt: '2026-01-02T00:00:00Z',
      },
    ]);
    vi.mocked(loadRunTrace).mockResolvedValue([{
      id: 'event-1', runId: 'run-b', threadId: 'thread-1', sequence: 1,
      eventType: 'model_usage', summary: 'Recorded model usage', status: 'complete',
      startedAt: '2026-01-02T00:00:01Z',
      detail: {
        providerType: 'anthropic', model: 'model-b', promptTokens: 2200,
        completionTokens: 20, totalTokens: 2220, maxContextTokens: 200_000,
        toolEvidenceBudgetTokens: 12_000,
      },
    }]);

    await useContextUsageStore.getState().hydrateThread('thread-1');

    const readings = useContextUsageStore.getState().readings['thread-1'];
    expect(readings[contextModelKey('anthropic', 'model-b')]?.promptTokens).toBe(2200);
    expect(readings[contextModelKey('anthropic', 'model-b')]?.toolEvidenceBudgetTokens).toBe(12_000);
    expect(readings[contextModelKey('openrouter', 'model-a')]).toBeUndefined();
  });

  // Windows round 3 finding #11: the hydration claim used to be a
  // permanent once-per-app-session latch, so a launch-time wipe followed
  // by a stopped run left the meter at 0% forever while the ledger held
  // the durable reading. Hydration must stay reachable after completing.
  it('hydration is repeatable — a launch wipe can rebuild from the ledger again', async () => {
    vi.mocked(listThreadRuns).mockResolvedValue([
      {
        id: 'run-b', threadId: 'thread-1', userMessageId: 'user-b', mode: 'work',
        provider: 'anthropic', model: 'model-b', status: 'complete',
        startedAt: '2026-01-02T00:00:00Z',
      },
    ]);
    vi.mocked(loadRunTrace).mockResolvedValue([{
      id: 'event-1', runId: 'run-b', threadId: 'thread-1', sequence: 1,
      eventType: 'model_usage', summary: 'Recorded model usage', status: 'complete',
      startedAt: '2026-01-02T00:00:01Z',
      detail: {
        providerType: 'anthropic', model: 'model-b', promptTokens: 2200,
        completionTokens: 20, totalTokens: 2220, maxContextTokens: 200_000,
      },
    }]);

    const store = useContextUsageStore.getState();
    await store.hydrateThread('thread-1');
    const key = contextModelKey('anthropic', 'model-b');
    expect(useContextUsageStore.getState().readings['thread-1'][key]?.promptTokens).toBe(2200);

    // A launch under a DIFFERENT model wipes the reading (generation
    // boundary), and the run stops before any usage arrives…
    store.markRunStarted('thread-1', 'openai', 'gpt-5.5');
    expect(useContextUsageStore.getState().readings['thread-1'][key]).toBeUndefined();

    // …then a fresh hydration must repopulate from the durable rows.
    await useContextUsageStore.getState().hydrateThread('thread-1');
    const rebuilt = useContextUsageStore.getState().readings['thread-1'];
    expect(rebuilt[key]?.promptTokens).toBe(2200);
  });
});
