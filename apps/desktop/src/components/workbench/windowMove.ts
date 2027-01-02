import { createContext, useContext, useLayoutEffect } from 'react';
import type { DocxViewState } from './DocxReaderWorkspace';
import type { PendingSpreadsheetCitationTarget } from '@/stores/surfaceSessionStore';

// Only one editor is mounted in a window. A background tab may move without
// committing the foreground editor's typing or taking its current selection.
export const EditorSession = createContext<string | null>(null);
export interface WorkbenchView extends DocxViewState {
  selection?: PendingSpreadsheetCitationTarget;
}
export const documentViews = new Map<string, WorkbenchView>();

type BeforeMove = (action: 'move' | 'close') => void | Promise<void>;
const guards = new Map<BeforeMove, string>();

export function useBeforeWindowMove(guard: BeforeMove, id?: string) {
  const editor = useContext(EditorSession);
  const sessionId = id ?? editor;
  useLayoutEffect(() => {
    if (!sessionId) return;
    guards.set(guard, sessionId);
    return () => { guards.delete(guard); };
  }, [guard, sessionId]);
}

export async function prepareWindowMove(sessionId: string, action: 'move' | 'close' = 'move') {
  for (const [guard, id] of [...guards]) {
    if (id === sessionId) await guard(action);
  }
}
