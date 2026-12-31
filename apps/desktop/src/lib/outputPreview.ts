import { fileExtension } from '@/lib/fileOpen';
import { isWorkbenchImageFormat } from '@/lib/workbench';

/** Thumbnail to show in the transcript. The surface owns its click action. */
export type OutputPreviewKind = 'image' | 'pdf' | 'docx' | 'spreadsheet';

/** Workbooks the version ledger records and the import parser reads. */
const SPREADSHEET_EXTENSIONS = new Set(['xlsx', 'xlsm', 'xls', 'xlsb']);

export function outputPreviewKind(path: string): OutputPreviewKind | null {
  const extension = fileExtension(path);
  if (isWorkbenchImageFormat(extension)) return 'image';
  if (extension === 'pdf') return 'pdf';
  // The version ledger extracts preview text for .docx only.
  if (extension === 'docx') return 'docx';
  if (SPREADSHEET_EXTENSIONS.has(extension)) return 'spreadsheet';
  return null;
}
