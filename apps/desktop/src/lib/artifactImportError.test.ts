import { describe, expect, it } from 'vitest';
import { describeKnownArtifactImportError } from './artifactImportError';
const cases = [
  ['XLSX', 'Could not create spreadsheet model database: Could not read spreadsheet package: invalid Zip archive: Could not find EOCD', 'GW-IMPORT-XLSX-ZIP-END'],
  ['DOCX', 'Could not import document model: Could not read DOCX archive: invalid Zip archive: Could not find EOCD', 'GW-IMPORT-DOCX-ZIP-END'],
  ['PDF', 'Could not open PDF in Workbench: Could not open PDF with pdfium: PdfiumLibraryInternalError( FormatError, )', 'GW-IMPORT-PDF-FORMAT'],
];
describe('known invalid-container import errors', () => {
  it.each(cases)('gives actionable %s copy and a path-free diagnostic', (format, raw, code) => {
    const result = describeKnownArtifactImportError(raw)!;
    expect(result.message).toContain(`valid ${format}`);
    expect(result.message).toContain(`saving a new ${format} copy`);
    expect(result.message).toContain('or choose another file');
    expect(result.message).toContain('may be damaged or use another format');
    expect(result.diagnosticCode).toBe(code);
    expect(JSON.stringify(result)).not.toMatch(/EOCD|pdfium|model database|\/Users\/|\\Users\\/);
  });
  it('identifies a missing main workbook part and disables namespace repair', () => {
    for (const prefix of ['', 'Could not create spreadsheet model database: ']) {
      const result = describeKnownArtifactImportError(prefix + 'GW-IMPORT-XLSX-MISSING-WORKBOOK: The package is missing xl/workbook.xml.');
      expect(result?.message).toContain('Restore a complete copy');
      expect(result?.diagnosticCode).toBe('GW-IMPORT-XLSX-MISSING-WORKBOOK');
      expect(result?.recoveryEligible).toBe(false);
    }
  });
  it('recognizes Error without mutating its diagnostic message', () => {
    const error = new Error(cases[0][1]);
    expect(describeKnownArtifactImportError(error)?.diagnosticCode).toBe(cases[0][2]);
    expect(error.message).toBe(cases[0][1]);
  });
  it.each([
    'Password required', 'Permission denied', 'No space left on device',
    'Unsupported DOCX feature', 'Workbench import cancelled.',
    'Could not load PDFium library', 'Workbook package was temporarily unavailable.',
    'Could not find EOCD', 'PdfiumLibraryInternalError( FormatError, )',
    '__proto__', 'constructor', '',
  ])('leaves a distinct or incomplete failure unchanged: %s', (raw) => {
    expect(describeKnownArtifactImportError(raw)).toBeNull();
  });
  it.each(cases)('does not classify decorated/path-bearing %s errors', (_format, raw) => {
    expect(describeKnownArtifactImportError(`${raw}: /Users/Synthetic/private.docx`)).toBeNull();
    expect(describeKnownArtifactImportError(`permission denied: ${raw}`)).toBeNull();
  });
  it('does not stringify arbitrary objects', () => {
    expect(describeKnownArtifactImportError({ toString: () => { throw new Error('must not stringify'); } })).toBeNull();
  });
});


describe('date-system import admission guidance', () => {
  it.each(['GW-DATE-SYSTEM-1904:', 'GW-DATE-SYSTEM-UNVERIFIED:'])('keeps %s actionable and disables unrelated relationship repair', (code) => {
    for (const prefix of ['', 'Could not create spreadsheet model database: ']) {
      const result = describeKnownArtifactImportError(prefix + code + ' /private/example.xlsx?token=secret-test-value');
      expect(result?.diagnosticCode).toBe(code.slice(0, -1));
      expect(result?.recoveryEligible).toBe(false);
      expect(result?.message).not.toContain('secret-test-value');
      expect(result?.message).not.toContain('/private');
      expect(result?.message).toContain('spreadsheet application');
    }
  });
  it('does not infer a date-system failure from unrelated error text', () => {
    expect(describeKnownArtifactImportError('unrelated GW-DATE-SYSTEM-1904: note')).toBeNull();
  });
});
