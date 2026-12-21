import {
  normalizeCellRef,
  parseCellRef,
  spreadsheetColumnLabel,
} from '@/lib/spreadsheetA1';

export const WORKBENCH_MODES = ['spreadsheet', 'word', 'slides'] as const;

export type WorkbenchMode = (typeof WORKBENCH_MODES)[number];

export const WORKBENCH_IMAGE_EXTENSIONS = ['png', 'jpg', 'jpeg'] as const;

export function isWorkbenchImageFormat(format: string | null | undefined): boolean {
  return WORKBENCH_IMAGE_EXTENSIONS.some((extension) => extension === format?.toLowerCase());
}

export type ArtifactAnchorKind =
  | 'cell'
  | 'range'
  | 'document_range'
  | 'pdf_region'
  | 'slide'
  | 'shape'
  | 'chart'
  | 'table';

export interface ArtifactAnchor {
  kind: ArtifactAnchorKind;
  artifactId?: string;
  sheetId?: string;
  cell?: string;
  range?: string;
  documentRange?: string;
  slideId?: string;
  shapeId?: string;
  chartId?: string;
  tableId?: string;
  label?: string;
}

export type ArtifactProvenanceState =
  | 'exact_source'
  | 'provider_derived'
  | 'user_entered'
  | 'unknown';

export interface ConnectorProvenance {
  connectorId: string;
  sourceType: string;
  externalId: string;
  sourceVersionHash?: string;
  title: string;
  uri: string;
  anchorKind: string;
  page?: number;
  bbox?: [number, number, number, number];
  table?: string;
  row?: string;
  column?: string;
  xbrlFactId?: string;
  excerpt?: string;
  retrievedAt: string;
  provenanceState: ArtifactProvenanceState;
}

export interface ArtifactProvenance {
  id: string;
  anchor: ArtifactAnchor;
  sourceTitle: string;
  displayLabel: string;
  provenanceState: ArtifactProvenanceState;
  connector?: ConnectorProvenance;
  excerpt?: string;
}

export interface ArtifactVersion {
  id: string;
  label: string;
  createdAt: string;
  author: 'user' | 'agent' | 'connector';
  summary: string;
  /** Immutable file backing this document revision. Legacy command-only
   *  versions omit it and are intentionally not offered as restorable. */
  path?: string | null;
  title?: string | null;
  format?: string | null;
  /** Reader saves recorded against this version: the save that wrote its
   *  file, then each autosave, undo or redo into it. Every one is its own
   *  ledger row, written in the same upsert that moves this count; the
   *  Version history shows them as one entry. Absent when no reader save
   *  wrote the version, so it never claims a count it did not see. */
  saves?: number;
  /** When the latest of those saves was recorded. */
  lastSavedAt?: string;
}

export interface ArtifactPatch {
  id: string;
  versionId: string;
  anchor: ArtifactAnchor;
  previousValue?: string;
  nextValue?: string;
  changeColor: 'green' | 'blue' | 'yellow' | 'red';
  provenanceId?: string;
}

export interface ArtifactComment {
  id: string;
  anchor: ArtifactAnchor;
  author: 'user' | 'agent';
  body: string;
  createdAt: string;
  resolved?: boolean;
}

export interface ArtifactLink {
  id: string;
  source: ArtifactAnchor;
  target: ArtifactAnchor;
  relationship: 'drives' | 'embeds' | 'references';
  status: 'current' | 'stale' | 'broken';
}

export interface ArtifactCommand {
  id: string;
  body: string;
  createdAt: string;
  anchor?: ArtifactAnchor;
}

export interface ArtifactImportedSpreadsheetSheet {
  name: string;
  rows: string[][];
  formulas?: Record<string, string>;
  numberFormats?: Record<string, string>;
  startRow?: number;
  startColumn?: number;
  frozenRows?: number;
  frozenColumns?: number;
  tabColor?: string | null;
}

export interface ArtifactImportModel {
  format: string;
  /** Original XLS path when this session opened a converted XLSX copy. */
  convertedFrom?: string | null;
  summary: string;
  textPreview: string;
  spreadsheet?: {
    modelId?: string | null;
    snapshotId?: string | null;
    duckdbPath?: string | null;
    sheets: ArtifactImportedSpreadsheetSheet[];
    namedRanges?: Array<{
      name: string;
      rangeRef: string;
      sheetName: string;
      scopeSheetName?: string | null;
      hidden: boolean;
    }>;
    truncated?: boolean;
  } | null;
  document?: {
    paragraphs: string[];
    pageCount?: number | null;
  } | null;
  slides?: {
    slides: Array<{
      number: number;
      title: string;
      body: string;
    }>;
  } | null;
}

