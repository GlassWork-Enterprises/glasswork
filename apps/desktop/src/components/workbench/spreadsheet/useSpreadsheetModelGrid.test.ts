import { useNavigationStore } from '@/stores/navigationStore';
import type { SpreadsheetCellsUpdatedEvent } from '@/lib/ipc/spreadsheet';
/** Contract tests for Workbench's spreadsheet model synchronization. */
import { describe, expect, it, vi } from 'vitest';
import {
  admitEventSequence,
  reportSpreadsheetWarmFailure,
  gridReadRevisionDisposition,
  applyCellsUpdatedPayload,
  applySheetState,
  applySizeDelta,
  axisMeasureSignature,
  axisSizesSignature,
  cachedCellAtA1,
  failedBlocksInWindows,
  invalidateSheetCaches,
  sameSheetList,
  settleBlockFetchFailure,
  singleRenameIndex,
  spreadsheetCachesNeedResumeRecovery,
  type InvalidatableSheetCache,
  type ModelSheetCache,
} from './useSpreadsheetModelGrid';

const warmToast = vi.hoisted(() => ({ error: vi.fn() }));
vi.mock('sonner', () => ({ toast: warmToast }));

describe('workbook warm refusal feedback', () => {
  it('surfaces the real typed refusal through safe guidance', () => {
    useNavigationStore.setState({ activeTab: 'workbench' });
    warmToast.error.mockClear();
    const warning = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    try {
      reportSpreadsheetWarmFailure(new Error('GW-DATE-SYSTEM-1904: /Users/Synthetic/private.xlsx?token=secret'));
      expect(warmToast.error).toHaveBeenCalledWith('Workbook paused', expect.objectContaining({ description: expect.stringContaining('1904 date system') }));
      expect(warmToast.error.mock.calls[0][1].description).not.toContain('private.xlsx');
      expect(warning).not.toHaveBeenCalled();
    } finally { warning.mockRestore(); }
  });
  it('keeps other warm failures on their existing diagnostic path', () => {
    warmToast.error.mockClear();
    const warning = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    try {
      const error = new Error('synthetic ordinary warm error');
      reportSpreadsheetWarmFailure(error);
      expect(warning).toHaveBeenCalledWith('spreadsheet session warm failed', error);
      expect(warmToast.error).not.toHaveBeenCalled();
    } finally { warning.mockRestore(); }
  });
});

describe('A1 cache access', () => {
  it('converts the zero-based A1 column exactly once at the cache boundary', () => {
    const cells = new Map([
      ['9:2', { v: '01-28-16' }],
      ['9:3', { v: '$127' }],
    ]);

    expect(cachedCellAtA1(cells, 'B9')?.v).toBe('01-28-16');
    expect(cachedCellAtA1(cells, 'C9')?.v).toBe('$127');
    expect(cachedCellAtA1(cells, 'not-a-cell')).toBeUndefined();
  });
});

function seededCache(): InvalidatableSheetCache {
  return {
    cells: new Map([
      ['1:1', { v: 'Revenue' }],
      ['2:1', { v: '389.9', t: 'n' as const }],
    ]),
    loadedBlocks: new Set(['0:0']),
    pending: new Set(['1:0']),
    failed: new Set(['2:0']),
  };
}

function testSheetCache(sheetName: string): ModelSheetCache {
  return {
    sheetName,
    cells: new Map(),
    colWidths: new Map(),
    rowHeights: new Map(),
    loadedBlocks: new Set(),
    pending: new Set(),
    failed: new Set(),
    totalRows: 0,
    totalCols: 0,
  };
}

