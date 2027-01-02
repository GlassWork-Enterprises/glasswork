import { useEffect } from 'react';
import { tauriListen } from '@/lib/tauri';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { dockedTabIds } from '@/stores/workbenchTabsStore';
import { SPREADSHEET_CELLS_UPDATED_EVENT } from '@/lib/spreadsheetWorkbook';
import {
  refreshUnsaved,
  savableModelId,
  useWorkbookSaveStore,
} from '@/components/workbench/workbookSave';
import type { SpreadsheetCellsUpdatedEvent } from '@/lib/ipc/spreadsheet';

export function useWorkbookUnsavedMarks(tabIds: string[]) {
  const sessions = useSurfaceSessionStore((state) => state.workbenchSessions);
  // ── Unsaved marks: the host knows whether a workbook's file holds its
  // latest edits. Ask when a tab opens or its file changes, and after every
  // edit, whoever made it. ──

  const savedFiles = tabIds
    .map((id) => (savableModelId(sessions[id]) ? `${id}\n${sessions[id].sourcePath ?? ''}` : ''))
    .filter(Boolean)
    .join('\n\n');
  useEffect(() => {
    for (const entry of savedFiles ? savedFiles.split('\n\n') : []) {
      void refreshUnsaved(entry.split('\n')[0]).catch(() => undefined);
    }
  }, [savedFiles]);
  useEffect(() => {
    let stopped = false;
    let unlisten: (() => void) | undefined;
    const waiting = new Set<string>();
    let timer: number | undefined;
    void tauriListen<SpreadsheetCellsUpdatedEvent>(SPREADSHEET_CELLS_UPDATED_EVENT, (event) => {
      waiting.add(event.modelId);
      // An agent edits in bursts; one read after each burst is enough.
      timer ??= window.setTimeout(() => {
        timer = undefined;
        const edited = new Set(waiting);
        waiting.clear();
        const open = useSurfaceSessionStore.getState().workbenchSessions;
        for (const id of dockedTabIds()) {
          const modelId = savableModelId(open[id]);
          if (modelId && edited.has(modelId)) void refreshUnsaved(id).catch(() => undefined);
        }
      }, 150);
    })
      .then((stop) => {
        if (stopped) stop();
        else unlisten = stop;
      })
      .catch(() => undefined);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      unlisten?.();
    };
  }, []);
  return useWorkbookSaveStore((state) => state.unsaved);
}
