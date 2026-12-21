import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import { workbenchAllFileExtensions, type WorkbenchMode } from '@/lib/workbench';
import { describe, expect, it } from 'vitest';
import {
  artifactWorkbenchHandoff,
  buildVersionedArtifactCheckpoint,
  grArtifactWarning,
  isGlassworkProvenanceSheet,
  splitCheckpointPreview,
} from './artifactCheckpoints';

describe('grArtifactWarning', () => {
  it('flags an unsupported grounded draft', () => {
    expect(grArtifactWarning('memo', { unsupported: true })).toBe(
      'This draft reflects that the available sources did not fully support the request.'
    );
  });

  it('keeps the audio-briefing review caveat', () => {
    expect(grArtifactWarning('audio_briefing', null)).toBe(
      'Audio generated; review the script and cited sources before sharing.'
    );
  });

  it('carries no caveat for ordinary grounded drafts', () => {
    expect(grArtifactWarning('memo', null)).toBeNull();
    expect(grArtifactWarning('briefing', {})).toBeNull();
  });
});

describe('buildVersionedArtifactCheckpoint', () => {
  const record = (metadataJson: string): ArtifactVersionRecord => ({
    id: 'v1',
    surface: 'workroom',
    title: 'model_v2.xlsx',
    artifactType: 'xlsx',
    path: '/tmp/outputs/model_v2.xlsx',
    sourcePath: null,
    previewText: 'Sheets: 2026 Projections',
    versionType: 'draft',
    versionNumber: 2,
    metadataJson,
    createdAt: 1_752_600_000,
  });

  // The 'Unverified draft' / 'Needs verification' / 'Verified' badge
  // system was deleted (2026-07 product decision): a recorded file is
  // just a file, whatever its metadata claims.
  it('builds a plain file checkpoint with no verification fields', () => {
    const item = buildVersionedArtifactCheckpoint(
      record('{"verificationStatus":"unverified"}')
    );
    expect(item).toMatchObject({
      kind: 'versioned_file',
      title: 'model_v2.xlsx',
      path: '/tmp/outputs/model_v2.xlsx',
      versionNumber: 2,
    });
    expect('warning' in item).toBe(false);
    expect('verificationStatus' in item).toBe(false);
  });
});

describe('artifactWorkbenchHandoff', () => {
  const record = (overrides: Partial<ArtifactVersionRecord> = {}): ArtifactVersionRecord => ({
    id: 'v1',
    surface: 'workroom',
    title: 'model_v02.xlsx',
    artifactType: 'xlsx',
    path: '/tmp/model_v02.xlsx',
    versionType: 'draft',
    metadataJson: JSON.stringify({
      source: 'simple_loop_file_watch',
      changeType: 'created',
      toolName: 'spreadsheet_model_export',
      spreadsheetModelId: 'model-live',
    }),
    createdAt: 1,
    ...overrides,
  });

  it('offers spreadsheet and Word handoffs for proven run outputs', () => {
    expect(artifactWorkbenchHandoff(record())).toEqual({
      kind: 'spreadsheet',
      modelId: 'model-live',
    });
    expect(artifactWorkbenchHandoff(record({
      title: 'memo.docx',
      artifactType: 'docx',
      path: '/tmp/memo.docx',
      metadataJson: JSON.stringify({
        source: 'simple_loop_file_watch',
        changeType: 'created',
        toolName: 'docx_edit',
      }),
    }))).toEqual({ kind: 'word', modelId: null });
  });

  it('offers a handoff for every format supported by Workbench, including PDF and slides', () => {
    // Literal kind per extension: deriving the expectation from
    // workbenchModeForPath would compare the function against itself and
    // miss a mis-mapped mode.
    const expectedKind: Record<string, WorkbenchMode> = {
      xlsx: 'spreadsheet', xlsm: 'spreadsheet', xls: 'spreadsheet', xlsb: 'spreadsheet',
      csv: 'spreadsheet', tsv: 'spreadsheet', ods: 'spreadsheet',
      docx: 'word', docm: 'word', doc: 'word', rtf: 'word', pdf: 'word',
      png: 'word', jpg: 'word', jpeg: 'word',
      pptx: 'slides', pptm: 'slides', ppt: 'slides', potx: 'slides',
    };
    const extensions = workbenchAllFileExtensions();
    // Every supported extension needs an explicit expectation above: a
    // newly added format fails here until its mapping is pinned down.
    expect([...extensions].sort()).toEqual(Object.keys(expectedKind).sort());
    for (const extension of extensions) {
      const path = `/tmp/output.${extension}`;
      const kind = expectedKind[extension];
      expect(artifactWorkbenchHandoff(record({ path, artifactType: extension }))).toEqual({
        kind,
        // The fixture record carries spreadsheetModelId 'model-live', which
        // only the spreadsheet handoff surfaces.
        modelId: kind === 'spreadsheet' ? 'model-live' : null,
      });
    }
  });

  it('does not infer chips from unsupported, unproven, or mismatched records', () => {
    expect(artifactWorkbenchHandoff(record({ path: '/tmp/report.zip', artifactType: 'zip' }))).toBeNull();
    expect(artifactWorkbenchHandoff(record({ metadataJson: '{}' }))).toBeNull();
    expect(artifactWorkbenchHandoff(record({ artifactType: 'docx' }))).toBeNull();
    expect(artifactWorkbenchHandoff(record({ surface: 'workbench' }))).toBeNull();
  });
});

