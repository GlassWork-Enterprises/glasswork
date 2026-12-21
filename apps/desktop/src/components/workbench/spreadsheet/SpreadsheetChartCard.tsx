import type { SpreadsheetChartKind, SpreadsheetChartSpec, SpreadsheetChartState } from '@/lib/ipc/spreadsheet';
/** Spreadsheet chart presentation and editing for the Workbench grid. */
import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { MoreHorizontal } from 'lucide-react';
import type { Result, VisualizationSpec } from 'vega-embed';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { api } from '@/lib/tauri';
import { BANKER_PALETTE } from '@/lib/bankerPalette';
import { mustSwallowWebviewChord } from '@/lib/keyboard';
import { showError, showSuccess } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { exportChartPng } from './chartPngExport';
import {
  buildChartSpecEdit,
  chartDataRangeError,
  LEGEND_OPTIONS,
  type LegendChoice,
} from './chartSpecEdit';
import {
  CHART_CARD_INSETS_PX,
  chartRangeRefs,
  enqueueEmbedTask,
  resolveChartData,
  splitChartSpecData,
  vegaEmbedOptions,
  vegaLiteSpecFromChart,
} from './spreadsheetChartVega';

export interface SpreadsheetChartCardProps {
  modelId: string;
  chart: SpreadsheetChartState;
  /** Canonical sheet order (fetch_range addresses sheets by ordinal). */
  sheetNames: string[];
  /** Bumps when cell data may have changed; the card re-resolves its ranges. */
  dataVersion: number;
  /** Absolute offsets inside the grid scroll content (gutter/header included). */
  top: number;
  left: number;
  /** Dispatches a delete_chart op through the grid's user apply path. */
  onDelete: (chartId: string) => void;
  /** Object-selection state owned by the sheet so only one chart is active. */
  selected: boolean;
  onSelect: (chartId: string) => void;
  /** Commits the dragged top-left point after the sheet snaps it to a cell. */
  onMove: (chartId: string, at: { top: number; left: number }) => Promise<boolean>;
  /** Commits a corner-resized card; the grid snaps its top-left to a cell. */
  onResize: (
    chartId: string,
    geometry: { top: number; left: number; width: number; height: number }
  ) => Promise<boolean>;
  /**
   * Menu "Edit chart": the grid opens its ChartEditPanel at the viewport
   * point (beside this card — the card cannot host the panel itself, its
   * root is overflow-hidden and scrolls with the sheet).
   */
  onEdit: (chartId: string, at: { x: number; y: number }) => void;
}

/**
 * One floating chart card, absolutely positioned in the grid scroll content
 * so it scrolls with its anchor cell. vega/vega-lite/vega-embed load via
 * dynamic import() on first render — the ~500KB chart stack must stay out
 * of the initial bundle.
 */
