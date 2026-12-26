export interface RunTechnicalEvidenceBase {
  kind: string;
  title: string;
  sourceEventId?: string;
}

export interface RunSpreadsheetSheetEvidence {
  name: string;
  range?: string;
  rows?: number;
  columns?: number;
  populatedCells?: number;
  formulaCells?: number;
  formulaErrors?: number;
}

/** One sheet's line of a spreadsheet_edit receipt. The backend reports where
 * and how much changed, never the cell values (`edit_receipt` in
 * spreadsheet_model_tools.rs). */
export interface RunSpreadsheetChangedSheetEvidence {
  name: string;
  range?: string;
  changedCells?: number;
  formulaCells?: number;
}

export interface RunTechnicalCheckEvidence {
  label: string;
  status: 'passed' | 'failed' | 'warning' | 'info';
  detail?: string;
}

export type RunTechnicalEvidence =
  | (RunTechnicalEvidenceBase & {
      kind: 'spreadsheet_inspection';
      workbook?: string;
      request?: string;
      sheet?: string;
      range?: string;
      rowCount?: number;
      findingCount?: number;
      complete?: boolean;
      sheets: RunSpreadsheetSheetEvidence[];
    })
  | (RunTechnicalEvidenceBase & {
      kind: 'spreadsheet_changes';
      workbook?: string;
      operationCount: number;
      operations: Array<{ type: string; sheet?: string; scope?: string }>;
      changedCellCount?: number;
      changedSheets: RunSpreadsheetChangedSheetEvidence[];
      sheets: string[];
      warnings: string[];
    })
  | (RunTechnicalEvidenceBase & {
      kind: 'verification_report';
      artifact?: string;
      format?: string;
      passed: boolean;
      checks: RunTechnicalCheckEvidence[];
      metrics: Array<{ label: string; value: string }>;
    })
  | (RunTechnicalEvidenceBase & {
      kind: 'document_inspection';
      document?: string;
      pageCount?: number;
      pagesAttempted?: number;
      extractedCharacterCount?: number;
      readerAvailable?: boolean;
      encrypted?: boolean;
      hasForm?: boolean;
    })
  | (RunTechnicalEvidenceBase & {
      kind: 'command_result';
      command: string;
      cwd?: string;
      exitCode?: number;
      failed: boolean;
      running?: boolean;
      stdout?: string;
      stderr?: string;
    })
  | (RunTechnicalEvidenceBase & {
      kind: 'file_activity';
      action: 'read' | 'write';
      failed: boolean;
      files: string[];
      scope?: string;
    });

interface PresentRunTechnicalEvidenceInput {
  toolName: string;
  input: unknown;
  result?: unknown;
  failed: boolean;
  sourceEventId?: string;
}

const SPREADSHEET_EXTENSIONS = /\.(?:xlsx|xlsm|xls|xlsb|ods|csv|tsv)(?:!|$)/i;
const PDF_EXTENSION = /\.pdf(?:!|$)/i;
const FILE_READ_TOOLS = new Set(['file_read', 'read_file', 'document_read', 'parallel_read']);
const FILE_WRITE_TOOLS = new Set([
  'file_write', 'file_edit', 'edit', 'write_file', 'edit_file', 'text_edit',
  'docx_edit', 'save_docx', 'pptx_edit', 'save_pptx', 'pdf_edit', 'save_pdf', 'pdf_export',
]);
/** The canonical slides tools; `pptx_edit` stays only for historical rows. */
const SLIDES_TOOL_FORMAT = /_pptx(?:_edits)?$/;

/** Central tool-to-evidence projection. React renders this typed union and
 * never branches on raw tool names; unrecognized tools keep the raw audit
 * fallback supplied by runActivityPresentation. */
