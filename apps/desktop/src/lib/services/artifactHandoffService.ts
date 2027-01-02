import type { ArtifactModeImportResponse } from '@/lib/ipc/artifacts';
import type { StableArtifactAnchor } from '@/lib/artifactAnchors';
import type { ConversationCitation } from '@/lib/ipc/research';
import { api } from '@/lib/tauri';
import { citationMetadataString } from '@/lib/citations';
import {
  artifactDocumentVersions,
  artifactSessionHasPath,
  isSameArtifactPath,
  normalizeExtendedPath,
  promoteArtifactExport,
  selectArtifactVersion,
  workbenchModeForPath,
  type ArtifactImportModel,
  type WorkbenchSession,
  type WorkbenchMode,
} from '@/lib/workbench';
import { fileBasename, resolveProjectFilePath } from '@/lib/fileOpen';
import {
  adoptWorkbenchThread,
  workbenchThreadIdFor,
  createWorkbenchSession,
  listWorkbenchSessions,
  persistWorkbenchSession,
} from '@/lib/services/workbenchService';
import { liveRuntimeIdForThread } from '@/lib/services/threadRuntime';
import { useAgentStore } from '@/stores/agentStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { detachedWindowId } from '@/lib/platform';
import { useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import { focusDetachedTab, openOnMain, revealCitation } from './workbenchWindow';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';

/** True when a transcript file path can hand off to the Workbench
 * spreadsheet workspace (.xlsx/.xlsm/.xls/.csv/.tsv/.ods). */
export function isSpreadsheetHandoffPath(path: string): boolean {
  return workbenchModeForPath(path) === 'spreadsheet';
}

/** Artifact modes with a Workbench workspace. */
export function workbenchHandoffModeForPath(path: string): WorkbenchMode | null {
  return workbenchModeForPath(path.trim());
}

export interface CitationWorkbenchTarget {
  path: string;
  mode: WorkbenchMode;
  modelId: string | null;
  anchor: { sheetName: string; cellRef: string } | null;
  artifactAnchor?: StableArtifactAnchor;
}

/** Workbench's grid focus contract is one A1 cell. Spreadsheet evidence may
 * identify a whole range, so hand off its top cell just as Excel does when
 * navigating to a named range. Absolute markers are presentation-only. */
function citationFocusCell(cellRef: string): string | null {
  const first = cellRef.trim().split(':', 1)[0]?.replace(/\$/g, '').toUpperCase() ?? '';
  return /^[A-Z]{1,4}[1-9][0-9]*$/.test(first) ? first : null;
}

function citationMetadataNumber(
  citation: ConversationCitation,
  key: string,
): number | null {
  const value = citation.metadata?.[key];
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function citationPdfBbox(
  citation: ConversationCitation,
): [number, number, number, number] | null {
  if (citation.bbox) return citation.bbox;
  const value = citation.metadata?.bbox;
  if (!Array.isArray(value) || value.length !== 4) return null;
  const numbers = value.map(Number);
  return numbers.every(Number.isFinite)
    ? numbers as [number, number, number, number]
    : null;
}

function citationArtifactAnchor(
  citation: ConversationCitation,
  path: string,
): StableArtifactAnchor | null {
  if (/\.pdf$/i.test(path)) {
    const pageNumber = citation.pageNumber
      ?? citationMetadataNumber(citation, 'pageNumber');
    if (!pageNumber || pageNumber < 1) return null;
    return {
      kind: 'pdf',
      pageNumber: Math.floor(pageNumber),
      bbox: citationPdfBbox(citation),
      text: citation.passageText ?? citation.quote ?? citation.excerpt ?? null,
    };
  }
  if (/\.(pptx|pptm|potx)$/i.test(path)) {
    const part = citationMetadataString(citation, 'documentPart') ?? citationMetadataString(citation, 'part');
    const shapeId = citationMetadataString(citation, 'shapeId');
    return part && shapeId ? { kind: 'slides', part, shapeId } : null;
  }
  if (!/\.(docx|docm)$/i.test(path)) return null;
  const part = citationMetadataString(citation, 'documentPart')
    ?? citationMetadataString(citation, 'part');
  const paragraphId = citationMetadataString(citation, 'paragraphId');
  const bookmark = citationMetadataString(citation, 'bookmark');
  if (!part || (!paragraphId && !bookmark)) return null;
  return {
    kind: 'docx',
    part,
    paragraphId,
    runStart: citationMetadataNumber(citation, 'runStart'),
    runEnd: citationMetadataNumber(citation, 'runEnd'),
    bookmark,
    text: citation.passageText ?? citation.quote ?? citation.excerpt ?? null,
  };
}

/** Resolve a citation to the normal Workbench open action when its durable
 * source is a document type Workbench can present. */
export function citationWorkbenchTarget(
  citation: ConversationCitation
): CitationWorkbenchTarget | null {
  const path = citationMetadataString(citation, 'sourcePath')
    ?? citationMetadataString(citation, 'path')
    ?? citation.location
    ?? citation.locationLabel;
  if (!path) return null;
  // Workbench handoffs are local/project documents. A web URL that happens to
  // end in .xlsx/.docx remains web evidence and belongs in the source viewer.
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(path.trim())) return null;
  const mode = workbenchHandoffModeForPath(path);
  if (!mode) return null;
  const sheetName = citationMetadataString(citation, 'sheetName');
  const cellRef = citationMetadataString(citation, 'cellRef');
  const focusCell = cellRef ? citationFocusCell(cellRef) : null;
  const artifactAnchor = mode === 'word' || mode === 'slides'
    ? citationArtifactAnchor(citation, path)
    : null;
  return {
    path,
    mode,
    modelId: citationMetadataString(citation, 'modelId'),
    anchor: mode === 'spreadsheet' && sheetName && focusCell
      ? { sheetName, cellRef: focusCell }
      : null,
    ...(artifactAnchor ? { artifactAnchor } : {}),
  };
}

/** Open a supported document citation in Workbench. Returns false only when
 * the citation is not a Workbench-supported document, so callers may use the
 * generic source viewer for web and other evidence without falling back to
 * it when a document handoff itself fails. */
export async function openCitationInWorkbench(args: {
  citation: ConversationCitation;
  projectId: string | null;
}): Promise<boolean> {
  const target = citationWorkbenchTarget(args.citation);
  if (!target) return false;
  if (target.mode === 'spreadsheet') {
    await openSpreadsheetInWorkbench({
      path: target.path,
      projectId: args.projectId,
      modelId: target.modelId,
      anchor: target.anchor,
    });
  } else {
    const session = await openArtifactInWorkbench({
      path: target.path,
      projectId: args.projectId,
      modelId: target.modelId,
    });
    if (target.artifactAnchor) {
      revealCitation({
        sessionId: session.id,
        anchor: target.artifactAnchor,
      });
    }
  }
  return true;
}

export async function openAnchorInWorkbench(args: {
  anchor: ResolvedAnchor;
  projectId: string | null;
}): Promise<boolean> {
  const { anchor } = args;
  if (!anchor.sourcePath || !anchor.sheetName || !anchor.cellRef) return false;
  await openSpreadsheetInWorkbench({
    path: anchor.sourcePath,
    projectId: args.projectId,
    modelId: anchor.modelId,
    anchor: {
      sheetName: anchor.sheetName,
      cellRef: citationFocusCell(anchor.cellRef) ?? anchor.cellRef,
    },
  });
  return true;
}

function importModelFromResponse(imported: ArtifactModeImportResponse): ArtifactImportModel {
  return {
    format: imported.format,
    convertedFrom: imported.convertedFrom,
    summary: imported.summary,
    textPreview: imported.textPreview,
    spreadsheet: imported.spreadsheet ?? null,
    document: imported.document ?? null,
    slides: imported.slides ?? null,
  };
}

async function findSessionForPath(
  projectId: string | null,
  path: string,
  modelId?: string | null,
  kind: WorkbenchMode = 'spreadsheet'
): Promise<WorkbenchSession | null> {
  const sessions = await listWorkbenchSessions({ projectId, kind });
  if (modelId) {
    const cited = sessions.find(
      (session) => session.importModel?.spreadsheet?.modelId === modelId
    );
    // A path-matching session can point at a different live model. Do not
    // preserve that model for an exact artifact/citation handoff; the caller
    // will project the requested model and rebind the path session after
    // import instead.
    return cited ?? null;
  }

  // A spreadsheet session's identity is its live model, so only the exact
  // source path (or the XLS original of its converted copy) counts there;
  // a document session is the file it moved to,
  // and a citation naming an earlier version of that file is still its.
  const matching = sessions.filter((session) => kind === 'spreadsheet'
    ? session.sourcePath === path || session.importModel?.convertedFrom === path
    : artifactSessionHasPath(session, path));
  if (matching.length <= 1 || kind !== 'spreadsheet') return matching[0] ?? null;

  // Duplicate sessions can remain after an interrupted open. Never let a
  // later, untouched re-import eclipse a session with durable ledgered edits.
  // listWorkbenchSessions is newest-first, so order remains the tie-breaker.
  const history = await Promise.all(matching.map(async (session) => {
    const candidateModelId = session.importModel?.spreadsheet?.modelId;
    if (!candidateModelId) return { session, persistedEdits: false };
    const state = await api.spreadsheetCanUndo(candidateModelId);
    return { session, persistedEdits: state.persistedEdits };
  }));
  return history.find((candidate) => candidate.persistedEdits)?.session ?? matching[0];
}

/** In-flight handoffs by `${projectId}:${resolvedPath}`. A double-click (or a
 * click racing a slow import) must not import the same file twice or create
 * duplicate sessions — later calls join the pending promise. */
const inflightHandoffs = new Map<string, Promise<WorkbenchSession>>();

interface ArtifactHandoff {
  path: string;
  projectId: string | null;
  modelId?: string | null;
  /** The conversation that opened the Workroom preview. */
  threadId?: string | null;
}

async function activateArtifact(session: WorkbenchSession, threadId?: string | null) {
  if (threadId && threadId !== session.threadId) {
    if (liveRuntimeIdForThread(workbenchThreadIdFor(session), useAgentStore.getState().sessions)) {
      throw new Error('Stop the current Workbench run before switching conversations.');
    }
    session = await adoptWorkbenchThread(session, threadId);
  }
  const store = useSurfaceSessionStore.getState();
  store.upsertWorkbenchSession(session);
  store.setActiveWorkbenchMode(session.kind);
  const navigation = useNavigationStore.getState();
  if (threadId !== undefined) {
    // A title-bar tab may have been opened in another project. Select it
    // in the visible slot exactly as the title bar does, without moving it.
    store.setActiveWorkbenchSession(navigation.activeProjectId.workroom, session.kind, session.id);
    navigation.setWorkmateCollapsed(false);
  }
  navigation.setActiveTab('workbench');
  return session;
}

/** A file already in the title bar wins over an older saved session or
 * a disk import. In particular, never replace that tab's unsaved cells. */
export async function openOutputInWorkbench(args: ArtifactHandoff & { threadId: string | null }) {
  const path = resolveProjectFilePath(normalizeExtendedPath(args.path), args.projectId);
  const { workbenchSessions } = useSurfaceSessionStore.getState();
  const open = useWorkbenchTabsStore.getState().tabIds
    .map((id) => workbenchSessions[id])
    .filter((session) => session && session.kind === workbenchModeForPath(path));
  const match = open.find((session) => args.modelId && session.importModel?.spreadsheet?.modelId === args.modelId)
    ?? open.find((session) => session.sourcePath && isSameArtifactPath(session.sourcePath, path))
    ?? open.find((session) => session.kind === 'spreadsheet'
      ? session.importModel?.convertedFrom && isSameArtifactPath(session.importModel.convertedFrom, path)
      : artifactSessionHasPath(session, path));
  if (match) return activateArtifact(match, args.threadId);
  return openArtifactInWorkbench(args);
}

export async function openArtifactInWorkbench(args: ArtifactHandoff): Promise<WorkbenchSession> {
  args = { ...args, path: normalizeExtendedPath(args.path) };
  const kind = workbenchHandoffModeForPath(args.path);
  if (!kind) {
    throw new Error(`Workbench does not have a supported workspace for ${args.path}.`);
  }
  if (kind === 'spreadsheet') {
    return openSpreadsheetInWorkbench(args);
  }
  if (args.path.trim().startsWith('~/')) {
    throw new Error(
      `Workbench cannot resolve ${args.path}: '~' paths are not supported — use an absolute path.`
    );
  }
  const projectId = args.projectId;
  const path = resolveProjectFilePath(args.path, projectId);
  const key = `${projectId ?? ''}:${kind}:${path}`;
  const pending = inflightHandoffs.get(key);
  const run = pending ?? openResolvedArtifact(projectId, path, kind, args.threadId);
  if (!pending) inflightHandoffs.set(key, run);
  try {
    return await run;
  } finally {
    if (!pending) inflightHandoffs.delete(key);
  }
}

async function openResolvedArtifact(
  projectId: string | null,
  path: string,
  kind: Exclude<WorkbenchMode, 'spreadsheet'>,
  threadId?: string | null,
): Promise<WorkbenchSession> {
  const existing = await findSessionForPath(projectId, path, null, kind);
  if (existing && focusDetachedTab(existing.id)) return existing;
  if (existing && detachedWindowId && !useWorkbenchTabsStore.getState().tabIds.includes(existing.id)) {
    await openOnMain(existing.id);
    return existing;
  }
  // A matched session may sit at a later version of the cited file (a reader
  // edit moved it to `_vNN`). Its workspace shows `sourcePath`, so refresh
  // that file — re-importing the cited prior version would replace the
  // edited session's model with the unedited base.
  const imported = await api.artifactModeImport({ kind, path: existing?.sourcePath ?? path });
  const session = existing
    ? await persistWorkbenchSession(
        {
          ...existing,
          importModel: importModelFromResponse(imported),
          updatedAt: new Date().toISOString(),
        },
        {
          eventType: 'workbench.session_updated',
          payload: { reopenedFrom: 'workroom', refreshedFromSource: true },
        }
      )
    : await createWorkbenchSession({
        projectId,
        kind,
        sourcePath: path,
        title: imported.title || null,
        importModel: importModelFromResponse(imported),
      });
  if (detachedWindowId && !useWorkbenchTabsStore.getState().tabIds.includes(session.id)) {
    await openOnMain(session.id);
    return session;
  }
  return activateArtifact(session, threadId);
}

/** Move an open document session onto a file the agent saved beside it (a
 *  `_vNN` sibling). The session keeps its id, thread and earlier versions;
 *  a new file becomes its current version, attributed to the agent. A file
 *  the session already holds is selected as the Versions list would, so its
 *  author, summary and saves stay as recorded. */
export async function adoptSavedVersion(session: WorkbenchSession, path: string): Promise<WorkbenchSession> {
  const latest = () => useSurfaceSessionStore.getState().workbenchSessions[session.id] ?? session;
  const held = artifactDocumentVersions(latest())
    .find((version) => version.path && isSameArtifactPath(version.path, path));
  const imported = await api.artifactModeImport({ kind: session.kind, path: held?.path ?? path });
  const importModel = importModelFromResponse(imported);
  let saved: WorkbenchSession;
  if (held?.path) {
    const selected = selectArtifactVersion(latest(), held.id, {
      title: held.title || imported.title || fileBasename(held.path),
      sourcePath: held.path,
      importModel,
    });
    saved = await persistWorkbenchSession(selected, {
      eventType: 'workbench.version_selected',
      payload: { versionId: held.id, path: held.path, openedFrom: 'chat_chip' },
    });
  } else {
    const promoted = promoteArtifactExport(
      { ...latest(), importModel },
      imported.path,
      imported.format,
      { summary: `Saved by Workbench as ${fileBasename(imported.path)}.`, author: 'agent' },
    );
    saved = await persistWorkbenchSession(promoted, {
      eventType: 'workbench.artifact_exported',
      actor: 'agent',
      payload: { path: imported.path, format: imported.format, versionId: promoted.currentVersionId, openedFrom: 'chat_chip' },
    });
  }
  useSurfaceSessionStore.getState().upsertWorkbenchSession(saved);
  return saved;
}

/** One-click Workroom -> Workbench handoff: import the spreadsheet at `path`
 * as a Workbench artifact session — or reuse the session that already
 * imported it — then switch the app to the Workbench surface. */
export async function openSpreadsheetInWorkbench(args: ArtifactHandoff & {
  anchor?: { sheetName: string; cellRef: string } | null;
}): Promise<WorkbenchSession> {
  args = { ...args, path: normalizeExtendedPath(args.path) };
  if (!isSpreadsheetHandoffPath(args.path)) {
    throw new Error(`Workbench cannot open ${args.path} as a spreadsheet.`);
  }
  // '~/…' would be joined onto the working directory below (never valid) and
  // the import command does not expand '~' either — refuse with a clear
  // message. The transcript chip hides the affordance for these paths
  // (markdownText), so this guards direct callers.
  if (args.path.trim().startsWith('~/')) {
    throw new Error(
      `Workbench cannot resolve ${args.path}: '~' paths are not supported — use an absolute path.`
    );
  }
  const projectId = args.projectId;
  const path = resolveProjectFilePath(args.path, projectId);
  const key = `${projectId ?? ''}:spreadsheet:${path}`;
  const pending = inflightHandoffs.get(key);
  const run = pending ?? openResolvedSpreadsheet(projectId, path, {
    citedModelId: args.modelId,
    preserveExistingModel: Boolean(args.modelId || args.anchor),
    threadId: args.threadId,
  });
  if (!pending) inflightHandoffs.set(key, run);
  try {
    const session = await run;
    if (args.anchor) {
      revealCitation({
        sessionId: session.id,
        sheetName: args.anchor.sheetName,
        cellRef: args.anchor.cellRef,
      });
    }
    return session;
  } finally {
    if (!pending) inflightHandoffs.delete(key);
  }
}

async function openResolvedSpreadsheet(
  projectId: string | null,
  path: string,
  options: {
    citedModelId?: string | null;
    preserveExistingModel: boolean;
    threadId?: string | null;
  }
): Promise<WorkbenchSession> {
  const existing = await findSessionForPath(projectId, path, options.citedModelId);
  if (existing && focusDetachedTab(existing.id)) return existing;
  if (existing && detachedWindowId && !useWorkbenchTabsStore.getState().tabIds.includes(existing.id)) {
    await openOnMain(existing.id);
    return existing;
  }

  let session: WorkbenchSession;
  if (existing) {
    // A citation points at an immutable snapshot captured from this model.
    // Keep that model when opening the citation: refreshing from the source
    // file here could silently replace the cited live cells with stale disk
    // bytes before the user reaches the target.
    // Opening a known Workbench session restores its live model. Refreshing
    // from disk is a different, destructive action and must never be inferred
    // from an empty process-local undo stack after restart.
    session = await persistWorkbenchSession(
      { ...existing, updatedAt: new Date().toISOString() },
      {
        eventType: 'workbench.session_updated',
        payload: {
          reopenedFrom: options.preserveExistingModel ? 'citation' : 'workroom',
          preservedLiveModel: true,
        },
      }
    );
  } else {
    const imported = await api.artifactModeImport({
      kind: 'spreadsheet',
      path,
      ...(options.citedModelId ? { modelId: options.citedModelId } : {}),
    });
    // Re-check after the import: another flow may have created a session
    // for this path while the import ran — update it rather than adding a
    // duplicate the surface would list alongside it.
    const raced =
      await findSessionForPath(projectId, imported.path, options.citedModelId) ??
      await findSessionForPath(projectId, imported.path);
    if (raced) {
      session = await persistWorkbenchSession(
        {
          ...raced,
          ...(options.citedModelId
            ? { importModel: importModelFromResponse(imported) }
            : {}),
          updatedAt: new Date().toISOString(),
        },
        {
          eventType: 'workbench.session_updated',
          payload: options.citedModelId
            ? { reopenedFrom: 'workroom', reboundToCitedModel: true }
            : { reopenedFrom: 'workroom', preservedLiveModel: true },
        }
      );
    } else {
      session = await createWorkbenchSession({
        projectId,
        kind: 'spreadsheet',
        sourcePath: imported.path,
        title: imported.title || null,
        importModel: importModelFromResponse(imported),
      });
    }
  }
  if (detachedWindowId && !useWorkbenchTabsStore.getState().tabIds.includes(session.id)) {
    await openOnMain(session.id);
    return session;
  }
  return activateArtifact(session, options.threadId);
}
