import type { SpreadsheetCellsUpdatedEvent, SpreadsheetChartState } from '@/lib/ipc/spreadsheet';
/** Contract tests for Workbench's spreadsheet chart synchronization. */
import { describe, expect, it } from 'vitest';
import { chartsFromEvent, reconcileCharts } from './useSpreadsheetCharts';
import type { EventSequenceGate } from './useSpreadsheetModelGrid';

function chart(id: string): SpreadsheetChartState {
  return {
    id,
    sheetName: 'Model',
    anchorCell: 'H2',
    widthPx: 480,
    heightPx: 300,
    spec: { kind: 'column', series: [{ values: 'Model!$B$2:$E$2' }] },
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
  };
}

function event(over: Partial<SpreadsheetCellsUpdatedEvent>): SpreadsheetCellsUpdatedEvent {
  return {
    modelId: 'm1',
    actor: 'agent',
    sequence: 1,
    refetch: false,
    sheets: [],
    sheetNames: ['Model'],
    ...over,
  };
}

describe('chartsFromEvent', () => {
  it('returns the ride-along list for a matching, in-order event', () => {
    const gate: EventSequenceGate = { highest: 0 };
    const charts = [chart('c1')];
    expect(chartsFromEvent(event({ sequence: 3, charts }), 'm1', gate)).toBe(charts);
    expect(gate.highest).toBe(3);
  });

  it('ignores events for other models and events without a charts ride-along', () => {
    const gate: EventSequenceGate = { highest: 0 };
    expect(chartsFromEvent(event({ modelId: 'other', charts: [chart('c1')] }), 'm1', gate)).toBeNull();
    expect(chartsFromEvent(event({ sequence: 5 }), 'm1', gate)).toBeNull();
    // Neither advanced the gate: charts-list freshness is gated only by
    // events that actually carry a list.
    expect(gate.highest).toBe(0);
  });

  it('rejects an out-of-order charts event (the FULL list would revert newer ops)', () => {
    const gate: EventSequenceGate = { highest: 0 };
    const newer = [chart('c1'), chart('c2')];
    const older = [chart('c1')];
    expect(chartsFromEvent(event({ sequence: 7, charts: newer }), 'm1', gate)).toBe(newer);
    expect(chartsFromEvent(event({ sequence: 4, charts: older }), 'm1', gate)).toBeNull();
    expect(gate.highest).toBe(7);
  });

  it('accepts an empty ride-along list (last chart deleted)', () => {
    const gate: EventSequenceGate = { highest: 0 };
    expect(chartsFromEvent(event({ sequence: 2, charts: [] }), 'm1', gate)).toEqual([]);
  });
});

describe('reconcileCharts', () => {
  it('returns the previous array itself when nothing changed (no re-render)', () => {
    const previous = [chart('c1'), chart('c2')];
    // The ride-along is always a fresh deserialization: new object
    // identities, identical content.
    const next = [chart('c1'), chart('c2')];
    expect(reconcileCharts(previous, next)).toBe(previous);
  });

  it('keeps the untouched chart OBJECT while swapping the changed one', () => {
    // A batch that retitles c2 must not hand c1's card a new object — the
    // card's render effect keys on identity, and a fresh-but-equal object
    // re-embedded the chart (the per-batch flash).
    const previous = [chart('c1'), chart('c2')];
    const retitled = { ...chart('c2'), spec: { ...chart('c2').spec, title: 'Renamed' } };
    const merged = reconcileCharts(previous, [chart('c1'), retitled]);
    expect(merged[0]).toBe(previous[0]);
    expect(merged[1]).toBe(retitled);
  });

  it('handles adds, deletes, and reorders from the full-list ride-along', () => {
    const previous = [chart('c1'), chart('c2')];
    const added = reconcileCharts(previous, [chart('c1'), chart('c2'), chart('c3')]);
    expect(added).toHaveLength(3);
    expect(added[0]).toBe(previous[0]);
    expect(added[1]).toBe(previous[1]);

    const deleted = reconcileCharts(previous, [chart('c2')]);
    expect(deleted).toHaveLength(1);
    expect(deleted[0]).toBe(previous[1]);

    const reordered = reconcileCharts(previous, [chart('c2'), chart('c1')]);
    expect(reordered.map((entry) => entry.id)).toEqual(['c2', 'c1']);
    expect(reordered[0]).toBe(previous[1]);
    expect(reordered[1]).toBe(previous[0]);
  });
});