describe('cache invalidation (refetch vs sheet-structure change)', () => {
  it('refetch invalidation keeps cells rendering but refetches every block', () => {
    const cache = seededCache();
    invalidateSheetCaches([cache], true);
    // Stale content stays visible until each block's replacement arrives.
    expect(cache.cells.get('1:1')?.v).toBe('Revenue');
    expect(cache.cells.size).toBe(2);
    // All block bookkeeping resets, so every window refetches (including
    // previously failed blocks).
    expect(cache.loadedBlocks.size).toBe(0);
    expect(cache.pending.size).toBe(0);
    expect(cache.failed.size).toBe(0);
  });

  it('sheet-structure invalidation drops cells (ordinal caches could lie)', () => {
    const cache = seededCache();
    invalidateSheetCaches([cache], false);
    expect(cache.cells.size).toBe(0);
    expect(cache.loadedBlocks.size).toBe(0);
    expect(cache.pending.size).toBe(0);
    expect(cache.failed.size).toBe(0);
  });

  it('invalidates every sheet cache it is given', () => {
    const caches = [seededCache(), seededCache()];
    invalidateSheetCaches(caches, true);
    for (const cache of caches) {
      expect(cache.cells.size).toBe(2);
      expect(cache.loadedBlocks.size).toBe(0);
    }
  });

  it('recovers after resume only when a fetch was interrupted or failed', () => {
    const interrupted = seededCache();
    expect(spreadsheetCachesNeedResumeRecovery([interrupted])).toBe(true);
    invalidateSheetCaches([interrupted], true);
    expect(spreadsheetCachesNeedResumeRecovery([interrupted])).toBe(false);
  });

  it('revalidates a loaded sheet after a long background stay', () => {
    const loaded = seededCache();
    invalidateSheetCaches([loaded], true);
    expect(spreadsheetCachesNeedResumeRecovery([loaded], 29_999)).toBe(false);
    expect(spreadsheetCachesNeedResumeRecovery([loaded], 30_000)).toBe(true);
  });
});

describe('authoritative apply-response sheet state', () => {
  it('reveals a successful sheet add immediately without waiting for an event', () => {
    const cache = testSheetCache('Sheet1');
    cache.cells.set('1:1', { v: 'old ordinal content' });
    const caches = new Map([[0, cache]]);
    const names = { current: ['Sheet1'] };
    const colors = { current: new Map([['Sheet1', null]]) as Map<string, string | null> | null };
    const invalidateAll = vi.fn((keepCells: boolean) => {
      invalidateSheetCaches(caches.values(), keepCells);
    });
    const bump = vi.fn();

    expect(
      applySheetState(
        ['Sheet1', 'Sheet2'],
        [
          { sheetName: 'Sheet1', color: null },
          { sheetName: 'Sheet2', color: '#0000FF' },
        ],
        4,
        caches,
        names,
        colors,
        { highest: 0 },
        invalidateAll,
        bump
      )
    ).toBe(true);
    expect(names.current).toEqual(['Sheet1', 'Sheet2']);
    expect(colors.current?.get('Sheet2')).toBe('#0000FF');
    expect(invalidateAll).toHaveBeenCalledWith(false);
    expect(cache.cells.size).toBe(0);
  });

  it('ignores an older response after newer structural state landed', () => {
    const names = { current: ['Sheet1', 'Sheet2'] };
    const colors = { current: new Map<string, string | null>() as Map<string, string | null> | null };
    const gate = { highest: 8 };
    const bump = vi.fn();
    expect(
      applySheetState(
        ['Sheet1'],
        [],
        7,
        new Map(),
        names,
        colors,
        gate,
        vi.fn(),
        bump
      )
    ).toBe(false);
    expect(names.current).toEqual(['Sheet1', 'Sheet2']);
    expect(bump).not.toHaveBeenCalled();
  });

  it('drops an ordinal cache when the first structural state already disagrees with it', () => {
    const cache = testSheetCache('Inputs');
    cache.cells.set('1:1', { v: 'input cached at ordinal zero' });
    const caches = new Map([[0, cache]]);
    const invalidateAll = vi.fn((keepCells: boolean) => {
      invalidateSheetCaches(caches.values(), keepCells);
    });

    expect(
      applySheetState(
        ['Summary', 'Inputs'],
        [],
        1,
        caches,
        { current: null },
        { current: null },
        { highest: 0 },
        invalidateAll,
        vi.fn()
      )
    ).toBe(true);
    expect(invalidateAll).toHaveBeenCalledWith(false);
    expect(cache.cells.size).toBe(0);
  });
});

