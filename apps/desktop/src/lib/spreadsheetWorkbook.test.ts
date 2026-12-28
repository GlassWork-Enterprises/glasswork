import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { SpreadsheetApplyOperationsRequest } from '@/lib/ipc/spreadsheet';

const calls = vi.hoisted(() => ({
  fetchRange: vi.fn(),
  apply: vi.fn(),
  transfer: vi.fn(),
  undo: vi.fn(),
  query: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  api: {
    spreadsheetGridFetchRange: calls.fetchRange,
    spreadsheetGridDataEdge: vi.fn(),
    spreadsheetApplyOperations: calls.apply,
    spreadsheetAddSheet: vi.fn(),
    spreadsheetTransferSheet: calls.transfer,
    spreadsheetTransferTargets: vi.fn(),
    spreadsheetUndo: calls.undo,
    spreadsheetRedo: vi.fn(),
    spreadsheetSqlRun: calls.query,
    spreadsheetSessionWarm: vi.fn(),
  },
  tauriListen: vi.fn(async () => () => undefined),
}));

const { openSpreadsheetWorkbook, spreadsheetEditError } = await import('./spreadsheetWorkbook');

describe('SpreadsheetWorkbook', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    calls.fetchRange.mockResolvedValue({ snapshotId: 'snapshot-1', ledgerSeq: 3 });
    calls.apply.mockResolvedValue({ snapshotId: 'snapshot-2', sequence: 4 });
    calls.query.mockResolvedValue({ snapshotId: 'target-snapshot', ledgerSeq: 9 });
    calls.transfer.mockResolvedValue({ source: null });
  });

  it('binds workbook identity and explicit defaults at the transport boundary', async () => {
    const workbook = openSpreadsheetWorkbook('model-7');
    await workbook.fetchRange({
      sheetIndex: 1,
      rowStart: 1,
      rowEnd: 2,
      colStart: 1,
      colEnd: 3,
    });
    await workbook.apply([{ type: 'set_cell', sheet: 'Sheet1', cell: 'A1', value: 42 }]);
    await workbook.transferSheet({
      targetModelId: 'model-8',
      sourceSheetName: 'Sheet1',
      moveSource: false,
    });

    expect(calls.fetchRange).toHaveBeenCalledWith(
      expect.objectContaining({ modelId: 'model-7', sheetIndex: 1 })
    );
    expect(calls.apply).toHaveBeenCalledWith(
      expect.objectContaining({ modelId: 'model-7', actor: 'user' })
    );
    expect(calls.transfer).toHaveBeenCalledWith({
      sourceModelId: 'model-7',
      expectedSourceSnapshotId: 'snapshot-2',
      expectedSourceLedgerSeq: 4,
      expectedTargetLedgerSeq: 9,
      expectedTargetSnapshotId: 'target-snapshot',
      targetModelId: 'model-8',
      sourceSheetName: 'Sheet1',
      targetIndex: null,
      moveSource: false,
      actor: 'user',
    });
  });

  it('serializes undo behind an in-flight edit', async () => {
    let finishApply!: (value: unknown) => void;
    calls.apply.mockImplementationOnce(
      () => new Promise((resolve) => { finishApply = resolve; })
    );
    calls.undo.mockResolvedValueOnce({});
    const workbook = openSpreadsheetWorkbook('model-7');

    await workbook.fetchRange({ sheetIndex: 0, rowStart: 1, rowEnd: 1, colStart: 1, colEnd: 1 });
    const apply = workbook.apply([
      { type: 'set_cell', sheet: 'Sheet1', cell: 'A1', formula: '=SUM(B1:B3)' },
    ]);
    const undo = workbook.undo();
    await Promise.resolve();
    expect(calls.apply).toHaveBeenCalledTimes(1);
    expect(calls.undo).not.toHaveBeenCalled();

    finishApply({ snapshotId: 'snapshot-2', sequence: 4 });
    await apply;
    await undo;
    expect(calls.undo).toHaveBeenCalledWith('model-7', 'snapshot-2', 4);
    expect(calls.apply.mock.invocationCallOrder[0]).toBeLessThan(
      calls.undo.mock.invocationCallOrder[0]
    );
  });
  it('keeps a draft revision even after a newer viewport read', async () => {
    const workbook = openSpreadsheetWorkbook('model-7');
    const range = { sheetIndex: 0, rowStart: 1, rowEnd: 1, colStart: 1, colEnd: 1 };
    await workbook.fetchRange(range);
    const draftSnapshot = workbook.revision;
    calls.fetchRange.mockResolvedValueOnce({ snapshotId: 'external-change', ledgerSeq: 5 });
    await workbook.fetchRange(range);
    await workbook.apply([{ type: 'set_cell', sheet: 'Data', cell: 'A1', value: 7 }], 'user', draftSnapshot);
    expect(calls.apply).toHaveBeenLastCalledWith(expect.objectContaining({ expectedSnapshotId: 'snapshot-1' }));
  });

  it('requires a read and refreshes context without retrying a conflict', async () => {
    const refresh = vi.fn();
    const workbook = openSpreadsheetWorkbook('model-7', refresh);
    expect(() => workbook.apply([])).toThrow('Read the current workbook');
    await workbook.fetchRange({ sheetIndex: 0, rowStart: 1, rowEnd: 1, colStart: 1, colEnd: 1 });
    calls.apply.mockRejectedValueOnce(new Error('SPREADSHEET_REVISION_CONFLICT'));
    await expect(workbook.apply([{ type: 'set_cell', sheet: 'Data', cell: 'A1', value: 7 }])).rejects.toThrow('SPREADSHEET_REVISION_CONFLICT');
    expect(calls.apply).toHaveBeenCalledTimes(1);
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  describe('edits drafted while an earlier one is still being saved', () => {
    const range = { sheetIndex: 0, rowStart: 1, rowEnd: 1, colStart: 1, colEnd: 1 };
    const enter = (cell: string, value: number) =>
      [{ type: 'set_cells' as const, sheet_name: 'Sheet1', cells: [{ cell_ref: cell, value }] }];

    /** A host that applies an edit only to exactly the revision it names. */
    function host() {
      const cells: Record<string, unknown> = {};
      const state = { sequence: 3, cells };
      const at = (sequence: number) => ({ snapshotId: `snapshot-${sequence}`, sequence });
      const guard = (snapshotId: string, ledgerSeq: number) => {
        if (snapshotId !== `snapshot-${state.sequence}` || ledgerSeq !== state.sequence) {
          throw new Error('SPREADSHEET_REVISION_CONFLICT: workbook model-7 changed since snapshot x.');
        }
      };
      calls.fetchRange.mockImplementation(async () => ({ snapshotId: `snapshot-${state.sequence}`, ledgerSeq: state.sequence }));
      calls.apply.mockImplementation(async (request: SpreadsheetApplyOperationsRequest) => {
        await new Promise((resolve) => setTimeout(resolve, 5));
        guard(request.expectedSnapshotId, request.expectedLedgerSeq);
        for (const operation of request.operations) {
          if (operation.type !== 'set_cells') continue;
          for (const edit of operation.cells) cells[edit.cell_ref] = edit.value;
        }
        state.sequence += 1;
        return at(state.sequence);
      });
      calls.undo.mockImplementation(async (_model: string, snapshotId: string, ledgerSeq: number) => {
        guard(snapshotId, ledgerSeq);
        state.sequence += 1;
        return at(state.sequence);
      });
      return state;
    }

    it('saves three quick entries that were all drafted on the first revision', async () => {
      const state = host();
      const workbook = openSpreadsheetWorkbook('model-7');
      await workbook.fetchRange(range);
      const drafted = workbook.revision;
      await Promise.all([
        workbook.apply(enter('A1', 1200), 'user', drafted),
        workbook.apply(enter('B1', 1250), 'user', drafted),
        workbook.apply(enter('C1', 1300), 'user', drafted),
      ]);
      expect(state.cells).toEqual({ A1: 1200, B1: 1250, C1: 1300 });
      expect(workbook.ownRevision).toEqual({ snapshotId: 'snapshot-6', ledgerSeq: 6 });
      // An undo pressed before the view caught up undoes the last entry.
      await workbook.undo(drafted);
      expect(state.sequence).toBe(7);
    });

    it('still refuses an entry when someone else changed the workbook in between', async () => {
      const state = host();
      const workbook = openSpreadsheetWorkbook('model-7');
      await workbook.fetchRange(range);
      const drafted = workbook.revision;
      await workbook.apply(enter('A1', 1), 'user', drafted);
      state.sequence += 1; // the agent's edit
      await expect(workbook.apply(enter('B1', 2), 'user', drafted)).rejects.toThrow('REVISION_CONFLICT');
      expect(state.cells).toEqual({ A1: 1 });
      expect(workbook.ownRevision).toBeNull();
    });

    it('refuses an entry drafted before this user moved the cells', async () => {
      const state = host();
      const workbook = openSpreadsheetWorkbook('model-7');
      await workbook.fetchRange(range);
      const drafted = workbook.revision;
      await workbook.apply([{ type: 'delete_rows', sheet_name: 'Sheet1', row: 1, count: 1 }], 'user', drafted);
      expect(workbook.ownRevision).toBeNull();
      await expect(workbook.apply(enter('B5', 2), 'user', drafted)).rejects.toThrow('REVISION_CONFLICT');
      expect(state.cells).toEqual({});
    });
  });

  it('describes a conflict to the user without revision ids', () => {
    const shown = spreadsheetEditError(new Error('SPREADSHEET_REVISION_CONFLICT: workbook sheet_model_1 changed since snapshot s-1, served sequence 4.'));
    expect(shown.message).toBe('The workbook changed before this edit was saved, so it was not applied. Check the cell and enter it again.');
    expect(spreadsheetEditError(new Error('Disk full')).message).toBe('Disk full');
  });
});