export function presentRunTechnicalEvidence(
  value: PresentRunTechnicalEvidenceInput,
): RunTechnicalEvidence[] {
  const toolName = value.toolName.toLowerCase();
  const input = asRecord(parseStructuredValue(value.input));
  const result = asRecord(parseStructuredValue(value.result));
  const auditError = firstText(result, ['audit_error']);
  if (auditError) {
    return [
      ...presentRunTechnicalEvidence({ ...value, result: { ...result, audit_error: undefined } }),
      { kind: 'verification_report', title: 'Document audit needs attention', sourceEventId: value.sourceEventId,
        artifact: fileName(firstText(result, ['path'])), format: toolName.includes('pdf') ? 'pdf' : SLIDES_TOOL_FORMAT.test(toolName) ? 'pptx' : 'docx', passed: false,
        checks: [{ label: 'Audit persistence', status: 'failed', detail: auditError }], metrics: [] },
    ];
  }
  const target = firstText(input, ['target', 'path', 'filePath']);
  const request = inspectRequestKind(input);

  if (toolName === 'apply_docx_edits' || toolName === 'verify_docx_edits') {
    const receipt = asRecord(result.receipt);
    const verification = asRecord(receipt.verification);
    const semanticPassed = result.semantic_verified === true || verification.passed === true;
    return [{
      kind: 'verification_report', title: toolName === 'apply_docx_edits' ? 'Retained document edits' : 'Document verification',
      sourceEventId: value.sourceEventId, format: 'docx', passed: !value.failed && semanticPassed,
      checks: [
        { label: 'Package semantics', status: value.failed || !semanticPassed ? 'failed' : 'passed' },
        { label: 'Rendered pages', status: result.rendered_pages_verified === true ? 'passed' : 'info', detail: result.rendered_pages_verified === true ? undefined : 'Not verified by this call' },
        ...(toolName === 'apply_docx_edits' ? [{ label: 'Publication', status: 'info' as const, detail: 'Edits retained; save_docx publishes the file' }] : []),
      ],
      metrics: [{ label: 'Operations', value: String(arrayRecords(receipt.steps).length) }],
    }];
  }
  if (toolName === 'apply_pdf_edits' || toolName === 'verify_pdf_edits') {
    const receipt = asRecord(result.receipt);
    const passed = toolName === 'apply_pdf_edits'
      ? asRecord(receipt.verification).passed === true
      : result.status === 'verified';
    return [{
      kind: 'verification_report', title: toolName === 'apply_pdf_edits' ? 'Retained PDF edits' : 'PDF verification',
      sourceEventId: value.sourceEventId, format: 'pdf', passed: !value.failed && passed,
      checks: [
        { label: 'Edit checks', status: value.failed || !passed ? 'failed' : 'passed', detail: firstText(result, ['status']) },
        ...(toolName === 'apply_pdf_edits' ? [{ label: 'Publication', status: 'info' as const, detail: 'Edits retained; save_pdf publishes the file' }] : []),
      ],
      metrics: [{ label: 'Operations', value: String(arrayRecords(receipt.steps).length) }],
    }];
  }
  if (toolName === 'apply_pptx_edits' || toolName === 'verify_pptx_edits') {
    const receipt = asRecord(result.receipt);
    const applied = toolName === 'apply_pptx_edits';
    // apply's receipt carries the core's reopen check; verify replays it.
    const semanticPassed = applied ? asRecord(receipt.verification).passed === true : result.semantic_verified === true;
    return [{
      kind: 'verification_report', title: applied ? 'Retained deck edits' : 'Deck verification',
      sourceEventId: value.sourceEventId, format: 'pptx', passed: !value.failed && semanticPassed,
      checks: [
        { label: 'Package semantics', status: value.failed || !semanticPassed ? 'failed' : 'passed' },
        { label: 'Rendered slides', status: 'info', detail: 'Not verified in PowerPoint' },
        ...(applied ? [{ label: 'Publication', status: 'info' as const, detail: 'Edits retained; save_pptx publishes the file' }] : []),
      ],
      metrics: Array.isArray(receipt.changed_slides) ? [{ label: 'Changed slides', value: String(receipt.changed_slides.length) }] : [],
    }];
  }
  if (toolName === 'artifact_verify' || (toolName === 'inspect' && request === 'verify')) {
    return [verificationEvidence(input, result, value.failed, value.sourceEventId)];
  }
  if (toolName === 'inspect' && (isSpreadsheetTarget(target) || isSpreadsheetResult(result))) {
    if (request === 'check' || request === 'audit') {
      return [verificationEvidence(input, result, value.failed, value.sourceEventId)];
    }
    return [spreadsheetInspectionEvidence(input, result, request, value.sourceEventId)];
  }
  if (toolName === 'spreadsheet_edit') {
    return [spreadsheetChangesEvidence(input, result, value.sourceEventId)];
  }
  if (toolName === 'open_docx' || toolName === 'inspect_docx' || toolName === 'open_pptx' || toolName === 'inspect_pptx' || toolName === 'open_pdf' || toolName === 'inspect_pdf' || (toolName === 'inspect' && Boolean(target && PDF_EXTENSION.test(target)))) {
    return [documentInspectionEvidence(input, result, value.sourceEventId)];
  }
  if (toolName === 'bash' || toolName === 'shell' || toolName.includes('command')) {
    return [commandEvidence(input, result, value.result, value.failed, value.sourceEventId)];
  }
  if (FILE_READ_TOOLS.has(toolName) || FILE_WRITE_TOOLS.has(toolName)) {
    return [fileEvidence(
      input,
      result,
      FILE_READ_TOOLS.has(toolName) ? 'read' : 'write',
      value.failed,
      value.sourceEventId,
    )];
  }
  return [];
}

