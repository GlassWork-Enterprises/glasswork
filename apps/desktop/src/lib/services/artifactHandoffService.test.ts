import { beforeEach, describe, expect, it, vi } from 'vitest';
import { normalizeExtendedPath, type WorkbenchSession } from '@/lib/workbench';

const mocks = vi.hoisted(() => ({
  artifactModeImport: vi.fn(),
  workbenchListSessions: vi.fn(),
  workbenchUpsertSession: vi.fn(),
  spreadsheetCanUndo: vi.fn(),
  upsertWorkbenchSession: vi.fn(),
  setActiveWorkbenchMode: vi.fn(),
  setPendingSpreadsheetCitationTarget: vi.fn(),
  setPendingArtifactCitationTarget: vi.fn(),
  setActiveTab: vi.fn(),
  setActiveWorkbenchSession: vi.fn(),
  setWorkmateCollapsed: vi.fn(),
  openSessions: {} as Record<string, WorkbenchSession>,
  running: {} as Record<string, { isRunning: boolean }>,
  showWarning: vi.fn(),
  projects: [{ id: 'p1', workingDirectory: '/tmp/proj' }] as Array<Record<string, unknown>>,
}));

vi.mock('@/lib/tauri', () => ({
  api: {
    artifactModeImport: mocks.artifactModeImport,
    workbenchListSessions: mocks.workbenchListSessions,
    workbenchUpsertSession: mocks.workbenchUpsertSession,
    spreadsheetCanUndo: mocks.spreadsheetCanUndo,
  },
  tauriInvoke: vi.fn(),
  tauriListen: vi.fn(async () => () => undefined),
}));

vi.mock('@/lib/toast', () => ({
  showWarning: mocks.showWarning,
}));

vi.mock('@/stores/navigationStore', () => ({
  useNavigationStore: { getState: () => ({
    setActiveTab: mocks.setActiveTab,
    setWorkmateCollapsed: mocks.setWorkmateCollapsed,
    activeProjectId: { workroom: 'p1' },
  }) },
}));

vi.mock('@/stores/workbenchTabsStore', () => ({
  useWorkbenchTabsStore: { getState: () => ({ tabIds: Object.keys(mocks.openSessions), detached: new Map() }) },
}));

vi.mock('@/stores/projectStore', () => ({
  useProjectStore: { getState: () => ({ projects: mocks.projects }) },
}));

vi.mock('@/stores/surfaceSessionStore', () => ({
  useSurfaceSessionStore: {
    getState: () => ({
      upsertWorkbenchSession: mocks.upsertWorkbenchSession,
      setActiveWorkbenchMode: mocks.setActiveWorkbenchMode,
      setPendingSpreadsheetCitationTarget: mocks.setPendingSpreadsheetCitationTarget,
      setPendingArtifactCitationTarget: mocks.setPendingArtifactCitationTarget,
      fullAccess: false,
      workbenchSessions: mocks.openSessions,
      setActiveWorkbenchSession: mocks.setActiveWorkbenchSession,
    }),
  },
}));

vi.mock('@/stores/agentStore', () => ({
  useAgentStore: { getState: () => ({ queueAgentRun: vi.fn(), sessions: mocks.running }) },
}));

vi.mock('@/stores/settingsStore', () => ({
  useSettingsStore: { getState: () => ({ settings: null }) },
}));

import {
  adoptSavedVersion,
  citationWorkbenchTarget,
  workbenchHandoffModeForPath,
  isSpreadsheetHandoffPath,
  openArtifactInWorkbench,
  openOutputInWorkbench,
  openAnchorInWorkbench,
  openCitationInWorkbench,
  openSpreadsheetInWorkbench,
} from './artifactHandoffService';

function sessionFixture(overrides: Partial<WorkbenchSession> = {}): WorkbenchSession {
  return {
    id: 'artifact_spreadsheet_existing',
    projectId: 'p1',
    kind: 'spreadsheet',
    title: 'model.xlsx',
    sourcePath: '/abs/model.xlsx',
    importModel: null,
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    currentVersionId: 'artifact_spreadsheet_existing:v1',
    versions: [],
    patches: [],
    comments: [],
    links: [],
    provenance: [],
    commands: [],
    ...overrides,
  };
}

function importModelFixture(modelId = 'model-1') {
  return {
    format: 'xlsx',
    summary: 'Imported workbook.',
    textPreview: '',
    spreadsheet: {
      modelId,
      snapshotId: null,
      duckdbPath: null,
      sheets: [{ name: 'Sheet1', rows: [['Quarter', 'Revenue']] }],
    },
    document: null,
    slides: null,
  };
}

describe('answer-anchor handoff', () => {
  it('targets the anchored model, sheet, and top-left cell', async () => {
    mocks.workbenchListSessions.mockResolvedValue([]);
    mocks.artifactModeImport.mockResolvedValue(importResponse('/abs/model.xlsx'));

    await openAnchorInWorkbench({
      projectId: 'p1',
      anchor: {
        kind: 'range',
        reference: 'Sheet1!B4:D8',
        modelId: 'model-1',
        sourcePath: '/abs/model.xlsx',
        sheetName: 'Sheet1',
        cellRef: 'B4',
        rangeRef: 'B4:D8',
        alive: true,
        role: 'output',
        liveValueSnapshot: '42',
        formula: null,
        sourceId: null,
      },
    });

    expect(mocks.setPendingSpreadsheetCitationTarget).toHaveBeenCalledWith(
      expect.objectContaining({ sheetName: 'Sheet1', cellRef: 'B4' }),
    );
  });
});

