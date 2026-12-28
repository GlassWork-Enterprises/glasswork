import type {
  SpreadsheetRevision,
  SpreadsheetAddSheetResponse,
  SpreadsheetApplyResponse,
  SpreadsheetGridDataEdgeRequest,
  SpreadsheetGridEdgeTarget,
  SpreadsheetGridFetchRangeRequest,
  SpreadsheetGridRange,
  SpreadsheetOperation,
  SpreadsheetSqlRunResult,
  SpreadsheetTransferSheetResponse,
  SpreadsheetTransferTarget,
} from '@/lib/ipc/spreadsheet';
import { api } from '@/lib/tauri';
import { tauriListen } from '@/lib/tauri';
import type { SpreadsheetCellsUpdatedEvent } from '@/lib/ipc/spreadsheet';

export const SPREADSHEET_CELLS_UPDATED_EVENT = 'spreadsheet_model:cells_updated';

type Bound<T extends { modelId: string }> = Omit<T, 'modelId'>;

/** Operations that leave every cell at its address. An edit drafted before one
 *  still means the same cell after it; after any other (inserted rows, a
 *  renamed sheet, an undo) it may not. */
const KEEPS_CELL_ADDRESSES: ReadonlySet<SpreadsheetOperation['type']> = new Set([
  'set_cell', 'set_cells', 'set_cell_styles', 'fill_down', 'set_column_width', 'set_row_height',
  'set_sheet_tab_color', 'set_freeze_panes', 'add_chart', 'update_chart', 'delete_chart',
  'add_comment', 'attach_source', 'remove_source',
]);

/** Own commits remembered for {@link openSpreadsheetWorkbook}'s catch-up. */
const MAX_REMEMBERED_COMMITS = 256;

const REVISION_CONFLICT = 'SPREADSHEET_REVISION_CONFLICT';

/** An edit's failure in words for the person who typed it. The engine writes
 *  a conflict for the agent, with revision ids and retry advice. */
export function spreadsheetEditError(error: unknown): Error {
  if (String(error).includes(REVISION_CONFLICT)) {
    return new Error('The workbook changed before this edit was saved, so it was not applied. Check the cell and enter it again.');
  }
  return error instanceof Error ? error : new Error(String(error));
}

export interface SpreadsheetWorkbook {
  readonly id: string;
  /** Snapshot of the last read/own committed state. Capture it when an edit draft starts. */
  readonly revision: SpreadsheetRevision | null;
  /** The state after this workbook's own latest edit, for a draft that starts
   *  while the view is still being read again because of that edit. Null when
   *  the edit moved cells: the view on screen no longer matches it. */
  readonly ownRevision: SpreadsheetRevision | null;
  fetchRange(request: Bound<SpreadsheetGridFetchRangeRequest>): Promise<SpreadsheetGridRange>;
  dataEdge(request: Bound<SpreadsheetGridDataEdgeRequest>): Promise<SpreadsheetGridEdgeTarget>;
  apply(operations: SpreadsheetOperation[], actor?: string, revision?: SpreadsheetRevision | null): Promise<SpreadsheetApplyResponse>;
  addSheet(index?: number, revision?: SpreadsheetRevision | null): Promise<SpreadsheetAddSheetResponse>;
  transferSheet(args: {
    sourceRevision?: SpreadsheetRevision | null;
    targetModelId: string;
    sourceSheetName: string;
    targetIndex?: number | null;
    moveSource: boolean;
    actor?: string;
  }): Promise<SpreadsheetTransferSheetResponse>;
  transferTargets(): Promise<SpreadsheetTransferTarget[]>;
  undo(revision?: SpreadsheetRevision | null): Promise<SpreadsheetApplyResponse>;
  redo(revision?: SpreadsheetRevision | null): Promise<SpreadsheetApplyResponse>;
  query(sql: string): Promise<SpreadsheetSqlRunResult>;
  warm(): Promise<void>;
  /** Resolves once every edit sent so far has been applied or refused. */
  settled(): Promise<void>;
  onCellsUpdated(listener: (event: SpreadsheetCellsUpdatedEvent) => void): Promise<() => void>;
}

/**
 * Open the frontend boundary for one live workbook.
 *
 * Components express workbook operations without carrying IPC command names
 * or repeating the model id and actor on every call. The Tauri transport is
 * deliberately private to this adapter, so a replacement runtime has one
 * implementation point and tests can target this small contract.
 */