function spreadsheetInspectionEvidence(
  input: Record<string, unknown>,
  result: Record<string, unknown>,
  request: string | undefined,
  sourceEventId?: string,
): RunTechnicalEvidence {
  const target = firstText(input, ['target', 'path', 'filePath']);
  const requestData = requestRecord(input);
  const addressed = addressedSpreadsheetTarget(target);
  const sheet = firstText(requestData, ['sheet', 'sheetName'])
    ?? addressed.sheet
    ?? firstText(result, ['sheet', 'sheetName']);
  const range = firstText(requestData, ['range']) ?? addressed.range ?? firstText(result, ['range']);
  const sheets = arrayRecords(result.sheets).slice(0, 12).map((entry) => ({
    name: firstText(entry, ['name', 'sheet', 'sheetName']) ?? 'Sheet',
    range: firstText(entry, ['range', 'usedRange']),
    rows: firstNumber(entry, ['rows', 'rowCount']),
    columns: firstNumber(entry, ['columns', 'columnCount']),
    populatedCells: firstNumber(entry, ['populatedCells', 'nonEmptyCells']),
    formulaCells: firstNumber(entry, ['formulaCells', 'formulaCount']),
    formulaErrors: firstNumber(entry, ['formulaErrors', 'errorCount']),
  }));
  const rows = Array.isArray(result.rows) ? result.rows.length : undefined;
  return {
    kind: 'spreadsheet_inspection',
    title: 'Spreadsheet inspection',
    sourceEventId,
    workbook: workbookName(target, result),
    request,
    sheet,
    range,
    rowCount: firstNumber(result, ['rowCount', 'resultCount']) ?? rows,
    findingCount: firstNumber(result, ['findingCount']),
    complete: typeof result.complete === 'boolean' ? result.complete : undefined,
    sheets,
  };
}

function spreadsheetChangesEvidence(
  input: Record<string, unknown>,
  result: Record<string, unknown>,
  sourceEventId?: string,
): RunTechnicalEvidence {
  const operations = arrayRecords(input.operations);
  const operationRows = operations.slice(0, 12).map((operation) => ({
    type: humanize(firstText(operation, ['type', 'action']) ?? 'operation'),
    sheet: firstText(operation, ['sheet_name', 'sheetName', 'sheet']),
    scope: operationScope(operation),
  }));
  const resultSheets = arrayRecords(result.sheets);
  const changedSheets = resultSheets.slice(0, 12).map((sheet) => ({
    name: firstText(sheet, ['sheetName', 'sheet_name', 'name']) ?? 'Sheet',
    range: firstText(sheet, ['changedRange']),
    changedCells: firstNumber(sheet, ['changedCells']),
    formulaCells: firstNumber(sheet, ['formulaCells']),
  }));
  const sheets = uniqueStrings([
    ...operationRows.map((operation) => operation.sheet),
    ...stringArray(result.sheetNames),
    ...resultSheets.map((sheet) => firstText(sheet, ['sheetName', 'sheet_name', 'name'])),
  ]);
  const warnings = [
    ...arrayRecords(result.assertions).map((assertion) => (
      firstText(assertion, ['message', 'label', 'name']) ?? 'A workbook assertion did not pass.'
    )),
    ...errorTriageWarnings(asRecord(result.errorTriage)),
  ].slice(0, 8);
  return {
    kind: 'spreadsheet_changes',
    title: 'Spreadsheet changes',
    sourceEventId,
    workbook: workbookName(firstText(input, ['target', 'path', 'source']), result),
    operationCount: operations.length || (input.restore ? 1 : input.export || input.saveAs ? 1 : 0),
    operations: operationRows,
    changedCellCount: firstNumber(result, ['changedCellCount', 'changedCellsCount']),
    changedSheets,
    sheets,
    warnings,
  };
}

