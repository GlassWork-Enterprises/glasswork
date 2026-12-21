import type { DocumentTableExportRequest, DocumentTableListResponse } from '@/lib/ipc/documentTables';
import { api } from '@/lib/tauri';
import { openSpreadsheetInWorkbench } from './artifactHandoffService';

export const documentTableService = {
  list(path: string): Promise<DocumentTableListResponse> {
    return api.documentTableList({ path });
  },

  async export(selection: DocumentTableExportRequest): Promise<string | null> {
    const response = await api.documentTableExport(selection);
    return response.export.status === 'exported' ? response.export.path ?? null : null;
  },

  async exportAndOpen(selection: DocumentTableExportRequest, projectId: string | null): Promise<string | null> {
    const exportedPath = await this.export(selection);
    if (!exportedPath) return null;
    await openSpreadsheetInWorkbench({ path: exportedPath, projectId });
    return exportedPath;
  },
};
