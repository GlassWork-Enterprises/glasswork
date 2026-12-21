import { describe, expect, it } from 'vitest';
import {
  appendWorkbenchCommandRecord,
  artifactDocumentVersions,
  artifactRecoveryCandidates,
  artifactVersionOrdinal,
  firstAvailableVersion,
  workbenchModeForPath,
  workbenchModeFileExtensions,
  workbenchAllFileExtensions,
  buildFormulaDependencyGraph,
  newWorkbenchSession,
  extractCellReferences,
  formulaDirectDependents,
  formulaDependencyClosure,
  isVersionSibling,
  isWorkbenchMode,
  nextSpreadsheetCell,
  promoteArtifactExport,
  selectArtifactVersion,
  sourceDrilldownAvailable,
  unsupportedWorkbenchFileTypeMessage,
  type SpreadsheetBounds,
} from '@/lib/workbench';

describe('Workbench domain contracts', () => {
  it('recognizes only center-pane artifact modes', () => {
    expect(isWorkbenchMode('spreadsheet')).toBe(true);
    expect(isWorkbenchMode('word')).toBe(true);
    expect(isWorkbenchMode('slides')).toBe(true);
    expect(isWorkbenchMode('grounded_research')).toBe(false);
  });

  it('detects artifact modes from uploaded file paths', () => {
    expect(workbenchModeForPath('/tmp/model.xlsx')).toBe('spreadsheet');
    expect(workbenchModeForPath('/tmp/Legacy Model.XLS')).toBe('spreadsheet');
    expect(workbenchModeForPath('/tmp/brief.DOCX')).toBe('word');
    expect(workbenchModeForPath('/tmp/deck.pptx')).toBe('slides');
    for (const extension of ['png', 'jpg', 'JPEG']) {
      expect(workbenchModeForPath(`/tmp/flyer.${extension}`)).toBe('word');
    }
    expect(workbenchModeForPath('/tmp/notes.txt')).toBeNull();
  });

  it('includes legacy Excel files in spreadsheet and combined import filters', () => {
    expect(workbenchModeFileExtensions('spreadsheet')).toContain('xls');
    expect(workbenchAllFileExtensions()).toContain('xls');
  });

  it('uses product-level unsupported-file copy', () => {
    expect(unsupportedWorkbenchFileTypeMessage('/tmp/report.pdf')).toBe(
      'Could not import document model: PDF is currently an unsupported file type within Workbench.'
    );
  });

  it('keeps exact source drilldown separate from provider-derived data', () => {
    const session = newWorkbenchSession({
      id: 'artifact_spreadsheet_test',
      kind: 'spreadsheet',
      projectId: 'project-1',
      now: '2026-06-25T12:00:00.000Z',
    });

    const exact = session.provenance.find((item) => item.provenanceState === 'exact_source');
    const providerDerived = session.provenance.find((item) => item.provenanceState === 'provider_derived');

    expect(exact?.connector?.connectorId).toBe('glassfilings');
    expect(sourceDrilldownAvailable(exact!)).toBe(true);
    expect(providerDerived?.connector?.connectorId).toBe('capiq');
    expect(sourceDrilldownAvailable(providerDerived!)).toBe(false);
  });

  it('does not seed opened files with demo model metadata', () => {
    const session = newWorkbenchSession({
      id: 'artifact_spreadsheet_imported',
      kind: 'spreadsheet',
      projectId: 'project-1',
      sourcePath: '/tmp/model.xlsx',
      now: '2026-06-25T12:00:00.000Z',
    });

    expect(session.patches).toHaveLength(0);
    expect(session.comments).toHaveLength(0);
    expect(session.links).toHaveLength(0);
    expect(session.provenance).toHaveLength(0);
  });

  it('seeds no demo slide metadata or document links', () => {
    const session = newWorkbenchSession({
      id: 'artifact_slides_new',
      kind: 'slides',
      projectId: 'project-1',
      now: '2026-06-25T12:00:00.000Z',
    });

    expect(session.patches).toHaveLength(0);
    expect(session.comments).toHaveLength(0);
    expect(session.links).toHaveLength(0);
    expect(session.provenance).toHaveLength(0);
  });

  it('derives the current version from a versioned filename, including persisted stale labels', () => {
    const session = newWorkbenchSession({
      id: 'artifact_spreadsheet_v2',
      kind: 'spreadsheet',
      projectId: 'project-1',
      sourcePath: '/tmp/Banana_Business_Plan_v02.xlsx',
      now: '2026-06-25T12:00:00.000Z',
    });
    expect(session.currentVersionId).toBe('artifact_spreadsheet_v2:v2');
    expect(artifactDocumentVersions(session)[0]?.label).toBe('v2 Current');

    session.versions[0].label = 'v1 Current';
    expect(artifactDocumentVersions(session)[0]?.label).toBe('v2 Current');
  });

  it('extracts formula precedents and dependents', () => {
    expect(extractCellReferences('=SUM(A1:B2)+$C$3')).toEqual(['A1:B2', 'C3']);

    const graph = buildFormulaDependencyGraph([
      { cell: 'D6', formula: '=A1+B2' },
      { cell: 'E6', formula: '=D6*2' },
    ]);

    expect(graph.precedentsByCell.D6).toEqual(['A1', 'B2']);
    expect(graph.dependentsByCell.D6).toEqual(['E6']);
  });

  it('keeps a range as one precedent while matching every contained cell', () => {
    const graph = buildFormulaDependencyGraph([
      { cell: 'J10', formula: '=SUM(I4:I11)' },
    ]);

    expect(graph.precedentsByCell.J10).toEqual(['I4:I11']);
    expect(formulaDirectDependents(graph, 'I4')).toEqual(['J10']);
    expect(formulaDirectDependents(graph, 'I8')).toEqual(['J10']);
    expect(formulaDirectDependents(graph, 'I11')).toEqual(['J10']);
    expect(formulaDirectDependents(graph, 'I12')).toEqual([]);
  });

  it('walks every downstream dependent once while preserving direct graph edges', () => {
    const graph = buildFormulaDependencyGraph([
      { cell: 'E7', formula: '=D7*2' },
      { cell: 'E9', formula: '=SUM(E2:E7)' },
      { cell: 'H7', formula: '=E7-G7' },
      { cell: 'H9', formula: '=SUM(H2:H7)' },
      { cell: 'D7', formula: '=H9' }, // cycle guard
    ]);

    expect(graph.dependentsByCell.D7).toEqual(['E7']);
    expect(formulaDependencyClosure(graph, 'D7', 'dependents')).toEqual([
      'E7',
      'H7',
      'E9',
      'H9',
    ]);
  });

  it('normalizes reversed range bounds and deduplicates overlapping dependents in order', () => {
    const graph = buildFormulaDependencyGraph([
      { cell: 'J10', formula: '=SUM($D$5:B3)+C4' },
      { cell: 'K10', formula: '=SUM(B3:D5)' },
    ]);

    expect(graph.precedentsByCell.J10).toEqual(['D5:B3', 'C4']);
    for (const ref of ['B3', 'C4', 'D5']) {
      expect(formulaDirectDependents(graph, ref)).toEqual(['J10', 'K10']);
    }
    for (const ref of ['A4', 'E4', 'C2', 'C6']) {
      expect(formulaDirectDependents(graph, ref)).toEqual([]);
    }
  });

  it('steps spreadsheet selection with arrow keys and clamps at the bounds', () => {
    const bounds: SpreadsheetBounds = { minColumn: 3, maxColumn: 7, minRow: 6, maxRow: 11 };
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowRight', false)).toBe('F8');
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowLeft', false)).toBe('D8');
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowDown', false)).toBe('E9');
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowUp', false)).toBe('E7');
    expect(nextSpreadsheetCell(bounds, 'D6', 'ArrowLeft', false)).toBe('D6');
    expect(nextSpreadsheetCell(bounds, 'D6', 'ArrowUp', false)).toBe('D6');
    expect(nextSpreadsheetCell(bounds, 'H11', 'ArrowRight', false)).toBe('H11');
    expect(nextSpreadsheetCell(bounds, 'H11', 'ArrowDown', false)).toBe('H11');
  });

  it('jumps spreadsheet selection to the sheet edges with ctrl-arrow', () => {
    const bounds: SpreadsheetBounds = { minColumn: 3, maxColumn: 7, minRow: 6, maxRow: 11 };
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowRight', true)).toBe('H8');
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowLeft', true)).toBe('D8');
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowDown', true)).toBe('E11');
    expect(nextSpreadsheetCell(bounds, 'E8', 'ArrowUp', true)).toBe('E6');
  });

  it('recovers from an unparseable current cell at the sheet origin', () => {
    const bounds: SpreadsheetBounds = { minColumn: 0, maxColumn: 2, minRow: 1, maxRow: 3 };
    expect(nextSpreadsheetCell(bounds, 'not-a-cell', 'ArrowDown', false)).toBe('A2');
    expect(nextSpreadsheetCell(bounds, 'not-a-cell', 'ArrowRight', true)).toBe('C1');
  });

  it('records bottom-bar commands without inventing a restorable document version', () => {
    const session = newWorkbenchSession({
      id: 'artifact_word_test',
      kind: 'word',
      projectId: 'project-1',
      now: '2026-06-25T12:00:00.000Z',
    });
    const updated = appendWorkbenchCommandRecord(session, 'Redline the revenue paragraph.');

    expect(updated.commands).toHaveLength(1);
    expect(updated.versions).toHaveLength(1);
    expect(updated.versions.at(-1)?.label).toBe('v1 Current');
    expect(updated.currentVersionId).toBe('artifact_word_test:v1');
  });

  it('promotes an export filename to the live title and a file-backed version', () => {
    const session = newWorkbenchSession({
      id: 'artifact_sheet_test',
      kind: 'spreadsheet',
      projectId: 'project-1',
      sourcePath: '/tmp/test.xlsx',
      now: '2026-06-25T12:00:00.000Z',
    });

    const exported = promoteArtifactExport(
      session,
      '/tmp/test_v02.xlsx',
      'xlsx',
      { now: '2026-06-25T12:05:00.000Z' }
    );

    expect(exported.title).toBe('test_v02.xlsx');
    expect(exported.sourcePath).toBe('/tmp/test_v02.xlsx');
    expect(exported.versions.map((version) => version.label)).toEqual(['v1', 'v2 Current']);
    expect(exported.versions.at(-1)?.path).toBe('/tmp/test_v02.xlsx');
  });

  // Each reader save is its own ledger row, written in the upsert that
  // carries this projection; the version only counts them, so the Version
  // history can show a working version's autosaves as one entry.
  it('counts reader saves into one version, restarts at a new version, and never guesses a count', () => {
    const opened = newWorkbenchSession({
      id: 'artifact_word_saves',
      kind: 'word',
      projectId: 'project-1',
      sourcePath: '/tmp/memo.docx',
      now: '2026-09-30T12:00:00.000Z',
    });
    const save = (session: typeof opened, path: string, now: string, summary = 'Edited a paragraph') =>
      promoteArtifactExport(session, path, 'docx', { summary, now, readerSave: true });
    let session = save(opened, '/tmp/memo_v02.docx', '2026-09-30T12:00:02.000Z');
    for (let second = 4; second <= 60; second += 2) {
      session = save(session, '/tmp/memo_v02.docx', `2026-09-30T12:00:${String(second).padStart(2, '0')}.000Z`);
    }
    session = save(session, '/tmp/memo_v02.docx', '2026-09-30T12:01:05.000Z', 'Undid the last change');
    const working = session.versions.at(-1)!;
    expect(session.versions).toHaveLength(2);
    expect(working).toMatchObject({
      path: '/tmp/memo_v02.docx',
      createdAt: '2026-09-30T12:00:02.000Z',
      saves: 31,
      lastSavedAt: '2026-09-30T12:01:05.000Z',
      summary: 'Undid the last change',
    });
    // The opened document holds no reader save.
    expect(session.versions[0].saves).toBeUndefined();

    // The next working version starts its own count; the last one keeps its.
    const next = save(session, '/tmp/memo_v03.docx', '2026-09-30T13:00:00.000Z');
    expect(next.versions.map((version) => version.saves)).toEqual([undefined, 31, 1]);
    // An export records no reader save, and one over a counted version
    // drops the count, which no longer describes that file.
    const exported = promoteArtifactExport(next, '/tmp/memo_v03.docx', 'docx', { now: '2026-09-30T13:05:00.000Z' });
    expect(exported.versions.at(-1)?.saves).toBeUndefined();
    expect(exported.versions.at(-1)?.lastSavedAt).toBeUndefined();
    // A version recorded before the count existed never starts one mid-way.
    const legacy = save(exported, '/tmp/memo_v03.docx', '2026-09-30T13:06:00.000Z');
    expect(legacy.versions.at(-1)?.saves).toBeUndefined();
  });

  it('navigates file-backed versions and drops legacy command-only pseudo-versions', () => {
    const session = promoteArtifactExport(
      newWorkbenchSession({
        id: 'artifact_sheet_test',
        kind: 'spreadsheet',
        projectId: 'project-1',
        sourcePath: '/tmp/test.xlsx',
        now: '2026-06-25T12:00:00.000Z',
      }),
      '/tmp/test_v02.xlsx',
      'xlsx',
      { now: '2026-06-25T12:05:00.000Z' }
    );
    session.versions.splice(1, 0, {
      id: 'legacy-command-version',
      label: 'v2',
      createdAt: '2026-06-25T12:03:00.000Z',
      author: 'agent',
      summary: 'Legacy chat command.',
    });
    const original = artifactDocumentVersions(session)[0]!;

    const selected = selectArtifactVersion(session, original.id, {
      title: 'test.xlsx',
      sourcePath: '/tmp/test.xlsx',
      importModel: null,
    });

    expect(selected.currentVersionId).toBe(original.id);
    expect(selected.versions).toHaveLength(2);
    expect(selected.versions.map((version) => version.label)).toEqual(['v1 Current', 'v2']);
  });

  // The current version's file was deleted outside the app. The session
  // still names the versions that came before it; these two functions pick
  // the one to offer, and they may only offer a file somebody checked.
  it('offers the newest surviving version when the current version file is gone', () => {
    const session = promoteArtifactExport(
      promoteArtifactExport(
        newWorkbenchSession({
          id: 'artifact_word_recovery',
          kind: 'word',
          projectId: 'project-1',
          sourcePath: '/tmp/review.docx',
          now: '2026-09-01T12:00:00.000Z',
        }),
        '/tmp/review_v02.docx',
        'docx',
        { now: '2026-09-01T12:05:00.000Z' }
      ),
      '/tmp/review_v03.docx',
      'docx',
      { now: '2026-09-01T12:09:00.000Z' }
    );
    session.versions.splice(1, 0, {
      id: 'legacy-command-version',
      label: 'v2',
      createdAt: '2026-09-01T12:02:00.000Z',
      author: 'agent',
      summary: 'Legacy chat command.',
    });

    const candidates = artifactRecoveryCandidates(session, '/tmp/review_v03.docx');
    // Newest first, the missing file excluded, no command-only entry.
    expect(candidates.map((version) => version.path)).toEqual([
      '/tmp/review_v02.docx',
      '/tmp/review.docx',
    ]);

    // v02 was deleted with v03; v01 survived.
    expect(firstAvailableVersion(candidates, new Map([
      ['/tmp/review_v02.docx', false],
      ['/tmp/review.docx', true],
    ]))?.path).toBe('/tmp/review.docx');

    // The newest survivor wins when more than one is on disk.
    expect(firstAvailableVersion(candidates, new Map([
      ['/tmp/review_v02.docx', true],
      ['/tmp/review.docx', true],
    ]))?.path).toBe('/tmp/review_v02.docx');

    // Nothing on disk is a dead end, and it is reported as one.
    expect(firstAvailableVersion(candidates, new Map([
      ['/tmp/review_v02.docx', false],
      ['/tmp/review.docx', false],
    ]))).toBeNull();

    // An unprobed candidate is never offered: absence of a probe is not
    // evidence the file is there.
    expect(firstAvailableVersion(candidates, new Map())).toBeNull();
    expect(firstAvailableVersion(candidates, new Map([['/tmp/review_v02.docx', false]]))).toBeNull();
  });
});