export function SpreadsheetChartCard({
  modelId,
  chart,
  sheetNames,
  dataVersion,
  top,
  left,
  onDelete,
  selected,
  onSelect,
  onMove,
  onResize,
  onEdit,
}: SpreadsheetChartCardProps) {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const embedRef = useRef<Result | null>(null);
  /** Structure key (+ card geometry) of the embedded view; a data-only refresh must match it. */
  const embeddedStructureRef = useRef<string | null>(null);
  // Overlapping renders (effect re-runs) serialize through this queue so a
  // cancelled older embed can never repaint over the newer chart — see
  // enqueueEmbedTask.
  const embedQueueRef = useRef<Promise<unknown>>(Promise.resolve());
  const [status, setStatus] = useState<'loading' | 'ready' | 'error'>('loading');
  const [error, setError] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [dragOffset, setDragOffset] = useState({ x: 0, y: 0 });
  const dragRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    x: number;
    y: number;
  } | null>(null);
  const [resizePreview, setResizePreview] = useState<{
    top: number;
    left: number;
    width: number;
    height: number;
  } | null>(null);
  const resizeRef = useRef<{
    pointerId: number;
    corner: 'nw' | 'ne' | 'sw' | 'se';
    startX: number;
    startY: number;
    geometry: { top: number; left: number; width: number; height: number };
    preview: { top: number; left: number; width: number; height: number };
  } | null>(null);

  // Effect key: sheet order changes remap the name->ordinal resolution. The
  // ref keeps the real array; the joined key just detects changes (a "|"
  // inside a sheet name could alias two lists — a re-render no-op, not a
  // correctness risk, since the effect reads the ref).
  const sheetNamesRef = useRef(sheetNames);
  sheetNamesRef.current = sheetNames;
  const sheetsKey = sheetNames.join('|');
  useEffect(() => {
    let cancelled = false;
    // The loading overlay is for the FIRST paint only. Refreshes update the
    // live view (or swap hosts) with the old canvas visible throughout —
    // dataVersion bumps on every cells_updated batch, so re-showing the
    // overlay here was the "chart flashes on every edit" bug.
    if (!embedRef.current) setStatus('loading');
    const render = async () => {
      const [{ default: vegaEmbed }, interpreter] = await Promise.all([
        import('vega-embed'),
        import('vega-interpreter'),
      ]);
      const resolved = await resolveChartData(
        modelId,
        sheetNamesRef.current,
        chartRangeRefs(chart.spec),
        api.spreadsheetGridFetchRange
      );
      const built = vegaLiteSpecFromChart(chart.spec, resolved);
      const { spec, datasets, structureKey: specStructure } = splitChartSpecData(built);
      // Geometry rides the key: 'container' sizing reads the box at embed
      // time, so a resized card needs a real re-embed even when the spec
      // structure is unchanged.
      const structureKey = `${chart.widthPx}x${chart.heightPx}|${specStructure}`;
      // The queued task runs only after any previous embed settled, then
      // re-checks cancellation — without this an older cancelled embed
      // resolving last would clobber this chart's DOM (each task only ever
      // removes DOM it did not itself append after a SUCCESSFUL swap, so a
      // stale frame can never end up on top).
      await enqueueEmbedTask(embedQueueRef, async () => {
        const container = containerRef.current;
        if (cancelled || !container) return;
        const view = embedRef.current?.view;
        if (view && structureKey === embeddedStructureRef.current) {
          // Same compiled structure: push the new rows through the live
          // view. No DOM churn, no overlay — the chart repaints in place.
          try {
            for (const [name, values] of Object.entries(datasets)) view.data(name, values);
            await view.runAsync();
            return;
          } catch {
            // Defensive: fall through to a full re-embed (e.g. a dataset
            // name the compiled dataflow folded away).
          }
        }
        // Structure changed (or first render): embed into a NEW host
        // stacked over the old canvas, then swap — the old chart stays
        // visible until the replacement has rendered, so a spec change
        // never flashes blank. The asymmetric insets reserve real room for
        // long x-axis labels and the final right-hand tick inside the card.
        const host = document.createElement('div');
        host.style.position = 'absolute';
        host.style.top = `${CHART_CARD_INSETS_PX.top}px`;
        host.style.right = `${CHART_CARD_INSETS_PX.right}px`;
        host.style.bottom = `${CHART_CARD_INSETS_PX.bottom}px`;
        host.style.left = `${CHART_CARD_INSETS_PX.left}px`;
        container.appendChild(host);
        let result: Result;
        try {
          // CSP-compliant mode is REQUIRED (see vegaEmbedOptions): the app
          // CSP has no unsafe-eval, so a plain embed() call would throw.
          result = await vegaEmbed(
            host,
            spec as unknown as VisualizationSpec,
            vegaEmbedOptions(interpreter.expressionInterpreter)
          );
        } catch (embedError) {
          host.remove();
          throw embedError;
        }
        if (cancelled) {
          result.finalize();
          host.remove();
          return;
        }
        embedRef.current?.finalize();
        embedRef.current = result;
        embeddedStructureRef.current = structureKey;
        for (const stale of Array.from(container.children)) {
          if (stale !== host) stale.remove();
        }
      });
      if (cancelled) return;
      setStatus('ready');
      setError(null);
    };
    render().catch((renderError) => {
      if (cancelled) return;
      setStatus('error');
      setError(renderError instanceof Error ? renderError.message : String(renderError));
    });
    return () => {
      cancelled = true;
    };
  }, [modelId, chart, sheetsKey, dataVersion]);

  useEffect(
    () => () => {
      embedRef.current?.finalize();
      embedRef.current = null;
    },
    []
  );

  const exportPng = async () => {
    const view = embedRef.current?.view;
    if (!view || exporting) return;
    setExporting(true);
    try {
      const canvas = (await view.toCanvas(2)) as HTMLCanvasElement;
      const result = await exportChartPng(canvas, chart.spec.title ?? chart.id, api.chartExportPng);
      if (result) showSuccess('Chart saved', result.path, { force: true });
    } catch (exportError) {
      showError(
        exportError instanceof Error ? exportError : new Error(String(exportError)),
        'Chart export failed',
        { force: true }
      );
    } finally {
      setExporting(false);
    }
  };

  const startMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    event.stopPropagation();
    onSelect(chart.id);
    event.currentTarget.setPointerCapture(event.pointerId);
    dragRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      x: 0,
      y: 0,
    };
    setDragOffset({ x: 0, y: 0 });
  };

  const moveChart = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    drag.x = event.clientX - drag.startX;
    drag.y = event.clientY - drag.startY;
    setDragOffset({ x: drag.x, y: drag.y });
  };

  const finishMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (drag.x === 0 && drag.y === 0) {
      setDragOffset({ x: 0, y: 0 });
      return;
    }
    void onMove(chart.id, { top: top + drag.y, left: left + drag.x }).finally(() => {
      setDragOffset({ x: 0, y: 0 });
    });
  };

  const startResize = (
    event: ReactPointerEvent<HTMLDivElement>,
    corner: 'nw' | 'ne' | 'sw' | 'se'
  ) => {
    event.preventDefault();
    event.stopPropagation();
    onSelect(chart.id);
    event.currentTarget.setPointerCapture(event.pointerId);
    const geometry = { top, left, width: chart.widthPx, height: chart.heightPx };
    resizeRef.current = {
      pointerId: event.pointerId,
      corner,
      startX: event.clientX,
      startY: event.clientY,
      geometry,
      preview: geometry,
    };
    setResizePreview(geometry);
  };

  const resizeChart = (event: ReactPointerEvent<HTMLDivElement>) => {
    const resize = resizeRef.current;
    if (!resize || resize.pointerId !== event.pointerId) return;
    const dx = event.clientX - resize.startX;
    const dy = event.clientY - resize.startY;
    const west = resize.corner.includes('w');
    const north = resize.corner.includes('n');
    const width = Math.max(180, resize.geometry.width + (west ? -dx : dx));
    const height = Math.max(120, resize.geometry.height + (north ? -dy : dy));
    resize.preview = {
      top: north ? resize.geometry.top + resize.geometry.height - height : resize.geometry.top,
      left: west ? resize.geometry.left + resize.geometry.width - width : resize.geometry.left,
      width,
      height,
    };
    setResizePreview(resize.preview);
  };

  const finishResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    const resize = resizeRef.current;
    if (!resize || resize.pointerId !== event.pointerId) return;
    resizeRef.current = null;
    void onResize(chart.id, resize.preview).finally(() => setResizePreview(null));
  };

  const cancelResize = () => {
    resizeRef.current = null;
    setResizePreview(null);
  };

  const geometry = resizePreview ?? {
    top,
    left,
    width: chart.widthPx,
    height: chart.heightPx,
  };

  return (
    <div
      ref={rootRef}
      data-testid="spreadsheet-chart-card"
      data-spreadsheet-chart={chart.id}
      aria-selected={selected}
      // Chart objects sit ON the sheet paper (Excel): white card chrome, not
      // the themed glass — a dark card on white paper reads as a hole.
      className={cn(
        'absolute overflow-hidden rounded-md border bg-sheet-paper shadow-lg',
        selected
          ? 'z-[17] border-[#4472C4] ring-2 ring-[#4472C4]/80'
          : 'z-[15] border-sheet-grid'
      )}
      style={{
        top: geometry.top,
        left: geometry.left,
        width: geometry.width,
        height: geometry.height,
        transform: `translate(${dragOffset.x}px, ${dragOffset.y}px)`,
      }}
      onMouseDown={(event) => {
        // A body click selects the chart object. The menu button manages its
        // own focus; all other chart clicks keep keyboard focus on the grid.
        if (!(event.target as HTMLElement).closest('button')) {
          event.preventDefault();
          onSelect(chart.id);
        }
        event.stopPropagation();
      }}
    >
      {/* Embed hosts are appended here (absolute, p-2 via inline style):
          full re-embeds stack the new host over the old canvas and swap
          only after the new view rendered. */}
      <div ref={containerRef} className="relative h-full w-full" />
      {status !== 'ready' && (
        <div className="absolute inset-0 flex items-center justify-center bg-sheet-paper p-3 text-xs">
          {status === 'loading' ? (
            <span className="text-sheet-ink-muted">Loading chart…</span>
          ) : (
            // Excel's error red: the themed destructive (#ff7b72) is too
            // pale on the white card.
            <span data-testid="spreadsheet-chart-error" className="text-[#C00000]">
              Chart failed to render: {error}
            </span>
          )}
        </div>
      )}
      <div className="absolute right-1 top-1">
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              data-testid="spreadsheet-chart-menu"
              className="h-6 w-6 text-sheet-ink-muted hover:bg-sheet-hover hover:text-sheet-ink"
              aria-label="Chart actions"
            >
              <MoreHorizontal className="h-4 w-4" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem
              data-testid="spreadsheet-chart-edit"
              onSelect={() => {
                // Anchor the panel beside the card's top-right corner; the
                // grid clamps it into the viewport.
                const rect = rootRef.current?.getBoundingClientRect();
                onEdit(
                  chart.id,
                  rect
                    ? { x: rect.right + 8, y: rect.top }
                    : { x: window.innerWidth / 2, y: window.innerHeight / 2 }
                );
              }}
            >
              Edit chart
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={() => void exportPng()} disabled={status !== 'ready' || exporting}>
              {exporting ? 'Exporting…' : 'Export PNG'}
            </DropdownMenuItem>
            <DropdownMenuItem
              data-testid="spreadsheet-chart-delete"
              onSelect={() => onDelete(chart.id)}
            >
              Delete
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      {selected && (
        <div
          data-testid="spreadsheet-chart-selection-frame"
          className="pointer-events-none absolute inset-0 z-20"
        >
          {[
            'inset-x-0 top-0 h-2 cursor-move',
            'inset-x-0 bottom-0 h-2 cursor-move',
            'inset-y-0 left-0 w-2 cursor-move',
            'inset-y-0 right-0 w-2 cursor-move',
          ].map((position) => (
            <div
              key={position}
              data-testid="spreadsheet-chart-drag-edge"
              className={cn('pointer-events-auto absolute touch-none', position)}
              onPointerDown={startMove}
              onPointerMove={moveChart}
              onPointerUp={finishMove}
              onPointerCancel={finishMove}
            />
          ))}
          {([
            ['nw', 'left-0 top-0 cursor-nwse-resize'],
            ['ne', 'right-0 top-0 cursor-nesw-resize'],
            ['sw', 'bottom-0 left-0 cursor-nesw-resize'],
            ['se', 'bottom-0 right-0 cursor-nwse-resize'],
          ] as const).map(([corner, position]) => (
            <div
              key={corner}
              data-testid="spreadsheet-chart-resize-handle"
              data-corner={corner}
              aria-label={`Resize chart from ${corner} corner`}
              className={cn(
                'pointer-events-auto absolute z-30 h-3 w-3 touch-none rounded-sm border border-white bg-[#4472C4]',
                position
              )}
              onPointerDown={(event) => startResize(event, corner)}
              onPointerMove={resizeChart}
              onPointerUp={finishResize}
              onPointerCancel={cancelResize}
            />
          ))}
        </div>
      )}
    </div>
  );
}