function importResponse(path: string, modelId = 'model-1') {
  return {
    kind: 'spreadsheet' as const,
    path,
    title: path.split('/').pop() ?? path,
    ...importModelFixture(modelId),
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.openSessions = {};
  mocks.running = {};
  mocks.workbenchListSessions.mockResolvedValue([]);
  mocks.spreadsheetCanUndo.mockResolvedValue({
    undo: false,
    redo: false,
    persistedEdits: false,
  });
  mocks.workbenchUpsertSession.mockImplementation(
    async (request: { session: WorkbenchSession }) => request.session
  );
});

describe('isSpreadsheetHandoffPath', () => {
  it('accepts spreadsheet extensions case-insensitively', () => {
    expect(isSpreadsheetHandoffPath('/tmp/model.xlsx')).toBe(true);
    expect(isSpreadsheetHandoffPath('outputs/Model.XLSM')).toBe(true);
    expect(isSpreadsheetHandoffPath('archives/Legacy Model.XLS')).toBe(true);
    expect(isSpreadsheetHandoffPath('data.csv')).toBe(true);
  });

  it('rejects non-spreadsheet paths', () => {
    expect(isSpreadsheetHandoffPath('/tmp/report.docx')).toBe(false);
    expect(isSpreadsheetHandoffPath('/tmp/notes.md')).toBe(false);
    expect(isSpreadsheetHandoffPath('no-extension')).toBe(false);
  });
});

describe('workbenchHandoffModeForPath', () => {
  it('supports spreadsheet, document, PDF, and slide workspaces', () => {
    expect(workbenchHandoffModeForPath('/tmp/model.xlsx')).toBe('spreadsheet');
    expect(workbenchHandoffModeForPath('/tmp/legacy.xls')).toBe('spreadsheet');
    expect(workbenchHandoffModeForPath('/tmp/memo.docx')).toBe('word');
    expect(workbenchHandoffModeForPath('/tmp/report.pdf')).toBe('word');
    expect(workbenchHandoffModeForPath('/tmp/deck.pptx')).toBe('slides');
  });
});

