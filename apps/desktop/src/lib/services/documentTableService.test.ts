import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  documentTableList: vi.fn(),
  documentTableExport: vi.fn(),
  openSpreadsheetInWorkbench: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  api: {
    documentTableList: mocks.documentTableList,
    documentTableExport: mocks.documentTableExport,
  },
}));

vi.mock('./artifactHandoffService', () => ({
  openSpreadsheetInWorkbench: mocks.openSpreadsheetInWorkbench,
}));

import { documentTableService } from './documentTableService';

describe('documentTableService', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('opens only a verified, completed XLSX table export in GlassSheet', async () => {
    mocks.documentTableExport.mockResolvedValue({
      export: { status: 'exported', path: '/tmp/report_v01.xlsx', format: 'xlsx', message: 'Exported' },
      table: {},
      sourceHash: 'abc',
    });

    await expect(documentTableService.exportAndOpen({ path: '/tmp/report.docx', tableId: 'docx:word/document.xml:0', expectedSourceHash: 'abc' }, 'project-1'))
      .resolves.toBe('/tmp/report_v01.xlsx');

    expect(mocks.documentTableExport).toHaveBeenCalledWith({
      path: '/tmp/report.docx',
      tableId: 'docx:word/document.xml:0',
      expectedSourceHash: 'abc',
    });
    expect(mocks.openSpreadsheetInWorkbench).toHaveBeenCalledWith({
      path: '/tmp/report_v01.xlsx',
      projectId: 'project-1',
    });
  });

  it('does not open GlassSheet when the save dialog is cancelled', async () => {
    mocks.documentTableExport.mockResolvedValue({
      export: { status: 'cancelled', path: null, format: 'xlsx', message: 'Export cancelled.' },
      table: {},
      sourceHash: 'abc',
    });

    await expect(documentTableService.exportAndOpen({ path: '/tmp/report.pdf', tableId: 'pdf:1:0', expectedSourceHash: 'abc' }, null))
      .resolves.toBeNull();
    expect(mocks.openSpreadsheetInWorkbench).not.toHaveBeenCalled();
  });

  it('does not open an artifact when the host refuses a stale selection', async () => {
    mocks.documentTableExport.mockRejectedValue(new Error('Source changed; select again'));
    await expect(documentTableService.exportAndOpen({ path: '/tmp/report.docx', tableId: 'table', expectedSourceHash: 'old' }, 'project'))
      .rejects.toThrow('Source changed');
    expect(mocks.openSpreadsheetInWorkbench).not.toHaveBeenCalled();
  });

});