/** The 13 ledger chart kinds, in the agent tool contract's order. */
const CHART_KIND_OPTIONS: ReadonlyArray<{ value: SpreadsheetChartKind; label: string }> = [
  { value: 'column', label: 'Column' },
  { value: 'column_stacked', label: 'Stacked column' },
  { value: 'column_percent_stacked', label: '100% stacked column' },
  { value: 'bar', label: 'Bar' },
  { value: 'bar_stacked', label: 'Stacked bar' },
  { value: 'line', label: 'Line' },
  { value: 'area', label: 'Area' },
  { value: 'area_stacked', label: 'Stacked area' },
  { value: 'scatter', label: 'Scatter' },
  { value: 'combo', label: 'Combo' },
  { value: 'waterfall', label: 'Waterfall' },
  { value: 'pie', label: 'Pie' },
  { value: 'doughnut', label: 'Doughnut' },
];

// Legend choices and the pure Apply spec-builder live in chartSpecEdit.ts
// (unit-tested there; this file stays components-only for fast refresh).

/** Per-series color rows render only for small charts. */
const MAX_SERIES_COLOR_ROWS = 6;

const PANEL_WIDTH = 336;

const PANEL_LABEL_CLASSES = 'mb-1 block text-[11px] font-medium text-muted-foreground';
const PANEL_FIELD_CLASSES =
  'h-7 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:ring-1 focus:ring-ring';