describe('citation Workbench handoff', () => {
  it('extracts an exact spreadsheet target from durable citation metadata', () => {
    expect(citationWorkbenchTarget({
      id: 'citation-1',
      location: '/tmp/Plan.xlsx',
      metadata: {
        sourcePath: '/tmp/Plan_v02.xlsx',
        modelId: 'model-live',
        sheetName: 'Inputs',
        cellRef: 'D4',
      },
    })).toEqual({
      path: '/tmp/Plan_v02.xlsx',
      mode: 'spreadsheet',
      modelId: 'model-live',
      anchor: { sheetName: 'Inputs', cellRef: 'D4' },
    });
  });

  it('opens an absolute spreadsheet range at its top cell', () => {
    expect(citationWorkbenchTarget({
      id: 'citation-range',
      location: '/tmp/Plan.xlsx',
      metadata: {
        sheetName: 'Revenue',
        cellRef: '$D$4:$E$17',
      },
    })?.anchor).toEqual({ sheetName: 'Revenue', cellRef: 'D4' });
  });

  it('leaves web citations for the generic source viewer and resolves local documents', () => {
    expect(citationWorkbenchTarget({ id: 'web', location: 'https://example.com/report' })).toBeNull();
    expect(citationWorkbenchTarget({ id: 'web-xlsx', location: 'https://example.com/report.xlsx' })).toBeNull();
    expect(citationWorkbenchTarget({ id: 'pdf', location: '/tmp/report.pdf' })).toEqual({
      path: '/tmp/report.pdf',
      mode: 'word',
      modelId: null,
      anchor: null,
    });
    expect(citationWorkbenchTarget({ id: 'slides', location: '/tmp/deck.pptx' })?.mode)
      .toBe('slides');
  });

  it('preserves a Slides part and object as a stable structural anchor', () => {
    expect(citationWorkbenchTarget({
      id: 'slide-object', location: '/tmp/report.pptm',
      metadata: { documentPart: 'ppt/slides/slide2.xml', shapeId: '5' },
    })?.artifactAnchor).toEqual({ kind: 'slides', part: 'ppt/slides/slide2.xml', shapeId: '5' });
    expect(citationWorkbenchTarget({
      id: 'slide-without-object', location: '/tmp/report.potx',
      metadata: { documentPart: 'ppt/slides/slide2.xml' },
    })?.artifactAnchor).toBeUndefined();
  });

  it('preserves a PDF page and region as a stable document anchor', () => {
    expect(citationWorkbenchTarget({
      id: 'pdf-region',
      location: '/tmp/report.pdf',
      pageNumber: 7,
      bbox: [72, 180, 320, 224],
      passageText: 'Cited sentence',
    })?.artifactAnchor).toEqual({
      kind: 'pdf',
      pageNumber: 7,
      bbox: [72, 180, 320, 224],
      text: 'Cited sentence',
    });
  });

  it('preserves a DOCX part and paragraph as a stable structural anchor', () => {
    expect(citationWorkbenchTarget({
      id: 'docx-paragraph',
      location: '/tmp/report.docx',
      passageText: 'Cash generation remained strong.',
      metadata: {
        documentPart: 'word/document.xml',
        paragraphId: 'AAAA0003',
        runStart: 0,
        runEnd: 1,
        bookmark: 'cash-flow',
      },
    })?.artifactAnchor).toEqual({
      kind: 'docx',
      part: 'word/document.xml',
      paragraphId: 'AAAA0003',
      runStart: 0,
      runEnd: 1,
      bookmark: 'cash-flow',
      text: 'Cash generation remained strong.',
    });
  });

  it('hands a PDF citation anchor to the opened Workbench session', async () => {
    mocks.artifactModeImport.mockResolvedValue({
      kind: 'word',
      path: '/tmp/report.pdf',
      title: 'report.pdf',
      format: 'pdf',
      summary: '2-page PDF',
      textPreview: 'Cited sentence',
      spreadsheet: null,
      document: { paragraphs: ['Cited sentence'], pageCount: 2 },
      slides: null,
    });

    await openCitationInWorkbench({
      projectId: 'p1',
      citation: {
        id: 'pdf-open',
        location: '/tmp/report.pdf',
        pageNumber: 2,
        bbox: [72, 180, 320, 224],
      },
    });

    expect(mocks.setPendingArtifactCitationTarget).toHaveBeenCalledWith({
      sessionId: expect.any(String),
      anchor: {
        kind: 'pdf',
        pageNumber: 2,
        bbox: [72, 180, 320, 224],
        text: null,
      },
    });
  });

  // A reader edit moves the Word session to memo_v02.docx; citations the
  // agent produced against memo.docx must still land in that session, not
  // import the unedited base file beside it.
  it('lands a citation to the base file in the Word session that moved past it', async () => {
    const edited = sessionFixture({
      id: 'artifact_word_edited',
      kind: 'word',
      title: 'memo_v02.docx',
      sourcePath: '/tmp/proj/memo_v02.docx',
      currentVersionId: 'artifact_word_edited:v2',
      versions: [
        {
          id: 'artifact_word_edited:v1', label: 'v1', createdAt: '2026-01-01T00:00:00.000Z',
          author: 'user', summary: 'Imported.', path: '/tmp/proj/memo.docx', title: 'memo.docx',
        },
        {
          id: 'artifact_word_edited:v2', label: 'v2 Current', createdAt: '2026-01-02T00:00:00.000Z',
          author: 'user', summary: 'Added a comment.', path: '/tmp/proj/memo_v02.docx',
          title: 'memo_v02.docx',
        },
      ],
    });
    mocks.workbenchListSessions.mockResolvedValue([edited]);
    mocks.artifactModeImport.mockResolvedValue({
      kind: 'word',
      path: '/tmp/proj/memo_v02.docx',
      title: 'memo_v02.docx',
      format: 'docx',
      summary: 'Imported document.',
      textPreview: 'Memo',
      document: { paragraphs: ['Memo'] },
      spreadsheet: null,
      slides: null,
    });

    const opened = await openCitationInWorkbench({
      projectId: 'p1',
      citation: {
        id: 'docx-base-path',
        location: '/tmp/proj/memo.docx',
        metadata: { documentPart: 'word/document.xml', paragraphId: 'AAAA0003' },
      },
    });

    expect(opened).toBe(true);
    const upsertRequest = mocks.workbenchUpsertSession.mock.calls[0][0] as {
      eventType: string;
      session: WorkbenchSession;
    };
    expect(upsertRequest.eventType).toBe('workbench.session_updated');
    expect(upsertRequest.session.id).toBe(edited.id);
    expect(mocks.setPendingArtifactCitationTarget).toHaveBeenCalledWith({
      sessionId: edited.id,
      anchor: expect.objectContaining({ kind: 'docx', paragraphId: 'AAAA0003' }),
    });
  });

  // The session's reader shows sourcePath (memo_v02.docx). A citation naming
  // the prior version must refresh THAT file, never re-import memo.docx over
  // the edited session's model.
  it('refreshes a prior-version citation from the session\'s current file, not the cited one', async () => {
    const edited = sessionFixture({
      id: 'artifact_word_edited',
      kind: 'word',
      title: 'memo_v02.docx',
      sourcePath: '/tmp/proj/memo_v02.docx',
      currentVersionId: 'artifact_word_edited:v2',
      importModel: {
        format: 'docx', summary: 'Edited document.', textPreview: 'Memo (edited)',
        document: { paragraphs: ['Memo (edited)'] }, spreadsheet: null, slides: null,
      },
      versions: [
        {
          id: 'artifact_word_edited:v1', label: 'v1', createdAt: '2026-01-01T00:00:00.000Z',
          author: 'user', summary: 'Imported.', path: '/tmp/proj/memo.docx', title: 'memo.docx',
        },
        {
          id: 'artifact_word_edited:v2', label: 'v2 Current', createdAt: '2026-01-02T00:00:00.000Z',
          author: 'user', summary: 'Added a comment.', path: '/tmp/proj/memo_v02.docx',
          title: 'memo_v02.docx',
        },
      ],
    });
    mocks.workbenchListSessions.mockResolvedValue([edited]);
    mocks.artifactModeImport.mockImplementation(async ({ path }: { path: string }) => ({
      kind: 'word',
      path,
      title: path.split('/').pop(),
      format: 'docx',
      summary: path.endsWith('_v02.docx') ? 'Edited document.' : 'Base document.',
      textPreview: path.endsWith('_v02.docx') ? 'Memo (edited)' : 'Memo (base)',
      document: { paragraphs: [path.endsWith('_v02.docx') ? 'Memo (edited)' : 'Memo (base)'] },
      spreadsheet: null,
      slides: null,
    }));

    await openCitationInWorkbench({
      projectId: 'p1',
      citation: { id: 'docx-base-path', location: '/tmp/proj/memo.docx' },
    });

    expect(mocks.artifactModeImport).not.toHaveBeenCalledWith(
      expect.objectContaining({ path: '/tmp/proj/memo.docx' })
    );
    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'word',
      path: '/tmp/proj/memo_v02.docx',
    });
    const upsertRequest = mocks.workbenchUpsertSession.mock.calls[0][0] as {
      session: WorkbenchSession;
    };
    expect(upsertRequest.session.sourcePath).toBe('/tmp/proj/memo_v02.docx');
    expect(upsertRequest.session.importModel?.textPreview).toBe('Memo (edited)');
  });

  it('opens a citation on its live model even when the citation path names an older version', async () => {
    mocks.workbenchListSessions.mockResolvedValue([
      sessionFixture({
        sourcePath: '/tmp/proj/Plan_v02.xlsx',
        importModel: importModelFixture('model-live'),
      }),
    ]);

    const opened = await openCitationInWorkbench({
      projectId: 'p1',
      citation: {
        id: 'citation-live',
        location: '/tmp/proj/Plan.xlsx',
        metadata: {
          modelId: 'model-live',
          sheetName: 'Inputs',
          cellRef: 'D4',
        },
      },
    });

    expect(opened).toBe(true);
    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    expect(mocks.setPendingSpreadsheetCitationTarget).toHaveBeenCalledWith({
      sessionId: 'artifact_spreadsheet_existing',
      sheetName: 'Inputs',
      cellRef: 'D4',
    });
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
    expect(mocks.setActiveWorkbenchMode).toHaveBeenCalledWith('spreadsheet');
  });
});

