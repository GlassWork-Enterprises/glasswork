import type { GrSourceDialogOptions } from '@/components/gr/addGrSourceOptions';
import { workbenchAllFileExtensions } from '@/lib/workbench';

/** Workbench's Add Sources: local files only, filtered to what Workbench opens. */
export const WORKBENCH_SOURCE_DIALOG_OPTIONS: GrSourceDialogOptions = {
  localFiles: true,
  localFolders: false,
  urls: false,
  copiedText: false,
  trustedDomains: false,
  blankSpreadsheets: true,
  blankPresentations: true,
  fileFilter: { name: 'Workbench files', extensions: workbenchAllFileExtensions() },
};
