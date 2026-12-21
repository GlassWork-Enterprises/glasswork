import type { LocalPathSelection } from '@/lib/ipc/core';
export type FolderImportDestination = 'research' | 'project';

export interface LocalFileImportProgress {
  stage: string;
  message: string;
  processedItems?: number | null;
  totalItems?: number | null;
  canCancel?: boolean;
}

export interface LocalFileImportControl {
  signal: AbortSignal;
  onProgress: (progress: LocalFileImportProgress) => void;
}

interface LocalSourceImportHandlers {
  folderDestination: FolderImportDestination;
  startLocalSourceJob: (path: string) => Promise<unknown>;
  startFolderIndexJob: (folderPath: string) => Promise<unknown>;
  onImportFiles?: (
    paths: string[],
    control?: LocalFileImportControl
  ) => Promise<void> | void;
  onAddProjectFolder?: (folderPath: string) => Promise<void> | void;
  fileImportControl?: LocalFileImportControl;
}

/** Route one native file/folder selection through the correct source owner.
 * Research folders are indexed into the GR book; ordinary Workroom folders
 * become ambient project directories. */
export async function importLocalSourceSelections(
  selections: LocalPathSelection[],
  handlers: LocalSourceImportHandlers,
): Promise<{ files: number; folders: number }> {
  const files = Array.from(
    new Set(selections.filter((selection) => !selection.isDirectory && selection.path).map((selection) => selection.path)),
  );
  const folders = Array.from(
    new Set(selections.filter((selection) => selection.isDirectory && selection.path).map((selection) => selection.path)),
  );
  if (files.length > 0) {
    if (handlers.onImportFiles) {
      await handlers.onImportFiles(files, handlers.fileImportControl);
    } else {
      await Promise.all(files.map((path) => handlers.startLocalSourceJob(path)));
    }
  }
  for (const folder of folders) {
    if (handlers.folderDestination === 'project') {
      if (!handlers.onAddProjectFolder) {
        throw new Error('Project folder import is not available in this context.');
      }
      await handlers.onAddProjectFolder(folder);
    } else {
      await handlers.startFolderIndexJob(folder);
    }
  }
  return { files: files.length, folders: folders.length };
}
