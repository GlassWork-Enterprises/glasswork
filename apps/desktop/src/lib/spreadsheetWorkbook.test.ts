import { beforeEach, describe, expect, it, vi } from 'vitest';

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

const { openSpreadsheetWorkbook } = await import('./spreadsheetWorkbook');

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

});
