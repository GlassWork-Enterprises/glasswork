import { describe, expect, it } from 'vitest';
import { DEFAULT_GR_SOURCE_DIALOG_OPTIONS } from '@/components/gr/addGrSourceOptions';
import { WORKBENCH_SOURCE_DIALOG_OPTIONS } from './workbenchSourceDialogOptions';

describe('Workbench Add Sources file filter', () => {
  it('offers the files Workbench opens', () => {
    // The picker used Grounded Research's list: it hid PPTX, XLSM and DOC,
    // which Workbench opens, and offered TXT, MD and JSON, which it refuses.
    // That the list equals what Rust imports is locked in contract_locks.rs
    // (workbench_file_filters_match_the_import_gate).
    expect(WORKBENCH_SOURCE_DIALOG_OPTIONS.fileFilter.extensions).toEqual(expect.arrayContaining(['pptx', 'xlsm', 'doc']));
    expect(WORKBENCH_SOURCE_DIALOG_OPTIONS.fileFilter.extensions).not.toContain('txt');
  });

  it('leaves Grounded Research its readable-source list', () => {
    expect(DEFAULT_GR_SOURCE_DIALOG_OPTIONS.fileFilter.extensions).toHaveLength(15);
    expect(DEFAULT_GR_SOURCE_DIALOG_OPTIONS.fileFilter.extensions).toContain('txt');
  });
});