export interface ChartEditPanelProps {
  /** Viewport anchor (clamped into view like the grid context menus). */
  x: number;
  y: number;
  /** The LIVE chart (grid state) — Apply builds the whole spec from it. */
  chart: SpreadsheetChartState;
  /** Emits ONE whole-spec update_chart through the grid's user apply path. */
  onApply: (spec: SpreadsheetChartSpec) => void;
  onClose: () => void;
}

/**
 * Compact chart edit panel (Track E authoring v2): kind, title, legend,
 * live data ranges, and per-series colors, batched locally and emitted as
 * ONE whole-spec update_chart on Apply (= one ledger event = one undo).
 * Follows the grid popover rules: backdrop + Escape close, keys never
 * reach the grid (the grid's
 * popoverOpen guard plus stopPropagation here), focus returns to the grid
 * via the onClose/onApply callers.
 */
export function ChartEditPanel({ x, y, chart, onApply, onClose }: ChartEditPanelProps) {
  const maxPanelHeight = Math.min(window.innerHeight * 0.7, window.innerHeight - 16);
  // Every field uses the ChartSpecEditDrafts sentinel: undefined =
  // untouched, so Apply reads the LIVE spec for fields the user never
  // changed (an agent edit under the open panel is not clobbered by
  // mount-time snapshots) and the controls track live values until touched.
  const [kind, setKind] = useState<SpreadsheetChartKind | undefined>(undefined);
  const [title, setTitle] = useState<string | undefined>(undefined);
  const [legend, setLegend] = useState<LegendChoice | undefined>(undefined);
  const [categories, setCategories] = useState<string | undefined>(undefined);
  const [seriesNames, setSeriesNames] = useState<Array<string | undefined>>(() =>
    chart.spec.series.map(() => undefined)
  );
  const [seriesValues, setSeriesValues] = useState<Array<string | undefined>>(() =>
    chart.spec.series.map(() => undefined)
  );
  const [seriesColors, setSeriesColors] = useState<Array<string | null | undefined>>(() =>
    chart.spec.series.map(() => undefined)
  );
  const [rangeError, setRangeError] = useState<string | null>(null);

  // Escape closes even while focus sits outside the panel (grid popover
  // contract); presses inside the panel are handled by the root onKeyDown
  // and stop before this listener.
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const apply = () => {
    const next = buildChartSpecEdit(chart.spec, {
      kind,
      title,
      legend,
      categories,
      seriesNames,
      seriesValues,
      seriesColors,
    });
    const error = chartDataRangeError({
      categories: next.categories,
      seriesValues: next.series.map((series) => series.values),
    });
    if (error) {
      setRangeError(error);
      return;
    }
    onApply(next);
  };

  const colorRows = chart.spec.series.length <= MAX_SERIES_COLOR_ROWS;

  return (
    <>
      <div
        className="fixed inset-0 z-40"
        onMouseDown={onClose}
        onContextMenu={(event) => {
          event.preventDefault();
          onClose();
        }}
      />
      <div
        role="dialog"
        aria-label="Edit chart"
        data-testid="spreadsheet-chart-edit-panel"
        className="fixed z-50 overflow-y-auto rounded-md border border-border bg-popover p-3 text-popover-foreground shadow-md"
        style={{
          width: PANEL_WIDTH,
          maxHeight: maxPanelHeight,
          top: Math.max(8, Math.min(y, window.innerHeight - maxPanelHeight - 8)),
          left: Math.max(8, Math.min(x, window.innerWidth - PANEL_WIDTH - 8)),
        }}
        onKeyDown={(event) => {
          // The workspace root forwards keydowns to the grid handler; keys
          // pressed inside the panel must never move the selection or start
          // a cell edit underneath it. That stop also starves the grid's
          // mod+D/mod+R swallow (webview bookmark / PAGE RELOAD), so the
          // panel must preventDefault those itself.
          if (mustSwallowWebviewChord(event)) event.preventDefault();
          event.stopPropagation();
          if (event.key === 'Escape') {
            event.preventDefault();
            onClose();
          }
        }}
      >
        <div className="space-y-2 text-xs">
          <div>
            <label className={PANEL_LABEL_CLASSES} htmlFor="chart-edit-kind">
              Chart type
            </label>
            <select
              id="chart-edit-kind"
              data-testid="spreadsheet-chart-edit-kind"
              autoFocus
              className={PANEL_FIELD_CLASSES}
              value={kind ?? chart.spec.kind}
              onChange={(event) => setKind(event.target.value as SpreadsheetChartKind)}
            >
              {CHART_KIND_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label className={PANEL_LABEL_CLASSES} htmlFor="chart-edit-title">
              Title
            </label>
            <input
              id="chart-edit-title"
              data-testid="spreadsheet-chart-edit-title"
              className={PANEL_FIELD_CLASSES}
              value={title ?? chart.spec.title ?? ''}
              placeholder="No title"
              onChange={(event) => setTitle(event.target.value)}
            />
          </div>
          <div>
            <label className={PANEL_LABEL_CLASSES} htmlFor="chart-edit-legend">
              Legend
            </label>
            <select
              id="chart-edit-legend"
              data-testid="spreadsheet-chart-edit-legend"
              className={PANEL_FIELD_CLASSES}
              value={legend ?? chart.spec.legend ?? 'auto'}
              onChange={(event) => setLegend(event.target.value as LegendChoice)}
            >
              {LEGEND_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label className={PANEL_LABEL_CLASSES} htmlFor="chart-edit-categories">
              Category range
            </label>
            <input
              id="chart-edit-categories"
              data-testid="spreadsheet-chart-edit-categories"
              className={PANEL_FIELD_CLASSES}
              value={categories ?? chart.spec.categories ?? ''}
              placeholder="Optional, e.g. Model!$A$2:$A$12"
              onChange={(event) => {
                setCategories(event.target.value);
                setRangeError(null);
              }}
            />
          </div>
          <div className="border-t border-border pt-2 text-[11px] font-medium text-muted-foreground">
            Series data
          </div>
          {chart.spec.series.map((series, index) => (
            <div
              key={`range-${index}`}
              data-testid={`spreadsheet-chart-edit-range-${index}`}
              className={cn(
                'space-y-1 px-1 py-1.5',
                index > 0 && 'border-t border-border/70'
              )}
            >
              <div className="font-medium text-foreground">Series {index + 1}</div>
              <label className="block text-[10px] text-muted-foreground">
                Name or name cell
                <input
                  data-testid={`spreadsheet-chart-edit-series-name-${index}`}
                  className={cn(PANEL_FIELD_CLASSES, 'mt-0.5')}
                  value={seriesNames[index] ?? series.name ?? ''}
                  placeholder="Optional label or Model!$C$1"
                  onChange={(event) => {
                    setSeriesNames((names) => {
                      const next = [...names];
                      next[index] = event.target.value;
                      return next;
                    });
                    setRangeError(null);
                  }}
                />
              </label>
              <label className="block text-[10px] text-muted-foreground">
                Values range
                <input
                  data-testid={`spreadsheet-chart-edit-series-values-${index}`}
                  className={cn(PANEL_FIELD_CLASSES, 'mt-0.5')}
                  value={seriesValues[index] ?? series.values}
                  onChange={(event) => {
                    setSeriesValues((values) => {
                      const next = [...values];
                      next[index] = event.target.value;
                      return next;
                    });
                    setRangeError(null);
                  }}
                />
              </label>
            </div>
          ))}
          {colorRows &&
            chart.spec.series.map((series, index) => {
              const effective =
                seriesColors[index] === undefined ? series.color : seriesColors[index];
              return (
                <div key={index} data-testid={`spreadsheet-chart-edit-series-${index}`}>
                  <div className={cn(PANEL_LABEL_CLASSES, 'truncate')}>
                    {series.name || `Series ${index + 1}`}
                  </div>
                  <div className="flex items-center gap-1">
                    {BANKER_PALETTE.map((swatch) => (
                      <button
                        type="button"
                        key={swatch.hex}
                        title={swatch.name}
                        data-swatch={swatch.hex}
                        aria-pressed={effective === swatch.hex}
                        onClick={() =>
                          setSeriesColors((colors) => {
                            const next = [...colors];
                            next[index] = swatch.hex;
                            return next;
                          })
                        }
                        className={cn(
                          'h-4 w-4 rounded-sm border border-border hover:ring-2 hover:ring-ring',
                          effective === swatch.hex && 'ring-2 ring-ring'
                        )}
                        style={{ backgroundColor: swatch.hex }}
                      />
                    ))}
                    <button
                      type="button"
                      className="ml-1 rounded-sm px-1 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-accent-foreground"
                      onClick={() =>
                        setSeriesColors((colors) => {
                          const next = [...colors];
                          next[index] = null;
                          return next;
                        })
                      }
                    >
                      Auto
                    </button>
                  </div>
                </div>
              );
            })}
          {rangeError && (
            <div role="alert" data-testid="spreadsheet-chart-edit-range-error" className="text-[11px] text-destructive">
              {rangeError}
            </div>
          )}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              data-testid="spreadsheet-chart-edit-cancel"
              className="h-7 px-2 text-xs"
              onClick={onClose}
            >
              Cancel
            </Button>
            <Button
              type="button"
              size="sm"
              data-testid="spreadsheet-chart-edit-apply"
              className="h-7 px-2 text-xs"
              onClick={apply}
            >
              Apply
            </Button>
          </div>
        </div>
      </div>
    </>
  );
}
