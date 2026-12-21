import { beforeEach, expect, it, vi } from 'vitest';
const { start, list, snapshot, handlers } = vi.hoisted(() => ({ start: vi.fn(), list: vi.fn(), snapshot: vi.fn(), handlers: new Map<string, (event: unknown) => void>() }));
vi.mock('@/lib/tauri', () => ({ api: { grStartIngestion: start, grListIngestionJobs: list, grGetSnapshot: snapshot }, tauriListen: vi.fn(async (name: string, fn: (event: unknown) => void) => {
        handlers.set(name, fn);
        return () => handlers.delete(name);
    }) }));
vi.mock('@/lib/services/grRunService', () => ({ runGrAnalysis: vi.fn() }));
import { useGrStore } from '@/stores/grStore';
import { tauriListen } from '@/lib/tauri';
const canary = 'Decoder rejected record: /Users/Synthetic/Confidential/source-Ω.xlsx; sk-synthetic-NOT-A-REAL-KEY-7Q9; https://example.test/?token=SYNTHETIC_7Q9';
beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(tauriListen).mockImplementation(async (name: string, fn: (event: unknown) => void) => {
        handlers.set(name, fn);
        return () => handlers.delete(name);
    });
    handlers.clear();
    useGrStore.setState({ snapshots: {}, ingestionJobs: {}, embeddingStatus: {}, selectedSourceId: null, loading: false, error: null });
    list.mockResolvedValue([]);
    snapshot.mockResolvedValue({ projectId: 'synthetic', sources: [], pages: [], analyses: [] });
});
it('queue refusal retains caller request and does not add queued projection', async () => {
    start.mockRejectedValue(new Error(canary));
    const request = Object.freeze({ projectId: 'synthetic', kind: 'url' as const, url: 'https://example.test', title: 'Retained title' });
    await expect(useGrStore.getState().startIngestion(request)).rejects.toThrow(canary);
    expect(useGrStore.getState().ingestionJobs).toEqual({});
    expect(request.url).toBe('https://example.test');
    expect(request.title).toBe('Retained title');
    expect(start).toHaveBeenCalledTimes(1);
});
it('failed async event retains raw error in frontend job state', async () => {
    const stop = useGrStore.getState().initIngestionListeners();
    await Promise.resolve();
    await Promise.resolve();
    const event = { jobId: 'job', projectId: 'synthetic', status: 'failed', progress: 0, message: canary, canRetry: false };
    handlers.get('gr:ingest')!(event);
    expect(useGrStore.getState().ingestionJobs.job.message).toBe(canary);
    stop();
});
it('snapshot error retains raw error in frontend state', async () => {
    snapshot.mockRejectedValue(new Error(canary));
    await useGrStore.getState().fetchSnapshot('synthetic');
    expect(useGrStore.getState().error).toContain(canary);
    expect(useGrStore.getState().loading).toBe(false);
});
