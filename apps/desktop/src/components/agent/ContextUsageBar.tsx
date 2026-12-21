import { useEffect, useMemo, useState } from 'react';
import {
  BAKED_FALLBACK,
  catalogContextWindow,
  getRouterCatalog,
  type RouterCatalog,
} from '@/lib/glassrouterCatalog';
import { tauriListen } from '@/lib/tauri';
import { resolveModelContextWindow } from '@/lib/modelContext';
import {
  contextModelKey,
  type ContextMetrics,
  useContextUsageStore,
} from '@/stores/contextUsageStore';
import { BudgetCircle } from './BudgetCircle';

interface ContextUsageBarProps {
  /// Optional — if provided, only metrics for this session are shown.
  /// When omitted, the bar reflects the most recent metrics from any
  /// active run (useful when the user has parallel lanes running).
  sessionId?: string;
  model: string;
  baseUrl?: string;
  /// Provider for the active model. Used with the GlassRouter catalog to
  /// look up the max context length for the model the metrics event reports.
  providerType: string;
  /// Fallback max context if the model catalog lookup fails (offline,
  /// custom endpoint).
  fallbackContextLength?: number;
  className?: string;
}

/// Circular composer control. Listens for live
/// `agent:metrics` events SimpleLoop emits after every LLM call and
/// renders a percentage of the active model's max context.
export function ContextUsageBar({
  sessionId,
  providerType,
  model,
  baseUrl,
  fallbackContextLength,
  className,
}: ContextUsageBarProps) {
  const metrics = useContextUsageStore((state) => sessionId
    ? state.readings[sessionId]?.[contextModelKey(providerType, model)] ?? null
    : null);
  const recordMetrics = useContextUsageStore((state) => state.recordMetrics);
  const hydrateThread = useContextUsageStore((state) => state.hydrateThread);
  const [routerCatalog, setRouterCatalog] = useState<RouterCatalog | null>(null);
  const [selectedContextWindow, setSelectedContextWindow] = useState<number | undefined>(
    fallbackContextLength,
  );

  useEffect(() => {
    let cancelled = false;
    getRouterCatalog()
      .then((catalog) => {
        if (!cancelled) setRouterCatalog(catalog);
      })
      .catch(() => {
        // Fallback to whatever the parent passed if we can't reach the
        // backend — the pill still renders something useful.
      });
    return () => {
      cancelled = true;
    };
  }, [providerType]);

  useEffect(() => {
    let cancelled = false;
    void resolveModelContextWindow(providerType, model, baseUrl).then((tokens) => {
      if (!cancelled) setSelectedContextWindow(tokens);
    });
    return () => {
      cancelled = true;
    };
  }, [baseUrl, model, providerType]);

  useEffect(() => {
    const unlistenPromise = tauriListen<ContextMetrics>('agent:metrics', (payload) => {
      recordMetrics(payload);
    });
    return () => {
      void unlistenPromise.then((u) => u());
    };
  }, [recordMetrics]);

  useEffect(() => {
    // Re-hydrate on every lookup MISS, not only on session change: after a
    // launch-time wipe (model switch, stopped-before-first-usage run) the
    // durable model_usage rows in the ledger are the reading's only source,
    // and the store's in-flight guard makes repeat calls cheap. Windows
    // round 3 finding #11: the meter sat at 0% though the ledger knew 21%.
    if (sessionId && !metrics) void hydrateThread(sessionId);
  }, [hydrateThread, sessionId, metrics]);

  const maxContext = useMemo(() => {
    if (!metrics) return selectedContextWindow ?? fallbackContextLength;
    return (
      metrics.maxContextTokens ||
      (catalogContextLength(routerCatalog ?? BAKED_FALLBACK, metrics.providerType || providerType, metrics.model) ??
      fallbackContextLength
      )
    );
  }, [metrics, routerCatalog, providerType, fallbackContextLength, selectedContextWindow]);

  if (!metrics && sessionId && maxContext) {
    return (
      <BudgetCircle label="Context budget" percent={0} tone="neutral" className={className}>
        <div className="space-y-2 text-muted-foreground">
          <div className="flex items-center justify-between gap-3 text-foreground-secondary">
            <span>Model window</span>
            <span className="font-medium">{formatContext(maxContext)}</span>
          </div>
          <div className="flex items-center justify-between gap-3">
            <span>Prompt context</span>
            <span className="font-medium text-foreground-secondary">0</span>
          </div>
          <p className="border-t border-border pt-2 text-[11px] leading-4">
            This model has not been called in the current conversation context generation.
          </p>
        </div>
      </BudgetCircle>
    );
  }

  if (!metrics || !maxContext) {
    return (
      <BudgetCircle
        label="Context budget"
        unavailableLabel="Context usage appears after the first model call in this session."
        className={className}
      >
        <p className="text-muted-foreground">
          Context usage appears after the first model call in this session.
        </p>
      </BudgetCircle>
    );
  }

  const percent = Math.min(100, Math.round((metrics.promptTokens / maxContext) * 100));
  const compactionTrigger = metrics.compactionTriggerTokens || Math.round(maxContext * 0.75);
  const compactionPercent = Math.min(100, Math.round((compactionTrigger / maxContext) * 100));
  const remainingToCompaction = compactionTrigger - metrics.promptTokens;
  const tone =
    metrics.promptTokens >= compactionTrigger
      ? 'danger'
      : metrics.promptTokens >= compactionTrigger * 0.9
        ? 'warning'
        : 'neutral';

  return (
    <BudgetCircle label="Context budget" percent={percent} tone={tone} className={className}>
      <div className="space-y-3 text-muted-foreground">
        <div className="flex items-center justify-between gap-3 text-foreground-secondary">
          <span>Model window</span>
          <span className="font-medium">{formatContext(maxContext)}</span>
        </div>
        <div className="space-y-1.5">
          <div className="relative h-2 overflow-hidden rounded-full bg-background-tertiary">
            <div
              className="h-full rounded-full bg-primary/70"
              style={{ width: `${percent}%` }}
            />
            <div
              className="absolute top-0 h-full w-px bg-status-yellow"
              style={{ left: `${compactionPercent}%` }}
              aria-hidden
            />
          </div>
          <div className="flex items-center justify-between gap-3 text-[11px]">
            <span>
              {formatContext(metrics.promptTokens)} prompt context
              {metrics.usageEstimated ? ' (estimated)' : ''}
            </span>
            <span>{compactionPercent}% compaction mark</span>
          </div>
        </div>
        <div className="rounded-md border border-border bg-background-secondary px-2 py-1.5 text-[11px] leading-4">
          {remainingToCompaction > 0 ? (
            <>
              Automatic compaction is expected after roughly{' '}
              <span className="font-medium text-foreground-secondary">
                {formatContext(remainingToCompaction)}
              </span>{' '}
              more prompt tokens.
            </>
          ) : (
            <span className="text-status-yellow">
              At the compaction threshold; Context Mode should compact at the next safe boundary.
            </span>
          )}
        </div>
        <EvidencePruningNote budget={metrics.toolEvidenceBudgetTokens} />
        <ContextDetail label={metrics.usageEstimated ? 'Estimated prompt' : 'Provider-reported prompt'} value={metrics.promptTokens} />
        <ContextDetail label="Latest completion" value={metrics.completionTokens} />
        {metrics.systemTokensEst != null && (
          <div className="border-t border-border pt-2">
            <div className="mb-1 text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
              Independent category estimates
            </div>
            <p className="mb-2 text-[11px] leading-4">These estimates use a different accounting basis and may not sum to the provider-reported prompt.</p>
            <ContextCategoryBreakdown
              maxContext={maxContext}
              rows={[
                {
                  label: 'System and constraints',
                  value: metrics.systemTokensEst,
                  className: 'bg-cyan-300/70',
                },
                {
                  label: 'Tool definitions',
                  value: metrics.toolDefTokensEst ?? 0,
                  className: 'bg-blue-300/70',
                },
                {
                  label: 'Conversation history',
                  value: metrics.historyTokensEst ?? 0,
                  className: 'bg-emerald-300/70',
                },
              ]}
            />
          </div>
        )}
        <div className="border-t border-border pt-2 text-[11px] leading-4">
          {contextTitle(metrics, maxContext, compactionTrigger)}
        </div>
      </div>
    </BudgetCircle>
  );
}

