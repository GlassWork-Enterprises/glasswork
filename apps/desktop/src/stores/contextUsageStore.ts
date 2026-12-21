import { create } from 'zustand';
import {
  listThreadRuns,
  loadRunTrace,
  type ConversationRunEvent,
} from '@/lib/services/conversationService';

export interface ContextMetrics {
  sessionId: string;
  model: string;
  providerType: string;
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
  usageEstimated?: boolean;
  systemTokensEst?: number;
  toolDefTokensEst?: number;
  historyTokensEst?: number;
  maxContextTokens?: number;
  compactionTriggerTokens?: number;
  compactionTriggerFraction?: number;
  toolEvidenceBudgetTokens?: number;
}

interface ContextUsageState {
  readings: Record<string, Record<string, ContextMetrics>>;
  activeRunModels: Record<string, string>;
  hydratedThreads: Record<string, boolean>;
  markRunStarted: (threadId: string, providerType: string, model: string) => void;
  recordMetrics: (metrics: ContextMetrics) => void;
  hydrateThread: (threadId: string) => Promise<void>;
}

export function contextModelKey(providerType: string, model: string): string {
  return `${providerType.trim().toLowerCase()}::${model.trim().toLowerCase()}`;
}

function numberField(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function metricsFromEvent(
  threadId: string,
  event: ConversationRunEvent,
): ContextMetrics | null {
  const detail = event.detail ?? {};
  const model = typeof detail.model === 'string' ? detail.model : '';
  const providerType = typeof detail.providerType === 'string' ? detail.providerType : '';
  const promptTokens = numberField(detail.promptTokens);
  if (!model || !providerType || promptTokens == null) return null;
  return {
    sessionId: threadId,
    model,
    providerType,
    promptTokens,
    completionTokens: numberField(detail.completionTokens) ?? 0,
    totalTokens: numberField(detail.totalTokens) ?? promptTokens,
    usageEstimated: detail.usageEstimated === true,
    systemTokensEst: numberField(detail.systemTokensEst),
    toolDefTokensEst: numberField(detail.toolDefTokensEst),
    historyTokensEst: numberField(detail.historyTokensEst),
    maxContextTokens: numberField(detail.maxContextTokens),
    compactionTriggerTokens: numberField(detail.compactionTriggerTokens),
    compactionTriggerFraction: numberField(detail.compactionTriggerFraction),
    toolEvidenceBudgetTokens: numberField(detail.toolEvidenceBudgetTokens),
  };
}

export const useContextUsageStore = create<ContextUsageState>((set, get) => ({
  readings: {},
  activeRunModels: {},
  hydratedThreads: {},

  markRunStarted: (threadId, providerType, model) => {
    const key = contextModelKey(providerType, model);
    set((state) => ({
      // A launched run is the context-generation boundary. Preserve only
      // the selected model; every other model must rebuild from the ledger
      // before it can display a non-zero reading again.
      readings: {
        ...state.readings,
        [threadId]: state.readings[threadId]?.[key]
          ? { [key]: state.readings[threadId][key] }
          : {},
      },
      activeRunModels: { ...state.activeRunModels, [threadId]: key },
    }));
  },

  recordMetrics: (metrics) => {
    const threadId = metrics.sessionId;
    const key = get().activeRunModels[threadId]
      ?? contextModelKey(metrics.providerType, metrics.model);
    set((state) => ({
      readings: {
        ...state.readings,
        [threadId]: { ...state.readings[threadId], [key]: metrics },
      },
    }));
  },

  hydrateThread: async (threadId) => {
    // In-flight guard only — NOT a permanent latch. The launch-time wipe
    // ("every other model must rebuild from the ledger") relies on
    // hydration staying reachable; a once-per-app-session latch left the
    // meter at 0% forever after a stopped run (Windows round 3 finding
    // #11 — the ledger held rebuildable model_usage rows the whole time).
    if (get().hydratedThreads[threadId]) return;
    const activeModelAtStart = get().activeRunModels[threadId];
    set((state) => ({
      hydratedThreads: { ...state.hydratedThreads, [threadId]: true },
    }));
    try {
      const runs = await listThreadRuns(threadId).catch(() => []);
      const latestRun = [...runs]
        .filter((run) => Boolean(run.provider && run.model))
        .sort((left, right) => Date.parse(right.startedAt) - Date.parse(left.startedAt))[0];
      if (!latestRun?.provider || !latestRun.model) return;
      const events = await loadRunTrace({ runId: latestRun.id }).catch(() => []);
      const usageEvent = [...events]
        .reverse()
        .find((event) => event.eventType === 'model_usage');
      if (!usageEvent) return;
      const metrics = metricsFromEvent(threadId, usageEvent);
      if (!metrics) return;
      if (get().activeRunModels[threadId] !== activeModelAtStart) return;
      const key = contextModelKey(latestRun.provider, latestRun.model);
      set((state) => ({
        readings: {
          ...state.readings,
          [threadId]: { [key]: metrics },
        },
        activeRunModels: { ...state.activeRunModels, [threadId]: key },
      }));
    } finally {
      set((state) => ({
        hydratedThreads: { ...state.hydratedThreads, [threadId]: false },
      }));
    }
  },
}));
