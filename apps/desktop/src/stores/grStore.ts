import type {
  GrAnalysis,
  GrEmbeddingEvent,
  GrIngestEvent,
  GrIngestRequest,
  GrIngestionJobRecord as DurableGrIngestionJobRecord,
  GrMode,
  GrPage,
  GrSource,
  GrSourcePolicy,
  GrWorkspaceSnapshot,
} from '@/lib/ipc/research';
import { create } from 'zustand';import { api, tauriListen } from '@/lib/tauri';
import { showWarning } from '@/lib/toast';
import {
  mergeGrImportEvent,
  retryRequestForFailedSource,
  type GrIngestionJobRecord,
} from '@/lib/grImport';
import { runGrAnalysis, type SubmittedResearchRun } from '@/lib/services/grRunService';

export type GrIngestionJob = GrIngestionJobRecord;

function recordsToJobs(records: DurableGrIngestionJobRecord[]) {
  return Object.fromEntries(
    records.map((record) => [
      record.jobId,
      {
        ...mergeGrImportEvent(undefined, record.event, new Date(record.updatedAt * 1000).toISOString()),
        createdAt: new Date(record.createdAt * 1000).toISOString(),
        updatedAt: new Date(record.updatedAt * 1000).toISOString(),
      },
    ])
  ) as Record<string, GrIngestionJob>;
}

interface GrState {
  snapshots: Record<string, GrWorkspaceSnapshot>;
  ingestionJobs: Record<string, GrIngestionJob>;
  // Latest semantic-index status per project. A selected embedder that
  // cannot run silently degrades retrieval to hash vectors, so the outcome
  // has to be observable rather than inferred from worse answers.
  embeddingStatus: Record<string, GrEmbeddingEvent>;
  selectedSourceId: string | null;
  loading: boolean;
  error: string | null;

  fetchSnapshot: (projectId: string) => Promise<void>;
  initIngestionListeners: () => () => void;
  startIngestion: (request: GrIngestRequest) => Promise<string>;
  retryIngestionJob: (jobId: string) => Promise<string | null>;
  retryFailedIngestionJobs: (projectId?: string) => Promise<number>;
  retryFailedSource: (projectId: string, source: GrSource) => Promise<string | null>;
  cancelIngestionJob: (jobId: string) => Promise<void>;
  dismissIngestionJob: (jobId: string) => void;
  clearFinishedIngestionJobs: (projectId?: string) => void;
  startTextSourceJob: (projectId: string, title: string, text: string) => Promise<string>;
  startLocalSourceJob: (projectId: string, path: string) => Promise<string>;
  startFolderIndexJob: (projectId: string, folderPath: string, fileLimit?: number | null) => Promise<string>;
  startUrlSourceJob: (projectId: string, url: string, title?: string) => Promise<string>;
  addTextSource: (projectId: string, title: string, text: string) => Promise<GrSource>;
  addLocalSource: (projectId: string, path: string) => Promise<GrSource>;
  addUrlSource: (projectId: string, url: string, title?: string) => Promise<GrSource>;
  deleteSource: (projectId: string, sourceId: string) => Promise<void>;
  deleteSources: (projectId: string, sourceIds: string[]) => Promise<void>;
  saveSourcePolicy: (policy: GrSourcePolicy) => Promise<GrSourcePolicy>;
  analyze: (projectId: string, query: string, mode: GrMode, submittedRun?: SubmittedResearchRun) => Promise<GrAnalysis>;
  savePage: (projectId: string, pageId: string | null, title: string, body: string) => Promise<GrPage>;
  selectSource: (sourceId: string | null) => void;
}