function verificationEvidence(
  input: Record<string, unknown>,
  result: Record<string, unknown>,
  failed: boolean,
  sourceEventId?: string,
): RunTechnicalEvidence {
  const checks: RunTechnicalCheckEvidence[] = [];
  const packageResult = asRecord(result.package);
  if (typeof packageResult.ok === 'boolean') {
    checks.push({
      label: 'Package integrity',
      status: packageResult.ok ? 'passed' : 'failed',
      detail: firstText(packageResult, ['error', 'message']),
    });
  }
  for (const expected of arrayRecords(result.expectedText).slice(0, 12)) {
    const found = expected.found === true;
    checks.push({
      label: firstText(expected, ['text', 'label']) ?? 'Required text',
      status: found ? 'passed' : 'failed',
      detail: firstText(expected, ['matchedAsNumber']),
    });
  }
  const numberFormats = asRecord(result.numberFormats);
  if (numberFormats.required === true || typeof numberFormats.ok === 'boolean') {
    checks.push({
      label: numberFormats.required === true ? 'Authored number formats' : 'Number formats',
      status: numberFormats.ok === false ? 'failed' : 'passed',
      detail: firstText(numberFormats, ['error']) ?? countDetail(numberFormats, 'mismatchCount', 'mismatch'),
    });
  }
  for (const finding of arrayRecords(result.findings).slice(0, 12)) {
    checks.push({
      label: firstText(finding, ['message', 'rule', 'kind']) ?? 'Workbook finding',
      status: findingStatus(firstText(finding, ['severity', 'status'])),
      detail: firstText(finding, ['cellRef', 'cell', 'range']),
    });
  }
  const structure = asRecord(result.structure);
  const metrics = [
    metric('Sheets', firstNumber(structure, ['sheetCount']) ?? arrayLength(structure.sheets)),
    metric('Pages', firstNumber(structure, ['pageCount'])),
    metric('Slides', firstNumber(structure, ['slideCount'])),
    metric('Extracted characters', firstNumber(result, ['extractedCharCount', 'charCount'])),
    metric('Findings', firstNumber(result, ['findingCount'])),
  ].filter((entry): entry is { label: string; value: string } => Boolean(entry));
  return {
    kind: 'verification_report',
    title: 'Verification report',
    sourceEventId,
    artifact: fileName(firstText(result, ['path']) ?? firstText(input, ['path', 'target'])),
    format: firstText(result, ['format']),
    passed: result.ok !== false
      && !failed
      && !checks.some((check) => check.status === 'failed'),
    checks,
    metrics,
  };
}

function documentInspectionEvidence(
  input: Record<string, unknown>,
  result: Record<string, unknown>,
  sourceEventId?: string,
): RunTechnicalEvidence {
  return {
    kind: 'document_inspection',
    title: 'Document inspection',
    sourceEventId,
    document: fileName(firstText(result, ['path']) ?? firstText(input, ['target', 'path', 'source'])),
    pageCount: firstNumber(result, ['pageCount']),
    pagesAttempted: firstNumber(result, ['pagesAttempted']),
    extractedCharacterCount: firstNumber(result, ['extractedCharCount', 'charCount']),
    readerAvailable: typeof result.readerAvailable === 'boolean' ? result.readerAvailable : undefined,
    encrypted: firstBoolean(result, ['encryptedHint', 'encrypted']),
    hasForm: firstBoolean(result, ['formHint', 'hasAcroForm', 'hasForm']) ?? countedForm(result),
  };
}

/** PDF inspect counts form fields through PDFium instead of hinting. */
function countedForm(result: Record<string, unknown>): boolean | undefined {
  const count = firstNumber(result, ['formFieldCount']);
  return count === undefined ? undefined : count > 0;
}

/** The shell tool's `check` or `stop` on a running program: no command. */
function programControl(input: Record<string, unknown>): string | undefined {
  const [action, id] = [firstText(input, ['action']), firstText(input, ['id'])];
  return (action === 'check' || action === 'stop') && id ? `${action} ${id}` : undefined;
}

function commandEvidence(
  input: Record<string, unknown>,
  result: Record<string, unknown>,
  rawResult: unknown,
  failed: boolean,
  sourceEventId?: string,
): RunTechnicalEvidence {
  const exitCode = firstNumber(result, ['exitCode', 'exit_code', 'code'])
    ?? exitCodeFromText(typeof rawResult === 'string' ? rawResult : undefined);
  const plainResult = typeof rawResult === 'string' && !parseJson(rawResult) ? rawResult : undefined;
  return {
    kind: 'command_result',
    title: 'Command result',
    sourceEventId,
    command: firstText(input, ['command', 'cmd']) ?? programControl(input) ?? 'Command',
    cwd: firstText(input, ['cwd', 'workingDirectory']),
    exitCode,
    failed,
    stdout: clippedText(firstText(result, ['stdout', 'output', 'preview']) ?? plainResult),
    stderr: clippedText(firstText(result, ['stderr', 'error'])),
  };
}

