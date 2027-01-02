export interface KnownArtifactImportError {
  message: string;
  diagnosticCode: string;
  recoveryEligible?: false;
}

// Match known package errors and invalid-container failures reproduced in Workbench.
// An exact signature avoids turning password, permission, resource, unsupported
// feature or infrastructure failures into an inaccurate corruption diagnosis.
// Keep the original error in the caller's existing state; expose only a stable,
// path-free diagnostic reference, never an arbitrary backend string as details.
export function describeKnownArtifactImportError(error: unknown): KnownArtifactImportError | null {
  const raw = error instanceof Error ? error.message : typeof error === 'string' ? error : null;
  if (raw === null) return null;
  // Only unwrap the host's known import wrapper. Never echo backend details.
  const typed = raw.startsWith('Could not create spreadsheet model database: ')
    ? raw.slice('Could not create spreadsheet model database: '.length) : raw;
  if (typed.startsWith('GW-IMPORT-XLSX-MISSING-WORKBOOK:')) return {
    message: 'This spreadsheet is missing its main workbook part. Restore a complete copy or ask the sender for a new copy.',
    diagnosticCode: 'GW-IMPORT-XLSX-MISSING-WORKBOOK', recoveryEligible: false,
  };
  if (typed.startsWith('GW-DATE-SYSTEM-1904:')) return {
    message: "This workbook uses Excel's 1904 date system, which GlassWork cannot yet calculate or export safely. The original was not changed. Use another spreadsheet application or a separately verified compatible copy; do not just toggle the date-system setting.",
    diagnosticCode: 'GW-DATE-SYSTEM-1904', recoveryEligible: false,
  };
  if (typed.startsWith('GW-DATE-SYSTEM-UNVERIFIED:')) return {
    message: 'The workbook date system could not be verified. Editing, calculation and export are paused to protect its dates. Restore the retained original or use another spreadsheet application. Nothing was written by this action.',
    diagnosticCode: 'GW-DATE-SYSTEM-UNVERIFIED', recoveryEligible: false,
  };

  const known: Record<string, { format: string; code: string }> = {
    'Could not create spreadsheet model database: Could not read spreadsheet package: invalid Zip archive: Could not find EOCD': { format: 'XLSX spreadsheet', code: 'XLSX-ZIP-END' },
    'Could not import document model: Could not read DOCX archive: invalid Zip archive: Could not find EOCD': { format: 'DOCX document', code: 'DOCX-ZIP-END' },
    'Could not open PDF in Workbench: Could not open PDF with pdfium: PdfiumLibraryInternalError( FormatError, )': { format: 'PDF document', code: 'PDF-FORMAT' },
  };
  const match = Object.prototype.hasOwnProperty.call(known, raw) ? known[raw] : undefined;
  if (!match) return null;
  const extension = match.format.split(' ')[0];
  return {
    message: `GlassWork could not open this file as a valid ${match.format}. It may be damaged or use another format. Try opening it in the app that created it and saving a new ${extension} copy, or choose another file.`,
    diagnosticCode: `GW-IMPORT-${match.code}`,
  };
}
