import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  artifactExportOpen: vi.fn(),
  artifactExportReveal: vi.fn(),
  showError: vi.fn(),
  projects: [{ id: 'p1', workingDirectory: '/tmp/proj' }] as Array<Record<string, unknown>>,
}));

vi.mock('@/lib/tauri', () => ({
  api: {
    artifactExportOpen: mocks.artifactExportOpen,
    artifactExportReveal: mocks.artifactExportReveal,
  },
}));

vi.mock('@/lib/toast', () => ({
  showError: mocks.showError,
}));

vi.mock('@/stores/projectStore', () => ({
  useProjectStore: { getState: () => ({ projects: mocks.projects }) },
}));

import {
  fileBasename,
  fileOpenRoute,
  fileTypeLabel,
  isAbsolutePath,
  openFile,
  openFileViaOs,
  resolveProjectFilePath,
  revealFileInFolder,
} from './fileOpen';

beforeEach(() => {
  vi.clearAllMocks();
  mocks.artifactExportOpen.mockResolvedValue(undefined);
  mocks.artifactExportReveal.mockResolvedValue(undefined);
});

describe('fileTypeLabel', () => {
  it('uppercases the extension for the UI label', () => {
    expect(fileTypeLabel('/tmp/model.xlsx')).toBe('XLSX');
    expect(fileTypeLabel('outputs/Report.DocX')).toBe('DOCX');
    expect(fileTypeLabel('deck.pptx')).toBe('PPTX');
    expect(fileTypeLabel('notes.md')).toBe('MD');
  });

  it('falls back to FILE when the path has no extension', () => {
    expect(fileTypeLabel('/tmp/Makefile')).toBe('FILE');
    expect(fileTypeLabel('.gitignore')).toBe('FILE');
  });
});

describe('fileBasename', () => {
  it('takes the last segment across separators', () => {
    expect(fileBasename('/tmp/dir/model.xlsx')).toBe('model.xlsx');
    expect(fileBasename('C:\\work\\model.xlsx')).toBe('model.xlsx');
    expect(fileBasename('model.xlsx')).toBe('model.xlsx');
  });
});

describe('fileOpenRoute', () => {
  it('routes binary/office extensions to the OS opener', () => {
    for (const path of ['a.xlsx', 'a.xlsm', 'a.xls', 'A.XLS', 'a.docx', 'a.pptx', 'a.pdf', 'A.PDF', 'a.png', 'a.jpg', 'a.JPEG']) {
      expect(fileOpenRoute(path)).toBe('os');
    }
  });

  it('routes text formats — including csv/tsv — to the in-app preview', () => {
    for (const path of ['a.csv', 'a.tsv', 'a.md', 'a.txt', 'a.json', 'no-extension']) {
      expect(fileOpenRoute(path)).toBe('text');
    }
  });
});

describe('resolveProjectFilePath', () => {
  it('passes absolute paths through untouched', () => {
    expect(isAbsolutePath('/abs/model.xlsx')).toBe(true);
    expect(resolveProjectFilePath('/abs/model.xlsx', 'p1')).toBe('/abs/model.xlsx');
    expect(resolveProjectFilePath('C:\\work\\model.xlsx', 'p1')).toBe('C:\\work\\model.xlsx');
  });

  it('anchors relative paths to the project working directory', () => {
    expect(resolveProjectFilePath('outputs/model.xlsx', 'p1')).toBe('/tmp/proj/outputs/model.xlsx');
    expect(resolveProjectFilePath('./outputs/model.xlsx', 'p1')).toBe('/tmp/proj/outputs/model.xlsx');
  });

  it('passes through without a project or working directory', () => {
    expect(resolveProjectFilePath('outputs/model.xlsx', null)).toBe('outputs/model.xlsx');
    expect(resolveProjectFilePath('outputs/model.xlsx', 'unknown')).toBe('outputs/model.xlsx');
  });
});

