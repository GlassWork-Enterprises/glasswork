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

export interface SpreadsheetWorkbook {
  readonly id: string;
  /** Snapshot of the last read/own committed state. Capture it when an edit draft starts. */
  readonly revision: SpreadsheetRevision | null;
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
  const committed = <T extends SpreadsheetApplyResponse>(response: T): T => {
    revision = readRevision({ snapshotId: response.snapshotId, ledgerSeq: response.sequence });
    return response;
  };
  let mutationQueue: Promise<void> = Promise.resolve();
  const mutate = <T>(operation: () => Promise<T>): Promise<T> => {
    const result = mutationQueue.then(operation, operation).catch((error: unknown) => {
      // Refresh visible context for a reviewed retry; never replay the edit.
      if (String(error).includes('SPREADSHEET_REVISION_CONFLICT')) onRevisionConflict?.();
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
    fetchRange: async (request) => {
      const range = await api.spreadsheetGridFetchRange({ modelId, ...request });
      revision = readRevision(range);
      return range;
    },
    dataEdge: (request) => api.spreadsheetGridDataEdge({ modelId, ...request }),
    apply: (operations, actor = 'user', base = revision) => {
      const baseRevision = expected(base);
      return mutate(() => api.spreadsheetApplyOperations({ modelId, actor, operations, expectedSnapshotId: baseRevision.snapshotId, expectedLedgerSeq: baseRevision.ledgerSeq }).then(committed));
    },
    addSheet: (index, baseRevision = revision) => {
      const base = expected(baseRevision);
      return mutate(async () => {
        const response = await api.spreadsheetAddSheet(modelId, index, base.snapshotId, base.ledgerSeq);
        committed(response.apply);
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
        if (result.source) committed(result.source);
        return result;
      });
    },
    transferTargets: () => api.spreadsheetTransferTargets(modelId),
    undo: (base) => mutate(() => {
      const context = expected(base === undefined ? revision : base);
      return api.spreadsheetUndo(modelId, context.snapshotId, context.ledgerSeq).then(committed);
    }),
    redo: (base) => mutate(() => {
      const context = expected(base === undefined ? revision : base);
      return api.spreadsheetRedo(modelId, context.snapshotId, context.ledgerSeq).then(committed);
    }),
    query: async (sql) => {
      const result = await api.spreadsheetSqlRun({ modelId, sql });
      revision = readRevision(result);
      return result;
    },
    warm: () => api.spreadsheetSessionWarm(modelId),
    onCellsUpdated: (listener) =>
      tauriListen<SpreadsheetCellsUpdatedEvent>(SPREADSHEET_CELLS_UPDATED_EVENT, (event) => {
        if (event.modelId === modelId) listener(event);
      }),
  };
}
