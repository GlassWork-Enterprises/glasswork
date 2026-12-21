import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { presentRunTechnicalEvidence } from './runTechnicalEvidence';

// What spreadsheet_edit really returns. The RECEIPT LOCK test in
// src-tauri/src/agent/facades.rs fails when the backend stops producing this
// file, so this reader is always tested on the live shape.
const editResult: unknown = JSON.parse(
  readFileSync(resolve(process.cwd(), 'src-tauri/fixtures/spreadsheet/edit_result.json'), 'utf8'),
);

describe('run technical evidence presentation', () => {
  it('retains the actionable tail of a long compiler log within the preview budget', () => {
    const log = `Command exited with code 101.\n${'Compiling dependency\n'.repeat(300)}error: missing dist\nerror: create_model missing argument`;
    const [evidence] = presentRunTechnicalEvidence({ toolName: 'shell', input: { command: 'cargo test', cwd: '/repo' }, result: log, failed: true });
    expect(evidence).toMatchObject({ kind: 'command_result', command: 'cargo test', cwd: '/repo', exitCode: 101 });
    if (evidence.kind !== 'command_result') throw new Error('expected command');
    expect(evidence.stdout).toContain('Command exited with code 101');
    expect(evidence.stdout).toContain('middle omitted; full output in Raw evidence');
    expect(evidence.stdout).toContain('error: missing dist');
    expect(evidence.stdout).toContain('error: create_model missing argument');
    expect(evidence.stdout!.length).toBeLessThanOrEqual(4_000);
  });
  it.each(['pdf_edit', 'docx_edit', 'pptx_edit', 'text_edit', 'file_write'])(
    'does not claim files changed when %s failed',
    (toolName) => {
      const [evidence] = presentRunTechnicalEvidence({
        toolName,
        input: { path: 'C:\\Project Files\\sample.pdf' },
        result: { error: 'Invalid overlay rectangle' },
        failed: true,
        sourceEventId: 'failed-edit',
      });
      expect(evidence).toMatchObject({
        kind: 'file_activity',
        title: 'File change failed',
        action: 'write',
        failed: true,
        files: ['C:\\Project Files\\sample.pdf'],
        sourceEventId: 'failed-edit',
      });
    },
  );

  it('keeps successful writes distinct from failed reads', () => {
    expect(presentRunTechnicalEvidence({
      toolName: 'file_write', input: { path: '/tmp/result.pdf' }, failed: false,
    })[0]).toMatchObject({ title: 'Files changed', action: 'write', failed: false });
    expect(presentRunTechnicalEvidence({
      toolName: 'file_read', input: { path: '/tmp/missing.pdf' }, failed: true,
    })[0]).toMatchObject({ title: 'File read failed', action: 'read', failed: true });
  });

  it('reports the committed PDF destination rather than claiming its source changed', () => {
    const [evidence] = presentRunTechnicalEvidence({
      toolName: 'pdf_edit',
      input: { path: '/tmp/sample.pdf', outputPath: '/tmp/client.pdf' },
      result: { output: '/tmp/client.v2.pdf', source_unchanged: true },
      failed: false,
    });
    expect(evidence).toMatchObject({
      title: 'Files changed', files: ['/tmp/client.v2.pdf'], failed: false,
    });
  });

  it('uses creator receipts and declared destinations without inventing a committed file on failure', () => {
    expect(presentRunTechnicalEvidence({
      toolName: 'pdf_edit', input: { outputPath: '/tmp/asked.pdf' },
      result: { path: '/tmp/created.pdf' }, failed: false,
    })[0]).toMatchObject({ files: ['/tmp/created.pdf'] });
    expect(presentRunTechnicalEvidence({
      toolName: 'pdf_edit', input: { path: '/tmp/sample.pdf', output_path: '/tmp/asked.pdf' },
      result: { error: 'Write failed' }, failed: true,
    })[0]).toMatchObject({ title: 'File change failed', files: ['/tmp/asked.pdf'], failed: true });
  });

  it('projects spreadsheet inspection results into readable workbook evidence', () => {
    const [evidence] = presentRunTechnicalEvidence({
      toolName: 'inspect',
      input: {
        target: '/tmp/forecast.xlsx',
        request: { type: 'summary', sheet: 'BS YTD 2026 Aug', range: 'A1:H40' },
      },
      result: {
        sourcePath: '/tmp/forecast.xlsx',
        complete: true,
        sheets: [{
          name: 'BS YTD 2026 Aug',
          usedRange: 'A1:H40',
          rowCount: 40,
          columnCount: 8,
          populatedCells: 210,
          formulaCells: 94,
          formulaErrors: 1,
        }],
      },
      failed: false,
      sourceEventId: 'inspect-1',
    });

    expect(evidence).toEqual(expect.objectContaining({
      kind: 'spreadsheet_inspection',
      workbook: 'forecast.xlsx',
      sheet: 'BS YTD 2026 Aug',
      range: 'A1:H40',
      complete: true,
      sourceEventId: 'inspect-1',
      sheets: [expect.objectContaining({
        name: 'BS YTD 2026 Aug',
        range: 'A1:H40',
        rows: 40,
        columns: 8,
        formulaCells: 94,
        formulaErrors: 1,
      })],
    }));
  });

  it('projects spreadsheet operations, changed sheets, and warnings from a real edit result', () => {
    const [evidence] = presentRunTechnicalEvidence({
      toolName: 'spreadsheet_edit',
      input: {
        target: '/tmp/forecast.xlsx',
        operations: [{
          type: 'set_cells',
          sheet_name: 'Model',
          cells: [{ cell_ref: 'B4', formula: '=B2/B3' }],
        }],
      },
      result: editResult,
      failed: false,
    });

    expect(evidence).toEqual(expect.objectContaining({
      kind: 'spreadsheet_changes',
      workbook: 'forecast.xlsx',
      operationCount: 1,
      changedCellCount: 7,
      sheets: ['Model', 'Inputs'],
      operations: [expect.objectContaining({
        type: 'set cells',
        sheet: 'Model',
        scope: 'B4',
      })],
      changedSheets: [
        { name: 'Inputs', range: 'B2:C4', changedCells: 6, formulaCells: 0 },
        { name: 'Model', range: 'B4', changedCells: 1, formulaCells: 1 },
      ],
      warnings: ['Assets no longer equal liabilities plus equity', '1 new formula error'],
    }));
  });

  it('projects verification checks without dropping failed evidence', () => {
    const [evidence] = presentRunTechnicalEvidence({
      toolName: 'artifact_verify',
      input: { path: '/tmp/August bank statement.pdf' },
      result: {
        path: '/tmp/August bank statement.pdf',
        format: 'pdf',
        ok: false,
        structure: { pageCount: 12 },
        expectedText: [
          { text: 'Ending balance', found: true },
          { text: 'Account holder', found: false },
        ],
      },
      failed: true,
    });

    expect(evidence).toEqual(expect.objectContaining({
      kind: 'verification_report',
      artifact: 'August bank statement.pdf',
      format: 'pdf',
      passed: false,
      metrics: [{ label: 'Pages', value: '12' }],
      checks: [
        expect.objectContaining({ label: 'Ending balance', status: 'passed' }),
        expect.objectContaining({ label: 'Account holder', status: 'failed' }),
      ],
    }));
  });

  it('separates command, output, error, and exit status', () => {
    const [evidence] = presentRunTechnicalEvidence({
      toolName: 'shell',
      input: { command: 'corepack pnpm test', cwd: '/repo' },
      result: { stdout: '12 tests passed', stderr: 'one warning', exitCode: 0 },
      failed: false,
    });

    expect(evidence).toEqual(expect.objectContaining({
      kind: 'command_result',
      command: 'corepack pnpm test',
      cwd: '/repo',
      exitCode: 0,
      failed: false,
      stdout: '12 tests passed',
      stderr: 'one warning',
    }));
  });

  it('uses raw audit details as the fallback for an unfamiliar tool', () => {
    expect(presentRunTechnicalEvidence({
      toolName: 'future_tool',
      input: { opaque: true },
      result: { complete: true },
      failed: false,
    })).toEqual([]);
  });
});