export const useGrStore = create<GrState>((set, get) => ({
  snapshots: {},
  ingestionJobs: {},
  embeddingStatus: {},
  selectedSourceId: null,
  loading: false,
  error: null,

  fetchSnapshot: async (projectId) => {
    set({ loading: true, error: null });
    try {
      const snapshot = await api.grGetSnapshot(projectId);
      set((state) => ({
        snapshots: { ...state.snapshots, [projectId]: snapshot },
        loading: false,
      }));
    } catch (e) {
      set({ error: String(e), loading: false });
    }
  },

  initIngestionListeners: () => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    void api.grListIngestionJobs(null)
      .then((records) => {
        if (disposed) return;
        set((state) => ({
          ingestionJobs: {
            ...recordsToJobs(records),
            ...state.ingestionJobs,
          },
        }));
      })
      .catch(() => undefined);

    void tauriListen<GrIngestEvent>('gr:ingest', (event) => {
      set((state) => ({
        ingestionJobs: {
          ...state.ingestionJobs,
          [event.jobId]: mergeGrImportEvent(state.ingestionJobs[event.jobId], event),
        },
      }));
      if (event.source || ['completed', 'failed', 'cancelled'].includes(event.status)) {
        void get().fetchSnapshot(event.projectId);
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisteners.push(fn);
      }
    });

    void tauriListen<GrEmbeddingEvent>('gr:embedding', (event) => {
      const previous = get().embeddingStatus[event.projectId];
      set((state) => ({
        embeddingStatus: { ...state.embeddingStatus, [event.projectId]: event },
      }));
      if (event.status !== 'failed' && event.status !== 'skipped') return;
      // One toast per distinct problem: a re-ingest that hits the same
      // missing embedder must not stack another copy.
      if (previous?.status === event.status && previous.message === event.message) return;
      showWarning('Semantic index fell back to hash vectors', event.message);
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisteners.push(fn);
      }
    });

    return () => {
      disposed = true;
      unlisteners.forEach((fn) => fn());
    };
  },

  startIngestion: async (request) => {
    const jobId = await api.grStartIngestion(request);
    set((state) => ({
      ingestionJobs: (() => {
        const now = new Date().toISOString();
        const queuedJob: GrIngestionJob = {
          jobId,
          projectId: request.projectId,
          status: 'queued',
          progress: 0,
          message: 'Queued source ingestion.',
          retryRequest: request,
          canRetry: false,
          createdAt: now,
          updatedAt: now,
        };
        return {
          ...state.ingestionJobs,
          [jobId]: queuedJob,
        };
      })(),
    }));
    return jobId;
  },

  retryIngestionJob: async (jobId) => {
    const job = get().ingestionJobs[jobId];
    const retryRequest = job?.retryRequest;
    if (!retryRequest) return null;
    return get().startIngestion(retryRequest);
  },

  retryFailedIngestionJobs: async (projectId) => {
    const retryableJobs = Object.values(get().ingestionJobs).filter(
      (job) =>
        job.status === 'failed' &&
        job.canRetry &&
        job.retryRequest &&
        (!projectId || job.projectId === projectId)
    );
    for (const job of retryableJobs) {
      if (job.retryRequest) {
        await get().startIngestion(job.retryRequest);
      }
    }
    return retryableJobs.length;
  },

  retryFailedSource: async (projectId, source) => {
    const request = retryRequestForFailedSource(projectId, source);
    if (!request) return null;
    return get().startIngestion(request);
  },

  cancelIngestionJob: async (jobId) => {
    const ok = await api.grCancelIngestion(jobId);
    if (!ok) return;
    set((state) => {
      const current = state.ingestionJobs[jobId];
      if (!current) return state;
      return {
        ingestionJobs: (() => {
          const cancellingJob: GrIngestionJob = {
            ...current,
            status: 'running',
            message: 'Cancellation requested.',
            updatedAt: new Date().toISOString(),
          };
          return {
            ...state.ingestionJobs,
            [jobId]: cancellingJob,
          };
        })(),
      };
    });
  },

  dismissIngestionJob: (jobId) => {
    set((state) => {
      const next = { ...state.ingestionJobs };
      delete next[jobId];
      return { ingestionJobs: next };
    });
  },

  clearFinishedIngestionJobs: (projectId) => {
    set((state) => {
      const next = Object.fromEntries(
        Object.entries(state.ingestionJobs).filter(([, job]) => {
          if (projectId && job.projectId !== projectId) return true;
          return !['completed', 'failed', 'cancelled'].includes(job.status);
        })
      );
      return { ingestionJobs: next };
    });
  },

  startTextSourceJob: (projectId, title, text) =>
    get().startIngestion({ projectId, kind: 'text', title, text }),

  startLocalSourceJob: (projectId, path) =>
    get().startIngestion({ projectId, kind: 'file', path }),

  startFolderIndexJob: (projectId, folderPath, fileLimit) =>
    get().startIngestion({ projectId, kind: 'folder', folderPath, fileLimit: fileLimit ?? null }),

  startUrlSourceJob: (projectId, url, title) =>
    get().startIngestion({ projectId, kind: 'url', url, title: title ?? null }),

  addTextSource: async (projectId, title, text) => {
    const source = await api.grAddTextSource(projectId, title, text);
    await get().fetchSnapshot(projectId);
    set({ selectedSourceId: source.id });
    return source;
  },

  addLocalSource: async (projectId, path) => {
    const source = await api.grAddLocalSource(projectId, path);
    await get().fetchSnapshot(projectId);
    set({ selectedSourceId: source.id });
    return source;
  },

  addUrlSource: async (projectId, url, title) => {
    const source = await api.grAddUrlSource(projectId, url, title);
    await get().fetchSnapshot(projectId);
    set({ selectedSourceId: source.id });
    return source;
  },

  deleteSource: async (projectId, sourceId) => {
    await api.grDeleteSource(projectId, sourceId);
    await get().fetchSnapshot(projectId);
    set((state) => ({
      selectedSourceId: state.selectedSourceId === sourceId ? null : state.selectedSourceId,
    }));
  },

  deleteSources: async (projectId, sourceIds) => {
    await api.grDeleteSources(projectId, sourceIds);
    await get().fetchSnapshot(projectId);
    set((state) => ({
      selectedSourceId:
        state.selectedSourceId && sourceIds.includes(state.selectedSourceId)
          ? null
          : state.selectedSourceId,
    }));
  },

  saveSourcePolicy: async (policy) => {
    const saved = await api.grSaveSourcePolicy(policy);
    await get().fetchSnapshot(saved.projectId);
    return saved;
  },

  analyze: async (projectId, query, mode, submittedRun) => {
    set({ loading: true, error: null });
    try {
      const analysis = await runGrAnalysis({ projectId, query, mode, submittedRun });
      await get().fetchSnapshot(projectId);
      set({ loading: false });
      return analysis;
    } catch (e) {
      set({ error: String(e), loading: false });
      throw e;
    }
  },

  savePage: async (projectId, pageId, title, body) => {
    const page = await api.grSavePage(projectId, pageId, title, body);
    await get().fetchSnapshot(projectId);
    return page;
  },

  selectSource: (sourceId) => set({ selectedSourceId: sourceId }),
}));
