import type { SpreadsheetCellsUpdatedEvent, SpreadsheetChartState } from '@/lib/ipc/spreadsheet';
/** Spreadsheet chart state synchronization owned by Workbench. */
import { useEffect, useRef, useState } from 'react';
import { api, tauriListen } from '@/lib/tauri';
import {
  admitEventSequence,
  SPREADSHEET_CELLS_UPDATED_EVENT,
  type EventSequenceGate,
} from './useSpreadsheetModelGrid';

/**
 * Trailing debounce before chart cards re-resolve their data ranges after a
 * cells_updated event — agent runs land many batches back to back and each
 * re-resolve is a round of fetches per chart.
 */
export const CHARTS_DATA_DEBOUNCE_MS = 250;

export interface SpreadsheetCharts {
  /** Full chart list for the model (all sheets); callers filter by sheet. */
  charts: SpreadsheetChartState[];
  /**
   * Bumps (debounced) after any cells_updated event for the model, so chart
   * cards re-resolve the ranges their specs reference.
   */
  dataVersion: number;
}

/**
 * The charts list from a cells_updated event, or null when the event does
 * not update it: wrong model, no charts ride-along (charts unchanged), or a
 * stale out-of-order event (sequences are monotonic per model; the ride-
 * along is the FULL post-batch list, so applying an older one would revert
 * newer chart ops). Admitted events advance the gate. Testable shape.
 */
export function chartsFromEvent(
  payload: SpreadsheetCellsUpdatedEvent,
  modelId: string,
  gate: EventSequenceGate
): SpreadsheetChartState[] | null {
  if (payload.modelId !== modelId || !payload.charts) return null;
  if (!admitEventSequence(gate, payload.sequence)) return null;
  return payload.charts;
}

/**
 * Merge an event's full chart list into the previous one, preserving object
 * IDENTITY for JSON-identical charts. The ride-along rebuilds every chart
 * object even when the batch touched only one of them, and the chart card's
 * render effect keys on its chart's identity — handing it a fresh-but-equal
 * object re-embedded every untouched chart (a visible flash per batch).
 * Returns `previous` itself when nothing changed so setState skips the
 * re-render entirely.
 */
export function reconcileCharts(
  previous: SpreadsheetChartState[],
  next: SpreadsheetChartState[]
): SpreadsheetChartState[] {
  const byId = new Map(previous.map((chart) => [chart.id, chart]));
  const merged = next.map((chart) => {
    const before = byId.get(chart.id);
    return before && JSON.stringify(before) === JSON.stringify(chart) ? before : chart;
  });
  const unchanged =
    merged.length === previous.length && merged.every((chart, index) => chart === previous[index]);
  return unchanged ? previous : merged;
}

/**
 * Chart state for a linked spreadsheet model: hydrated once from
 * spreadsheet_charts_list, then kept current by the cells_updated event's
 * `charts` ride-along (present whenever a batch touched charts). Lives
 * beside useSpreadsheetModelGrid — charts are model-level state like the
 * cell windows, not per-sheet UI state.
 */
export function useSpreadsheetCharts(modelId: string | null): SpreadsheetCharts {
  const [charts, setCharts] = useState<SpreadsheetChartState[]>([]);
  const [dataVersion, setDataVersion] = useState(0);
  // Gate is shared by the list hydration and the event stream: once an
  // event ride-along has applied, a slower initial list response (sequence
  // 0 = "before any event") must not clobber it.
  const gateRef = useRef<EventSequenceGate>({ highest: 0 });
  const modelRef = useRef(modelId);
  if (modelRef.current !== modelId) {
    modelRef.current = modelId;
    gateRef.current = { highest: 0 };
  }

  useEffect(() => {
    if (!modelId) {
      setCharts([]);
      return;
    }
    setCharts([]);
    let disposed = false;
    void api
      .spreadsheetChartsList(modelId)
      .then((list) => {
        if (disposed || modelRef.current !== modelId) return;
        // An event that arrived first is newer than this snapshot.
        if (gateRef.current.highest > 0) return;
        setCharts(list);
      })
      .catch((error) => {
        console.warn('spreadsheet charts list failed', error);
      });
    return () => {
      disposed = true;
    };
  }, [modelId]);

  useEffect(() => {
    if (!modelId) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    let debounce: number | null = null;
    void tauriListen<SpreadsheetCellsUpdatedEvent>(SPREADSHEET_CELLS_UPDATED_EVENT, (payload) => {
      if (payload.modelId !== modelId) return;
      const next = chartsFromEvent(payload, modelId, gateRef.current);
      if (next) setCharts((previous) => reconcileCharts(previous, next));
      if (debounce === null) {
        debounce = window.setTimeout(() => {
          debounce = null;
          setDataVersion((version) => version + 1);
        }, CHARTS_DATA_DEBOUNCE_MS);
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });
    return () => {
      disposed = true;
      unlisten?.();
      if (debounce !== null) window.clearTimeout(debounce);
    };
  }, [modelId]);

  return { charts, dataVersion };
}