describe('openFileViaOs', () => {
  it("refuses '~/' paths with a forced toast before touching the backend", async () => {
    await openFileViaOs('~/exports/model.xlsx', { projectId: 'p1' });
    expect(mocks.artifactExportOpen).not.toHaveBeenCalled();
    expect(mocks.artifactExportReveal).not.toHaveBeenCalled();
    expect(mocks.showError).toHaveBeenCalledWith(
      expect.any(Error),
      'Could not open ~/exports/model.xlsx',
      { force: true }
    );
  });

  it('opens the project-resolved path in the default app', async () => {
    await openFileViaOs('outputs/model.xlsx', { projectId: 'p1' });
    expect(mocks.artifactExportOpen).toHaveBeenCalledWith('/tmp/proj/outputs/model.xlsx');
    expect(mocks.showError).not.toHaveBeenCalled();
  });

  it('falls back to a reveal when the open fails, without a toast', async () => {
    mocks.artifactExportOpen.mockRejectedValue(new Error('not openable'));
    await openFileViaOs('/abs/model.xlsx');
    expect(mocks.artifactExportReveal).toHaveBeenCalledWith('/abs/model.xlsx');
    expect(mocks.showError).not.toHaveBeenCalled();
  });

  it('forces the ORIGINAL open error visible when open and reveal both fail', async () => {
    mocks.artifactExportOpen.mockRejectedValue(new Error('open failed'));
    mocks.artifactExportReveal.mockRejectedValue(new Error('reveal failed'));
    await openFileViaOs('/abs/model.xlsx');
    expect(mocks.showError).toHaveBeenCalledWith(
      expect.objectContaining({ message: 'open failed' }),
      'Could not open /abs/model.xlsx',
      { force: true }
    );
  });
});

describe('openFile', () => {
  it.each(['/tmp/data.csv', '/repo/pdf_tools.rs'])(
    'sends explicit text navigation for %s to the provided in-app preview, never the OS',
    async (path) => {
      const openTextPreview = vi.fn();
      await openFile(path, { openTextPreview });
      expect(openTextPreview).toHaveBeenCalledWith(path);
      expect(mocks.artifactExportOpen).not.toHaveBeenCalled();
    }
  );

  it.each(['xlsx', 'xls', 'XLS'])('sends %s files to the OS even when a preview is provided', async (extension) => {
    const openTextPreview = vi.fn();
    const path = `/tmp/model.${extension}`;
    await openFile(path, { openTextPreview });
    expect(openTextPreview).not.toHaveBeenCalled();
    expect(mocks.artifactExportOpen).toHaveBeenCalledWith(path);
  });

  it('sends text files to the OS route when no preview is provided', async () => {
    await openFile('/tmp/notes.md');
    expect(mocks.artifactExportOpen).toHaveBeenCalledWith('/tmp/notes.md');
  });
});

describe('revealFileInFolder', () => {
  it('reveals the project-resolved path', async () => {
    await revealFileInFolder('outputs/model.xlsx', { projectId: 'p1' });
    expect(mocks.artifactExportReveal).toHaveBeenCalledWith('/tmp/proj/outputs/model.xlsx');
    expect(mocks.showError).not.toHaveBeenCalled();
  });

  it("refuses '~/' paths with a forced toast", async () => {
    await revealFileInFolder('~/exports/model.xlsx');
    expect(mocks.artifactExportReveal).not.toHaveBeenCalled();
    expect(mocks.showError).toHaveBeenCalledWith(
      expect.any(Error),
      'Could not reveal ~/exports/model.xlsx',
      { force: true }
    );
  });

  it('forces the error visible when the reveal fails', async () => {
    mocks.artifactExportReveal.mockRejectedValue(new Error('reveal failed'));
    await revealFileInFolder('/abs/model.xlsx');
    expect(mocks.showError).toHaveBeenCalledWith(
      expect.objectContaining({ message: 'reveal failed' }),
      'Could not reveal /abs/model.xlsx',
      { force: true }
    );
  });
});