describe('splitCheckpointPreview', () => {
  it('collapses the GlassWork provenance sheets into a muted suffix', () => {
    expect(
      splitCheckpointPreview('Sheets: 2026 Projections, GlassWork Sources, GlassWork Model Metadata')
    ).toEqual({
      text: 'Sheets: 2026 Projections',
      provenanceNote: '+ 2 GlassWork metadata sheets',
    });
  });

  it('uses the singular form for one provenance sheet', () => {
    expect(splitCheckpointPreview('Sheets: Data, GlassWork Sources')).toEqual({
      text: 'Sheets: Data',
      provenanceNote: '+ 1 GlassWork metadata sheet',
    });
  });

  it('passes through previews without provenance sheets', () => {
    expect(splitCheckpointPreview('Sheets: Data, Summary')).toEqual({
      text: 'Sheets: Data, Summary',
      provenanceNote: null,
    });
  });

  it('passes through non-spreadsheet previews unchanged', () => {
    expect(splitCheckpointPreview('Slide 1: Q2 results')).toEqual({
      text: 'Slide 1: Q2 results',
      provenanceNote: null,
    });
  });

  it('never empties the sheet list when every sheet is provenance', () => {
    expect(splitCheckpointPreview('Sheets: GlassWork Sources, GlassWork Model Metadata')).toEqual({
      text: 'Sheets: GlassWork Sources, GlassWork Model Metadata',
      provenanceNote: null,
    });
  });

  // Documented, ACCEPTED false positive: matching is by name only, so a
  // USER sheet titled exactly like a provenance sheet collapses into the
  // suffix too. The names are reserved by convention; no marker survives
  // the xlsx round-trip to tell the copies apart (same tradeoff as the
  // Rust import predicates this mirrors).
  it('collapses a user sheet that collides with the reserved provenance names', () => {
    expect(splitCheckpointPreview('Sheets: Data, glasswork sources')).toEqual({
      text: 'Sheets: Data',
      provenanceNote: '+ 1 GlassWork metadata sheet',
    });
  });
});

describe('isGlassworkProvenanceSheet', () => {
  it('matches the Workbench import predicates: trimmed, case-insensitive', () => {
    expect(isGlassworkProvenanceSheet(' glasswork sources ')).toBe(true);
    expect(isGlassworkProvenanceSheet('GlassWork Model Metadata')).toBe(true);
    expect(isGlassworkProvenanceSheet('2026 Projections')).toBe(false);
  });
});