export function EvidencePruningNote({ budget }: { budget?: number }) {
  return <p className="text-[11px] leading-4">
    Tool evidence can be pruned before full-window compaction
    {budget != null ? ` at a separate ~${formatContext(budget)}-token evidence budget` : ' under a separate evidence budget'}.
    {' '}Older results become retrieval stubs; recent batches get bounded protection. Pruning events appear in run activity.
  </p>;
}

function ContextCategoryBreakdown({
  rows,
  maxContext,
}: {
  rows: Array<{ label: string; value: number; className: string }>;
  maxContext: number;
}) {
  return (
    <div className="space-y-2">
      {rows.map((row) => {
        const percent = maxContext > 0 ? Math.max(0, Math.min(100, (row.value / maxContext) * 100)) : 0;
        return (
          <div key={row.label} className="space-y-1">
            <div className="flex items-center justify-between gap-3">
              <span>{row.label}</span>
              <span className="font-medium text-foreground-secondary">
                ~{formatContext(row.value)} · {formatPercent(percent)}
              </span>
            </div>
            <div className="h-1.5 overflow-hidden rounded-full bg-background-tertiary">
              <div className={row.className} style={{ width: `${percent}%`, height: '100%' }} />
            </div>
          </div>
        );
      })}
    </div>
  );
}

function ContextDetail({
  label,
  value,
  estimated = false,
}: {
  label: string;
  value: number;
  estimated?: boolean;
}) {
  return (
    <div className="flex items-center justify-between gap-3">
      <span>{label}</span>
      <span className="font-medium text-foreground-secondary">
        {estimated ? '~' : ''}
        {formatContext(value)}
      </span>
    </div>
  );
}

/** Tooltip: the full context bill, so users see *why* the window is
 *  filling — the Glass Box treatment of context rot. */
function contextTitle(metrics: ContextMetrics, maxContext: number, compactionTrigger: number): string {
  const lines = [
    `${metrics.promptTokens.toLocaleString()} prompt tokens of ${maxContext.toLocaleString()} max (${metrics.model})`,
    `automatic compaction threshold: ~${compactionTrigger.toLocaleString()} tokens`,
  ];
  if (metrics.systemTokensEst != null) {
    lines.push(
      `system prompt + fragments + constraints: ~${metrics.systemTokensEst.toLocaleString()}`,
      `tool definitions: ~${(metrics.toolDefTokensEst ?? 0).toLocaleString()}`,
      `conversation history: ~${(metrics.historyTokensEst ?? 0).toLocaleString()}`
    );
  }
  return lines.join('\n');
}

function formatContext(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${Math.round(n / 1_000)}k`;
  return `${n}`;
}

function formatPercent(value: number): string {
  if (value < 1 && value > 0) return '<1%';
  return `${Math.round(value)}%`;
}

function catalogContextLength(
  catalog: RouterCatalog,
  providerType: string,
  modelId: string
): number | undefined {
  return catalogContextWindow(catalog, providerType, modelId);
}