describe('openSpreadsheetInWorkbench', () => {
  it('opens and persists the XLSX identity returned by an XLS conversion', async () => {
    const source = '/tmp/proj/Legacy Model.XLS';
    const copy = '/tmp/proj/Legacy Model_v02.xlsx';
    mocks.artifactModeImport.mockResolvedValue({ ...importResponse(copy), convertedFrom: source });

    const session = await openSpreadsheetInWorkbench({ path: source, projectId: 'p1' });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({ kind: 'spreadsheet', path: source });
    expect(session.sourcePath).toBe(copy);
    expect(session.title).toBe('Legacy Model_v02.xlsx');
    expect(session.importModel?.format).toBe('xlsx');
    expect(session.importModel?.convertedFrom).toBe(source);
    expect(session.versions[0]?.path).toBe(copy);

    // Following the original file chip returns to the converted live model,
    // preserving edits instead of importing a second copy of the source.
    mocks.workbenchListSessions.mockResolvedValue([session]);
    const reopened = await openSpreadsheetInWorkbench({ path: source, projectId: 'p1' });
    expect(reopened.id).toBe(session.id);
    expect(reopened.sourcePath).toBe(copy);
    expect(mocks.artifactModeImport).toHaveBeenCalledTimes(1);
  });

  it('reuses a converted-copy session that appeared during the XLS import', async () => {
    const source = '/tmp/proj/legacy.xls';
    const copy = '/tmp/proj/legacy_v02.xlsx';
    const raced = sessionFixture({
      sourcePath: copy,
      importModel: { ...importModelFixture('model-live'), convertedFrom: source },
    });
    mocks.workbenchListSessions.mockResolvedValueOnce([]).mockResolvedValueOnce([raced]);
    mocks.artifactModeImport.mockResolvedValue({ ...importResponse(copy), convertedFrom: source });

    const opened = await openSpreadsheetInWorkbench({ path: source, projectId: 'p1' });

    expect(opened.id).toBe(raced.id);
    expect(opened.sourcePath).toBe(copy);
    expect(opened.importModel?.spreadsheet?.modelId).toBe('model-live');
  });

  it('imports the file, records a session_imported event, and navigates to Workbench', async () => {
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/proj/model.xlsx'));

    const session = await openSpreadsheetInWorkbench({
      path: '/tmp/proj/model.xlsx',
      projectId: 'p1',
    });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'spreadsheet',
      path: '/tmp/proj/model.xlsx',
    });
    expect(session.sourcePath).toBe('/tmp/proj/model.xlsx');
    expect(session.title).toBe('model.xlsx');
    expect(session.importModel?.spreadsheet?.modelId).toBe('model-1');
    const upsertRequest = mocks.workbenchUpsertSession.mock.calls[0][0] as {
      eventType: string;
    };
    expect(upsertRequest.eventType).toBe('workbench.session_imported');
    expect(mocks.upsertWorkbenchSession).toHaveBeenCalledWith(session);
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
  });

  it('resolves relative paths against the project working directory', async () => {
    mocks.artifactModeImport.mockResolvedValue(
      importResponse('/tmp/proj/outputs/model.xlsx')
    );

    await openSpreadsheetInWorkbench({ path: 'outputs/model.xlsx', projectId: 'p1' });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'spreadsheet',
      path: '/tmp/proj/outputs/model.xlsx',
    });
  });

  it('carries an exact spreadsheet citation target into Workbench', async () => {
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/proj/model.xlsx'));

    const session = await openSpreadsheetInWorkbench({
      path: '/tmp/proj/model.xlsx',
      projectId: 'p1',
      modelId: 'model-1',
      anchor: { sheetName: 'Revenue', cellRef: 'B2' },
    });

    expect(mocks.setPendingSpreadsheetCitationTarget).toHaveBeenCalledWith({
      sessionId: session.id,
      sheetName: 'Revenue',
      cellRef: 'B2',
    });
    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'spreadsheet',
      path: '/tmp/proj/model.xlsx',
      modelId: 'model-1',
    });
  });

  it('binds a recorded live model into a new session without a file re-import request', async () => {
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/proj/model.xlsx', 'model-live'));

    const session = await openArtifactInWorkbench({
      path: '/tmp/proj/model.xlsx',
      projectId: 'p1',
      modelId: 'model-live',
    });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'spreadsheet',
      path: '/tmp/proj/model.xlsx',
      modelId: 'model-live',
    });
    expect(session.importModel?.spreadsheet?.modelId).toBe('model-live');
  });

  it('rebinds a same-path session when artifact metadata names a different live model', async () => {
    const existing = sessionFixture({
      sourcePath: '/tmp/proj/model.xlsx',
      importModel: importModelFixture('model-stale'),
    });
    mocks.workbenchListSessions.mockResolvedValue([existing]);
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/proj/model.xlsx', 'model-live'));

    const session = await openArtifactInWorkbench({
      path: '/tmp/proj/model.xlsx',
      projectId: 'p1',
      modelId: 'model-live',
    });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'spreadsheet',
      path: '/tmp/proj/model.xlsx',
      modelId: 'model-live',
    });
    expect(session.id).toBe(existing.id);
    expect(session.importModel?.spreadsheet?.modelId).toBe('model-live');
  });

  it('opens a DOCX in a projectless Word Workbench session', async () => {
    mocks.artifactModeImport.mockResolvedValue({
      kind: 'word',
      path: '/tmp/proj/memo.docx',
      title: 'memo.docx',
      format: 'docx',
      summary: 'Imported document.',
      textPreview: 'Memo',
      document: { paragraphs: ['Memo'] },
      spreadsheet: null,
      slides: null,
    });

    const session = await openArtifactInWorkbench({
      path: '/tmp/proj/memo.docx',
      projectId: null,
    });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'word',
      path: '/tmp/proj/memo.docx',
    });
    expect(session.kind).toBe('word');
    expect(session.projectId).toBeNull();
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
    expect(mocks.setActiveWorkbenchMode).toHaveBeenCalledWith('word');
  });

  it('opens a raster image as a file-backed document session without text extraction', async () => {
    mocks.artifactModeImport.mockResolvedValue({
      kind: 'word', path: '/tmp/proj/flyer.png', title: 'flyer.png', format: 'png',
      summary: 'Image preview · 1200 × 1600 pixels', textPreview: '',
      document: null, spreadsheet: null, slides: null,
    });
    const session = await openArtifactInWorkbench({ path: 'flyer.png', projectId: 'p1' });
    expect(mocks.artifactModeImport).toHaveBeenCalledWith({ kind: 'word', path: '/tmp/proj/flyer.png' });
    expect(session.sourcePath).toBe('/tmp/proj/flyer.png');
    expect(session.importModel?.format).toBe('png');
    expect(session.importModel?.document).toBeNull();
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
  });

  it('opens a PDF as a Word projection and a PPTX in Slides', async () => {
    mocks.artifactModeImport
      .mockResolvedValueOnce({
        kind: 'word',
        path: '/tmp/proj/report.pdf',
        title: 'report.pdf',
        format: 'pdf',
        summary: 'Imported PDF document.',
        textPreview: 'Report text',
        document: { paragraphs: ['Report text'], pageCount: 1 },
        spreadsheet: null,
        slides: null,
      })
      .mockResolvedValueOnce({
        kind: 'slides',
        path: '/tmp/proj/deck.pptx',
        title: 'deck.pptx',
        format: 'pptx',
        summary: 'Imported slide deck.',
        textPreview: 'Opening slide',
        document: null,
        spreadsheet: null,
        slides: { slides: [{ number: 1, title: 'Opening', body: 'Slide body' }] },
      });

    const pdf = await openArtifactInWorkbench({
      path: '/tmp/proj/report.pdf',
      projectId: 'p1',
    });
    const slides = await openArtifactInWorkbench({
      path: '/tmp/proj/deck.pptx',
      projectId: 'p1',
    });

    expect(pdf.kind).toBe('word');
    expect(slides.kind).toBe('slides');
    expect(mocks.setActiveWorkbenchMode).toHaveBeenLastCalledWith('slides');
    expect(mocks.artifactModeImport).toHaveBeenNthCalledWith(1, {
      kind: 'word',
      path: '/tmp/proj/report.pdf',
    });
    expect(mocks.artifactModeImport).toHaveBeenNthCalledWith(2, {
      kind: 'slides',
      path: '/tmp/proj/deck.pptx',
    });
  });

  it('keeps the cited live model instead of refreshing it from disk', async () => {
    const existing = sessionFixture({ importModel: importModelFixture('model-live') });
    mocks.workbenchListSessions.mockResolvedValue([existing]);

    const session = await openSpreadsheetInWorkbench({
      path: '/abs/model.xlsx',
      projectId: 'p1',
      modelId: 'model-live',
      anchor: { sheetName: 'Revenue', cellRef: 'B2' },
    });

    expect(session.importModel?.spreadsheet?.modelId).toBe('model-live');
    expect(mocks.spreadsheetCanUndo).not.toHaveBeenCalled();
    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    const upsertRequest = mocks.workbenchUpsertSession.mock.calls[0][0] as {
      payload: Record<string, unknown>;
    };
    expect(upsertRequest.payload).toMatchObject({
      reopenedFrom: 'citation',
      preservedLiveModel: true,
    });
  });

  it('restores an existing live model without inferring a disk refresh', async () => {
    const existing = sessionFixture({ importModel: importModelFixture('model-old') });
    mocks.workbenchListSessions.mockResolvedValue([existing]);

    const session = await openSpreadsheetInWorkbench({
      path: '/abs/model.xlsx',
      projectId: 'p1',
    });

    expect(mocks.spreadsheetCanUndo).not.toHaveBeenCalled();
    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    expect(session.id).toBe(existing.id);
    expect(session.importModel?.spreadsheet?.modelId).toBe('model-old');
    expect(session.updatedAt).not.toBe(existing.updatedAt);
    const upsertRequest = mocks.workbenchUpsertSession.mock.calls[0][0] as {
      eventType: string;
      payload: Record<string, unknown>;
    };
    expect(upsertRequest.eventType).toBe('workbench.session_updated');
    expect(upsertRequest.payload.preservedLiveModel).toBe(true);
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
  });

  it('prefers the edited model when an interrupted reopen left an untouched duplicate', async () => {
    const untouched = sessionFixture({
      id: 'artifact_spreadsheet_newer',
      importModel: importModelFixture('model-untouched'),
      updatedAt: '2026-01-03T00:00:00.000Z',
    });
    const edited = sessionFixture({
      id: 'artifact_spreadsheet_edited',
      importModel: importModelFixture('model-edited'),
      updatedAt: '2026-01-02T00:00:00.000Z',
    });
    mocks.workbenchListSessions.mockResolvedValue([untouched, edited]);
    mocks.spreadsheetCanUndo.mockImplementation(async (modelId: string) => ({
      undo: false,
      redo: false,
      persistedEdits: modelId === 'model-edited',
    }));

    const session = await openSpreadsheetInWorkbench({
      path: '/abs/model.xlsx',
      projectId: 'p1',
    });

    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    expect(session.id).toBe(edited.id);
    expect(session.importModel?.spreadsheet?.modelId).toBe('model-edited');
    expect(mocks.spreadsheetCanUndo).toHaveBeenCalledTimes(2);
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
  });

  it('does not turn a session-list failure into a destructive fresh import', async () => {
    mocks.workbenchListSessions.mockRejectedValue(new Error('database unavailable'));

    await expect(openSpreadsheetInWorkbench({
      path: '/abs/model.xlsx',
      projectId: 'p1',
    })).rejects.toThrow('database unavailable');

    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    expect(mocks.workbenchUpsertSession).not.toHaveBeenCalled();
  });

  it('single-flights concurrent handoffs for the same path', async () => {
    let releaseImport: (value: ReturnType<typeof importResponse>) => void = () => undefined;
    mocks.artifactModeImport.mockImplementation(
      () => new Promise((resolve) => (releaseImport = resolve))
    );

    const first = openSpreadsheetInWorkbench({ path: '/tmp/proj/model.xlsx', projectId: 'p1' });
    const second = openSpreadsheetInWorkbench({ path: '/tmp/proj/model.xlsx', projectId: 'p1' });
    // The import starts only after the session-list check resolves — wait
    // for it before releasing, or the deferred resolver is still the no-op.
    await vi.waitFor(() => expect(mocks.artifactModeImport).toHaveBeenCalledTimes(1));
    releaseImport(importResponse('/tmp/proj/model.xlsx'));

    const [a, b] = await Promise.all([first, second]);
    expect(a).toBe(b);
    expect(mocks.artifactModeImport).toHaveBeenCalledTimes(1);
    expect(mocks.workbenchUpsertSession).toHaveBeenCalledTimes(1);

    // The in-flight entry clears after settling: the next call runs fresh.
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/proj/model.xlsx'));
    mocks.workbenchListSessions.mockResolvedValue([]);
    await openSpreadsheetInWorkbench({ path: '/tmp/proj/model.xlsx', projectId: 'p1' });
    expect(mocks.artifactModeImport).toHaveBeenCalledTimes(2);
  });

  it('reuses a session that appeared while the import ran instead of duplicating', async () => {
    const raced = sessionFixture({
      sourcePath: '/tmp/proj/model.xlsx',
      importModel: importModelFixture('model-live'),
    });
    mocks.workbenchListSessions
      .mockResolvedValueOnce([]) // pre-import check: nothing yet
      .mockResolvedValueOnce([raced]); // post-import re-check: another flow won
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/proj/model.xlsx'));

    const session = await openSpreadsheetInWorkbench({
      path: '/tmp/proj/model.xlsx',
      projectId: 'p1',
    });

    expect(session.id).toBe(raced.id);
    const upsertRequest = mocks.workbenchUpsertSession.mock.calls[0][0] as {
      eventType: string;
      session: WorkbenchSession;
    };
    expect(upsertRequest.eventType).toBe('workbench.session_updated');
    expect(upsertRequest.session.id).toBe(raced.id);
    expect(upsertRequest.session.importModel?.spreadsheet?.modelId).toBe('model-live');
  });

  it('opens an absolute spreadsheet in Workbench without a Workroom project', async () => {
    mocks.artifactModeImport.mockResolvedValue(importResponse('/tmp/model.xlsx'));

    const session = await openSpreadsheetInWorkbench({
      path: '/tmp/model.xlsx',
      projectId: null,
    });

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({
      kind: 'spreadsheet',
      path: '/tmp/model.xlsx',
    });
    expect(session.projectId).toBeNull();
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
  });

  it('rejects non-spreadsheet paths', async () => {
    await expect(
      openSpreadsheetInWorkbench({ path: '/tmp/report.docx', projectId: 'p1' })
    ).rejects.toThrow(/spreadsheet/i);
    expect(mocks.setActiveTab).not.toHaveBeenCalled();
  });

  it("rejects '~/' paths instead of joining them onto the working directory", async () => {
    await expect(
      openSpreadsheetInWorkbench({ path: '~/models/model.xlsx', projectId: 'p1' })
    ).rejects.toThrow(/~/);
    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    expect(mocks.setActiveTab).not.toHaveBeenCalled();
  });
});

