import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ArtifactModeExportRequest } from '@/lib/ipc/artifacts';
import type { WorkbenchSession } from '@/lib/workbench';

const mocks = vi.hoisted(() => ({
  exportMode: vi.fn(), saveState: vi.fn(), persist: vi.fn(),
  error: vi.fn(), success: vi.fn(), warning: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({ api: { artifactModeExport: mocks.exportMode, spreadsheetSaveState: mocks.saveState } }));
vi.mock('@/lib/toast', () => ({ showError: mocks.error, showSuccess: mocks.success, showWarning: mocks.warning, showWithAction: vi.fn() }));
vi.mock('@/lib/services/workbenchService', () => ({ persistWorkbenchSession: mocks.persist }));

import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import {
  confirmWorkbookClose,
  refreshUnsaved,
  registerPendingEdits,
  saveWorkbook,
  useWorkbookSaveStore,
  type CloseAnswer,
} from './workbookSave';

function session(overrides: Partial<WorkbenchSession> = {}): WorkbenchSession {
  return {
    id: 's1',
    kind: 'spreadsheet',
    title: 'Budget 2026',
    sourcePath: '/work/budget.xlsx',
    importModel: { format: 'xlsx', spreadsheet: { modelId: 'm1', sheets: [] } },
    currentVersionId: 'v1',
    versions: [{ id: 'v1', label: 'v1 Current', createdAt: '', author: 'user', summary: '', path: '/work/budget.xlsx' }],
    patches: [], comments: [], links: [], provenance: [], commands: [],
    createdAt: '', updatedAt: '',
    ...overrides,
  } as unknown as WorkbenchSession;
}

const open = (value: WorkbenchSession) =>
  useSurfaceSessionStore.setState({ workbenchSessions: { [value.id]: value } });
const current = () => useSurfaceSessionStore.getState().workbenchSessions.s1;
const written = (path: string, message = 'Spreadsheet exported with formulas, formatting, comments, and provenance metadata.') =>
  ({ status: 'exported', path, format: 'xlsx', message });
const answerClose = async (choice: CloseAnswer) => {
  await vi.waitFor(() => expect(useWorkbookSaveStore.getState().closeQuestion).not.toBeNull());
  useWorkbookSaveStore.getState().closeQuestion!.answer(choice);
};

beforeEach(() => {
  vi.clearAllMocks();
  useWorkbookSaveStore.setState({ unsaved: {}, saving: {}, consentQuestion: null, closeQuestion: null });
  mocks.persist.mockImplementation(async (value: WorkbenchSession) => value);
  mocks.saveState.mockResolvedValue({ unsaved: false });
  mocks.exportMode.mockImplementation(async (request: ArtifactModeExportRequest) => written(request.sourcePath!));
  open(session());
});

describe('saving a spreadsheet', () => {
  it('writes its own file, keeps the tab title and clears the mark', async () => {
    useWorkbookSaveStore.setState({ unsaved: { s1: true } });
    expect(await saveWorkbook('s1')).toBe('saved');
    expect(mocks.exportMode.mock.calls[0][0]).toMatchObject({
      modelId: 'm1', format: 'xlsx', sourcePath: '/work/budget.xlsx', saveInPlace: true,
    });
    expect(current().title).toBe('Budget 2026');
    expect(current().versions).toHaveLength(1);
    expect(useWorkbookSaveStore.getState().unsaved).toEqual({});
    expect(mocks.success).toHaveBeenCalledWith('Saved budget.xlsx');
  });

  it('follows the workbook file a CSV was saved to', async () => {
    open(session({ title: 'sales.csv', sourcePath: '/work/sales.csv' }));
    mocks.exportMode.mockResolvedValue(written('/work/sales.xlsx'));
    expect(await saveWorkbook('s1')).toBe('saved');
    expect(current()).toMatchObject({ title: 'sales.xlsx', sourcePath: '/work/sales.xlsx' });
  });

  it('stores the entry being typed first, and writes nothing when it is refused', async () => {
    const order: string[] = [];
    let stored = true;
    const forget = registerPendingEdits('m1', async () => { order.push('entry'); return stored; });
    mocks.exportMode.mockImplementation(async () => { order.push('file'); return written('/work/budget.xlsx'); });
    expect(await saveWorkbook('s1')).toBe('saved');
    expect(order).toEqual(['entry', 'file']);
    stored = false;
    expect(await saveWorkbook('s1')).toBe('failed');
    expect(order).toEqual(['entry', 'file', 'entry']);
    forget();
  });

  it('runs one save at a time', async () => {
    const [first, second] = [saveWorkbook('s1'), saveWorkbook('s1')];
    expect(await Promise.all([first, second])).toEqual(['saved', 'saved']);
    expect(mocks.exportMode).toHaveBeenCalledTimes(1);
  });

  it('reports a failed write and leaves the session alone', async () => {
    mocks.exportMode.mockRejectedValue(new Error('disk full'));
    expect(await saveWorkbook('s1')).toBe('failed');
    expect(mocks.error).toHaveBeenCalled();
    expect(mocks.persist).not.toHaveBeenCalled();
    expect(useWorkbookSaveStore.getState().saving).toEqual({});
  });
});

describe('closing a spreadsheet tab', () => {
  it('asks nothing when the file holds every edit', async () => {
    expect(await confirmWorkbookClose('s1')).toBe(true);
    expect(useWorkbookSaveStore.getState().closeQuestion).toBeNull();
  });

  it.each([
    ['discard', true, 0],
    ['cancel', false, 0],
    ['save', true, 1],
  ] as const)('answers "%s" with close = %s', async (choice, closes, writes) => {
    mocks.saveState.mockResolvedValueOnce({ unsaved: true });
    const closing = confirmWorkbookClose('s1');
    await answerClose(choice);
    expect(await closing).toBe(closes);
    expect(mocks.exportMode).toHaveBeenCalledTimes(writes);
  });

  it('keeps the tab when the save does not go through', async () => {
    mocks.saveState.mockResolvedValue({ unsaved: true });
    mocks.exportMode.mockResolvedValue({ status: 'cancelled', path: null, format: 'xlsx', message: '' });
    const closing = confirmWorkbookClose('s1');
    await answerClose('save');
    expect(await closing).toBe(false);
  });

  it('never asks for a document without a live workbook', async () => {
    open(session({ kind: 'word' }));
    expect(await confirmWorkbookClose('s1')).toBe(true);
    expect(await refreshUnsaved('s1')).toBe(false);
    expect(mocks.saveState).not.toHaveBeenCalled();
  });
});