describe('failed window selection and manual retry targeting', () => {
  it('intersects inclusive block edges, ignores offscreen blocks, and dedupes overlapping frozen panes', () => {
    const failed = new Set(['0:0', '1:0', '1:1', '2:2']);
    const viewport = { rowStart: 257, rowEnd: 270, colStart: 65, colEnd: 80 };
    const frozenRow = { rowStart: 1, rowEnd: 1, colStart: 65, colEnd: 80 };
    const frozenColumn = { rowStart: 257, rowEnd: 270, colStart: 1, colEnd: 1 };
    const corner = { rowStart: 1, rowEnd: 1, colStart: 1, colEnd: 1 };
    expect(failedBlocksInWindows(failed, [viewport])).toEqual([{ row: 1, col: 1, key: '1:1' }]);
    expect(failedBlocksInWindows(failed, [viewport, frozenRow, frozenColumn, corner, corner])
      .map(({ key }) => key)).toEqual(['1:1', '1:0', '0:0']);
    expect(failedBlocksInWindows(failed, [{ rowStart: 256, rowEnd: 256, colStart: 64, colEnd: 64 }])
      .map(({ key }) => key)).toEqual(['0:0']);
    expect(failedBlocksInWindows(failed, [{ rowStart: 257, rowEnd: 256, colStart: 1, colEnd: 1 }]))
      .toEqual([]);
  });
});

describe('failed block fetch settlement', () => {
  // Block 0:0 spans rows 1-256, cols 1-64 (BLOCK_ROWS x BLOCK_COLS).
  function keptCellsCache() {
    return {
      cells: new Map([
        ['1:1', { v: 'stale A1' }],
        ['256:64', { v: 'stale corner' }],
        ['257:1', { v: 'next block row' }],
        ['1:65', { v: 'next block col' }],
      ]),
      failed: new Set<string>(),
    };
  }

  it('current-epoch failure evicts the block range so kept cells render blank, not stale', () => {
    const cache = keptCellsCache();
    settleBlockFetchFailure(cache, 0, 0, true);
    // The block is marked failed (no hot-loop retry until invalidation)...
    expect(cache.failed.has('0:0')).toBe(true);
    // ...and its kept cells are gone: after a kept-cells refetch
    // invalidation, a failed replacement fetch must not leave pre-edit
    // values reading as current.
    expect(cache.cells.has('1:1')).toBe(false);
    expect(cache.cells.has('256:64')).toBe(false);
    // Cells outside the failed block's range are untouched.
    expect(cache.cells.get('257:1')?.v).toBe('next block row');
    expect(cache.cells.get('1:65')?.v).toBe('next block col');
  });

  it('stale-epoch failure is discarded: no failed-set poisoning, no eviction', () => {
    const cache = keptCellsCache();
    settleBlockFetchFailure(cache, 0, 0, false);
    // A pre-invalidation fetch failing late must not block the new
    // epoch's refetch of the same block or evict its cells.
    expect(cache.failed.size).toBe(0);
    expect(cache.cells.size).toBe(4);
  });
});

describe('cells_updated sequence gate', () => {
  it('admits increasing sequences and tracks the high-water mark', () => {
    const gate = { highest: 0 };
    expect(admitEventSequence(gate, 1)).toBe(true);
    expect(admitEventSequence(gate, 2)).toBe(true);
    expect(gate.highest).toBe(2);
  });

  it('rejects a late lower-sequence event (stale hydration reconcile after a newer batch)', () => {
    const gate = { highest: 0 };
    // Batch (sequence 2) applied first; the hydration reconcile (sequence
    // 1) drained by a concurrent warm arrives late and must not patch
    // hydration-era values over the fresh edit.
    expect(admitEventSequence(gate, 2)).toBe(true);
    expect(admitEventSequence(gate, 1)).toBe(false);
    // The high-water mark is unchanged by the rejected event.
    expect(gate.highest).toBe(2);
    expect(admitEventSequence(gate, 3)).toBe(true);
  });

  it('re-admits an equal sequence (duplicate emit is idempotent)', () => {
    const gate = { highest: 0 };
    expect(admitEventSequence(gate, 5)).toBe(true);
    expect(admitEventSequence(gate, 5)).toBe(true);
  });

  it('admits events without a sequence (legacy payloads bypass the gate)', () => {
    const gate = { highest: 4 };
    expect(admitEventSequence(gate, undefined)).toBe(true);
    expect(gate.highest).toBe(4);
  });
});