describe('promoteArtifactExport author', () => {
  it('records the user by default and the agent when told', () => {
    const opened = newWorkbenchSession({ id: 'artifact_pdf_author', kind: 'word', sourcePath: '/tmp/w9-form.pdf' });
    expect(promoteArtifactExport(opened, '/tmp/w9-form_v02.pdf', 'pdf').versions.at(-1)?.author).toBe('user');
    expect(promoteArtifactExport(opened, '/tmp/w9-form_v02.pdf', 'pdf', { author: 'agent' }).versions.at(-1)?.author).toBe('agent');
  });
});

describe('isVersionSibling', () => {
  it.each([
    ['/a/w9-form.pdf', '/a/w9-form_v03.pdf', true],
    ['/a/w9-form_v02.pdf', '/a/w9-form_v03.pdf', true],
    ['/a/junior-academy-proposal.pdf', '/a/junior-academy-proposal_editable.docx', false],
    ['/a/w9-form.pdf', '/b/w9-form_v03.pdf', false],
    // Case-sensitive, as artifactVersionOrdinal and the Rust owner read it.
    ['/a/w9-form.pdf', '/a/w9-form_V03.pdf', false],
    ['/a/w9-form.pdf', '/a/w9-form.pdf', false],
    [null, '/a/w9-form_v03.pdf', false],
    // Rust records a relative tool path joined onto the cwd unnormalized
    // (path_util::resolve_path), and canonicalized Windows paths carry an
    // extended-length prefix; both still name the same folder.
    ['/a/memo.docx', '/a/./memo_v02.docx', true],
    ['/a/memo.docx', '/a/b/../memo_v02.docx', true],
    ['C:\\a\\memo.docx', '\\\\?\\C:\\a\\memo_v02.docx', true],
    ['\\\\server\\share\\memo.docx', '\\\\?\\UNC\\server\\share\\memo_v02.docx', true],
    ['/a/b/memo.docx', '/a/b/../memo_v02.docx', false],
    // The same file spelled another way is not a sibling of itself.
    ['/a/memo.docx', '/a/./memo.docx', false],
  ] as const)('reads %s and %s as siblings: %s', (source, candidate, expected) => {
    expect(isVersionSibling(source, candidate)).toBe(expected);
  });
});