describe('adoptSavedVersion', () => {
  it('moves the open document session onto the agent\'s saved sibling, keeping its id and thread', async () => {
    const opened = sessionFixture({
      id: 'artifact_pdf_w9', kind: 'word', title: 'w9-form.pdf', sourcePath: '/tmp/proj/w9-form.pdf',
      threadId: 'workroom-thread-1', currentVersionId: 'artifact_pdf_w9:v1',
      importModel: { format: 'pdf', summary: 'Imported PDF document.', textPreview: '' },
      versions: [{ id: 'artifact_pdf_w9:v1', label: 'v1 Current', createdAt: '2026-01-01T00:00:00.000Z', author: 'user', summary: 'Imported.' }],
    });
    mocks.artifactModeImport.mockResolvedValue({
      kind: 'word', path: '/tmp/proj/w9-form_v03.pdf', title: 'w9-form_v03.pdf', format: 'pdf',
      summary: 'Imported PDF document.', textPreview: '', document: null, spreadsheet: null, slides: null,
    });

    const adopted = await adoptSavedVersion(opened, '/tmp/proj/w9-form_v03.pdf');

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({ kind: 'word', path: '/tmp/proj/w9-form_v03.pdf' });
    expect(adopted).toMatchObject({ id: 'artifact_pdf_w9', threadId: 'workroom-thread-1', sourcePath: '/tmp/proj/w9-form_v03.pdf' });
    expect(adopted.importModel?.format).toBe('pdf');
    const latest = adopted.versions.at(-1)!;
    expect(latest).toMatchObject({ author: 'agent', path: '/tmp/proj/w9-form_v03.pdf' });
    expect(adopted.currentVersionId).toBe(latest.id);
    // The earlier file stays a version of the same session.
    expect(adopted.versions[0].path).toBe('/tmp/proj/w9-form.pdf');
    expect(mocks.workbenchUpsertSession).toHaveBeenCalledTimes(1);
    expect(mocks.workbenchUpsertSession).toHaveBeenCalledWith(expect.objectContaining({
      eventType: 'workbench.artifact_exported', actor: 'agent',
    }));
    expect(mocks.workbenchUpsertSession).not.toHaveBeenCalledWith(expect.objectContaining({ eventType: 'workbench.session_imported' }));
    expect(mocks.upsertWorkbenchSession).toHaveBeenCalledWith(adopted);
  });

  it('selects a file the session already holds, keeping that version\'s author, summary and saves', async () => {
    // The agent edited memo.docx in place; the user's typing then forked the
    // session to memo_v02.docx. The memo.docx chip moves back to the user's
    // import entry as a version select would; it never re-attributes it.
    const imported = { id: 'artifact_docx_memo:v1', label: 'v1', createdAt: '2026-01-01T00:00:00.000Z', author: 'user' as const, summary: 'Imported.', path: '/tmp/proj/memo.docx', title: 'memo.docx', format: 'docx' };
    const fork = { id: 'artifact_docx_memo:fork', label: 'v2 Current', createdAt: '2026-01-02T00:00:00.000Z', author: 'user' as const, summary: 'Saved in the reader.', path: '/tmp/proj/memo_v02.docx', title: 'memo_v02.docx', format: 'docx', saves: 3, lastSavedAt: '2026-01-02T00:00:00.000Z' };
    const opened = sessionFixture({
      id: 'artifact_docx_memo', kind: 'word', title: 'memo_v02.docx', sourcePath: '/tmp/proj/memo_v02.docx',
      currentVersionId: fork.id,
      importModel: { format: 'docx', summary: 'Imported Word document.', textPreview: '' },
      versions: [imported, fork],
    });
    mocks.artifactModeImport.mockResolvedValue({
      kind: 'word', path: '/tmp/proj/memo.docx', title: 'memo.docx', format: 'docx',
      summary: 'Imported Word document.', textPreview: 'Edited by the agent.', document: null, spreadsheet: null, slides: null,
    });

    // The run recorded the relative path it was given.
    const selected = await adoptSavedVersion(opened, '/tmp/proj/./memo.docx');

    expect(mocks.artifactModeImport).toHaveBeenCalledWith({ kind: 'word', path: '/tmp/proj/memo.docx' });
    expect(selected).toMatchObject({ id: 'artifact_docx_memo', sourcePath: '/tmp/proj/memo.docx', currentVersionId: imported.id });
    expect(selected.importModel?.textPreview).toBe('Edited by the agent.');
    expect(selected.versions).toHaveLength(2);
    expect(selected.versions[0]).toMatchObject({ author: 'user', summary: 'Imported.', path: '/tmp/proj/memo.docx' });
    expect(selected.versions[1]).toMatchObject({ author: 'user', summary: 'Saved in the reader.', saves: 3 });
    expect(mocks.workbenchUpsertSession).toHaveBeenCalledTimes(1);
    expect(mocks.workbenchUpsertSession).toHaveBeenCalledWith(expect.objectContaining({ eventType: 'workbench.version_selected' }));
    expect(mocks.workbenchUpsertSession).not.toHaveBeenCalledWith(expect.objectContaining({ eventType: 'workbench.artifact_exported' }));
  });
});