export interface WorkbenchSession {
  id: string;
  projectId: string | null;
  kind: WorkbenchMode;
  title: string;
  /** Ledger thread this artifact's chat continues, when the user adopted an
   *  existing (Workroom) conversation instead of the artifact's own. Absent
   *  means the chat uses its own thread, `workmate-run:<id>`. Persisted
   *  through the session JSON; the Rust store does not interpret it. */
  threadId?: string | null;
  sourcePath?: string | null;
  importModel?: ArtifactImportModel | null;
  createdAt: string;
  updatedAt: string;
  currentVersionId: string;
  versions: ArtifactVersion[];
  patches: ArtifactPatch[];
  comments: ArtifactComment[];
  links: ArtifactLink[];
  provenance: ArtifactProvenance[];
  commands: ArtifactCommand[];
}

export interface FormulaCell {
  cell: string;
  formula?: string | null;
}

export interface FormulaDependencyGraph {
  precedentsByCell: Record<string, string[]>;
  dependentsByCell: Record<string, string[]>;
  rangeDependents: Array<SpreadsheetBounds & { dependent: string }>;
}

export type FormulaDependencyDirection = 'precedents' | 'dependents';

const MODE_LABELS: Record<WorkbenchMode, string> = {
  spreadsheet: 'Spreadsheet',
  word: 'Word',
  slides: 'Slides',
};

const FILE_FILTERS: Record<WorkbenchMode, string[]> = {
  spreadsheet: ['xlsx', 'xlsm', 'xls', 'xlsb', 'csv', 'tsv', 'ods'],
  word: ['docx', 'docm', 'doc', 'rtf', 'pdf', ...WORKBENCH_IMAGE_EXTENSIONS],
  slides: ['pptx', 'pptm', 'ppt', 'potx'],
};

export function isWorkbenchMode(value: string | null | undefined): value is WorkbenchMode {
  return WORKBENCH_MODES.includes(value as WorkbenchMode);
}

export function workbenchModeLabel(mode: WorkbenchMode): string {
  return MODE_LABELS[mode];
}

export function workbenchModeFileExtensions(mode: WorkbenchMode): string[] {
  return FILE_FILTERS[mode];
}