describe('artifactVersionOrdinal', () => {
  // The same rows as `version_number_for_path`'s table in
  // apps/desktop/src-tauri/src/storage/artifact_versions.rs. Rust allocates
  // the next version filename, so its semantics are the ones that count; two
  // frontend readers used to carry an `/i` flag Rust has never had, which made
  // `Report_V2.docx` version 2 in the UI and version 1 on disk.
  const table: Array<[string, number | null]> = [
    ['deck.pptx', 1],
    ['deck_v02.pptx', 2],
    ['deck_v100.pptx', 100],
    ['Report_V2.docx', 1],
    ['Report_v2.docx', 2],
    ['/tmp/nested/model_v07.xlsx', 7],
    ['no-extension_v3', 3],
  ];

  it.each(table)('reads %s as version %s', (path, expected) => {
    expect(artifactVersionOrdinal(path)).toBe(expected);
  });

  it('is case-sensitive, matching the Rust owner', () => {
    expect(artifactVersionOrdinal('Report_V2.docx')).toBe(1);
    expect(artifactVersionOrdinal('Report_v2.docx')).toBe(2);
  });
});


it('records a background saved version without activating it over a newer editor', () => {
  const opened = newWorkbenchSession({ id: 'background-doc', kind: 'word', projectId: 'project-1', sourcePath: '/tmp/memo.docx', now: '2026-11-01T00:00:00Z' });
  const next = promoteArtifactExport(opened, '/tmp/memo_v02.docx', 'docx', { readerSave: true, activate: false });
  expect(next.sourcePath).toBe(opened.sourcePath);
  expect(next.title).toBe(opened.title);
  expect(next.currentVersionId).toBe(opened.currentVersionId);
  expect(next.versions.at(-1)).toMatchObject({ path: '/tmp/memo_v02.docx', saves: 1 });
  expect(next.versions.at(-1)?.label).not.toContain('Current');
  expect(next.versions.filter((version) => version.label.includes('Current'))).toHaveLength(1);
});