it('distinguishes retained edits, semantic verification, rendering and publication', () => {
  const [applied] = presentRunTechnicalEvidence({ toolName: 'apply_docx_edits', input: { docx_id: 'docx-1' },
    result: { receipt: { verification: { passed: true }, steps: [{ op: 'resolve_change' }] }, completion_state: 'edited_not_saved' }, failed: false });
  expect(applied).toMatchObject({ kind: 'verification_report', title: 'Retained document edits', passed: true,
    checks: [{ label: 'Package semantics', status: 'passed' }, { label: 'Rendered pages', status: 'info' }, { label: 'Publication', status: 'info' }] });
  expect(presentRunTechnicalEvidence({ toolName: 'verify_docx_edits', input: {}, result: { semantic_verified: false }, failed: false })[0]).toMatchObject({ passed: false });
  expect(presentRunTechnicalEvidence({ toolName: 'save_docx', input: { destination: '/tmp/request.docx' }, result: { path: '/tmp/request_v02.docx' }, failed: false })[0]).toMatchObject({ kind: 'file_activity', files: ['/tmp/request_v02.docx'] });
});


it('keeps the published path and shows an explicit audit failure after a committed save', () => {
  const evidence = presentRunTechnicalEvidence({ toolName: 'save_docx', input: {},
    result: { path: '/tmp/saved.docx', completion_state: 'audit_failed', audit_error: 'Disk full' }, failed: false });
  expect(evidence[0]).toMatchObject({ kind: 'file_activity', files: ['/tmp/saved.docx'] });
  expect(evidence[1]).toMatchObject({ kind: 'verification_report', title: 'Document audit needs attention', passed: false,
    checks: [{ label: 'Audit persistence', status: 'failed', detail: 'Disk full' }] });
});