describe('sheet-list change detection', () => {
  it('treats identical lists as unchanged', () => {
    expect(sameSheetList(['Inputs', 'Model'], ['Inputs', 'Model'])).toBe(true);
    expect(sameSheetList([], [])).toBe(true);
  });

  it('detects a pure rename at its position', () => {
    expect(singleRenameIndex(['Inputs', 'Model'], ['Inputs', 'DCF'])).toBe(1);
    expect(singleRenameIndex(['Sheet1'], ['Assumptions'])).toBe(0);
  });

  it('rejects swaps as renames (two positions differ)', () => {
    expect(singleRenameIndex(['A', 'B'], ['B', 'A'])).toBeNull();
  });

  it('rejects membership changes as renames', () => {
    expect(singleRenameIndex(['A', 'B'], ['A', 'B', 'C'])).toBeNull();
    expect(singleRenameIndex(['A', 'B', 'C'], ['A', 'C'])).toBeNull();
    expect(sameSheetList(['A', 'B'], ['A', 'B', 'C'])).toBe(false);
  });

  it('treats reorderings as changed lists', () => {
    expect(sameSheetList(['A', 'B', 'C'], ['C', 'A', 'B'])).toBe(false);
    expect(singleRenameIndex(['A', 'B', 'C'], ['C', 'A', 'B'])).toBeNull();
  });
});

describe('axis-size delta patching (column widths / row heights)', () => {
  it('sets and overwrites custom sizes', () => {
    const sizes = new Map<number, number>([[2, 200]]);
    applySizeDelta(sizes, 3, 44);
    applySizeDelta(sizes, 2, 120);
    expect(sizes.get(3)).toBe(44);
    expect(sizes.get(2)).toBe(120);
  });

  it('removes the entry on null (back to the default size)', () => {
    const sizes = new Map<number, number>([
      [2, 200],
      [5, 90],
    ]);
    applySizeDelta(sizes, 2, null);
    // Absent = default: the accessor contract is `undefined` for
    // rows/columns without a custom size.
    expect(sizes.get(2)).toBeUndefined();
    expect(sizes.get(5)).toBe(90);
  });

  it('deleting an absent entry is a no-op', () => {
    const sizes = new Map<number, number>();
    applySizeDelta(sizes, 7, null);
    expect(sizes.size).toBe(0);
  });
});

describe('virtualizer re-measure signature', () => {
  it('changes when the active sheet changes (one virtualizer pair serves every tab)', () => {
    // The sheet-switch width-revert bug: identical sizes + no preview
    // across a tab switch left the signature unchanged, so the other
    // sheet's memoized measurements kept rendering.
    expect(axisMeasureSignature(0, '', null)).not.toBe(axisMeasureSignature(1, '', null));
  });

  it('changes on size-content changes and drag previews, and only then', () => {
    const base = axisMeasureSignature(0, '2:120', null);
    // A plain cell edit leaves the sizes signature alone: identical
    // signature, no re-measure. Keying on the raw cache version dropped
    // TanStack's measurement cache on every batch — the glitchy per-
    // keystroke grid re-layout.
    expect(axisMeasureSignature(0, '2:120', null)).toBe(base);
    expect(axisMeasureSignature(0, '2:120,5:88', null)).not.toBe(base);
    expect(axisMeasureSignature(0, '2:120', { index: 2, size: 145 })).not.toBe(base);
    expect(axisMeasureSignature(0, '2:120', { index: 2, size: 146 })).not.toBe(
      axisMeasureSignature(0, '2:120', { index: 2, size: 145 })
    );
  });
});

