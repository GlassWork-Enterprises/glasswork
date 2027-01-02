import { describe, expect, it } from 'vitest';
import {
  presentSpreadsheetOperation,
  spreadsheetActorLabel,
  spreadsheetBatchChangeCount,
} from './spreadsheetChangeInspection';

describe('spreadsheet change inspection', () => {
  it('summarizes batched cell edits and exposes their resulting values', () => {
    expect(presentSpreadsheetOperation({
      type: 'set_cells',
      sheet_name: 'Forecast',
      cells: [
        { cell_ref: 'B10', value: 12 },
        { cell_ref: 'C10', formula: '=B10*2' },
        { cell_ref: 'D10', value: 36 },
        { cell_ref: 'E10', value: 48 },
        { cell_ref: 'F10', value: 60 },
      ],
    })).toEqual({
      label: 'Edited 5 cells',
      detail: 'Forecast · B10, C10, D10, E10 +1',
      changes: [
        { target: 'B10', next: '12' },
        { target: 'C10', next: '=B10*2' },
        { target: 'D10', next: '36' },
        { target: 'E10', next: '48' },
        { target: 'F10', next: '60' },
      ],
      hiddenChangeCount: 0,
    });
  });

  it('labels clears and booleans and bounds very large cell operations', () => {
    const presentation = presentSpreadsheetOperation({
      type: 'set_cells',
      sheet_name: 'Inputs',
      cells: Array.from({ length: 14 }, (_, index) => ({
        cell_ref: `A${index + 1}`,
        value: index === 0 ? null : index === 1 ? true : index,
      })),
    });

    expect(presentation.changes).toHaveLength(12);
    expect(presentation.changes?.slice(0, 2)).toEqual([
      { target: 'A1', next: '(blank)' },
      { target: 'A2', next: 'TRUE' },
    ]);
    expect(presentation.hiddenChangeCount).toBe(2);
  });

  it('shows the previous input for each cell, keeping blanks distinct from unavailable history', () => {
    const edited = presentSpreadsheetOperation({
      type: 'set_cells', sheet_name: 'Margin Review',
      cells: [
        { cell_ref: 'E3', value: 23 }, { cell_ref: 'F3', value: 0 },
        { cell_ref: 'G3', formula: '=E3/2' }, { cell_ref: 'H3', value: true },
      ],
    }, [29, null, '=E3/3']);
    expect(edited.changes).toEqual([
      { target: 'E3', previous: '29', next: '23' },
      { target: 'F3', previous: '(blank)', next: '0' },
      { target: 'G3', previous: '=E3/3', next: '=E3/2' },
      { target: 'H3', previous: undefined, next: 'TRUE' },
    ]);
    expect(presentSpreadsheetOperation({
      type: 'set_cell', sheet: 'Margin Review', cell: 'E3', value: 23,
    }, [29]).changes).toEqual([{ target: 'E3', previous: '29', next: '23' }]);
  });

  it('makes source attachment explicit in the review copy', () => {
    expect(presentSpreadsheetOperation({
      type: 'attach_source',
      sheet: 'Forecast',
      cell: 'B10',
      title: 'FY27 consensus',
      uri: 'https://example.com/consensus',
    })).toEqual({
      label: 'Attached source',
      detail: 'Forecast · B10 · FY27 consensus',
    });
  });

  it('makes source removal explicit in the review copy', () => {
    expect(presentSpreadsheetOperation({
      type: 'remove_source',
      sheet: 'Forecast',
      cell: 'B10',
    })).toEqual({
      label: 'Removed source',
      detail: 'Forecast · B10',
    });
  });

  it('presents assertion changes and keeps unknown ledger operations renderable', () => {
    expect(presentSpreadsheetOperation({
      type: 'add_assertion',
      label: 'Gross margin must be positive',
      formula: '=B10>0',
      sheet_name: 'Forecast',
    })).toEqual({
      label: 'Added assertion',
      detail: 'Forecast · Gross margin must be positive',
    });

    expect(presentSpreadsheetOperation({
      type: 'future_operation',
      payload: true,
    } as never)).toEqual({
      label: 'Changed spreadsheet',
      detail: 'Unsupported operation: future_operation',
    });
  });

  it('names columns by letter and charts without their internal id', () => {
    // Column ops are 1-based in Rust (apply.rs structural_edit), so col 9 is I.
    expect(presentSpreadsheetOperation({ type: 'insert_cols', sheet_name: 'Model', col: 9, count: 2 }))
      .toEqual({ label: 'Inserted 2 columns', detail: 'Model · column I' });
    expect(presentSpreadsheetOperation({ type: 'delete_cols', sheet_name: 'Model', col: 9, count: 1 }))
      .toEqual({ label: 'Deleted 1 column', detail: 'Model · column I' });
    expect(presentSpreadsheetOperation({ type: 'set_column_width', sheet_name: 'Model', col: 9, width: 120 }))
      .toEqual({ label: 'Changed column width', detail: 'Model · column I' });
    expect(presentSpreadsheetOperation({ type: 'update_chart', chart_id: 'chart_9f2c', sheet_name: 'Summary' }))
      .toEqual({ label: 'Updated chart', detail: 'Summary' });
    expect(presentSpreadsheetOperation({ type: 'update_chart', chart_id: 'chart_9f2c', sheet_name: 'Summary', anchor_cell: 'B2' }))
      .toEqual({ label: 'Updated chart', detail: 'Summary · B2' });
    expect(presentSpreadsheetOperation({ type: 'update_chart', chart_id: 'chart_9f2c' }))
      .toEqual({ label: 'Updated chart', detail: 'chart' });
    expect(presentSpreadsheetOperation({ type: 'delete_chart', chart_id: 'chart_9f2c' }))
      .toEqual({ label: 'Deleted chart', detail: 'chart' });
  });

  it('labels host-bound run actors without exposing internal ids', () => {
    expect(spreadsheetActorLabel('user')).toBe('You');
    expect(spreadsheetActorLabel('script')).toBe('Script');
    expect(spreadsheetActorLabel('agent:run_123')).toBe('Workbench');
  });

  it('counts reviewable cell changes inside one atomic operation', () => {
    expect(spreadsheetBatchChangeCount([
      {
        type: 'set_cells',
        sheet_name: 'Inputs',
        cells: [
          { cell_ref: 'E2', value: 2 },
          { cell_ref: 'F2', formula: '=D2/E2' },
        ],
      },
    ])).toBe(2);
    expect(spreadsheetBatchChangeCount([
      { type: 'set_cell', sheet: 'Inputs', cell: 'E2', value: 2 },
    ])).toBe(1);
  });
});