function fileEvidence(
  input: Record<string, unknown>,
  result: Record<string, unknown>,
  action: 'read' | 'write',
  failed: boolean,
  sourceEventId?: string,
): RunTechnicalEvidence {
  const writtenFiles = action === 'write' && !failed ? uniqueStrings([
    ...stringArray(result.files),
    firstText(result, ['output', 'outputPath', 'output_path', 'path', 'filePath']),
  ]) : [];
  const destination = action === 'write'
    ? firstText(input, ['destination', 'outputPath', 'output_path'])
    : undefined;
  // PDF edits read input.path and publish a separate (sometimes versioned)
  // output. The receipt owns successful output identity, not the source path.
  const files = writtenFiles.length > 0
    ? writtenFiles
    : destination ? [destination] : uniqueStrings([
      ...stringArray(input.paths),
      ...stringArray(input.files),
      firstText(input, ['path', 'filePath', 'target']),
    ]);
  const offset = firstNumber(input, ['offset', 'startLine']);
  const limit = firstNumber(input, ['limit']);
  const end = firstNumber(input, ['endLine']);
  const scope = offset != null
    ? end != null
      ? `Lines ${offset}–${end}`
      : limit != null
        ? `Starting at line ${offset}, up to ${limit} lines`
        : `Starting at line ${offset}`
    : undefined;
  return {
    kind: 'file_activity',
    title: failed
      ? action === 'read' ? 'File read failed' : 'File change failed'
      : action === 'read' ? 'Files reviewed' : 'Files changed',
    sourceEventId,
    action,
    failed,
    files,
    scope,
  };
}

function inspectRequestKind(input: Record<string, unknown>): string | undefined {
  const request = input.request;
  if (typeof request === 'string') return request.toLowerCase();
  const record = asRecord(request);
  const explicit = firstText(record, ['type', 'kind']);
  if (explicit) return explicit.toLowerCase();
  if ('expectedText' in record) return 'verify';
  if ('rules' in record || 'maxFindings' in record) return 'check';
  if ('sql' in record || 'template' in record || 'query' in record) return 'query';
  if ('highlight' in record || 'scale' in record) return 'render';
  return request == null ? 'summary' : undefined;
}

function requestRecord(input: Record<string, unknown>): Record<string, unknown> {
  const request = asRecord(input.request);
  const nested = Object.values(request).find((value) => (
    value && typeof value === 'object' && !Array.isArray(value)
  ));
  return { ...request, ...asRecord(nested) };
}

function parseStructuredValue(value: unknown): unknown {
  if (typeof value === 'string') {
    const parsed = parseJson(value);
    return parsed == null ? value : parseStructuredValue(parsed);
  }
  if (Array.isArray(value)) return value;
  const record = asRecord(value);
  if (typeof record.preview === 'string') {
    const parsed = parseJson(record.preview);
    if (parsed != null) return parseStructuredValue(parsed);
  }
  if (typeof record.output === 'string') {
    const parsed = parseJson(record.output);
    if (parsed != null) return parseStructuredValue(parsed);
  }
  return value;
}

function parseJson(value: string): unknown | null {
  const json = value.split('\n\nCiteable evidence (numbers are stable for this entire run):', 1)[0]?.split('\n\n<system_reminder>', 1)[0]?.trim();
  if (!json) return null;
  try {
    return JSON.parse(json);
  } catch {
    return null;
  }
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {};
}

function arrayRecords(value: unknown): Record<string, unknown>[] {
  return Array.isArray(value)
    ? value.filter((item): item is Record<string, unknown> => (
        Boolean(item) && typeof item === 'object' && !Array.isArray(item)
      ))
    : [];
}

function stringArray(value: unknown): string[] {
  if (typeof value === 'string' && value.trim()) return [value.trim()];
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
    : [];
}

function firstText(record: Record<string, unknown>, keys: string[]): string | undefined {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'string' && value.trim()) return value.trim();
  }
  return undefined;
}

function firstNumber(record: Record<string, unknown>, keys: string[]): number | undefined {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'number' && Number.isFinite(value)) return value;
  }
  return undefined;
}