// Windows round 3 finding #10b: extended-length prefixes from canonicalized
// Rust paths must strip at the handoff boundary — anchor clicks silently
// no-oped on `\\?\C:\...` source paths.
describe('normalizeExtendedPath', () => {
  it('strips Windows extended-length prefixes and preserves everything else', () => {
    expect(normalizeExtendedPath('\\\\?\\C:\\Users\\jon10\\model.xlsx')).toBe(
      'C:\\Users\\jon10\\model.xlsx'
    );
    expect(normalizeExtendedPath('\\\\?\\UNC\\server\\share\\model.xlsx')).toBe(
      '\\\\server\\share\\model.xlsx'
    );
    expect(normalizeExtendedPath('/Users/example/model.xlsx')).toBe('/Users/example/model.xlsx');
    expect(normalizeExtendedPath('C:\\plain\\model.xlsx')).toBe('C:\\plain\\model.xlsx');
  });
});

describe('Workroom output handoff', () => {
  const args = { path: '/abs/./model.xlsx', projectId: 'p1', modelId: 'older', threadId: 'origin' };

  it('adopts the source thread without reimporting or moving an open workbook', async () => {
    const session = sessionFixture({ projectId: 'p2', threadId: 'previous', importModel: importModelFixture('live') });
    mocks.openSessions[session.id] = session;
    const expected = { ...session, threadId: 'origin' };
    expect(await openOutputInWorkbench(args)).toEqual(expected);
    expect(mocks.artifactModeImport).not.toHaveBeenCalled();
    expect(mocks.workbenchUpsertSession).toHaveBeenCalledWith(expect.objectContaining({
      session: expected, actor: 'user', payload: { threadId: 'origin' },
    }));
    expect(mocks.setActiveWorkbenchSession).toHaveBeenCalledWith('p1', 'spreadsheet', session.id);
    expect(mocks.setWorkmateCollapsed).toHaveBeenCalledWith(false);
    expect(mocks.setActiveTab).toHaveBeenCalledWith('workbench');
  });

  it('leaves an in-flight Workbench conversation attached', async () => {
    const session = sessionFixture({ threadId: 'previous' });
    mocks.openSessions[session.id] = session;
    mocks.running['workmate-run:previous'] = { isRunning: true };
    await expect(openOutputInWorkbench(args)).rejects.toThrow('Stop the current Workbench run');
    expect(mocks.workbenchUpsertSession).not.toHaveBeenCalled();
    expect(mocks.setActiveTab).not.toHaveBeenCalled();
  });

  it('does not navigate or change the open tab if adoption fails', async () => {
    const session = sessionFixture();
    mocks.openSessions[session.id] = session;
    mocks.workbenchUpsertSession.mockRejectedValueOnce(new Error('Ledger unavailable'));
    await expect(openOutputInWorkbench(args)).rejects.toThrow('Ledger unavailable');
    expect(mocks.upsertWorkbenchSession).not.toHaveBeenCalled();
    expect(mocks.setActiveTab).not.toHaveBeenCalled();
  });
});
