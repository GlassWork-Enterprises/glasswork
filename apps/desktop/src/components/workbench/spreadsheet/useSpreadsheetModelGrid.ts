import type { SpreadsheetCellStyle, SpreadsheetCellsUpdatedEvent, SpreadsheetGridCellSource, SpreadsheetSheetFreezePanes } from '@/lib/ipc/spreadsheet';
/** Virtualized spreadsheet model synchronization owned by Workbench. */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  openSpreadsheetWorkbook,
  SPREADSHEET_CELLS_UPDATED_EVENT,
} from '@/lib/spreadsheetWorkbook';
import { parseCellRef, spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import { formatSpreadsheetDisplayValue } from '@/lib/spreadsheetNumberFormat';
import { showWorkbookDateSystemRefusal } from '@/lib/toast';
import { recordToPaint, type PendingLatency } from '@/lib/latency';

export function reportSpreadsheetWarmFailure(error: unknown): void {
  if (!showWorkbookDateSystemRefusal(error)) console.warn('spreadsheet session warm failed', error);
}


/** Tauri event emitted once per apply/undo/redo batch (glass_sheet/events.rs). */
export { SPREADSHEET_CELLS_UPDATED_EVENT };

/** Per-fetch window size. Must stay within the backend clamp (512x128). */
const BLOCK_ROWS = 256;
const BLOCK_COLS = 64;
/**
 * Cap on cached windows per sheet. Reaching it (roughly 4M cell slots of
 * scroll history) resets the cache; the visible window refetches on the
 * next render, so the reset self-heals.
 */
const MAX_CACHED_BLOCKS = 64;
/** Long background stays revalidate even when no request was visibly pending. */
const RESUME_REVALIDATE_AFTER_MS = 30_000;

export interface ModelGridCell {
  /**
   * Display value; never empty for a cached occupied cell — except a
   * style-only cell (empty content carrying `st`), which stays cached so
   * its fill/border/format renders.
   */
  v: string;
  f?: string;
  nf?: string;
  /**
   * Value type from the backend ("n" number, "b" bool, "e" error, "s" text).
   * Authoritative for styling — a TEXT cell displaying "10%" must not style
   * as a numeric input. Absent on legacy rows with unknowable types.
   */
  t?: 'n' | 'b' | 'e' | 's';
  /**
   * Explicit cell styles from `set_cell_styles` ops. Both fetch_range and
   * cells_updated carry it only when set; patches replace it wholesale
   * (absent on an updated cell = no styles remain).
   */
  st?: SpreadsheetCellStyle;
  /** Exact source citation attached to this cell, if any. */
  src?: SpreadsheetGridCellSource;
  /**
   * User-input form of the STORED value ("5.3" when `v` rounds to "5").
   * Editing surfaces read this; `v` is display-only.
   */
  raw?: string;
  /** Provisional user edit waiting for its durable ledger event. */
  pending?: boolean;
}

export interface ModelSheetCache {
  /** Backend sheet name from the last fetch; used to match live-update payloads. */
  sheetName: string | null;
  /** Sparse occupied cells keyed `row:col` (both 1-based). */
  cells: Map<string, ModelGridCell>;
  /**
   * Custom column widths in px, keyed by 1-based column. Every fetch_range
   * response carries the sheet's complete list and replaces this map; the
   * cells_updated event patches it with deltas (null width = delete).
   */
  colWidths: Map<number, number>;
  /** Custom row heights in px, keyed by 1-based row. Same contract as `colWidths`. */
  rowHeights: Map<number, number>;
  /** Loaded window keys `blockRow:blockCol`. In a loaded block, absent = empty. */
  loadedBlocks: Set<string>;
  /** Windows with a fetch in flight. */
  pending: Set<string>;
  /**
   * Windows whose fetch errored. Skipped until the next invalidation so a
   * persistent backend error cannot retry in a hot loop.
   */
  failed: Set<string>;
  totalRows: number;
  totalCols: number;
}

/** Inclusive, 1-based model window; the same coordinates ensureWindow accepts. */
export interface GridWindowRect {
  rowStart: number;
  rowEnd: number;
  colStart: number;
  colEnd: number;
}

/** Visit only block keys overlapping an inclusive sheet window. */
function forEachWindowBlock(rect: GridWindowRect, visit: (row: number, col: number, key: string) => void): void {
  if (rect.rowStart > rect.rowEnd || rect.colStart > rect.colEnd) return;
  const firstRow = Math.max(0, Math.floor((rect.rowStart - 1) / BLOCK_ROWS));
  const lastRow = Math.max(0, Math.floor((rect.rowEnd - 1) / BLOCK_ROWS));
  const firstCol = Math.max(0, Math.floor((rect.colStart - 1) / BLOCK_COLS));
  const lastCol = Math.max(0, Math.floor((rect.colEnd - 1) / BLOCK_COLS));
  for (let row = firstRow; row <= lastRow; row += 1) {
    for (let col = firstCol; col <= lastCol; col += 1) visit(row, col, `${row}:${col}`);
  }
}

/** Failed block coordinates overlapping a union of windows, once per block. */
export function failedBlocksInWindows(
  failed: ReadonlySet<string>,
  rects: readonly GridWindowRect[]
): Array<{ row: number; col: number; key: string }> {
  const matches = new Map<string, { row: number; col: number; key: string }>();
  for (const rect of rects) {
    forEachWindowBlock(rect, (row, col, key) => {
      if (failed.has(key)) matches.set(key, { row, col, key });
    });
  }
  return [...matches.values()];
}

export type SheetFreezePanes = Pick<SpreadsheetSheetFreezePanes, 'rows' | 'columns'>;

function freezePanesBySheet(panes: SpreadsheetSheetFreezePanes[]): Map<string, SheetFreezePanes> {
  return new Map(panes.map(({ sheetName, rows, columns }) => [sheetName, { rows, columns }]));
}

export interface SpreadsheetModelGrid {
  /** Revision of the coherent cached view; null while it needs a fresh read. */
  revision: { snapshotId: string; ledgerSeq: number } | null;
  refresh: () => void;
  /** True when the session has a linked spreadsheet model id. */
  active: boolean;
  /** Bumps whenever cached data changes so consumers re-render. */
  version: number;
  /** Engine sheet name for the active sheet index (null before first fetch). */
  sheetName: string | null;
  /**
   * Canonical sheet order from the last cells_updated event — authoritative
   * after agent add/rename/delete-sheet ops. Null until the first event; the
   * caller falls back to its import snapshot.
   */
  sheetNames: string[] | null;
  /** Current sheet-tab colors from the authoritative model event. */
  sheetTabColors: ReadonlyMap<string, string | null> | null;
  /** Current frozen panes by sheet name, null before the first fetch. */
  sheetFreezePanes: ReadonlyMap<string, SheetFreezePanes> | null;
  /** Occupied extents of the active sheet (1-based, grow-only within a session). */
  totalRows: number;
  totalCols: number;
  /**
   * Resolved 0-based ordinal of the active sheet — live sheet list when one
   * has arrived, else the import-snapshot fallback. Backend grid commands
   * (fetch_range, data_edge) address sheets by this ordinal.
   */
  sheetIndex: number;
  /** Formulas in the active sheet's loaded windows when the inspector is open. */
  formulaCells: Array<{ cell: string; formula: string }>;
  /** Cached cell at a 1-based row/column pair, matching the backend contract. */
  cellAt: (row: number, col: number) => ModelGridCell | undefined;
  /**
   * Cached cell at an A1 reference. This is the only boundary that converts
   * the frontend A1 parser's zero-based column to the model cache's one-based
   * key, so consumers must not reproduce that conversion themselves.
   */
  cellAtA1: (cellRef: string) => ModelGridCell | undefined;
  /**
   * Custom width in px for a 1-based column, undefined for the default.
   * From the model's column_widths projection via fetch_range/events.
   */
  columnWidth: (col: number) => number | undefined;
  /**
   * Custom height in px for a 1-based row, undefined for the default.
   * From the model's row_heights projection via fetch_range/events.
   */
  rowHeight: (row: number) => number | undefined;
  /**
   * Content signature of the ACTIVE sheet's custom column widths (sorted
   * `col:px` pairs). Feeds the virtualizer re-measure signature: it changes
   * exactly when a width actually changed, unlike `version`, which bumps on
   * every batch and dropped the measurement cache per keystroke.
   */
  columnWidthsSignature: string;
  /** Row-heights counterpart of `columnWidthsSignature`. */
  rowHeightsSignature: string;
  /**
   * Display-value character count of the widest CACHED cell in a 1-based
   * column (0 when none cached). Feeds double-click autofit — an
   * approximation over the window cache, not the whole sheet.
   */
  columnContentMaxChars: (col: number) => number;
  /** Whether the active sheet has a failed block intersecting this window. */
  hasFailedWindow: (rect: GridWindowRect) => boolean;
  /** Explicit user retry of failed blocks intersecting these windows, deduped. */
  retryFailedWindows: (rects: readonly GridWindowRect[]) => void;
  /** Ensure the 1-based inclusive window is cached; block-aligned and deduped. */
  ensureWindow: (rowStart: number, rowEnd: number, colStart: number, colEnd: number) => void;
  /**
   * Load the 1-based inclusive rect and resolve true only when EVERY block in
   * it is cached (previously failed blocks are retried once). Callers that
   * snapshot cells (copy/cut) MUST await this — `cellAt` returns undefined
   * for unloaded blocks, which would silently read as blanks. Resolves false
   * when a block fetch fails or the rect exceeds the load cap.
   */
  loadRect: (rowStart: number, rowEnd: number, colStart: number, colEnd: number) => Promise<boolean>;
  /** Optimistically patch one cached cell. The returned rollback is guarded
   *  by object identity so it cannot overwrite a newer ledger event/edit. */
  optimisticCellUpdate: (
    row: number,
    col: number,
    cell: ModelGridCell
  ) => { rollback: () => void; settle: () => void };
  /**
   * Apply the canonical structural state returned by an apply command.
   * Tauri events remain the rich cell-patch path; this direct response path
   * makes sheet membership/order reliable even if an event is delayed.
   */
  applyAuthoritativeSheetState: (
    sheetNames: string[],
    sheetTabColors: Array<{ sheetName: string; color: string | null }>,
    sequence: number,
    sheetFreezePanes?: SpreadsheetSheetFreezePanes[]
  ) => void;
}

function emptySheetCache(): ModelSheetCache {
  return {
    sheetName: null,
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

/**
 * Windowed cell cache for a linked spreadsheet model. Serves the virtualized
 * grid from `spreadsheet_grid_fetch_range` windows and patches those windows
 * in place from `spreadsheet_model:cells_updated` events (agent and user
 * edits arrive the same way). A `refetch: true` event invalidates everything
 * and the visible window refetches.
 */
export function useSpreadsheetModelGrid(
  modelId: string | null,
  activeSheetName: string | null,
  /** Ordinal from the import snapshot; used until the first event arrives. */
  fallbackSheetIndex: number,
  collectFormulas: boolean
): SpreadsheetModelGrid {
  const workbook = useMemo(
    () => (modelId ? openSpreadsheetWorkbook(modelId) : null),
    [modelId]
  );
  const [version, setVersion] = useState(0);
  const cachesRef = useRef<Map<number, ModelSheetCache>>(new Map());
  const modelRef = useRef(modelId);
  /** Incremented on invalidation; in-flight fetches from older epochs are discarded. */
  const epochRef = useRef(0);
  /** Canonical sheet order from the last event (caches are keyed by ordinal). */
  const sheetNamesRef = useRef<string[] | null>(null);
  const sheetTabColorsRef = useRef<Map<string, string | null> | null>(null);
  const sheetFreezePanesRef = useRef<Map<string, SheetFreezePanes> | null>(null);
  /** In-flight block fetches keyed `sheet:blockRow:blockCol`, awaitable by loadRect. */
  const inflightRef = useRef<Map<string, Promise<void>>>(new Map());
  /** Highest applied cells_updated ledger sequence (see `admitEventSequence`). */
  const sequenceGateRef = useRef<EventSequenceGate>({ highest: 0 });
  const revisionRef = useRef<{ snapshotId: string; ledgerSeq: number } | null>(null);
  /** The model's open, until its first window is in the cache: `undefined`
   *  before the first render, which opens the model it mounts with. */
  const openingRef = useRef<PendingLatency | null | undefined>(undefined);
  const beginOpen = (): PendingLatency | null => (modelId
    ? { interaction: 'open', started: performance.now(), stages: {} }
    : null);
  if (openingRef.current === undefined) openingRef.current = beginOpen();

  // Reset the cache when the linked model changes (render-time derived reset).
  if (modelRef.current !== modelId) {
    modelRef.current = modelId;
    openingRef.current = beginOpen();
    cachesRef.current = new Map();
    sheetNamesRef.current = null;
    sheetTabColorsRef.current = null;
    sheetFreezePanesRef.current = null;
    epochRef.current += 1;
    inflightRef.current.clear();
    sequenceGateRef.current = { highest: 0 };
    revisionRef.current = null;
  }

  // Resolve the active ordinal from the live sheet list when we have one, so
  // agent add/delete-sheet ops can never leave a stale ordinal in play. A
  // deleted active sheet falls back to ordinal 0.
  let sheetIndex = fallbackSheetIndex;
  const liveNames = sheetNamesRef.current;
  if (liveNames) {
    const liveIndex = activeSheetName ? liveNames.indexOf(activeSheetName) : -1;
    sheetIndex = liveIndex >= 0 ? liveIndex : 0;
  }

  const bump = useCallback(() => setVersion((value) => value + 1), []);

  const cacheFor = useCallback((index: number): ModelSheetCache => {
    let cache = cachesRef.current.get(index);
    if (!cache) {
      cache = emptySheetCache();
      cachesRef.current.set(index, cache);
    }
    return cache;
  }, []);

  const invalidateAll = useCallback(
    (keepCells: boolean) => {
      epochRef.current += 1;
      inflightRef.current.clear();
      invalidateSheetCaches(cachesRef.current.values(), keepCells);
      bump();
    },
    [bump]
  );

  const fetchBlock = useCallback(
    async (id: string, index: number, blockRow: number, blockCol: number) => {
      const key = `${blockRow}:${blockCol}`;
      const cache = cacheFor(index);
      const epoch = epochRef.current;
      try {
        if (!workbook || workbook.id !== id) return;
        const range = await workbook.fetchRange({
          sheetIndex: index,
          rowStart: blockRow * BLOCK_ROWS + 1,
          rowEnd: (blockRow + 1) * BLOCK_ROWS,
          colStart: blockCol * BLOCK_COLS + 1,
          colEnd: (blockCol + 1) * BLOCK_COLS,
        });
        if (modelRef.current !== id || epochRef.current !== epoch) return;
        if (typeof range.ledgerSeq !== 'number' || !range.snapshotId) {
          throw new Error('The workbook read returned no complete revision. Refresh with a matching app build before editing.');
        }
        const disposition = gridReadRevisionDisposition(revisionRef.current, range, sequenceGateRef.current.highest);
        if (disposition === 'ignore') return;
        // A delayed read must not overwrite a newer event/read. A read from
        // another revision replaces the view, never mixes old coordinate
        // blocks with a newer stamp that would authorize stale edits.
        if (disposition === 'replace') {
          invalidateAll(false);
        }
        revisionRef.current = { snapshotId: range.snapshotId, ledgerSeq: range.ledgerSeq };
        sequenceGateRef.current.highest = range.ledgerSeq;
        if (cache.loadedBlocks.size >= MAX_CACHED_BLOCKS) {
          cache.cells.clear();
          cache.loadedBlocks.clear();
        }
        for (let row = range.rowStart; row <= range.rowEnd; row += 1) {
          for (let col = range.colStart; col <= range.colEnd; col += 1) {
            cache.cells.delete(`${row}:${col}`);
          }
        }
        for (const cell of range.cells) {
          cache.cells.set(`${cell.r}:${cell.c}`, {
            v: formatSpreadsheetDisplayValue(cell.v, cell.nf, cell.raw),
            f: cell.f,
            nf: cell.nf,
            t: cell.t,
            st: cell.st,
            src: cell.src,
            raw: cell.raw,
          });
        }
        // Every response carries the sheet's COMPLETE width and height
        // lists; replace both.
        cache.colWidths = new Map((range.colWidths ?? []).map((width) => [width.c, width.w]));
        cache.rowHeights = new Map((range.rowHeights ?? []).map((height) => [height.r, height.h]));
        cache.sheetName = range.sheetName;
        const nextTabColors = new Map(
          range.sheetTabColors.map(({ sheetName, color }) => [sheetName, color])
        );
        const canonicalStructureChanged =
          (sheetNamesRef.current
            ? !sameSheetList(sheetNamesRef.current, range.sheetNames)
            : cachedSheetOrdinalsDisagree(cachesRef.current, range.sheetNames))
          || (sheetTabColorsRef.current !== null
            && !sameSheetTabColors(sheetTabColorsRef.current, nextTabColors));
        sheetNamesRef.current = range.sheetNames;
        sheetTabColorsRef.current = nextTabColors;
        sheetFreezePanesRef.current = freezePanesBySheet(range.sheetFreezePanes);
        cache.totalRows = Math.max(cache.totalRows, range.totalRows);
        cache.totalCols = Math.max(cache.totalCols, range.totalCols);
        cache.loadedBlocks.add(key);
        if (canonicalStructureChanged) {
          // The imported session snapshot can lag the ledger (for example,
          // an earlier add-sheet succeeded but its UI event was lost).
          // The viewport response is canonical and makes such sheets
          // visible before the user can attempt another insert.
          invalidateAll(false);
          return;
        }
        const opening = openingRef.current;
        if (opening) {
          openingRef.current = null;
          recordToPaint('sheet', opening);
        }
      } catch (error) {
        // Same epoch guard as the success path: a pre-invalidation fetch
        // failing late must not poison the new epoch's failed set (which
        // would permanently block that block's refetch) or evict cells it
        // no longer owns.
        settleBlockFetchFailure(
          cache,
          blockRow,
          blockCol,
          modelRef.current === id && epochRef.current === epoch
        );
        console.warn('spreadsheet grid window fetch failed', error);
      } finally {
        // Invalidation can start a replacement request for the same key
        // before this older request settles. It must not clear its marker.
        if (modelRef.current === id && epochRef.current === epoch) {
          cache.pending.delete(key);
          bump();
        }
      }
    },
    [bump, cacheFor, invalidateAll, workbook]
  );

  const startBlock = useCallback(
    (id: string, index: number, blockRow: number, blockCol: number) => {
      const key = `${blockRow}:${blockCol}`;
      const inflightKey = `${index}:${key}`;
      const cache = cacheFor(index);
      if (cache.pending.has(key) || inflightRef.current.has(inflightKey)) return;
      cache.pending.add(key);
      const fetching = fetchBlock(id, index, blockRow, blockCol).finally(() => {
        if (inflightRef.current.get(inflightKey) === fetching) {
          inflightRef.current.delete(inflightKey);
        }
      });
      inflightRef.current.set(inflightKey, fetching);
    },
    [cacheFor, fetchBlock]
  );

  const hasFailedWindow = useCallback(
    (rect: GridWindowRect) => {
      if (!modelId) return false;
      const failed = cachesRef.current.get(sheetIndex)?.failed;
      if (!failed?.size) return false;
      return failedBlocksInWindows(failed, [rect]).length > 0;
    },
    [modelId, sheetIndex]
  );

  const retryFailedWindows = useCallback(
    (rects: readonly GridWindowRect[]) => {
      if (!modelId) return;
      const cache = cacheFor(sheetIndex);
      const failed = failedBlocksInWindows(cache.failed, rects);
      for (const { row, col, key } of failed) {
        if (cache.pending.has(key)) continue;
        cache.failed.delete(key);
        startBlock(modelId, sheetIndex, row, col);
      }
      if (failed.length > 0) bump();
    },
    [bump, cacheFor, modelId, sheetIndex, startBlock]
  );

  const ensureWindow = useCallback(
    (rowStart: number, rowEnd: number, colStart: number, colEnd: number) => {
      if (!modelId) return;
      const cache = cacheFor(sheetIndex);
      forEachWindowBlock({ rowStart, rowEnd, colStart, colEnd }, (blockRow, blockCol, key) => {
        if (cache.loadedBlocks.has(key) || cache.pending.has(key) || cache.failed.has(key)) return;
        startBlock(modelId, sheetIndex, blockRow, blockCol);
      });
    },
    [cacheFor, modelId, sheetIndex, startBlock]
  );

  const loadRect = useCallback(
    async (rowStart: number, rowEnd: number, colStart: number, colEnd: number): Promise<boolean> => {
      if (!modelId) return false;
      const cache = cacheFor(sheetIndex);
      const firstBlockRow = Math.max(0, Math.floor((rowStart - 1) / BLOCK_ROWS));
      const lastBlockRow = Math.max(0, Math.floor((rowEnd - 1) / BLOCK_ROWS));
      const firstBlockCol = Math.max(0, Math.floor((colStart - 1) / BLOCK_COLS));
      const lastBlockCol = Math.max(0, Math.floor((colEnd - 1) / BLOCK_COLS));
      const blockCount = (lastBlockRow - firstBlockRow + 1) * (lastBlockCol - firstBlockCol + 1);
      // ~32 blocks = half a million cell slots; a bigger snapshot is a
      // caller bug, and silently partial data is worse than refusing.
      if (blockCount > 32) return false;
      const waits: Array<Promise<void>> = [];
      const keys: string[] = [];
      for (let blockRow = firstBlockRow; blockRow <= lastBlockRow; blockRow += 1) {
        for (let blockCol = firstBlockCol; blockCol <= lastBlockCol; blockCol += 1) {
          const key = `${blockRow}:${blockCol}`;
          keys.push(key);
          if (cache.loadedBlocks.has(key)) continue;
          const inflightKey = `${sheetIndex}:${key}`;
          let inflight = inflightRef.current.get(inflightKey);
          if (!inflight) {
            // Retry previously failed blocks: this load is user-initiated.
            cache.failed.delete(key);
            startBlock(modelId, sheetIndex, blockRow, blockCol);
            inflight = inflightRef.current.get(inflightKey);
          }
          if (inflight) waits.push(inflight);
        }
      }
      await Promise.all(waits);
      return keys.every((key) => cache.loadedBlocks.has(key));
    },
    [cacheFor, modelId, sheetIndex, startBlock]
  );

  useEffect(() => {
    if (!modelId) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void workbook?.onCellsUpdated((payload) => {
      const before = sequenceGateRef.current.highest;
      const epoch = epochRef.current;
      applyCellsUpdatedPayload(
        payload,
        cachesRef.current,
        sheetNamesRef,
        sequenceGateRef.current,
        invalidateAll,
        bump,
        sheetTabColorsRef
      );
      if (payload.sequence > before && payload.sheetFreezePanes) {
        sheetFreezePanesRef.current = freezePanesBySheet(payload.sheetFreezePanes);
      }
      if (epochRef.current !== epoch) {
        // Restore can serve an older ledger sequence. The invalidation epoch
        // discards prior in-flight reads; the next actual read establishes
        // the restored watermark instead of being rejected forever.
        revisionRef.current = null;
        sequenceGateRef.current.highest = 0;
      } else if (payload.sequence > before) {
        if (!revisionRef.current || payload.sequence !== before + 1 || !payload.snapshotId) {
          revisionRef.current = null;
          sequenceGateRef.current.highest = 0;
          invalidateAll(false);
        } else {
          // A complete contiguous delta updates every cached block. Gaps,
          // structural/refetch batches and unknown stamps require a read.
          revisionRef.current = { snapshotId: payload.snapshotId, ledgerSeq: payload.sequence };
        }
      }
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [bump, invalidateAll, modelId, workbook]);

  // Windows may suspend in-flight IPC while the app is backgrounded. A
  // failed block is intentionally not retried during ordinary rendering,
  // but that policy must not turn a transient suspend into a permanently
  // blank sheet. Recover only after a real focus/visibility round-trip and
  // only when work was interrupted; cached cells remain visible until the
  // replacement windows arrive.
  useEffect(() => {
    if (!modelId) return;
    let backgroundedAt: number | null = null;
    const noteBackgrounded = () => {
      backgroundedAt ??= Date.now();
    };
    const recover = () => {
      if (backgroundedAt === null || document.visibilityState === 'hidden') return;
      const backgroundedForMs = Date.now() - backgroundedAt;
      backgroundedAt = null;
      if (
        !spreadsheetCachesNeedResumeRecovery(
          cachesRef.current.values(),
          backgroundedForMs
        )
      ) return;
      inflightRef.current.clear();
      invalidateAll(true);
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === 'hidden') noteBackgrounded();
      else recover();
    };
    window.addEventListener('blur', noteBackgrounded);
    window.addEventListener('focus', recover);
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => {
      window.removeEventListener('blur', noteBackgrounded);
      window.removeEventListener('focus', recover);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, [invalidateAll, modelId]);

  // Warm backend calculation state once per bound model. Bounded models
  // hydrate/evaluate and reconcile stale projections; large models stay cold
  // but prepare the compact dependency proof used by projection-backed edits.
  // Fire-and-forget — packed range fetches work regardless.
  useEffect(() => {
    if (!modelId) return;
    let active = true;
    void workbook?.warm().catch((error) => {
      if (active) reportSpreadsheetWarmFailure(error);
    });
    return () => { active = false; };
  }, [modelId, workbook]);

  const cellAt = useCallback(
    (row: number, col: number) => cachesRef.current.get(sheetIndex)?.cells.get(`${row}:${col}`),
    [sheetIndex]
  );

  const cellAtA1 = useCallback(
    (cellRef: string) => cachedCellAtA1(cachesRef.current.get(sheetIndex)?.cells, cellRef),
    [sheetIndex]
  );

  const columnWidth = useCallback(
    (col: number) => cachesRef.current.get(sheetIndex)?.colWidths.get(col),
    [sheetIndex]
  );

  const rowHeight = useCallback(
    (row: number) => cachesRef.current.get(sheetIndex)?.rowHeights.get(row),
    [sheetIndex]
  );

  const optimisticCellUpdate = useCallback(
    (row: number, col: number, cell: ModelGridCell) => {
      const cache = cacheFor(sheetIndex);
      const key = `${row}:${col}`;
      const previous = cache.cells.get(key);
      cache.cells.set(key, cell);
      cache.totalRows = Math.max(cache.totalRows, row);
      cache.totalCols = Math.max(cache.totalCols, col);
      bump();
      return {
        rollback: () => {
          // An event or a later edit already replaced the provisional object.
          if (cache.cells.get(key) !== cell) return;
          if (previous) cache.cells.set(key, previous);
          else cache.cells.delete(key);
          bump();
        },
        settle: () => {
          // The native event normally wins this race. The fallback prevents
          // a permanently-pending marker if event delivery is delayed or a
          // test transport intentionally omits it.
          if (cache.cells.get(key) !== cell) return;
          cache.cells.set(key, { ...cell, pending: undefined });
          bump();
        },
      };
    },
    [bump, cacheFor, sheetIndex]
  );

  const applyAuthoritativeSheetState = useCallback(
    (
      nextNames: string[],
      nextColors: Array<{ sheetName: string; color: string | null }>,
      sequence: number,
      nextFreezePanes?: SpreadsheetSheetFreezePanes[]
    ) => {
      const admitted = applySheetState(
        nextNames,
        nextColors,
        sequence,
        cachesRef.current,
        sheetNamesRef,
        sheetTabColorsRef,
        sequenceGateRef.current,
        invalidateAll,
        bump
      );
      if (admitted && nextFreezePanes) {
        sheetFreezePanesRef.current = freezePanesBySheet(nextFreezePanes);
        bump();
      }
    },
    [bump, invalidateAll]
  );

  // Widest cached display value in the column, by character count. Iterates
  // the sparse cache (occupied cells only) — fine for a double-click.
  const columnContentMaxChars = useCallback(
    (col: number) => {
      const cells = cachesRef.current.get(sheetIndex)?.cells;
      if (!cells) return 0;
      const suffix = `:${col}`;
      let widest = 0;
      for (const [key, cell] of cells) {
        if (key.endsWith(suffix)) widest = Math.max(widest, cell.v.length);
      }
      return widest;
    },
    [sheetIndex]
  );

  const cache = cachesRef.current.get(sheetIndex);
  const formulaCells = useMemo(() => {
    // The cache is intentionally mutable; its revision is the invalidation
    // signal for this derived list even though formulas are read through the
    // stable ref below.
    void version;
    if (!collectFormulas || !modelId) return [];
    const cells = cachesRef.current.get(sheetIndex)?.cells;
    if (!cells) return [];
    const formulas: Array<{ cell: string; formula: string }> = [];
    for (const [position, cell] of cells) {
      if (!cell.f) continue;
      const [row, col] = position.split(':').map(Number);
      if (!Number.isInteger(row) || !Number.isInteger(col) || row < 1 || col < 1) continue;
      formulas.push({ cell: `${spreadsheetColumnLabel(col - 1)}${row}`, formula: cell.f });
    }
    formulas.sort((left, right) => left.cell.localeCompare(right.cell));
    return formulas;
  }, [collectFormulas, modelId, sheetIndex, version]);
  return {
    revision: revisionRef.current,
    refresh: () => { revisionRef.current = null; invalidateAll(true); },
    active: Boolean(modelId),
    version,
    sheetName: cache?.sheetName ?? null,
    sheetNames: sheetNamesRef.current,
    sheetTabColors: sheetTabColorsRef.current,
    sheetFreezePanes: sheetFreezePanesRef.current,
    totalRows: cache?.totalRows ?? 0,
    totalCols: cache?.totalCols ?? 0,
    sheetIndex,
    formulaCells,
    cellAt,
    cellAtA1,
    columnWidth,
    rowHeight,
    columnWidthsSignature: axisSizesSignature(cache?.colWidths),
    rowHeightsSignature: axisSizesSignature(cache?.rowHeights),
    columnContentMaxChars,
    ensureWindow,
    hasFailedWindow,
    retryFailedWindows,
    loadRect,
    optimisticCellUpdate,
    applyAuthoritativeSheetState,
  };
}

/** A1 adapter for the model cache's deliberately 1-based storage keys. */
export function cachedCellAtA1(
  cells: ReadonlyMap<string, ModelGridCell> | undefined,
  cellRef: string
): ModelGridCell | undefined {
  const parsed = parseCellRef(cellRef);
  return parsed ? cells?.get(`${parsed.row}:${parsed.column + 1}`) : undefined;
}

/**
 * Reconcile the small structural state shared by apply responses and
 * cells_updated events. Caches are ordinal-keyed, so membership/reordering
 * invalidates them; a pure rename can retain the corresponding cache.
 */
export function applySheetState(
  nextNames: string[],
  nextColors: Array<{ sheetName: string; color: string | null }>,
  sequence: number,
  caches: Map<number, ModelSheetCache>,
  sheetNames: { current: string[] | null },
  sheetTabColors: { current: Map<string, string | null> | null },
  gate: EventSequenceGate,
  invalidateAll: (keepCells: boolean) => void,
  bump: () => void
): boolean {
  if (!admitEventSequence(gate, sequence)) return false;
  const previousNames = sheetNames.current;
  const namesChanged = !previousNames || !sameSheetList(previousNames, nextNames);
  let structureChanged =
    previousNames === null && cachedSheetOrdinalsDisagree(caches, nextNames);
  sheetNames.current = nextNames;
  if (previousNames && !sameSheetList(previousNames, nextNames)) {
    const renamedAt = singleRenameIndex(previousNames, nextNames);
    if (renamedAt === null) {
      structureChanged = true;
    } else {
      const cache = caches.get(renamedAt);
      if (cache) cache.sheetName = nextNames[renamedAt];
    }
  }
  const nextColorMap = new Map(nextColors.map(({ sheetName, color }) => [sheetName, color]));
  const colorsChanged = !sameSheetTabColors(sheetTabColors.current, nextColorMap);
  sheetTabColors.current = nextColorMap;
  if (structureChanged) {
    invalidateAll(false);
  } else if (namesChanged || colorsChanged) {
    bump();
  }
  return true;
}

/**
 * Cache surgery for one `cells_updated` event (testable shape): sequence
 * gating, sheet-list bookkeeping, size deltas, invalidation, cell patches.
 * `invalidateAll` bumps on its own; `bump` fires only for in-place patches.
 */
export function applyCellsUpdatedPayload(
  payload: SpreadsheetCellsUpdatedEvent,
  caches: Map<number, ModelSheetCache>,
  sheetNames: { current: string[] | null },
  gate: EventSequenceGate,
  invalidateAll: (keepCells: boolean) => void,
  bump: () => void,
  sheetTabColors?: { current: Map<string, string | null> | null }
): void {
  if (payload.revisionReset) {
    gate.highest = 0;
    invalidateAll(false);
  }
  // Ledger sequences are monotonic per model (undo/redo append new
  // events), so a lower-sequence event arriving late — a hydration
  // reconcile drained by a concurrent session warm and emitted after a
  // newer batch — must not patch hydration-era values over fresher
  // cells. Refetch still applies regardless of arrival order:
  // invalidation converges on current backend state.
  if (!admitEventSequence(gate, payload.sequence)) {
    if (payload.refetch) invalidateAll(true);
    return;
  }
  // Caches are keyed by sheet ORDINAL (matching fetch_range's positional
  // resolution), so any membership/order change makes cached blocks lie
  // about which sheet they belong to — invalidate everything (deferred
  // below the size-delta loops). A pure rename (same length, exactly one
  // position changed) keeps ordinals stable: remap that cache's name so
  // live patches keep landing.
  const previousNames = sheetNames.current;
  const nextNames = payload.sheetNames ?? null;
  let structureChanged = false;
  let changed = false;
  if (nextNames) {
    sheetNames.current = nextNames;
    if (previousNames === null && cachedSheetOrdinalsDisagree(caches, nextNames)) {
      structureChanged = true;
    }
    if (previousNames && !sameSheetList(previousNames, nextNames)) {
      const renamedAt = singleRenameIndex(previousNames, nextNames);
      if (renamedAt === null) {
        structureChanged = true;
      } else {
        const cache = caches.get(renamedAt);
        if (cache) cache.sheetName = nextNames[renamedAt];
      }
    }
  }
  if (payload.sheetTabColors && sheetTabColors) {
    sheetTabColors.current = new Map(
      payload.sheetTabColors.map(({ sheetName, color }) => [sheetName, color])
    );
    changed = true;
  }
  // Width and height deltas apply BEFORE both invalidation early-returns:
  // they ride along on refetch AND sheet-structure batches (the cell list
  // is elided, the size lists are not), and invalidation keeps the size
  // maps — so a batch pairing add_sheet with set_column_width must land
  // its width here or the resize stays invisible until the refetch.
  // Deltas match caches by the sheet NAME each cache last fetched, so an
  // ordinal shift cannot misroute them.
  for (const width of payload.columnWidths ?? []) {
    for (const cache of caches.values()) {
      if (cache.sheetName !== width.sheetName) continue;
      changed = true;
      applySizeDelta(cache.colWidths, width.col, width.width);
    }
  }
  for (const height of payload.rowHeights ?? []) {
    for (const cache of caches.values()) {
      if (cache.sheetName !== height.sheetName) continue;
      changed = true;
      applySizeDelta(cache.rowHeights, height.row, height.height);
    }
  }
  if (structureChanged) {
    // Membership/order changed: cached cells are keyed by sheet ordinal
    // and could belong to a different sheet now — drop them.
    invalidateAll(false);
    return;
  }
  if (payload.refetch) {
    // Same sheets, too many cells to list: keep the cached content
    // rendering (blanking the grid reads as data loss) while every
    // block refetches; each response replaces its range wholesale.
    invalidateAll(true);
    return;
  }
  for (const sheet of payload.sheets) {
    for (const cache of caches.values()) {
      if (cache.sheetName !== sheet.sheetName) continue;
      changed = true;
      for (const cell of sheet.cells) {
        const key = `${cell.r}:${cell.c}`;
        // A cell is gone only when content AND styles are empty: a
        // style-only cell (fill on an empty cell) must stay cached, and a
        // patched cell's styles replace wholesale (absent st = cleared).
        if (cell.v === '' && !cell.f && !cell.st) {
          cache.cells.delete(key);
        } else {
          const previous = cache.cells.get(key);
          cache.cells.set(key, {
            v: formatSpreadsheetDisplayValue(cell.v, cell.nf, cell.raw),
            f: cell.f,
            nf: cell.nf,
            t: cell.t,
            st: cell.st,
            // Value/style events do not carry provenance; source ops force
            // a window refetch. Preserve a cached source across ordinary
            // cell edits until that authoritative fetch arrives.
            src: previous?.src,
            raw: cell.raw,
          });
          cache.totalRows = Math.max(cache.totalRows, cell.r);
          cache.totalCols = Math.max(cache.totalCols, cell.c);
        }
      }
    }
  }
  if (changed) bump();
}

function cachedSheetOrdinalsDisagree(
  caches: Map<number, ModelSheetCache>,
  nextNames: string[]
): boolean {
  for (const [sheetIndex, cache] of caches) {
    if (cache.sheetName && nextNames[sheetIndex] !== cache.sheetName) return true;
  }
  return false;
}

/**
 * Re-measure signature for one virtualized grid axis. The grid renders ONE
 * TanStack virtualizer pair across every sheet tab (the table is not keyed
 * by sheet) and all sheets clamp to the same virtual counts, so switching
 * back to a fully-cached sheet triggers no fetch — the sheet ordinal MUST
 * be part of the signature or the previous sheet's memoized measurements
 * keep rendering. `sizes` is the axis's custom-size content signature
 * (`axisSizesSignature`), NOT the raw cache version: keying on the version
 * dropped TanStack's whole measurement cache on every cells_updated batch —
 * every keystroke — for edits that change no width or height. `preview` is
 * the live drag-resize override, if any.
 */
export function axisMeasureSignature(
  sheetIndex: number,
  sizes: string,
  preview: { index: number; size: number } | null
): string {
  return `${sheetIndex}|${sizes}|${preview ? `${preview.index}:${preview.size}` : ''}`;
}

/**
 * Order-independent content signature of a custom axis-size map (column
 * widths / row heights). Fetches replace these maps wholesale and events
 * patch them in place, in different orders — sorting keeps logically equal
 * maps at one signature so map-order churn never forces a re-measure.
 */
export function axisSizesSignature(sizes: Map<number, number> | undefined): string {
  if (!sizes || sizes.size === 0) return '';
  return Array.from(sizes)
    .sort(([a], [b]) => a - b)
    .map(([index, size]) => `${index}:${size}`)
    .join(',');
}

/** The subset of a sheet cache that invalidation touches (testable shape). */
export interface InvalidatableSheetCache {
  cells: Map<string, ModelGridCell>;
  loadedBlocks: Set<string>;
  pending: Set<string>;
  failed: Set<string>;
}

/**
 * Reset block bookkeeping so every window refetches. Extents, column
 * widths, and row heights are always kept so the layout does not collapse
 * while refetching. `keepCells` keeps the cached cell content rendering
 * until each block's replacement arrives (refetch batches — blanking the
 * grid reads as data loss; fetchBlock evicts the block's range before
 * inserting the response). Membership/order changes must pass `false`:
 * caches are keyed by sheet ordinal, so kept content could belong to a
 * different sheet.
 */
export function invalidateSheetCaches(
  caches: Iterable<InvalidatableSheetCache>,
  keepCells: boolean
): void {
  for (const cache of caches) {
    if (!keepCells) cache.cells.clear();
    cache.loadedBlocks.clear();
    cache.pending.clear();
    cache.failed.clear();
  }
}

/** Whether a background/resume boundary interrupted viewport loading. */
export function spreadsheetCachesNeedResumeRecovery(
  caches: Iterable<Pick<InvalidatableSheetCache, 'pending' | 'failed'>>,
  backgroundedForMs = 0
): boolean {
  if (backgroundedForMs >= RESUME_REVALIDATE_AFTER_MS) return true;
  for (const cache of caches) {
    if (cache.pending.size > 0 || cache.failed.size > 0) return true;
  }
  return false;
}

/**
 * Failure bookkeeping for a block fetch (testable shape). `currentEpoch` is
 * false when the model changed or the cache epoch advanced while the fetch
 * was in flight: a stale failure must not touch the new epoch's failed set
 * (a poisoned entry would permanently block that block's refetch) or evict
 * cells it no longer owns. A current-epoch failure marks the block failed
 * and evicts its cell range — after a kept-cells refetch invalidation the
 * range still holds pre-invalidation values, and rendering them as current
 * is silently wrong; blank (visibly missing) is the safe failure mode.
 */
export function settleBlockFetchFailure(
  cache: Pick<InvalidatableSheetCache, 'cells' | 'failed'>,
  blockRow: number,
  blockCol: number,
  currentEpoch: boolean
): void {
  if (!currentEpoch) return;
  cache.failed.add(`${blockRow}:${blockCol}`);
  const rowStart = blockRow * BLOCK_ROWS + 1;
  const colStart = blockCol * BLOCK_COLS + 1;
  for (let row = rowStart; row < rowStart + BLOCK_ROWS; row += 1) {
    for (let col = colStart; col < colStart + BLOCK_COLS; col += 1) {
      cache.cells.delete(`${row}:${col}`);
    }
  }
}

/** Highest applied cells_updated ledger sequence for one model (testable shape). */
export interface EventSequenceGate {
  highest: number;
}

/**
 * Admit or reject a cells_updated event by ledger sequence. Sequences are
 * monotonic per model (every batch, undo, redo, and hydration reconcile
 * appends a new ledger event), so an event with a LOWER sequence than the
 * highest already applied arrived out of order — e.g. a hydration
 * reconcile drained by a concurrent `spreadsheet_session_warm` and emitted
 * after a newer batch — and patching it would overwrite fresher cells.
 * Admitted events advance the high-water mark; events without a sequence
 * (defensive: legacy payloads) are always admitted.
 */
export function admitEventSequence(
  gate: EventSequenceGate,
  sequence: number | undefined
): boolean {
  if (typeof sequence !== 'number') return true;
  if (sequence < gate.highest) return false;
  gate.highest = sequence;
  return true;
}

/**
 * Apply one axis-size delta (column width / row height) from a
 * cells_updated event to a size cache: null reverts to the default (entry
 * removed), a number sets it. Patch semantics must match the fetch path,
 * which replaces the whole map from the response's complete list.
 */
export function applySizeDelta(
  sizes: Map<number, number>,
  index: number,
  size: number | null
): void {
  if (size === null) sizes.delete(index);
  else sizes.set(index, size);
}

export function sameSheetList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((name, index) => name === b[index]);
}

function sameSheetTabColors(
  a: Map<string, string | null> | null,
  b: Map<string, string | null>
): boolean {
  if (!a || a.size !== b.size) return false;
  for (const [sheetName, color] of b) {
    if (!a.has(sheetName) || a.get(sheetName) !== color) return false;
  }
  return true;
}

/**
 * Index of the single differing position when `next` is a pure rename of
 * `previous`; null for any membership/order change (including swaps, which
 * differ at two positions and must invalidate).
 */
export function singleRenameIndex(previous: string[], next: string[]): number | null {
  if (previous.length !== next.length) return null;
  let renamed: number | null = null;
  for (let index = 0; index < previous.length; index += 1) {
    if (previous[index] === next[index]) continue;
    if (renamed !== null) return null;
    renamed = index;
  }
  return renamed;
}

/** Decide whether a viewport read can join the current coherent view. */
export function gridReadRevisionDisposition(
  current: { snapshotId: string; ledgerSeq: number } | null,
  read: { snapshotId?: string | null; ledgerSeq?: number | null },
  highestSequence: number
): 'ignore' | 'replace' | 'merge' {
  if (!read.snapshotId || typeof read.ledgerSeq !== 'number' || read.ledgerSeq < highestSequence) return 'ignore';
  if (current && (current.snapshotId !== read.snapshotId || current.ledgerSeq !== read.ledgerSeq)) return 'replace';
  return 'merge';
}
