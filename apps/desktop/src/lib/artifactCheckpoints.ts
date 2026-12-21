import type { ArtifactVersionRecord } from '@/lib/ipc/artifacts';
import type { GrMemoDraft, GrSource } from '@/lib/ipc/research';
import { workbenchModeForPath, type WorkbenchMode } from '@/lib/workbench';

export interface ArtifactCitationSummary {
  id: string;
  sourceId: string;
  sourceTitle: string;
}

export interface ArtifactCheckpointBase {
  id: string;
  title: string;
  artifactType: string;
  summary: string;
  createdAtLabel: string;
}

export interface VersionedArtifactCheckpoint extends ArtifactCheckpointBase {
  kind: 'versioned_file';
  path: string;
  sourcePath?: string | null;
  previewText?: string | null;
  versionType: string;
  versionNumber?: number | null;
  record: ArtifactVersionRecord;
}

export interface GrArtifactCheckpoint extends ArtifactCheckpointBase {
  kind: 'gr_memo';
  memoId: string;
  body: string;
  citationCount: number;
  sourceIds: string[];
  sourceTitles: string[];
  metadata: Record<string, unknown> | null;
  citations: ArtifactCitationSummary[];
  updatedAt: string;
  draft: GrMemoDraft;
  /** Grounded Research caveat (see grArtifactWarning); null when none. */
  warning: string | null;
}

export type ArtifactCheckpointItem =
  | VersionedArtifactCheckpoint
  | GrArtifactCheckpoint;

export interface ArtifactWorkbenchHandoff {
  kind: WorkbenchMode;
  modelId: string | null;
}

function artifactVersionMetadata(record: ArtifactVersionRecord): Record<string, unknown> | null {
  try {
    const value = JSON.parse(record.metadataJson) as unknown;
    return value && typeof value === 'object' && !Array.isArray(value)
      ? value as Record<string, unknown>
      : null;
  } catch {
    return null;
  }
}

/** A Workbench handoff is attached only to a backend-recorded output of this
 * run. We deliberately do not infer it from arbitrary paths in assistant
 * prose: those may be inputs, citations, or unrelated project files. */