export function openSpreadsheetWorkbook(modelId: string, onRevisionConflict?: () => void): SpreadsheetWorkbook {
  // The op ledger is sequential. Keep every mutation behind this one queue
  // so a fast follow-up Undo cannot overtake a slower formula recalculation.
  // Read requests bypass this local queue; the backend owns consistency against workbook mutations.
  let revision: SpreadsheetRevision | null = null;
  const readRevision = (read: { snapshotId?: string | null; ledgerSeq?: number | null }): SpreadsheetRevision | null =>
    read.snapshotId && typeof read.ledgerSeq === 'number' ? { snapshotId: read.snapshotId, ledgerSeq: read.ledgerSeq } : null;
  const expected = (value: SpreadsheetRevision | null = revision): SpreadsheetRevision => {
    if (!value) throw new Error('Read the current workbook before editing; its snapshotId and ledgerSeq are required.');
    return value;
  };
  // A fast typist drafts the next cell before the last one is saved, so its
  // revision is already behind when its turn comes. The host applies an edit
  // only to exactly the revision it names, so `from -> next` was this
  // workbook's own edit and nobody else's: a queued edit may follow it.
  const ownCommits = new Map<string, { next: SpreadsheetRevision; keepsAddresses: boolean }>();
  let ownRevision: SpreadsheetRevision | null = null;
  const revisionKey = (value: SpreadsheetRevision): string => `${value.snapshotId}:${value.ledgerSeq}`;
  const caughtUp = (base: SpreadsheetRevision, acrossMovedCells = false): SpreadsheetRevision => {
    let current = base;
    for (let step = ownCommits.get(revisionKey(current)); step; step = ownCommits.get(revisionKey(current))) {
      if (!step.keepsAddresses && !acrossMovedCells) break;
      current = step.next;
    }
    return current;
  };
  const committed = <T extends SpreadsheetApplyResponse>(
    response: T,
    from: SpreadsheetRevision,
    keepsAddresses: boolean
  ): T => {
    revision = readRevision({ snapshotId: response.snapshotId, ledgerSeq: response.sequence });
    ownRevision = keepsAddresses ? revision : null;
    if (revision && revisionKey(revision) !== revisionKey(from)) {
      ownCommits.set(revisionKey(from), { next: revision, keepsAddresses });
      if (ownCommits.size > MAX_REMEMBERED_COMMITS) {
        ownCommits.delete(ownCommits.keys().next().value!);
      }
    }
    return response;
  };
  let mutationQueue: Promise<void> = Promise.resolve();
  const mutate = <T>(operation: () => Promise<T>): Promise<T> => {
    const result = mutationQueue.then(operation, operation).catch((error: unknown) => {
      // Refresh visible context for a reviewed retry; never replay the edit.
      if (String(error).includes(REVISION_CONFLICT)) {
        // Someone else moved the workbook on: nothing here follows from it.
        ownCommits.clear();
        ownRevision = null;
        onRevisionConflict?.();
      }
      throw error;
    });
    mutationQueue = result.then(
      () => undefined,
      () => undefined
    );
    return result;
  };

  return {
    id: modelId,
    get revision() { return revision; },
    get ownRevision() { return ownRevision; },
    fetchRange: async (request) => {
      const range = await api.spreadsheetGridFetchRange({ modelId, ...request });
      revision = readRevision(range);
      return range;
    },
    dataEdge: (request) => api.spreadsheetGridDataEdge({ modelId, ...request }),
    apply: (operations, actor = 'user', base = revision) => {
      const drafted = expected(base);
      const keepsAddresses = operations.every((operation) => KEEPS_CELL_ADDRESSES.has(operation.type));
      return mutate(() => {
        const from = caughtUp(drafted);
        return api.spreadsheetApplyOperations({ modelId, actor, operations, expectedSnapshotId: from.snapshotId, expectedLedgerSeq: from.ledgerSeq })
          .then((response) => committed(response, from, keepsAddresses));
      });
    },
    addSheet: (index, baseRevision = revision) => {
      const drafted = expected(baseRevision);
      return mutate(async () => {
        const from = caughtUp(drafted);
        const response = await api.spreadsheetAddSheet(modelId, index, from.snapshotId, from.ledgerSeq);
        committed(response.apply, from, false);
        return response;
      });
    },
    transferSheet: ({
      sourceRevision: baseRevision = revision,
      targetModelId,
      sourceSheetName,
      targetIndex = null,
      moveSource,
      actor = 'user',
    }) => {
      const sourceRevision = expected(baseRevision);
      return mutate(async () => {
        // The destination is selected by identity; obtain its insertion
        // context now, then atomically validate both states during transfer.
        const target = await api.spreadsheetSqlRun({ modelId: targetModelId, sql: 'SELECT 1' });
        const targetRevision = expected(readRevision(target));
        const result = await api.spreadsheetTransferSheet({
          sourceModelId: modelId, targetModelId, sourceSheetName,
          targetIndex, moveSource, actor, expectedSourceSnapshotId: sourceRevision.snapshotId, expectedTargetSnapshotId: targetRevision.snapshotId, expectedSourceLedgerSeq: sourceRevision.ledgerSeq, expectedTargetLedgerSeq: targetRevision.ledgerSeq,
        });
        if (result.source) committed(result.source, sourceRevision, false);
        return result;
      });
    },
    transferTargets: () => api.spreadsheetTransferTargets(modelId),
    undo: (base) => mutate(() => {
      // Undo names no cell, so it may follow an edit that moved them.
      const from = caughtUp(expected(base === undefined ? revision : base), true);
      return api.spreadsheetUndo(modelId, from.snapshotId, from.ledgerSeq)
        .then((response) => committed(response, from, false));
    }),
    redo: (base) => mutate(() => {
      const from = caughtUp(expected(base === undefined ? revision : base), true);
      return api.spreadsheetRedo(modelId, from.snapshotId, from.ledgerSeq)
        .then((response) => committed(response, from, false));
    }),
    query: async (sql) => {
      const result = await api.spreadsheetSqlRun({ modelId, sql });
      revision = readRevision(result);
      return result;
    },
    warm: () => api.spreadsheetSessionWarm(modelId),
    settled: () => mutationQueue,
    onCellsUpdated: (listener) =>
      tauriListen<SpreadsheetCellsUpdatedEvent>(SPREADSHEET_CELLS_UPDATED_EVENT, (event) => {
        if (event.modelId === modelId) listener(event);
      }),
  };
}