describe('axis-size content signature', () => {
  it('is order-independent and content-sensitive', () => {
    const patched = new Map([
      [5, 88],
      [2, 120],
    ]);
    const refetched = new Map([
      [2, 120],
      [5, 88],
    ]);
    // Fetches replace the map wholesale (backend order), events patch it in
    // place (append order): equal content must not force a re-measure.
    expect(axisSizesSignature(patched)).toBe(axisSizesSignature(refetched));
    patched.set(5, 89);
    expect(axisSizesSignature(patched)).not.toBe(axisSizesSignature(refetched));
  });

  it('is empty for undefined, and for empty maps (all-default sheets share it)', () => {
    expect(axisSizesSignature(undefined)).toBe('');
    expect(axisSizesSignature(new Map())).toBe('');
  });
});

describe('cells_updated payload application', () => {
  function sheetCache(sheetName: string): ModelSheetCache {
    return {
      sheetName,
      cells: new Map([['1:1', { v: 'Revenue' }]]),
      colWidths: new Map(),
      rowHeights: new Map(),
      loadedBlocks: new Set(['0:0']),
      pending: new Set(),
      failed: new Set(),
      totalRows: 1,
      totalCols: 1,
    };
  }

  function event(overrides: Partial<SpreadsheetCellsUpdatedEvent>): SpreadsheetCellsUpdatedEvent {
    return {
      modelId: 'm1',
      actor: 'agent',
      sequence: 1,
      refetch: false,
      sheets: [],
      sheetNames: ['Sheet1'],
      ...overrides,
    };
  }

  it('applies size deltas BEFORE a sheet-structure invalidation (add_sheet + set_column_width batch)', () => {
    const cache = sheetCache('Sheet1');
    const caches = new Map([[0, cache]]);
    const sheetNames = { current: ['Sheet1'] };
    const invalidateAll = vi.fn((keepCells: boolean) => {
      invalidateSheetCaches(caches.values(), keepCells);
    });
    const bump = vi.fn();
    applyCellsUpdatedPayload(
      event({
        sheetNames: ['Sheet1', 'Inputs'],
        columnWidths: [{ sheetName: 'Sheet1', col: 3, width: 110 }],
        rowHeights: [{ sheetName: 'Sheet1', row: 2, height: 30 }],
      }),
      caches,
      sheetNames,
      { highest: 0 },
      invalidateAll,
      bump
    );
    // The membership change still drops ordinal-keyed cells...
    expect(invalidateAll).toHaveBeenCalledTimes(1);
    expect(invalidateAll).toHaveBeenCalledWith(false);
    expect(cache.cells.size).toBe(0);
    // ...but the same-batch sizes are already in the kept size maps, so the
    // resize shows without waiting for the refetch.
    expect(cache.colWidths.get(3)).toBe(110);
    expect(cache.rowHeights.get(2)).toBe(30);
    expect(sheetNames.current).toEqual(['Sheet1', 'Inputs']);
    // invalidateAll bumps on its own; no double render.
    expect(bump).not.toHaveBeenCalled();
  });

  it('applies size deltas before a refetch invalidation (size lists ride along)', () => {
    const cache = sheetCache('Sheet1');
    const caches = new Map([[0, cache]]);
    const invalidateAll = vi.fn();
    applyCellsUpdatedPayload(
      event({ refetch: true, columnWidths: [{ sheetName: 'Sheet1', col: 2, width: 82 }] }),
      caches,
      { current: ['Sheet1'] },
      { highest: 0 },
      invalidateAll,
      vi.fn()
    );
    expect(cache.colWidths.get(2)).toBe(82);
    expect(invalidateAll).toHaveBeenCalledTimes(1);
    expect(invalidateAll).toHaveBeenCalledWith(true);
  });

  it('stores tab colors and bumps a color-only event', () => {
    const colors = { current: null as Map<string, string | null> | null };
    const bump = vi.fn();
    applyCellsUpdatedPayload(
      event({
        sheetTabColors: [
          { sheetName: 'Sheet1', color: '#0000FF' },
          { sheetName: 'Inputs', color: null },
        ],
      }),
      new Map(),
      { current: ['Sheet1'] },
      { highest: 0 },
      vi.fn(),
      bump,
      colors
    );
    expect(colors.current).toEqual(
      new Map([
        ['Sheet1', '#0000FF'],
        ['Inputs', null],
      ])
    );
    expect(bump).toHaveBeenCalledTimes(1);
  });

  it('routes a delta addressed by a renamed sheet name (rename + resize batch)', () => {
    // Backend deltas carry post-batch names, so the pure-rename remap must
    // run before delta matching.
    const cache = sheetCache('Sheet1');
    const caches = new Map([[0, cache]]);
    applyCellsUpdatedPayload(
      event({
        sheetNames: ['Assumptions'],
        columnWidths: [{ sheetName: 'Assumptions', col: 1, width: 96 }],
      }),
      caches,
      { current: ['Sheet1'] },
      { highest: 0 },
      vi.fn(),
      vi.fn()
    );
    expect(cache.sheetName).toBe('Assumptions');
    expect(cache.colWidths.get(1)).toBe(96);
  });

  it('patches cell styles wholesale: st stored when present, dropped when absent', () => {
    const cache = sheetCache('Sheet1');
    cache.cells.set('2:2', { v: '202', t: 'n', st: { fc: '#0000FF', b: true } });
    const caches = new Map([[0, cache]]);
    const bump = vi.fn();
    applyCellsUpdatedPayload(
      event({
        sheets: [
          {
            sheetName: 'Sheet1',
            cells: [
              // Styled patch: st replaces whatever was cached.
              { r: 1, c: 1, v: 'Revenue', st: { fc: '#008000' } },
              // Patch WITHOUT st: the previous styles were cleared.
              { r: 2, c: 2, v: '202', t: 'n' },
            ],
          },
        ],
      }),
      caches,
      { current: ['Sheet1'] },
      { highest: 0 },
      vi.fn(),
      bump
    );
    expect(cache.cells.get('1:1')).toEqual({
      v: 'Revenue',
      f: undefined,
      t: undefined,
      st: { fc: '#008000' },
    });
    expect(cache.cells.get('2:2')?.st).toBeUndefined();
    expect(bump).toHaveBeenCalledTimes(1);
  });

  it('carries borders and alignment through st wholesale, like fc/b/bg', () => {
    const cache = sheetCache('Sheet1');
    // Cached with an outline edge + bold; the patch replaces st WHOLESALE,
    // so the border must not survive a patch that no longer carries it.
    cache.cells.set('2:2', {
      v: '202',
      t: 'n',
      st: { b: true, bd: { t: { s: 'thin', c: '#000000' } } },
    });
    const caches = new Map([[0, cache]]);
    applyCellsUpdatedPayload(
      event({
        sheets: [
          {
            sheetName: 'Sheet1',
            cells: [
              // Patch carrying bd + al: stored exactly as sent.
              {
                r: 1,
                c: 1,
                v: 'Revenue',
                st: { bd: { b: { s: 'thick', c: '#C00000' } }, al: { h: 'center', v: 'middle' } },
              },
              // Patch whose st dropped the border (kept bold): bd is gone.
              { r: 2, c: 2, v: '202', t: 'n', st: { b: true } },
            ],
          },
        ],
      }),
      caches,
      { current: ['Sheet1'] },
      { highest: 0 },
      vi.fn(),
      vi.fn()
    );
    expect(cache.cells.get('1:1')?.st).toEqual({
      bd: { b: { s: 'thick', c: '#C00000' } },
      al: { h: 'center', v: 'middle' },
    });
    expect(cache.cells.get('2:2')?.st).toEqual({ b: true });
  });

  it('keeps a border-only cell cached (empty content carrying st.bd)', () => {
    const cache = sheetCache('Sheet1');
    const caches = new Map([[0, cache]]);
    applyCellsUpdatedPayload(
      event({
        sheets: [
          {
            sheetName: 'Sheet1',
            cells: [{ r: 4, c: 4, v: '', st: { bd: { l: { s: 'medium', c: '#000000' } } } }],
          },
        ],
      }),
      caches,
      { current: ['Sheet1'] },
      { highest: 0 },
      vi.fn(),
      vi.fn()
    );
    // Same style-only contract as a fill: the outlined empty cell must stay
    // cached so its border renders.
    expect(cache.cells.get('4:4')?.st).toEqual({ bd: { l: { s: 'medium', c: '#000000' } } });
  });

  it('keeps a style-only cell cached and deletes only when content AND styles are empty', () => {
    const cache = sheetCache('Sheet1');
    const caches = new Map([[0, cache]]);
    applyCellsUpdatedPayload(
      event({
        sheets: [
          {
            sheetName: 'Sheet1',
            cells: [
              // Fill on an EMPTY cell (style-only): must stay cached so the
              // fill renders.
              { r: 3, c: 3, v: '', st: { bg: '#FFF2CC' } },
              // Cleared cell with no styles left: gone.
              { r: 1, c: 1, v: '' },
            ],
          },
        ],
      }),
      caches,
      { current: ['Sheet1'] },
      { highest: 0 },
      vi.fn(),
      vi.fn()
    );
    expect(cache.cells.get('3:3')).toEqual({
      v: '',
      f: undefined,
      t: undefined,
      st: { bg: '#FFF2CC' },
    });
    expect(cache.cells.has('1:1')).toBe(false);
  });

  it('drops deltas from a stale-sequence event', () => {
    const cache = sheetCache('Sheet1');
    const invalidateAll = vi.fn();
    applyCellsUpdatedPayload(
      event({ sequence: 1, columnWidths: [{ sheetName: 'Sheet1', col: 3, width: 110 }] }),
      new Map([[0, cache]]),
      { current: ['Sheet1'] },
      { highest: 2 },
      invalidateAll,
      vi.fn()
    );
    expect(cache.colWidths.size).toBe(0);
    expect(invalidateAll).not.toHaveBeenCalled();
  });
});