export function artifactWorkbenchHandoff(
  record: ArtifactVersionRecord
): ArtifactWorkbenchHandoff | null {
  const metadata = artifactVersionMetadata(record);
  if (
    record.surface !== 'workroom' ||
    metadata?.source !== 'simple_loop_file_watch' ||
    !['created', 'modified'].includes(String(metadata.changeType ?? ''))
  ) {
    return null;
  }
  const extension = record.path.split(/[?#]/, 1)[0]?.split('.').pop()?.toLowerCase() ?? '';
  if (record.artifactType.trim().replace(/^\./, '').toLowerCase() !== extension) {
    return null;
  }
  const mode = workbenchModeForPath(record.path);
  if (mode === 'spreadsheet') {
    const modelId = typeof metadata.spreadsheetModelId === 'string'
      ? metadata.spreadsheetModelId.trim() || null
      : null;
    return { kind: mode, modelId };
  }
  if (mode) {
    return { kind: mode, modelId: null };
  }
  return null;
}

/**
 * Caveat copy for Grounded Research checkpoint cards only. File-version
 * checkpoints carry no caveat: the 'Unverified draft' / 'Needs
 * verification' / 'Verified' badge system and its per-type draft copy
 * were deleted (2026-07 product decision) — a recorded file chip is just
 * a file.
 */
export function grArtifactWarning(
  artifactType: string,
  metadata: Record<string, unknown> | null | undefined
): string | null {
  if (metadata?.unsupported === true) {
    return 'This draft reflects that the available sources did not fully support the request.';
  }
  if (artifactType === 'audio_briefing') {
    return 'Audio generated; review the script and cited sources before sharing.';
  }
  return null;
}

/** Sheets GlassWork writes for provenance, not user data. Matching is by
 * NAME only, so a user sheet that happens to be titled 'GlassWork Sources'
 * or 'GlassWork Model Metadata' is a false positive: it collapses into the
 * muted provenance suffix here and Workbench's import skips it. That
 * collision is ACCEPTED — the names are reserved by convention and no
 * marker survives the xlsx round-trip to tell the copies apart.
 * Cross-reference: the Rust predicates in commands/artifact_modes.rs and
 * agent/spreadsheet_model_tools.rs skip the same names (sheets written by
 * spreadsheet/export.rs) — keep the three copies in sync. */
const GLASSWORK_PROVENANCE_SHEETS = ['glasswork sources', 'glasswork model metadata'];

export function isGlassworkProvenanceSheet(name: string): boolean {
  return GLASSWORK_PROVENANCE_SHEETS.includes(name.trim().toLowerCase());
}

export interface CheckpointPreview {
  text: string;
  /** Muted '+ N GlassWork metadata sheets' suffix, null when none apply. */
  provenanceNote: string | null;
}

/**
 * Split a spreadsheet checkpoint preview's 'Sheets: …' line so the card
 * lists the same sheets the Workbench grid shows: user sheets stay in the
 * line, the GlassWork provenance sheets collapse into a muted suffix.
 * Previews without a leading 'Sheets: ' line (documents, slides, older
 * records) pass through unchanged.
 */
export function splitCheckpointPreview(previewText: string): CheckpointPreview {
  const match = /^Sheets: (.+)$/m.exec(previewText);
  if (!match) return { text: previewText, provenanceNote: null };
  const names = match[1].split(', ');
  const userSheets = names.filter((name) => !isGlassworkProvenanceSheet(name));
  const provenanceCount = names.length - userSheets.length;
  if (provenanceCount === 0 || userSheets.length === 0) {
    return { text: previewText, provenanceNote: null };
  }
  return {
    text: previewText.replace(match[0], `Sheets: ${userSheets.join(', ')}`),
    provenanceNote: `+ ${provenanceCount} GlassWork metadata sheet${provenanceCount === 1 ? '' : 's'}`,
  };
}

export function buildVersionedArtifactCheckpoint(
  record: ArtifactVersionRecord
): VersionedArtifactCheckpoint {
  return {
    kind: 'versioned_file',
    id: record.id,
    title: record.title,
    artifactType: record.artifactType,
    summary: record.previewText || record.path,
    createdAtLabel: new Date(record.createdAt * 1000).toLocaleString(),
    path: record.path,
    sourcePath: record.sourcePath,
    previewText: record.previewText,
    versionType: record.versionType,
    versionNumber: record.versionNumber,
    record,
  };
}

export function buildGrArtifactCheckpoint(args: {
  draft: GrMemoDraft;
  sources: GrSource[];
}): GrArtifactCheckpoint {
  const sourceById = new Map(args.sources.map((source) => [source.id, source]));
  const sourceIds = Array.isArray(args.draft.sourceIds) ? args.draft.sourceIds : [];
  const citationIds = Array.isArray(args.draft.citationIds) ? args.draft.citationIds : [];
  const sourceTitles = sourceIds
    .map((sourceId) => sourceById.get(sourceId)?.title)
    .filter((value): value is string => Boolean(value));
  const citations = citationIds.map((citationId) => ({
    id: citationId,
    sourceId: '',
    sourceTitle: 'Grounded source',
  }));
  return {
    kind: 'gr_memo',
    id: args.draft.id,
    memoId: args.draft.id,
    title: args.draft.title,
    artifactType: args.draft.artifactType || 'memo',
    summary: args.draft.body,
    body: args.draft.body,
    citationCount: citationIds.length,
    sourceIds,
    sourceTitles,
    metadata: args.draft.metadata ?? null,
    citations,
    updatedAt: args.draft.updatedAt,
    createdAtLabel: new Date(args.draft.updatedAt).toLocaleString(),
    warning: grArtifactWarning(args.draft.artifactType || 'memo', args.draft.metadata ?? null),
    draft: args.draft,
  };
}

export function sortArtifactCheckpoints(items: ArtifactCheckpointItem[]) {
  return [...items].sort((a, b) => {
    const aTime = a.kind === 'versioned_file' ? a.record.createdAt * 1000 : Date.parse(a.updatedAt);
    const bTime = b.kind === 'versioned_file' ? b.record.createdAt * 1000 : Date.parse(b.updatedAt);
    return bTime - aTime;
  });
}

export function mergeArtifactCheckpoints(args: {
  versions?: ArtifactVersionRecord[];
  memoDrafts?: GrMemoDraft[];
  sources?: GrSource[];
}): ArtifactCheckpointItem[] {
  const versioned = (args.versions ?? []).map(buildVersionedArtifactCheckpoint);
  const gr = (args.memoDrafts ?? []).map((draft) =>
    buildGrArtifactCheckpoint({
      draft,
      sources: args.sources ?? [],
    })
  );
  return sortArtifactCheckpoints([...versioned, ...gr]);
}