function firstBoolean(record: Record<string, unknown>, keys: string[]): boolean | undefined {
  for (const key of keys) {
    if (typeof record[key] === 'boolean') return record[key] as boolean;
  }
  return undefined;
}

function arrayLength(value: unknown): number | undefined {
  return Array.isArray(value) ? value.length : undefined;
}

function isSpreadsheetTarget(target?: string): boolean {
  return Boolean(target && (
    SPREADSHEET_EXTENSIONS.test(target) || target.startsWith('sheet_model_')
    || /^[a-f0-9]{24,}(?:!|$)/i.test(target) || target.includes('!')
  ));
}

function isSpreadsheetResult(result: Record<string, unknown>): boolean {
  return typeof result.resourceId === 'string'
    || Boolean(firstText(result, ['sourcePath'])?.match(SPREADSHEET_EXTENSIONS));
}

function addressedSpreadsheetTarget(target?: string): { sheet?: string; range?: string } {
  if (!target) return {};
  const [, sheet, range] = target.split('!');
  return {
    sheet: sheet?.trim() || undefined,
    range: range?.trim() || undefined,
  };
}

function workbookName(target: string | undefined, result: Record<string, unknown>): string | undefined {
  const candidate = firstText(result, ['sourcePath', 'path']) ?? target?.split('!')[0];
  return fileName(candidate);
}

function fileName(value?: string): string | undefined {
  if (!value) return undefined;
  const normalized = value.replace(/\\/g, '/');
  const result = normalized.split('/').filter(Boolean).at(-1);
  if (!result || /^(?:sheet_model_)?[a-f0-9]{24,}$/i.test(result)) return undefined;
  return result;
}

function operationScope(operation: Record<string, unknown>): string | undefined {
  const range = firstText(operation, ['range', 'cell_ref', 'cellRef']);
  if (range) return range;
  const cells = arrayRecords(operation.cells)
    .map((cell) => firstText(cell, ['cell_ref', 'cellRef', 'cell']))
    .filter((cell): cell is string => Boolean(cell));
  if (cells.length === 0) return undefined;
  return cells.length <= 4 ? cells.join(', ') : `${cells.slice(0, 4).join(', ')} +${cells.length - 4}`;
}

function errorTriageWarnings(triage: Record<string, unknown>): string[] {
  const values = [
    ['new', 'new formula error'],
    ['preexisting', 'pre-existing formula error'],
  ] as const;
  return values.flatMap(([key, label]) => {
    const count = Array.isArray(triage[key])
      ? (triage[key] as unknown[]).length
      : firstNumber(triage, [`${key}Count`]);
    return count ? [`${count} ${label}${count === 1 ? '' : 's'}`] : [];
  });
}

function countDetail(record: Record<string, unknown>, key: string, label: string): string | undefined {
  const count = firstNumber(record, [key]);
  return count == null ? undefined : `${count} ${label}${count === 1 ? '' : 's'}`;
}

function metric(label: string, value?: number): { label: string; value: string } | undefined {
  return value == null ? undefined : { label, value: value.toLocaleString() };
}

function findingStatus(value?: string): RunTechnicalCheckEvidence['status'] {
  if (!value) return 'warning';
  if (/pass|ok|resolved/i.test(value)) return 'passed';
  if (/error|fail|critical/i.test(value)) return 'failed';
  if (/warn|stale/i.test(value)) return 'warning';
  return 'info';
}

function exitCodeFromText(value?: string): number | undefined {
  const match = value?.match(/(?:exit(?:ed)?(?:\s+with)?\s+code|exit code)\s*[: ]\s*(-?\d+)/i);
  return match ? Number(match[1]) : undefined;
}

function clippedText(value?: string): string | undefined {
  if (!value) return undefined;
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  // Compiler diagnostics often follow a long dependency/build preamble.
  // Keep both ends bounded; the complete result remains in Raw evidence.
  if (trimmed.length <= 4_000) return trimmed;
  const notice = '\n… [middle omitted; full output in Raw evidence] …\n';
  const head = 1_000;
  return `${trimmed.slice(0, head)}${notice}${trimmed.slice(-(4_000 - head - notice.length))}`;
}

function humanize(value: string): string {
  return value.replace(/[_-]+/g, ' ').replace(/\s+/g, ' ').trim();
}

function uniqueStrings(values: Array<string | undefined>): string[] {
  return [...new Set(values.filter((value): value is string => Boolean(value)))];
}