it('reports canonical PDF edits, verification and publication as the DOCX tools are', () => {
  const [applied] = presentRunTechnicalEvidence({ toolName: 'apply_pdf_edits', input: { pdf_id: 'pdf-1' },
    result: { receipt: { verification: { passed: true }, steps: [{ op: 'fill_form' }, { op: 'overlay' }] }, completion_state: 'edited_not_saved' }, failed: false });
  expect(applied).toMatchObject({ kind: 'verification_report', title: 'Retained PDF edits', format: 'pdf', passed: true,
    checks: [{ label: 'Edit checks', status: 'passed' }, { label: 'Publication', status: 'info' }],
    metrics: [{ label: 'Operations', value: '2' }] });
  expect(presentRunTechnicalEvidence({ toolName: 'apply_pdf_edits', input: {},
    result: { receipt: { verification: { passed: false } } }, failed: false })[0]).toMatchObject({ passed: false });
  expect(presentRunTechnicalEvidence({ toolName: 'verify_pdf_edits', input: {}, result: { status: 'incomplete' }, failed: false })[0])
    .toMatchObject({ title: 'PDF verification', passed: false, checks: [{ label: 'Edit checks', status: 'failed', detail: 'incomplete' }] });
  expect(presentRunTechnicalEvidence({ toolName: 'verify_pdf_edits', input: {}, result: { status: 'verified' }, failed: false })[0])
    .toMatchObject({ passed: true });
  for (const toolName of ['save_pdf', 'pdf_export']) {
    expect(presentRunTechnicalEvidence({ toolName, input: {}, result: { path: '/tmp/form_v02.pdf' }, failed: false })[0])
      .toMatchObject({ kind: 'file_activity', files: ['/tmp/form_v02.pdf'] });
  }
  const audited = presentRunTechnicalEvidence({ toolName: 'save_pdf', input: {},
    result: { path: '/tmp/form_v02.pdf', completion_state: 'audit_failed', audit_error: 'Disk full' }, failed: false });
  expect(audited[1]).toMatchObject({ kind: 'verification_report', format: 'pdf', passed: false });
});

it('shows the canonical slides tools as retained edits, replay verification and publication', () => {
  const [applied] = presentRunTechnicalEvidence({ toolName: 'apply_pptx_edits', input: { pptx_id: 'pptx-1' },
    result: { receipt: { verification: { passed: true }, changed_slides: ['ppt/slides/slide1.xml'] }, completion_state: 'edited_not_saved' }, failed: false });
  expect(applied).toMatchObject({ kind: 'verification_report', title: 'Retained deck edits', format: 'pptx', passed: true,
    checks: [{ label: 'Package semantics', status: 'passed' }, { label: 'Rendered slides', status: 'info' }, { label: 'Publication', status: 'info' }],
    metrics: [{ label: 'Changed slides', value: '1' }] });
  expect(presentRunTechnicalEvidence({ toolName: 'apply_pptx_edits', input: {}, result: { receipt: { verification: { passed: false } } }, failed: false })[0]).toMatchObject({ passed: false });
  expect(presentRunTechnicalEvidence({ toolName: 'verify_pptx_edits', input: {}, result: { semantic_verified: true, receipt: null }, failed: false })[0]).toMatchObject({ title: 'Deck verification', passed: true });
  expect(presentRunTechnicalEvidence({ toolName: 'verify_pptx_edits', input: {}, result: { semantic_verified: true }, failed: true })[0]).toMatchObject({ passed: false });
  expect(presentRunTechnicalEvidence({ toolName: 'save_pptx', input: {}, result: { path: '/tmp/deck_v02.pptx' }, failed: false })[0]).toMatchObject({ kind: 'file_activity', files: ['/tmp/deck_v02.pptx'] });
  expect(presentRunTechnicalEvidence({ toolName: 'save_pptx', input: {},
    result: { path: '/tmp/deck_v02.pptx', completion_state: 'audit_failed', audit_error: 'Disk full' }, failed: false })[1]).toMatchObject({ format: 'pptx', passed: false });
  expect(presentRunTechnicalEvidence({ toolName: 'open_pptx', input: { source: '/tmp/deck.pptx' }, result: {}, failed: false })[0]).toMatchObject({ kind: 'document_inspection', document: 'deck.pptx' });
});