describe('coherent read revisions', () => {
  it('rejects a delayed read after a newer event and rejects missing stamps', () => {
    expect(gridReadRevisionDisposition({ snapshotId: 'new', ledgerSeq: 8 }, { snapshotId: 'old', ledgerSeq: 7 }, 8)).toBe('ignore');
    expect(gridReadRevisionDisposition(null, { snapshotId: 'only-half' }, 0)).toBe('ignore');
  });
  it('replaces old coordinate blocks instead of stamping them with a newer revision', () => {
    expect(gridReadRevisionDisposition({ snapshotId: 'before-row-insert', ledgerSeq: 7 }, { snapshotId: 'after-row-insert', ledgerSeq: 8 }, 7)).toBe('replace');
    expect(gridReadRevisionDisposition({ snapshotId: 'same-snapshot', ledgerSeq: 7 }, { snapshotId: 'same-snapshot', ledgerSeq: 8 }, 7)).toBe('replace');
  });
  it('merges only reads that belong to one state, including historical restored projections', () => {
    expect(gridReadRevisionDisposition({ snapshotId: 'same', ledgerSeq: 7 }, { snapshotId: 'same', ledgerSeq: 7 }, 7)).toBe('merge');
    expect(gridReadRevisionDisposition(null, { snapshotId: 'restored', ledgerSeq: 3 }, 0)).toBe('merge');
  });
});

describe('historical restore event', () => {
  it('replaces sheet identities and rewinds only an explicit restore transition', () => {
    const names = { current: ['Old', 'Removed'] as string[] | null };
    const gate = { highest: 12 };
    const invalidate = vi.fn();
    applyCellsUpdatedPayload({ modelId: 'm', actor: 'agent', sequence: 3, snapshotId: 'historic', revisionReset: true, refetch: true, sheets: [], sheetNames: ['Original'] }, new Map(), names, gate, invalidate, vi.fn());
    expect(names.current).toEqual(['Original']);
    expect(gate.highest).toBe(3);
    expect(invalidate).toHaveBeenCalledWith(false);
  });
  it('does not let a delayed ordinary refetch replace current sheet identities', () => {
    const names = { current: ['Current'] as string[] | null };
    const gate = { highest: 12 };
    applyCellsUpdatedPayload({ modelId: 'm', actor: 'user', sequence: 3, snapshotId: 'old', refetch: true, sheets: [], sheetNames: ['Old'] }, new Map(), names, gate, vi.fn(), vi.fn());
    expect(names.current).toEqual(['Current']);
    expect(gate.highest).toBe(12);
  });
});