export function workbenchModeForPath(path: string): WorkbenchMode | null {
  const extension = path.split(/[?#]/, 1)[0]?.split('.').pop()?.toLowerCase();
  if (!extension || extension === path.toLowerCase()) return null;
  return WORKBENCH_MODES.find((mode) => FILE_FILTERS[mode].includes(extension)) ?? null;
}

export function unsupportedWorkbenchFileTypeMessage(path: string): string {
  const extension = path.split(/[?#]/, 1)[0]?.split('.').pop()?.trim();
  const label = extension && extension.toLowerCase() !== path.toLowerCase()
    ? extension.toUpperCase()
    : 'This';
  return `Could not import document model: ${label} is currently an unsupported file type within Workbench.`;
}

export function workbenchAllFileExtensions(): string[] {
  return Array.from(new Set(WORKBENCH_MODES.flatMap((mode) => FILE_FILTERS[mode]))).sort();
}

export function workbenchProjectKey(projectId: string | null | undefined, mode: WorkbenchMode): string {
  return `${projectId || 'scratch'}:${mode}`;
}

export function newWorkbenchSession(args: {
  projectId?: string | null;
  kind: WorkbenchMode;
  sourcePath?: string | null;
  title?: string | null;
  importModel?: ArtifactImportModel | null;
  now?: string;
  id?: string;
}): WorkbenchSession {
  const now = args.now ?? new Date().toISOString();
  const id = args.id ?? `artifact_${args.kind}_${Date.now().toString(36)}`;
  const baseTitle = args.title?.trim() || defaultArtifactTitle(args.kind, args.sourcePath);
  const initialVersionNumber = args.sourcePath
    ? artifactVersionNumber(args.sourcePath) ?? 1
    : 1;
  const initialVersion: ArtifactVersion = {
    id: `${id}:v${initialVersionNumber}`,
    label: `v${initialVersionNumber} Current`,
    createdAt: now,
    author: args.sourcePath ? 'user' : 'agent',
    summary: args.sourcePath ? 'Opened from project file.' : `Created new ${workbenchModeLabel(args.kind)} document.`,
    path: args.sourcePath ?? null,
    title: args.sourcePath ? defaultArtifactTitle(args.kind, args.sourcePath) : baseTitle,
    format: args.importModel?.format ?? null,
  };

  return {
    id,
    projectId: args.projectId ?? null,
    kind: args.kind,
    title: baseTitle,
    sourcePath: args.sourcePath ?? null,
    importModel: args.importModel ?? null,
    createdAt: now,
    updatedAt: now,
    currentVersionId: initialVersion.id,
    versions: [initialVersion],
    patches: args.sourcePath ? [] : samplePatches(args.kind, id),
    comments: args.sourcePath ? [] : sampleComments(args.kind, id, now),
    links: [],
    provenance: args.sourcePath ? [] : sampleProvenance(args.kind, id, now),
    commands: [],
  };
}

export function appendWorkbenchCommandRecord(
  session: WorkbenchSession,
  body: string,
  anchor?: ArtifactAnchor
): WorkbenchSession {
  const trimmed = body.trim();
  if (!trimmed) return session;
  const now = new Date().toISOString();
  return {
    ...session,
    updatedAt: now,
    commands: [
      ...session.commands,
      {
        id: `${session.id}:cmd:${session.commands.length + 1}`,
        body: trimmed,
        createdAt: now,
        anchor,
      },
    ],
  };
}

function artifactBasename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/**
 * Version ordinal of an artifact path, with the same semantics as the Rust
 * owner — `storage::artifact_versions::version_number_for_path`. An
 * unversioned name is version 1; `null` means the suffix is present but not a
 * usable ordinal.
 *
 * CASE-SENSITIVE on purpose. Rust matches `_v(\d+)$` with no `i` flag, and
 * Rust is the side that ALLOCATES the next version filename. Two frontend
 * readers used `/i`, so `Report_V2.docx` was version 2 in the UI and version 1
 * to the backend: one file, two answers, and a chip that disagreed with the
 * file the next save would write.
 */
export function artifactVersionOrdinal(path: string): number | null {
  const filename = artifactBasename(path);
  const stem = filename.replace(/\.[^.]+$/, '');
  const match = /_v(\d+)$/.exec(stem);
  if (!match) return 1;
  const parsed = Number.parseInt(match[1], 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

/**
 * Windows extended-length prefixes (`\\?\C:\…`, `\\?\UNC\host\…`) leak
 * out of canonicalized Rust paths into evidence/anchor metadata. They are
 * hostile to display AND to path joining — strip them at the handoff
 * boundary (Windows round 3 finding #10b: anchor clicks silently no-oped
 * on paths carrying the prefix).
 */
export function normalizeExtendedPath(path: string): string {
  const trimmed = path.trim();
  const uncPrefix = '\\\\?\\UNC\\';
  const extendedPrefix = '\\\\?\\';
  if (trimmed.startsWith(uncPrefix)) return `\\\\${trimmed.slice(uncPrefix.length)}`;
  if (trimmed.startsWith(extendedPrefix)) return trimmed.slice(extendedPrefix.length);
  return trimmed;
}

/** A path's segments with either separator, no extended-length prefix, and
 *  `.` and `..` collapsed. Rust records a relative tool path joined onto the
 *  cwd as written (path_util::resolve_path), so a run's file can arrive as
 *  `/proj/./memo_v02.docx`. */
function comparablePathSegments(path: string): string[] {
  const segments: string[] = [];
  for (const segment of normalizeExtendedPath(path).split(/[\\/]/)) {
    if (segment === '' || segment === '.') continue;
    if (segment === '..' && segments.length > 0 && segments[segments.length - 1] !== '..') segments.pop();
    else segments.push(segment);
  }
  return segments;
}

/** True when two spellings name the same file once comparablePathSegments
 *  normalizes them. */
export function isSameArtifactPath(left: string, right: string): boolean {
  return comparablePathSegments(left).join('/') === comparablePathSegments(right).join('/');
}

/** True when `candidate` is another version of `sourcePath`: same folder,
 *  same extension, and the same stem once a trailing `_vNN` is removed
 *  (case-sensitive, as artifactVersionOrdinal reads it). Interim rule until
 *  the loop records source_path lineage (simple_loop.rs writes None). */
export function isVersionSibling(sourcePath: string | null | undefined, candidate: string): boolean {
  if (!sourcePath) return false;
  const parts = (path: string) => {
    const segments = comparablePathSegments(path);
    const name = segments.pop() ?? '';
    const dot = name.lastIndexOf('.');
    if (dot <= 0) return null;
    return {
      folder: segments.join('/'),
      name,
      stem: name.slice(0, dot).replace(/_v\d+$/, ''),
      extension: name.slice(dot + 1).toLowerCase(),
    };
  };
  const source = parts(sourcePath);
  const other = parts(candidate);
  return Boolean(source && other && source.folder === other.folder && source.name !== other.name
    && source.stem === other.stem && source.extension === other.extension);
}

function artifactVersionNumber(path: string): number | null {
  return artifactVersionOrdinal(path);
}

/** File-backed document revisions only. Older builds used `versions` for
 *  chat commands; those entries remain in `commands` as audit history but
 *  cannot truthfully be restored, so they are excluded here. */
export function artifactDocumentVersions(session: WorkbenchSession): ArtifactVersion[] {
  return session.versions
    .filter((version, index) => index === 0 || Boolean(version.path))
    .map((version, index) => {
      const versionPath = version.path ?? (
        version.id === session.currentVersionId ? session.sourcePath : null
      );
      const number = versionPath
        ? artifactVersionNumber(versionPath)
        : Number.parseInt(/^v(\d+)/i.exec(version.label)?.[1] ?? '', 10);
      const resolvedNumber = typeof number === 'number' && Number.isFinite(number) && number > 0
        ? number
        : index + 1;
      return {
        ...version,
        label: `v${resolvedNumber}${version.id === session.currentVersionId ? ' Current' : ''}`,
      };
    });
}

/** The versions that could stand in for `missingPath` when its file is not
 *  on disk: file-backed versions of this session other than that one,
 *  newest first. Legacy command-only entries carry no file and are never
 *  candidates. */
export function artifactRecoveryCandidates(
  session: WorkbenchSession,
  missingPath: string
): ArtifactVersion[] {
  return artifactDocumentVersions(session)
    .filter((version) => Boolean(version.path) && version.path !== missingPath)
    .reverse();
}

/** The candidate to offer: the newest one whose file was FOUND. `found`
 *  holds only paths that were actually probed, so a candidate nobody asked
 *  about is never offered — a missing entry is ignorance, not existence. */
export function firstAvailableVersion(
  candidates: readonly ArtifactVersion[],
  found: ReadonlyMap<string, boolean>
): ArtifactVersion | null {
  return candidates.find((version) => version.path && found.get(version.path) === true) ?? null;
}

/** True when `path` is the session's current file or any file-backed
 *  version of it. A reader edit moves `sourcePath` to the `_vNN` sibling,
 *  but citations produced against the base file keep naming it — they
 *  belong to this session, not to a fresh import of the unedited base. */
export function artifactSessionHasPath(session: WorkbenchSession, path: string): boolean {
  return session.sourcePath === path
    || artifactDocumentVersions(session).some((version) => version.path === path);
}

export function currentArtifactVersion(session: WorkbenchSession): ArtifactVersion | null {
  const versions = artifactDocumentVersions(session);
  const current = versions.find((version) => version.id === session.currentVersionId) ?? versions.at(-1) ?? null;
  return current ? { ...current, label: `${current.label.replace(' Current', '')} Current` } : null;
}

export function selectArtifactVersion(
  session: WorkbenchSession,
  versionId: string,
  patch: Pick<WorkbenchSession, 'title' | 'sourcePath' | 'importModel'>
): WorkbenchSession {
  const versions = artifactDocumentVersions(session);
  if (!versions.some((version) => version.id === versionId)) return session;
  return {
    ...session,
    ...patch,
    currentVersionId: versionId,
    versions: versions.map((version) => ({
      ...version,
      label: `${version.label.replace(' Current', '')}${version.id === versionId ? ' Current' : ''}`,
    })),
    updatedAt: new Date().toISOString(),
  };
}

/** Promote a successful primary-format export to the canonical live name
 *  and append/replace its file-backed document revision, authored by
 *  `author` (the user unless told otherwise). `readerSave`
 *  says the promotion records one reader save: the version's `saves` grows
 *  by one (a new version starts at one), and a version that has no count
 *  keeps none. Set activate:false to record a background save without taking
 *  ownership of a newer reader's current version or unsaved page. */
export function promoteArtifactExport(
  session: WorkbenchSession,
  path: string,
  format: string,
  options: { summary?: string; now?: string; readerSave?: boolean; author?: ArtifactVersion['author']; activate?: boolean } = {}
): WorkbenchSession {
  const now = options.now ?? new Date().toISOString();
  const title = artifactBasename(path);
  const versions = artifactDocumentVersions(session).map((version, index) =>
    index === 0 && !version.path && session.sourcePath
      ? {
          ...version,
          path: session.sourcePath,
          title: artifactBasename(session.sourcePath),
          format: version.format ?? session.importModel?.format ?? null,
        }
      : version
  );
  const number = artifactVersionNumber(path) ?? versions.length + 1;
  const existing = versions.find((version) => version.path === path);
  const id = existing?.id ?? `${session.id}:export:${number}:${now}`;
  const saves = !options.readerSave ? undefined
    : existing ? (existing.saves === undefined ? undefined : existing.saves + 1)
    : 1;
  const promoted: ArtifactVersion = {
    id,
    label: `v${number} Current`,
    createdAt: existing?.createdAt ?? now,
    author: options.author ?? 'user',
    summary: options.summary ?? `Exported as ${title}.`,
    path,
    title,
    format,
    ...(saves === undefined ? {} : { saves, lastSavedAt: now }),
  };
  const activeId = options.activate === false ? session.currentVersionId : id;
  const nextVersions = existing
    ? versions.map((version) => (version.id === existing.id ? promoted : version))
    : [...versions, promoted];
  return {
    ...session,
    title: options.activate === false ? session.title : title,
    sourcePath: options.activate === false ? session.sourcePath : path,
    currentVersionId: activeId,
    versions: nextVersions.map((version) => ({
      ...version,
      label: `${version.label.replace(' Current', '')}${version.id === activeId ? ' Current' : ''}`,
    })),
    updatedAt: now,
  };
}

export function provenanceStateLabel(state: ArtifactProvenanceState): string {
  switch (state) {
    case 'exact_source':
      return 'Exact source';
    case 'provider_derived':
      return 'Provider-derived';
    case 'user_entered':
      return 'User-entered';
    default:
      return 'Unknown source';
  }
}

export function sourceDrilldownAvailable(provenance: ArtifactProvenance): boolean {
  return provenance.provenanceState === 'exact_source' && Boolean(provenance.connector?.uri);
}

export function extractCellReferences(formula: string | null | undefined): string[] {
  if (!formula) return [];
  const refs = new Set<string>();
  const rangePattern = /\$?([A-Z]{1,3})\$?(\d+)\s*:\s*\$?([A-Z]{1,3})\$?(\d+)/gi;
  const formulaWithoutRanges = formula.replace(rangePattern, (_match, startCol, startRow, endCol, endRow) => {
    refs.add(
      `${String(startCol).toUpperCase()}${startRow}:${String(endCol).toUpperCase()}${endRow}`
    );
    return ' ';
  });
  const cellPattern = /\$?([A-Z]{1,3})\$?(\d+)/gi;
  let match: RegExpExecArray | null;
  while ((match = cellPattern.exec(formulaWithoutRanges)) !== null) {
    refs.add(`${match[1].toUpperCase()}${match[2]}`);
  }
  return [...refs];
}

export function buildFormulaDependencyGraph(cells: FormulaCell[]): FormulaDependencyGraph {
  const precedentsByCell: Record<string, string[]> = {};
  const dependentsByCell: Record<string, string[]> = {};
  const rangeDependents: FormulaDependencyGraph['rangeDependents'] = [];

  for (const cell of cells) {
    const cellRef = cell.cell.toUpperCase();
    const precedents = extractCellReferences(cell.formula);
    precedentsByCell[cellRef] = precedents;
    for (const precedent of precedents) {
      if (precedent.includes(':')) {
        const [rawStart, rawEnd] = precedent.split(':');
        const start = parseCellRef(rawStart);
        const end = parseCellRef(rawEnd);
        if (start && end) {
          rangeDependents.push({
            minRow: Math.min(start.row, end.row),
            maxRow: Math.max(start.row, end.row),
            minColumn: Math.min(start.column, end.column),
            maxColumn: Math.max(start.column, end.column),
            dependent: cellRef,
          });
        }
      } else {
        dependentsByCell[precedent] = [...(dependentsByCell[precedent] ?? []), cellRef];
      }
    }
  }

  return { precedentsByCell, dependentsByCell, rangeDependents };
}

/** Direct formulas affected by one cell, including compact range edges. */
export function formulaDirectDependents(
  graph: FormulaDependencyGraph,
  cell: string,
): string[] {
  const normalized = normalizeCellRef(cell);
  const parsed = parseCellRef(normalized);
  const dependents = new Set(graph.dependentsByCell[normalized] ?? []);
  if (!parsed) return [...dependents];
  for (const edge of graph.rangeDependents) {
    if (
      parsed.row >= edge.minRow && parsed.row <= edge.maxRow &&
      parsed.column >= edge.minColumn && parsed.column <= edge.maxColumn
    ) {
      dependents.add(edge.dependent);
    }
  }
  return [...dependents];
}

/**
 * Return every statically reachable formula cell in breadth-first order.
 *
 * The graph itself deliberately stores direct edges: that is the useful
 * primitive for formula inspection. The UI can ask this helper for the
 * transitive "all affected cells" view without duplicating graph traversal
 * or relabeling direct dependents as the complete impact set.
 */
export function formulaDependencyClosure(
  graph: FormulaDependencyGraph,
  cell: string,
  direction: FormulaDependencyDirection,
): string[] {
  const origin = cell.toUpperCase();
  const visited = new Set<string>([origin]);
  const adjacent = (candidate: string) =>
    direction === 'precedents'
      ? graph.precedentsByCell[candidate] ?? []
      : formulaDirectDependents(graph, candidate);
  const queue = [...adjacent(origin)];
  const reachable: string[] = [];

  for (let index = 0; index < queue.length; index += 1) {
    const candidate = queue[index].toUpperCase();
    if (visited.has(candidate)) continue;
    visited.add(candidate);
    reachable.push(candidate);
    queue.push(...adjacent(candidate));
  }

  return reachable;
}

export interface SpreadsheetBounds {
  minColumn: number;
  maxColumn: number;
  minRow: number;
  maxRow: number;
}

export function nextSpreadsheetCell(
  bounds: SpreadsheetBounds,
  currentCell: string,
  key: string,
  jumpToEdge: boolean
): string {
  const current = parseCellRef(currentCell) ?? { column: bounds.minColumn, row: bounds.minRow };
  const columnDelta = key === 'ArrowLeft' ? -1 : key === 'ArrowRight' ? 1 : 0;
  const rowDelta = key === 'ArrowUp' ? -1 : key === 'ArrowDown' ? 1 : 0;
  const nextColumn = jumpToEdge
    ? columnDelta < 0
      ? bounds.minColumn
      : columnDelta > 0
        ? bounds.maxColumn
        : current.column
    : current.column + columnDelta;
  const nextRow = jumpToEdge
    ? rowDelta < 0
      ? bounds.minRow
      : rowDelta > 0
        ? bounds.maxRow
        : current.row
    : current.row + rowDelta;
  return `${spreadsheetColumnLabel(clamp(nextColumn, bounds.minColumn, bounds.maxColumn))}${clamp(nextRow, bounds.minRow, bounds.maxRow)}`;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function defaultArtifactTitle(kind: WorkbenchMode, sourcePath?: string | null): string {
  if (sourcePath) {
    const filename = sourcePath.split(/[\\/]/).filter(Boolean).pop();
    if (filename) return filename;
  }
  return `Untitled ${workbenchModeLabel(kind)}`;
}

function samplePatches(kind: WorkbenchMode, artifactId: string): ArtifactPatch[] {
  if (kind === 'spreadsheet') {
    return [
      {
        id: `${artifactId}:patch:1`,
        versionId: `${artifactId}:v1`,
        anchor: { kind: 'cell', artifactId, sheetId: 'Income Statement', cell: 'D6', label: 'iPhone revenue growth' },
        previousValue: '3.0%',
        nextValue: '4.0%',
        changeColor: 'green',
        provenanceId: `${artifactId}:prov:aapl-10k`,
      },
    ];
  }
  if (kind === 'word') {
    return [
      {
        id: `${artifactId}:patch:1`,
        versionId: `${artifactId}:v1`,
        anchor: { kind: 'document_range', artifactId, documentRange: 'p2:r4-r5', label: 'Revenue discussion' },
        previousValue: 'grew modestly',
        nextValue: 'grew 5.8% year over year',
        changeColor: 'green',
        provenanceId: `${artifactId}:prov:aapl-10k`,
      },
    ];
  }
  return [];
}

function sampleComments(kind: WorkbenchMode, artifactId: string, now: string): ArtifactComment[] {
  if (kind === 'spreadsheet') {
    return [
      {
        id: `${artifactId}:comment:1`,
        anchor: { kind: 'cell', artifactId, sheetId: 'Income Statement', cell: 'D6', label: 'iPhone revenue growth' },
        author: 'agent',
        body: 'Raised by 1ppt with exact-source support from the linked 10-K revenue table.',
        createdAt: now,
      },
    ];
  }
  if (kind === 'word') {
    return [
      {
        id: `${artifactId}:comment:1`,
        anchor: { kind: 'document_range', artifactId, documentRange: 'p2:r4-r5', label: 'Revenue discussion' },
        author: 'agent',
        body: 'Track Changes stays on for agent edits; accept or reject after reviewing the source.',
        createdAt: now,
      },
    ];
  }
  return [];
}

function sampleProvenance(kind: WorkbenchMode, artifactId: string, now: string): ArtifactProvenance[] {
  if (kind === 'slides') return [];
  const exact: ArtifactProvenance = {
    id: `${artifactId}:prov:aapl-10k`,
    anchor:
      kind === 'word'
        ? { kind: 'document_range', artifactId, documentRange: 'p2:r4-r5', label: 'Revenue discussion' }
        : { kind: 'cell', artifactId, sheetId: 'Income Statement', cell: 'D6', label: 'iPhone revenue growth' },
    sourceTitle: "AAPL 2024 10-K",
    displayLabel: "AAPL 2024 10-K, revenue table",
    provenanceState: 'exact_source',
    excerpt: 'Net sales by reportable segment and product category.',
    connector: {
      connectorId: 'glassfilings',
      sourceType: 'sec_filing',
      externalId: 'AAPL-2024-10K',
      sourceVersionHash: 'sha256:aapl-2024-10k-demo',
      title: "AAPL 2024 10-K",
      uri: 'glassfilings://sec/AAPL/2024/10-K#revenue-table',
      anchorKind: 'xbrl_fact',
      page: 27,
      table: 'Net sales by category',
      row: 'iPhone',
      column: '2024',
      xbrlFactId: 'us-gaap:RevenueFromContractWithCustomerExcludingAssessedTax',
      excerpt: 'Net sales by reportable segment and product category.',
      retrievedAt: now,
      provenanceState: 'exact_source',
    },
  };

  const providerDerived: ArtifactProvenance = {
    id: `${artifactId}:prov:capiq`,
    anchor:
      kind === 'spreadsheet'
        ? { kind: 'cell', artifactId, sheetId: 'Assumptions', cell: 'B12', label: 'Consensus revenue' }
        : { kind: 'table', artifactId, tableId: 'market-data', label: 'Market data table' },
    sourceTitle: 'CapIQ data point',
    displayLabel: 'CapIQ provider-derived metric',
    provenanceState: 'provider_derived',
    excerpt: 'Underlying filing source was not exposed by this connector response.',
    connector: {
      connectorId: 'capiq',
      sourceType: 'financial_data_provider',
      externalId: 'AAPL:IQ_TOTAL_REV:FY2024',
      title: 'CapIQ total revenue metric',
      uri: 'capiq://metric/AAPL/IQ_TOTAL_REV/FY2024',
      anchorKind: 'provider_metric',
      retrievedAt: now,
      provenanceState: 'provider_derived',
      excerpt: 'Provider-derived normalized metric; no source filing anchor supplied.',
    },
  };

  return [exact, providerDerived];
}
