import { create } from 'zustand';
import type { RebuildConsent } from '@/lib/ipc/artifacts';
import { persistWorkbenchSession } from '@/lib/services/workbenchService';
import { api } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { promoteArtifactExport, type WorkbenchSession } from '@/lib/workbench';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { showWorkbookSavedFeedback } from './exportFeedback';
import { exportWithRebuildConsent } from './rebuildConsent';

/**
 * Saving a spreadsheet to its file.
 *
 * Every edit is already kept in GlassWork's own ledger. Save writes the
 * workbook to the file the user chose, so the file on disk is what other
 * programs and people see. The host decides what is unsaved (edits after the
 * last write of that file); this module mirrors that for the open tabs.
 */

export type SaveOutcome = 'saved' | 'cancelled' | 'failed';
export type CloseAnswer = 'save' | 'discard' | 'cancel';

interface WorkbookSaveState {
  /** Session ids whose file does not hold their latest edits. */
  unsaved: Record<string, true>;
  saving: Record<string, true>;
  consentQuestion: { consent: RebuildConsent; answer: (proceed: boolean) => void } | null;
  closeQuestion: { title: string; answer: (choice: CloseAnswer) => void } | null;
}

export const useWorkbookSaveStore = create<WorkbookSaveState>(() => ({
  unsaved: {},
  saving: {},
  consentQuestion: null,
  closeQuestion: null,
}));

function mark(field: 'unsaved' | 'saving', sessionId: string, on: boolean): void {
  useWorkbookSaveStore.setState((state) => {
    if (Boolean(state[field][sessionId]) === on) return state;
    const next = { ...state[field] };
    if (on) next[sessionId] = true;
    else delete next[sessionId];
    return { ...state, [field]: next };
  });
}

/** The live workbook behind a spreadsheet tab. Only these can be saved. */
export function savableModelId(session: WorkbenchSession | undefined): string | null {
  return session?.kind === 'spreadsheet' ? session.importModel?.spreadsheet?.modelId ?? null : null;
}

const pendingEdits = new Map<string, Set<() => Promise<boolean>>>();

/** A grid lends its half-typed entry and queued edits to Save. `finish`
 *  resolves false when an entry could not be stored. */
export function registerPendingEdits(modelId: string, finish: () => Promise<boolean>): () => void {
  const finishers = pendingEdits.get(modelId) ?? new Set();
  finishers.add(finish);
  pendingEdits.set(modelId, finishers);
  return () => {
    finishers.delete(finish);
    if (finishers.size === 0) pendingEdits.delete(modelId);
  };
}

export async function finishPendingEdits(modelId: string): Promise<boolean> {
  const results = await Promise.all([...(pendingEdits.get(modelId) ?? [])].map((finish) => finish()));
  return results.every(Boolean);
}

/** Ask the host whether the session's file is behind, and remember it. */
export async function refreshUnsaved(sessionId: string): Promise<boolean> {
  const session = useSurfaceSessionStore.getState().workbenchSessions[sessionId];
  const modelId = savableModelId(session);
  if (!session || !modelId) {
    mark('unsaved', sessionId, false);
    return false;
  }
  const { unsaved } = await api.spreadsheetSaveState({ modelId, path: session.sourcePath ?? null });
  mark('unsaved', sessionId, unsaved);
  return unsaved;
}

const running = new Map<string, Promise<SaveOutcome>>();

/** Write the workbook to its file, asking for one only when it has none that
 *  can hold it. A second Save while one runs is the same Save. */
export function saveWorkbook(sessionId: string): Promise<SaveOutcome> {
  const current = running.get(sessionId);
  if (current) return current;
  mark('saving', sessionId, true);
  const save = writeWorkbook(sessionId)
    .catch((error: unknown): SaveOutcome => {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not save the spreadsheet', { force: true });
      return 'failed';
    })
    .finally(() => {
      running.delete(sessionId);
      mark('saving', sessionId, false);
    });
  running.set(sessionId, save);
  return save;
}

async function writeWorkbook(sessionId: string): Promise<SaveOutcome> {
  const session = useSurfaceSessionStore.getState().workbenchSessions[sessionId];
  const modelId = savableModelId(session);
  if (!session || !modelId) throw new Error('This spreadsheet has no workbook to save.');
  // The grid has already said which entry failed.
  if (!(await finishPendingEdits(modelId))) return 'failed';
  const response = await exportWithRebuildConsent(
    {
      kind: 'spreadsheet',
      title: session.title,
      format: 'xlsx',
      modelId,
      sourcePath: session.sourcePath ?? null,
      saveInPlace: true,
    },
    (request) => api.artifactModeExport(request),
    (consent) =>
      new Promise((resolve) => {
        useWorkbookSaveStore.setState({
          consentQuestion: {
            consent,
            answer: (proceed) => {
              useWorkbookSaveStore.setState({ consentQuestion: null });
              resolve(proceed);
            },
          },
        });
      })
  );
  if (response?.status !== 'exported' || !response.path) return 'cancelled';
  await recordSave(sessionId, response.path, response.format);
  await refreshUnsaved(sessionId).catch(() => undefined);
  showWorkbookSavedFeedback(response);
  return 'saved';
}

/** The session follows the file it was saved to, as it does an export. */
async function recordSave(sessionId: string, path: string, format: string): Promise<void> {
  const session = useSurfaceSessionStore.getState().workbenchSessions[sessionId];
  if (!session) return;
  const inPlace = path === session.sourcePath;
  const promoted = promoteArtifactExport(session, path, format, { summary: 'Saved.', readerSave: true });
  // Saving over the same file is no reason to undo a rename of the tab.
  const next = inPlace ? { ...promoted, title: session.title } : promoted;
  const { hydrateWorkbenchSessions } = useSurfaceSessionStore.getState();
  hydrateWorkbenchSessions([next]);
  try {
    const persisted = await persistWorkbenchSession(next, {
      eventType: 'workbench.artifact_exported',
      payload: { path, format, versionId: next.currentVersionId, saved: true },
    });
    // The tab may have been deleted meanwhile; do not bring it back.
    if (useSurfaceSessionStore.getState().workbenchSessions[sessionId]) hydrateWorkbenchSessions([persisted]);
  } catch (error) {
    // The file is written; only the version history missed it.
    console.warn('could not record the spreadsheet save', error);
  }
}

/** Whether a tab may close: asks first when its file is behind. */
export async function confirmWorkbookClose(sessionId: string): Promise<boolean> {
  const session = useSurfaceSessionStore.getState().workbenchSessions[sessionId];
  const modelId = savableModelId(session);
  if (!session || !modelId) return true;
  if (!(await finishPendingEdits(modelId))) return false;
  const unsaved = await refreshUnsaved(sessionId)
    // A state that cannot be read must not trap the tab: go by the last answer.
    .catch(() => Boolean(useWorkbookSaveStore.getState().unsaved[sessionId]));
  if (!unsaved) return true;
  const choice = await new Promise<CloseAnswer>((resolve) => {
    // One question at a time: a newer one answers the older with Cancel.
    useWorkbookSaveStore.getState().closeQuestion?.answer('cancel');
    useWorkbookSaveStore.setState({
      closeQuestion: {
        title: session.title,
        answer: (answer) => {
          useWorkbookSaveStore.setState({ closeQuestion: null });
          resolve(answer);
        },
      },
    });
  });
  if (choice === 'save') return (await saveWorkbook(sessionId)) === 'saved';
  return choice === 'discard';
}
