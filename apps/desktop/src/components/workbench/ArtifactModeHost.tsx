import * as DialogPrimitive from '@radix-ui/react-dialog';
import type {
  ArtifactModeExportResponse,
  ArtifactModeExportProgressEvent,
  ArtifactModeImportProgressEvent,
  ArtifactModeImportResponse,
  ArtifactModeResolveSourceResponse,
  ArtifactSourceReference,
  RebuildConsent,
} from '@/lib/ipc/artifacts';
import type { SpreadsheetGridCellSource, SpreadsheetOperation } from '@/lib/ipc/spreadsheet';
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ComponentType,
} from 'react';
import {
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Download,
  ExternalLink,
  FileSearch,
  FileText,
  FolderOpen,
  GitCompare,
  Home,
  History,
  MessageSquare,
  Loader2,
  Plus,
  Presentation,
  Save,
  Table2,
  X,
} from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import {
  AddGrSourceDialog,
} from '@/components/gr/AddGrSourceDialog';
import { WORKBENCH_SOURCE_DIALOG_OPTIONS } from './workbenchSourceDialogOptions';
import type { LocalFileImportControl } from '@/lib/grSourceImport';
import { api, tauriListen } from '@/lib/tauri';
import { openInBrowser } from '@/lib/shell';
import { suppressNativeContextMenu } from '@/lib/nativeContextMenu';
import { isMac, mod, mustSwallowWebviewChord } from '@/lib/keyboard';
import {
  WORKBENCH_MODES,
  workbenchProjectKey,
  workbenchModeForPath,
  artifactDocumentVersions,
  artifactRecoveryCandidates,
  artifactSessionHasPath,
  currentArtifactVersion,
  firstAvailableVersion,
  isWorkbenchImageFormat,
  promoteArtifactExport,
  selectArtifactVersion,
  sourceDrilldownAvailable,
  unsupportedWorkbenchFileTypeMessage,
  type ArtifactAnchor,
  type ArtifactComment,
  type WorkbenchSession,
  type ArtifactProvenance,
  type WorkbenchMode,
  type ArtifactVersion,
} from '@/lib/workbench';
import {
  SpreadsheetGrid,
  type SpreadsheetCellCommit,
  type SpreadsheetGridHandle,
} from './spreadsheet/SpreadsheetGrid';
import { WorkmateCodePanel } from './WorkmateCodePanel';
import { WorkbenchHome } from './WorkbenchHome';
import { SlidesWorkspace } from './SlidesWorkspace';
import { GlassSlidesWorkspace, type SlidesAppliedDocument, type SlidesHistoryStep } from './GlassSlidesWorkspace';
import type { DocxAppliedDocument, DocxRestoredDocument } from './DocxReaderWorkspace';
import { detachedWindowId } from '@/lib/platform';
import { useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import { documentViews, EditorSession, useBeforeWindowMove } from './windowMove';
import type { EarlierVersion } from '@/hooks/useEarlierVersionRecovery';
import type { PdfAppliedDocument, PdfHistoryStepRecord, PdfOriginalDocument } from './PdfReaderWorkspace';
import { WordWorkspace, wordExportBody } from './WordWorkspace';
import {
  citationWorkbenchTarget,
  openAnchorInWorkbench,
  openCitationInWorkbench,
} from '@/lib/services/artifactHandoffService';
import { citationSourceUrl } from '@/lib/citations';
import glassWorkLogoUrl from '@/assets/glasswork-logo-transparent.png';
import { cn } from '@/lib/utils';
import { showError, showSuccess, showWarning } from '@/lib/toast';
import { showArtifactExportFeedback } from './exportFeedback';
import { useNavigationStore } from '@/stores/navigationStore';
import {
  useSurfaceSessionStore,
  type PendingArtifactCitationTarget,
  type PendingSpreadsheetCitationTarget,
} from '@/stores/surfaceSessionStore';
import {
  createWorkbenchSession,
  listWorkbenchSessions,
  persistWorkbenchSession,
  type WorkbenchProjectionEvent,
} from '@/lib/services/workbenchService';
import { WorkmateChatDock } from './WorkmateChatDock';
import { RebuildConsentDialog } from './RebuildConsentDialog';
import { exportWithRebuildConsent, newExportId } from './rebuildConsent';
import { finishPendingEdits, savableModelId, saveWorkbook, useWorkbookSaveStore } from './workbookSave';
import { VerificationStrip, type SpreadsheetCheckRow } from './VerificationStrip';
import { SpreadsheetChangeInspector } from './spreadsheet/SpreadsheetChangeInspector';
import { openSpreadsheetWorkbook } from '@/lib/spreadsheetWorkbook';

type ArtifactInspectorKind = 'versions' | 'changes' | 'comments';

interface SelectedSpreadsheetSource {
  provenance: ArtifactProvenance;
  source: SpreadsheetGridCellSource;
  cell: string;
}

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/** Whether a document file is on disk, asked of the host and nothing else.
 *  `glass_docx_file_status` answers `missing` for a path that is not there
 *  and `changed`/`unchanged` for one that is, whatever its extension (the
 *  PDF and deck readers' candidates go through it too; a Rust test pins
 *  that), so a zero revision is an honest existence probe: we are not
 *  claiming to know its revision, only asking whether the file is there. A
 *  probe that fails counts as "not available" — never as "present". */
async function documentFileOnDisk(path: string): Promise<boolean> {
  try {
    const status = await api.glassDocxFileStatus({
      path,
      expected_revision: { byte_size: 0, modified_millis: 0, content_hash: '' },
    });
    return status.status !== 'missing';
  } catch {
    return false;
  }
}

function iconForMode(mode: WorkbenchMode) {
  if (mode === 'spreadsheet') return Table2;
  if (mode === 'word') return FileText;
  return Presentation;
}

function anchorLabel(anchor: ArtifactAnchor): string {
  if (anchor.label) return anchor.label;
  if (anchor.cell) return anchor.cell;
  if (anchor.range) return anchor.range;
  if (anchor.documentRange) return anchor.documentRange;
  if (anchor.slideId) return anchor.slideId;
  return anchor.kind;
}

function patchTone(color: string): string {
  if (color === 'green') return 'border-status-green/40 bg-status-green/10 text-status-green';
  if (color === 'blue') return 'border-primary/40 bg-primary/10 text-primary';
  if (color === 'yellow') return 'border-status-yellow/40 bg-status-yellow/10 text-status-yellow';
  if (color === 'red') return 'border-status-red/40 bg-status-red/10 text-status-red';
  return 'border-border bg-background-tertiary text-muted-foreground';
}

export interface ArtifactModeHostProps {
  projectId?: string | null;
  enabledModes?: readonly WorkbenchMode[];
}

/**
 * Owns the complete Workbench artifact lifecycle behind a deliberately small
 * interface. Consumers provide project context and may restrict the supported
 * modes; session creation, import/export, workspace chrome, inspection, chat,
 * and mode switching remain private implementation details.
 */
export function ArtifactModeHost({
  projectId,
  enabledModes = WORKBENCH_MODES,
}: ArtifactModeHostProps) {
  const availableModes = useMemo(
    () => (enabledModes.length > 0 ? [...new Set(enabledModes)] : [...WORKBENCH_MODES]),
    [enabledModes]
  );
  const preferredMode = availableModes.includes('spreadsheet') ? 'spreadsheet' : availableModes[0];
  const mode = useSurfaceSessionStore((state) => state.activeWorkbenchMode);
  const setMode = useSurfaceSessionStore((state) => state.setActiveWorkbenchMode);

  useEffect(() => {
    if (!availableModes.includes(mode)) {
      setMode(preferredMode);
    }
  }, [availableModes, mode, preferredMode, setMode]);

  return (
    <ArtifactModeWorkspace
      mode={mode}
      projectId={projectId}
      onKindChange={setMode}
    />
  );
}

/** Scoped to one workbook, including the strip's pending add/edit form. */
function WorkbookChecks({ modelId, onRevealCell }: {
  modelId: string;
  onRevealCell: (sheetName: string, cellRef: string) => void;
}) {
  const workbook = useMemo(() => openSpreadsheetWorkbook(modelId), [modelId]);
  const [rows, setRows] = useState<SpreadsheetCheckRow[]>([]);

  useEffect(() => {
    let cancelled = false;
    let reading = false;
    let readAgain = false;
    let unlisten: (() => void) | undefined;
    let retryTimer: number | undefined;
    let retryDelay = 1000;

    async function refresh() {
      if (cancelled) return;
      if (reading) {
        readAgain = true;
        return;
      }
      reading = true;
      do {
        readAgain = false;
        try {
          const checks = await api.spreadsheetChecksList(workbook.id);
          // Publish completed reads in order even during a continuous stream.
          if (!cancelled) {
            setRows(checks.map((check) => ({
              ...check,
              sheetName: check.sheetName ?? undefined,
              cellRef: check.cellRef ?? undefined,
            })));
          }
        } catch {
          // A failed read has no trustworthy verdict. The next batch retries.
          if (!cancelled) setRows([]);
        }
      } while (!cancelled && readAgain);
      reading = false;
    }

    async function subscribe() {
      try {
        unlisten = await workbook.onCellsUpdated(refresh);
      } catch {
        if (!cancelled) {
          retryTimer = window.setTimeout(subscribe, retryDelay);
          retryDelay = Math.min(retryDelay * 2, 30_000);
        }
        return;
      }
      // A mutation during listener registration is covered by this first read.
      if (cancelled) unlisten();
      else void refresh();
    }

    void subscribe();
    return () => {
      cancelled = true;
      window.clearTimeout(retryTimer);
      unlisten?.();
    };
  }, [workbook]);

  async function applyCheckOperations(operations: SpreadsheetOperation[]) {
    try {
      const { snapshotId, ledgerSeq } = await workbook.query('SELECT 1');
      if (!snapshotId || typeof ledgerSeq !== 'number') {
        throw new Error('Read the workbook again before updating checks.');
      }
      await workbook.apply(operations, 'user', { snapshotId, ledgerSeq });
    } catch (error) {
      showError(error instanceof Error ? error.message : 'Check update failed');
    }
  }

  return (
    <VerificationStrip
      checks={rows}
      onRevealCell={onRevealCell}
      onRemove={(assertionId) => void applyCheckOperations([
        { type: 'remove_assertion', assertion_id: assertionId },
      ])}
      onAdd={({ label, formula, tolerance }) => void applyCheckOperations([
        { type: 'add_assertion', label, formula, tolerance },
      ])}
      onEdit={(assertionId, { label, formula, tolerance }) => void applyCheckOperations([
        // One batch = one undo: the replacement is atomic.
        { type: 'remove_assertion', assertion_id: assertionId },
        { type: 'add_assertion', label, formula, tolerance },
      ])}
    />
  );
}

function ArtifactModeWorkspace({
  mode,
  projectId,
  onKindChange,
}: {
  mode: WorkbenchMode;
  projectId?: string | null;
  onKindChange: (mode: WorkbenchMode) => void;
}) {
  const navigationProjectId = useNavigationStore((state) => state.activeProjectId.workroom);
  const activeProjectId = projectId ?? navigationProjectId;
  const sessions = useSurfaceSessionStore((state) => state.workbenchSessions);
  const activeSessionIds = useSurfaceSessionStore((state) => state.activeWorkbenchSessionIds);
  const upsertSession = useSurfaceSessionStore((state) => state.upsertWorkbenchSession);
  const hydrateSessions = useSurfaceSessionStore((state) => state.hydrateWorkbenchSessions);
  const setActiveSession = useSurfaceSessionStore((state) => state.setActiveWorkbenchSession);
  const clearActiveSession = useSurfaceSessionStore((state) => state.clearActiveWorkbenchSession);
  const pendingSpreadsheetCitationTarget = useSurfaceSessionStore(
    (state) => state.pendingSpreadsheetCitationTarget
  );
  const takePendingSpreadsheetCitationTarget = useSurfaceSessionStore(
    (state) => state.takePendingSpreadsheetCitationTarget
  );
  const pendingArtifactCitationTarget = useSurfaceSessionStore(
    (state) => state.pendingArtifactCitationTarget
  );
  const takePendingArtifactCitationTarget = useSurfaceSessionStore(
    (state) => state.takePendingArtifactCitationTarget
  );
  const [activeSpreadsheetSheets, setActiveSpreadsheetSheets] = useState<Record<string, string>>({});
  const [spreadsheetCitationTarget, setSpreadsheetCitationTarget] =
    useState<PendingSpreadsheetCitationTarget | null>(null);
  const [artifactCitationTarget, setArtifactCitationTarget] =
    useState<PendingArtifactCitationTarget | null>(null);
  const [sourceOpen, setSourceOpen] = useState(false);
  const [selectedSpreadsheetSource, setSelectedSpreadsheetSource] =
    useState<SelectedSpreadsheetSource | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState<ArtifactInspectorKind | null>(null);
  const [exporting, setExporting] = useState(false);
  const [activeExportId, setActiveExportId] = useState<string | null>(null);
  const [exportCanCancel, setExportCanCancel] = useState(false);
  const [exportProgressMessage, setExportProgressMessage] = useState('Preparing export');
  const [rebuildConsent, setRebuildConsent] = useState<{
    consent: RebuildConsent;
    answer: (proceed: boolean) => void;
  } | null>(null);
  const [codePanelOpen, setCodePanelOpen] = useState(false);
  const [codePanelExpanded, setCodePanelExpanded] = useState(false);
  const chatDockCollapsed = useNavigationStore((state) => state.workmateCollapsed);
  const setChatDockCollapsed = useNavigationStore((state) => state.setWorkmateCollapsed);
  const [chatDockFocusRequest, setChatDockFocusRequest] = useState(0);
  const [sourceDialogOpen, setSourceDialogOpen] = useState(false);
  const [switchingVersionId, setSwitchingVersionId] = useState<string | null>(null);
  const spreadsheetGridRef = useRef<SpreadsheetGridHandle | null>(null);
  const [spreadsheetBusy, setSpreadsheetBusy] = useState(false);
  const [, setSpreadsheetGridVersion] = useState(0);
  const wordDocumentRef = useRef<HTMLDivElement>(null);
  const [allSlidesSelected, setAllSlidesSelected] = useState(false);

  const activeSessionId = activeSessionIds[workbenchProjectKey(activeProjectId, mode)];
  const session = activeSessionId ? sessions[activeSessionId] : undefined;
  const [side, setSide] = useState(Boolean(detachedWindowId) && window.innerWidth >= 1080);
  const [dockWidth, setDockWidth] = useState(420);
  const [dockHeight, setDockHeight] = useState<number>();

  const documentViewState = useMemo(() => {
    if (!activeSessionId) return undefined;
    let view = documentViews.get(activeSessionId);
    if (!view) {
      view = {};
      documentViews.set(activeSessionId, view);
      for (const id of documentViews.keys()) {
        if (!useSurfaceSessionStore.getState().workbenchSessions[id]) documentViews.delete(id);
      }
    }
    return view;
  }, [activeSessionId]);

  const activeSpreadsheetModelId = session?.importModel?.spreadsheet?.modelId ?? null;
  const activeSpreadsheetSheetName = session
    ? activeSpreadsheetSheets[session.id] ?? session.importModel?.spreadsheet?.sheets[0]?.name ?? null
    : null;
  const exactSource = session?.provenance.find((item) => item.provenanceState === 'exact_source');
  const currentVersion = session ? currentArtifactVersion(session) : null;
  const currentDocumentPath = currentVersion?.path ?? session?.sourcePath ?? null;

  const selectAllNonSpreadsheetContent = useCallback(() => {
    if (mode === 'slides') {
      window.getSelection()?.removeAllRanges();
      setAllSlidesSelected(true);
      return;
    }
    if (mode !== 'word' || !wordDocumentRef.current) return;
    const range = document.createRange();
    range.selectNodeContents(wordDocumentRef.current);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
  }, [mode]);

  useEffect(() => {
    setAllSlidesSelected(false);
  }, [mode, session?.id]);

  // Word and Slides do not have SpreadsheetGrid's shortcut state machine.
  // Give their select-all semantics to the active document only, including
  // when focus sits on top-level app chrome outside this host. Also swallow
  // mod+D/R so the webview can never bookmark or reload an open document.
  useEffect(() => {
    if (!session || mode === 'spreadsheet') return;
    const listener = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented) return;
      const target = event.target instanceof Element ? event.target : null;
      if (mustSwallowWebviewChord(event)) {
        event.preventDefault();
        return;
      }
      if (!mod(event) || event.shiftKey || event.key.toLowerCase() !== 'a') return;
      if (target?.closest('textarea,input,[contenteditable="true"]')) return;
      if (target?.closest('[role="dialog"],[role="menu"],[role="listbox"]')) return;
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      event.preventDefault();
      if (!event.repeat) selectAllNonSpreadsheetContent();
    };
    window.addEventListener('keydown', listener);
    return () => window.removeEventListener('keydown', listener);
  }, [mode, selectAllNonSpreadsheetContent, session]);
  useEffect(() => {
    if (!session) {
      setSpreadsheetCitationTarget(null);
      return;
    }
    // A background workbook returned with its window mounts only when its
    // tab is selected. A new citation takes precedence over the saved cell.
    if (pendingSpreadsheetCitationTarget?.sessionId !== session.id && !documentViewState?.selection) {
      setSpreadsheetCitationTarget((current) =>
        current?.sessionId === session.id ? current : null
      );
      return;
    }
    const target = takePendingSpreadsheetCitationTarget(session.id) ?? documentViewState?.selection;
    if (!target) return;
    if (documentViewState) delete documentViewState.selection;
    setActiveSpreadsheetSheets((current) => ({
      ...current,
      [session.id]: target.sheetName,
    }));
    setSpreadsheetCitationTarget(target);
  }, [documentViewState, pendingSpreadsheetCitationTarget, session, takePendingSpreadsheetCitationTarget]);
  useEffect(() => {
    if (!session) {
      setArtifactCitationTarget(null);
      return;
    }
    if (pendingArtifactCitationTarget?.sessionId !== session.id) {
      setArtifactCitationTarget((current) =>
        current?.sessionId === session.id ? current : null
      );
      return;
    }
    const target = takePendingArtifactCitationTarget(session.id);
    if (target) setArtifactCitationTarget(target);
  }, [pendingArtifactCitationTarget, session, takePendingArtifactCitationTarget]);
  useEffect(() => {
    if (detachedWindowId) return;
    // Unscoped on purpose: the same fetch seeds the cross-project cache the
    // Workbench home list paints from. Auto-activation below still only
    // considers the active project's sessions.
    void listWorkbenchSessions({})
      .then((allItems) => {
        // Records for every session (the tab strip renders titles from
        // them), activation for the newest per kind — but neither is the
        // user opening anything, so no title-bar tab may appear or
        // resurrect here (openTab: false; hydrate, not upsert).
        hydrateSessions(allItems);
        const items = allItems.filter(
          (item) => (item.projectId ?? null) === (activeProjectId ?? null)
        );
        // Default-activate the newest session per kind — but ONLY into
        // empty slots. This surface unmounts while another surface is up,
        // so this effect re-runs on every return; overriding an existing
        // choice here clobbered the session a title-bar tab click had just
        // activated (the second click "worked" because nothing remounted).
        // A slot pointing at a session the backend no longer lists is
        // empty for this purpose.
        const listed = new Set(allItems.map((item) => item.id));
        const surfaceState = useSurfaceSessionStore.getState();
        const activeIds = surfaceState.activeWorkbenchSessionIds;
        const homePins = surfaceState.workbenchHomePins;
        const byKind = new Set<WorkbenchMode>();
        for (const item of items) {
          if (byKind.has(item.kind) || useWorkbenchTabsStore.getState().detached.has(item.id)) continue;
          byKind.add(item.kind);
          const key = workbenchProjectKey(activeProjectId ?? null, item.kind);
          // An explicitly chosen HOME ("+" / Home button) is a choice too —
          // default-activation may not override it.
          if (homePins[key]) continue;
          const slot = activeIds[key];
          if (slot && listed.has(slot)) continue;
          setActiveSession(activeProjectId ?? null, item.kind, item.id, { openTab: false });
        }
      })
      .catch((error) => {
        console.warn('failed to load Workbench sessions', error);
      });
  }, [activeProjectId, hydrateSessions, setActiveSession]);

  const saveProjection = useCallback(async (
    nextSession: WorkbenchSession,
    eventType: WorkbenchProjectionEvent,
    payload: Record<string, unknown> = {}
  ) => {
    upsertSession(nextSession);
    try {
      const saved = await persistWorkbenchSession(nextSession, { eventType, payload });
      upsertSession(saved);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not save Workbench work');
    }
  }, [upsertSession]);

  const patchProjection = useCallback((
    patch: Partial<WorkbenchSession>,
    eventType: WorkbenchProjectionEvent,
    payload: Record<string, unknown> = {}
  ) => {
    if (!session) return;
    void saveProjection(
      {
        ...session,
        ...patch,
        updatedAt: patch.updatedAt ?? new Date().toISOString(),
      },
      eventType,
      payload
    );
  }, [saveProjection, session]);

  useEffect(() => {
    if (!session?.sourcePath) return;
    const cleaned = openedFileDemoMetadataCleanup(session);
    if (cleaned) patchProjection(cleaned, 'workbench.session_updated', { cleanup: 'opened_file_demo_metadata' });
  }, [patchProjection, session]);

  const createSession = async (
    sourcePath?: string | null,
    importResponse?: ArtifactModeImportResponse | null,
    sessionKind: WorkbenchMode = mode
  ) => {
    try {
      const next = await createWorkbenchSession({
        projectId: activeProjectId ?? null,
        kind: sessionKind,
        sourcePath: importResponse?.path ?? sourcePath,
        title: importResponse?.title ?? (sourcePath ? basename(sourcePath) : null),
        importModel: importResponse
          ? {
              format: importResponse.format,
              convertedFrom: importResponse.convertedFrom,
              summary: importResponse.summary,
              textPreview: importResponse.textPreview,
              spreadsheet: importResponse.spreadsheet ?? null,
              document: importResponse.document ?? null,
              slides: importResponse.slides ?? null,
            }
          : null,
      });
      upsertSession(next);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not create Workbench document');
    }
  };

  const importArtifactPath = async (
    selected: string,
    control?: LocalFileImportControl
  ) => {
    const detectedMode = workbenchModeForPath(selected);
    if (!detectedMode) {
      throw new Error(unsupportedWorkbenchFileTypeMessage(selected));
    }
    if (control?.signal.aborted) throw new Error('Import cancelled.');
    const importId =
      typeof crypto.randomUUID === 'function'
        ? crypto.randomUUID()
        : `workbench-import-${Date.now()}-${Math.random().toString(16).slice(2)}`;
    let unlisten: (() => void) | undefined;
    const abortImport = () => {
      void api.artifactModeImportCancel({ importId }).catch(() => undefined);
    };
    try {
      if (control) {
        unlisten = await tauriListen<ArtifactModeImportProgressEvent>(
          'workbench:import_progress',
          (event) => {
            if (event.importId !== importId) return;
            control.onProgress(event);
          }
        );
        // Aborting while listener setup awaits must not dispatch an import.
        if (control.signal.aborted) throw new Error('Import cancelled.');
        control.signal.addEventListener('abort', abortImport, { once: true });
      }
      const imported = await api.artifactModeImport({
        kind: detectedMode,
        path: selected,
        importId,
      });
      if (control?.signal.aborted) throw new Error('Import cancelled.');
      onKindChange(detectedMode);
      await createSession(selected, imported, detectedMode);
      if (imported.spreadsheet?.truncated) {
        showWarning('Imported a partial workbook', imported.summary);
      } else {
        showSuccess(imported.summary);
      }
    } finally {
      control?.signal.removeEventListener('abort', abortImport);
      unlisten?.();
    }
  };

  const importArtifactPaths = async (
    paths: string[],
    control?: LocalFileImportControl
  ) => {
    for (const selected of paths) {
      await importArtifactPath(selected, control);
    }
  };

  // Resolves false when the user dismisses the native save dialog.
  const createBlankDocument = async (
    kind: 'spreadsheet' | 'slides' | 'docx' | 'pdf',
    title: string
  ): Promise<boolean> => {
    const created = await api.artifactModeCreate({
      kind,
      projectId: activeProjectId ?? null,
      title,
    });
    if (!created) return false;
    const surface = kind === 'docx' || kind === 'pdf' ? 'word' : kind;
    onKindChange(surface);
    await createSession(created.path, created, surface);
    return true;
  };
  const createBlankSpreadsheet = () => createBlankDocument('spreadsheet', 'Untitled spreadsheet');
  // The host writes a one-slide deck through GlassSlides; its pptx format
  // opens it in GlassSlidesWorkspace like any imported deck.
  const createBlankPresentation = () => createBlankDocument('slides', 'Untitled presentation');

  const returnToWorkbenchHome = () => {
    clearActiveSession(activeProjectId, mode);
  };

  const openNewWorkbenchTab = () => {
    setSourceDialogOpen(true);
  };

  const revealCurrentDocument = () => {
    if (!currentDocumentPath) return;
    void api.artifactExportReveal(currentDocumentPath).catch((error) => {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not reveal file'
      );
    });
  };

  // The toast is the only export surface — nothing may occupy grid height
  // after an export. "Open file" (the old banner's affordance) and "Reveal
  // in Finder" both live on it.
  const handleExportResponse = showArtifactExportFeedback;

  const promoteExportedArtifact = async (response: ArtifactModeExportResponse) => {
    if (!session || response.status !== 'exported' || !response.path) return;
    const next = promoteArtifactExport(session, response.path, response.format);
    await saveProjection(next, 'workbench.artifact_exported', {
      path: response.path,
      format: response.format,
      versionId: next.currentVersionId,
    });
  };

  // The reader's edit lands in a `_vNN` sibling exactly like an export: the
  // session moves to that file (title becomes its basename) and the ledger
  // row carries the applied transaction and receipt, the same record an
  // agent edit leaves. The reader reloads because its `path` prop changed.
  // Every save is its own row, autosaves included, so the ledger has no gap;
  // only the Version history groups a version's saves into one entry.
  const promoteArtifactEvent = async (
    saved: { path: string; format: string; summary: string; activate?: boolean },
    eventType: 'workbench.docx_applied' | 'workbench.slides_applied' | 'workbench.pdf_applied' | 'workbench.slides_undo' | 'workbench.slides_redo',
    payload: Record<string, unknown>,
  ): Promise<void> => {
    const current = session && useSurfaceSessionStore.getState().workbenchSessions[session.id];
    if (!current) throw new Error('The document session was closed before its saved version could be recorded.');
    const next = promoteArtifactExport(current, saved.path, saved.format, { summary: saved.summary, readerSave: true, activate: saved.activate });
    const persisted = await persistWorkbenchSession(next, {
      eventType,
      payload: { path: saved.path, ...payload, versionId: next.versions.find((version) => version.path === saved.path)?.id, viewActivated: saved.activate !== false },
    });
    // A background save must neither activate its tab nor resurrect a closed one.
    if (useSurfaceSessionStore.getState().workbenchSessions[persisted.id]) hydrateSessions([persisted]);
  };
  // Preserve the exact wire transaction and receipt so the audit can replay it.
  const promoteAppliedArtifact = (
    saved: DocxAppliedDocument | SlidesAppliedDocument | PdfAppliedDocument,
    eventType: 'workbench.docx_applied' | 'workbench.slides_applied' | 'workbench.pdf_applied',
  ) => promoteArtifactEvent(saved, eventType, { transaction: saved.transaction, receipt: saved.receipt });
  // An undo or redo rewrote the working version: the ledger records the
  // revision it left and the one it restored, so the audit follows the file.
  const recordSlidesHistoryStep = (step: SlidesHistoryStep) => promoteArtifactEvent(step,
    step.step === 'undo' ? 'workbench.slides_undo' : 'workbench.slides_redo',
    { from_revision: step.from_revision, revision: step.revision });
  const promoteAppliedDocument = (saved: DocxAppliedDocument) => promoteAppliedArtifact(saved, 'workbench.docx_applied');
  const promoteAppliedSlides = (saved: SlidesAppliedDocument) => promoteAppliedArtifact(saved, 'workbench.slides_applied');
  // An undo or redo rewrites the working version the session is already on:
  // its row names the revisions it moved between, and replays by the
  // earlier row whose output (or base) `toRevision` is — unless that is
  // another program's save the reader reloaded, which no row produced.
  const recordRestoredDocument = async (restored: DocxRestoredDocument): Promise<void> => {
    const current = session && useSurfaceSessionStore.getState().workbenchSessions[session.id];
    if (!current) throw new Error('The document session was closed before its undo could be recorded.');
    const next = promoteArtifactExport(current, restored.path, restored.format, { summary: restored.summary, readerSave: true });
    const persisted = await persistWorkbenchSession(next, {
      eventType: restored.direction === 'undo' ? 'workbench.docx_undo' : 'workbench.docx_redo',
      payload: { path: restored.path, fromRevision: restored.fromRevision, toRevision: restored.toRevision, versionId: next.currentVersionId },
    });
    if (useSurfaceSessionStore.getState().workbenchSessions[persisted.id]) hydrateSessions([persisted]);
  };
  const promoteAppliedPdf = (saved: PdfAppliedDocument) => promoteAppliedArtifact(saved, 'workbench.pdf_applied');
  // An undo or redo rewrote the working version in place: it stays the
  // session's current version, with a summary that says what happened.
  const recordPdfHistoryStep = async (step: PdfHistoryStepRecord): Promise<void> => {
    const current = session && useSurfaceSessionStore.getState().workbenchSessions[session.id];
    if (!current) throw new Error(`The document session was closed before the ${step.step} could be recorded.`);
    const next = promoteArtifactExport(current, step.path, 'pdf', {
      summary: step.step === 'undo' ? 'Undid the last edit.' : 'Redid an undone edit.',
    });
    const persisted = await persistWorkbenchSession(next, {
      eventType: 'workbench.pdf_history_step',
      payload: {
        path: step.path,
        step: step.step,
        revision: { byte_size: step.revision.byteSize, content_hash: step.revision.contentHash },
        versionId: next.currentVersionId,
      },
    });
    if (useSurfaceSessionStore.getState().workbenchSessions[persisted.id]) hydrateSessions([persisted]);
  };

  // The PDF the session started from, which the PDF reader offers to
  // reopen while it shows an edited version.
  const originalVersion = session ? artifactDocumentVersions(session)[0] : undefined;
  const pdfOriginal: PdfOriginalDocument | null = originalVersion?.path && /\.pdf$/i.test(originalVersion.path)
    ? { path: originalVersion.path, reopen: () => openArtifactVersion(originalVersion) }
    : null;

  /** Resolves true once `version` is the session's open document. */
  const openArtifactVersion = async (version: ArtifactVersion): Promise<boolean> => {
    if (!session || switchingVersionId || version.id === currentVersion?.id) {
      if (version.id === currentVersion?.id) setInspectorOpen(null);
      return version.id === currentVersion?.id;
    }
    if (!version.path) {
      showWarning('This legacy activity entry has no restorable file checkpoint.');
      return false;
    }
    setSwitchingVersionId(version.id);
    try {
      const imported = await api.artifactModeImport({ kind: session.kind, path: version.path });
      const restored = selectArtifactVersion(session, version.id, {
        title: version.title || imported.title || basename(version.path),
        sourcePath: version.path,
        importModel: {
          format: imported.format,
          convertedFrom: imported.convertedFrom,
          summary: imported.summary,
          textPreview: imported.textPreview,
          spreadsheet: imported.spreadsheet ?? null,
          document: imported.document ?? null,
          slides: imported.slides ?? null,
        },
      });
      const next = imported.convertedFrom
        ? promoteArtifactExport(restored, imported.path, imported.format, { summary: imported.summary })
        : restored;
      await saveProjection(next, 'workbench.version_selected', {
        versionId: next.currentVersionId,
        path: next.sourcePath,
      });
      const firstSheet = imported.spreadsheet?.sheets[0]?.name;
      if (firstSheet) {
        setActiveSpreadsheetSheets((current) => ({ ...current, [session.id]: firstSheet }));
      }
      setInspectorOpen(null);
      return true;
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not open document version');
      return false;
    } finally {
      setSwitchingVersionId(null);
    }
  };

  // A reader (docx, PDF or deck) found its own file gone. The session still
  // names the versions that came before it, so probe them newest-first and
  // offer the first one the host confirms is on disk — never a path we only
  // believe in. Opening it is the ordinary version switch, so the current
  // version, the title, the tab and the reader all follow its format.
  const findEarlierDocumentVersion = async (
    missingPath: string
  ): Promise<EarlierVersion | null> => {
    const current = session && useSurfaceSessionStore.getState().workbenchSessions[session.id];
    if (!current) return null;
    const candidates = artifactRecoveryCandidates(current, missingPath);
    const found = new Map<string, boolean>();
    for (const candidate of candidates) {
      if (!candidate.path) continue;
      const onDisk = await documentFileOnDisk(candidate.path);
      found.set(candidate.path, onDisk);
      // The newest survivor wins; older ones stay unprobed and unoffered.
      if (onDisk) break;
    }
    const version = firstAvailableVersion(candidates, found);
    if (!version?.path) return null;
    return {
      label: version.label.replace(' Current', ''),
      path: version.path,
      open: async () => {
        await openArtifactVersion(version);
      },
    };
  };

  const runArtifactExport = async (
    request: Parameters<typeof api.artifactModeExport>[0]
  ): Promise<ArtifactModeExportResponse | null> => {
    const exportId = request.exportId ?? newExportId();
    let unlisten: (() => void) | undefined;
    setExporting(true);
    setActiveExportId(exportId);
    setExportCanCancel(false);
    setExportProgressMessage('Preparing export');
    try {
      unlisten = await tauriListen<ArtifactModeExportProgressEvent>(
        'workbench:export_progress',
        (event) => {
          if (event.exportId !== exportId) return;
          setExportProgressMessage(event.message);
          setExportCanCancel(event.canCancel);
        }
      );
      return await api.artifactModeExport({ ...request, exportId });
    } catch (error) {
      if (String(error).includes('spreadsheet_operation_cancelled')) return null;
      throw error;
    } finally {
      unlisten?.();
      setActiveExportId(null);
      setExportCanCancel(false);
      setExportProgressMessage('Preparing export');
      setExporting(false);
    }
  };

  const askRebuildConsent = (consent: RebuildConsent) =>
    new Promise<boolean>((answer) => setRebuildConsent({ consent, answer }));
  const answerRebuildConsent = (proceed: boolean) => {
    rebuildConsent?.answer(proceed);
    setRebuildConsent(null);
  };

  const cancelActiveExport = () => {
    if (!activeExportId) return;
    setExportProgressMessage('Stopping at the next safe checkpoint…');
    void api.artifactModeExportCancel({ exportId: activeExportId }).catch(() => undefined);
  };

  const exportActiveArtifact = async (spreadsheetFormat: 'xlsx' | 'csv' = 'xlsx') => {
    // Slides decks save through GlassSlides transactions; Workbench export
    // has no slides writer.
    if (!session || exporting || mode === 'slides') return;
    try {
      let response: ArtifactModeExportResponse;
      if (mode === 'spreadsheet') {
        const exportData = spreadsheetGridRef.current?.getExportData();
        if (!exportData) throw new Error('Spreadsheet grid is not ready to export.');
        const exported = await exportWithRebuildConsent(
          {
            kind: 'spreadsheet',
            title: session.title,
            format: spreadsheetFormat,
            modelId: session.importModel?.spreadsheet?.modelId ?? null,
            snapshotId: session.importModel?.spreadsheet?.snapshotId ?? null,
            sourcePath: session.sourcePath ?? null,
            sheetName: activeSpreadsheetSheetName,
            columns: exportData.columns,
            rows: exportData.rows,
          },
          runArtifactExport,
          askRebuildConsent
        );
        if (!exported) return;
        response = exported;
      } else {
        const exported = await runArtifactExport({
          kind: 'word',
          title: session.title,
          format: 'docx',
          sourcePath: session.sourcePath ?? null,
          bodyText: wordExportBody(session),
        });
        if (!exported) return;
        response = exported;
      }
      // CSV is a single-sheet, values-only derivative. It must not replace
      // the live multi-sheet workbook or advance its version identity.
      if (response.format !== 'csv') {
        await promoteExportedArtifact(response);
      }
      handleExportResponse(response);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Document export failed');
    }
  };

  const exportWordPdf = async () => {
    if (!session || mode !== 'word' || exporting) return;
    try {
      const response = await runArtifactExport({
        kind: 'word',
        title: session.title,
        format: 'pdf',
        sourcePath: session.sourcePath ?? null,
        bodyText: wordExportBody(session),
      });
      if (!response) return;
      handleExportResponse(response);
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'PDF export failed');
    }
  };

  const addModeComment = (body: string, anchor: ArtifactAnchor) => {
    if (!session) return;
    const now = new Date().toISOString();
    const comment: ArtifactComment = {
      id: `${session.id}:comment:${session.comments.length + 1}`,
      anchor,
      author: 'user',
      body,
      createdAt: now,
    };
    patchProjection({
      comments: [...session.comments, comment],
      updatedAt: now,
    }, 'workbench.comment_added', {
      commentId: comment.id,
      anchor,
    });
  };

  const commitSpreadsheetCell = (commit: SpreadsheetCellCommit) => {
    patchProjection({
      importModel: commit.importModel,
      updatedAt: new Date().toISOString(),
    }, 'workbench.cell_updated', {
      cell: commit.cell,
      sheetName: commit.sheetName,
      formula: commit.formula,
    });
  };

  const selectSpreadsheetSheet = (sheetName: string) => {
    if (!session) return;
    setActiveSpreadsheetSheets((current) => ({ ...current, [session.id]: sheetName }));
  };

  const savableId = savableModelId(session);
  const saving = useWorkbookSaveStore((state) => Boolean(session && state.saving[session.id]));
  const unsaved = useWorkbookSaveStore((state) => Boolean(session && state.unsaved[session.id]));
  useBeforeWindowMove(async (action) => {
    if (saving || exporting || switchingVersionId) {
      throw new Error('Wait for the file operation to finish first.');
    }
    // A window close flushes these edits in confirmWorkbookClose instead.
    if (action === 'move' && savableId && !(await finishPendingEdits(savableId))) {
      throw new Error('Finish editing the spreadsheet cell before moving the tab.');
    }
    const cell = spreadsheetGridRef.current?.getActiveCell();
    if (cell && documentViewState && activeSessionId) {
      documentViewState.selection = {
        sessionId: activeSessionId, sheetName: cell.sheetName, cellRef: cell.cell,
      };
    }
  }, activeSessionId);
  const saveActiveSpreadsheet = () => {
    if (!session || exporting) return;
    // A spreadsheet without a live workbook has only its export.
    if (savableId) void saveWorkbook(session.id);
    else void exportActiveArtifact('xlsx');
  };
  const saveActiveSpreadsheetRef = useRef(saveActiveSpreadsheet);
  saveActiveSpreadsheetRef.current = saveActiveSpreadsheet;
  const spreadsheetOpen = Boolean(session) && mode === 'spreadsheet';
  // On the window, and before the grid: Cmd/Ctrl+S saves from the grid, the
  // formula bar and the chat alike, and never reaches the webview.
  useEffect(() => {
    if (!spreadsheetOpen) return;
    const listener = (event: globalThis.KeyboardEvent) => {
      if (!mod(event) || event.shiftKey || event.altKey || event.key.toLowerCase() !== 's') return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat || document.querySelector('[role="dialog"][data-state="open"]')) return;
      saveActiveSpreadsheetRef.current();
    };
    window.addEventListener('keydown', listener, true);
    return () => window.removeEventListener('keydown', listener, true);
  }, [spreadsheetOpen]);

  if (!session) {
    return (
      <WorkbenchHome
        activeProjectId={activeProjectId}
        onImportFiles={importArtifactPaths}
        onCreateBlankSpreadsheet={createBlankSpreadsheet}
        onCreateBlankPresentation={createBlankPresentation}
        onCreateBlankWord={(format) => createBlankDocument(format, format === 'pdf' ? 'Untitled PDF' : 'Untitled document')}
        onOpenSession={(item) => {
          // The same rebinding path the mount effect uses: upsert activates
          // the session, the kind switch keys the right workspace.
          upsertSession(item);
          onKindChange(item.kind);
          setActiveSession(activeProjectId, item.kind, item.id);
        }}
      />
    );
  }

  const SessionIcon = iconForMode(mode);
  const usesDocxRibbon = mode === 'word' && Boolean(session.sourcePath)
    && /^(docx|docm)$/.test(session.importModel?.format ?? '');
  const isReadOnlySourceDocument = mode === 'slides' || (mode === 'word'
    && (/^(pdf|docx|docm)$/.test(session.importModel?.format ?? '')
      || isWorkbenchImageFormat(session.importModel?.format)));

  return (
    // Nothing in the Workbench surface may show the webview's native context
    // menu (Reload / Inspect Element) — grid chrome, code panel, chat dock
    // alike. Suppressed at this root; text inputs and textareas keep the
    // native edit menu (see lib/nativeContextMenu.ts).
    <EditorSession.Provider value={session.id}>
    <div
      className="relative flex h-full min-h-0 flex-col bg-transparent"
      onContextMenu={suppressNativeContextMenu}
      // Excel parity: inside the spreadsheet workspace, mod+PageDown/PageUp
      // belongs to SHEET-tab navigation (Track C must-have). The title-bar
      // tab cycling defers to any element under this marker.
      data-sheet-chords={mode === 'spreadsheet' ? 'true' : undefined}
      tabIndex={0}
      onKeyDown={(event) => {
        if (mode !== 'spreadsheet') {
          if (mustSwallowWebviewChord(event)) {
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          const target = event.target as HTMLElement | null;
          if (
            mod(event) &&
            !event.shiftKey &&
            event.key.toLowerCase() === 'a' &&
            !target?.closest('textarea,input,[contenteditable="true"]')
          ) {
            event.preventDefault();
            event.stopPropagation();
            if (!event.repeat) selectAllNonSpreadsheetContent();
            return;
          }
        }
        // mod+C with live text selected in the chat dock (agent commentary,
        // work log) is a plain text copy — never forward it to the grid,
        // whose clipboard handler would overwrite the system clipboard with
        // the selected CELLS instead of the selected text.
        if (mod(event) && event.key.toLowerCase() === 'c') {
          const textSelection = window.getSelection();
          const anchorNode = textSelection?.anchorNode;
          const anchorElement =
            anchorNode instanceof Element ? anchorNode : anchorNode?.parentElement;
          if (
            textSelection &&
            !textSelection.isCollapsed &&
            anchorElement?.closest('[data-testid="workmate-chat-dock"]')
          ) {
            return;
          }
        }
        spreadsheetGridRef.current?.handleKeyDown(event);
      }}
    >
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {mode !== 'spreadsheet' && !usesDocxRibbon && (
        <div className="flex min-h-10 items-center justify-between gap-4 bg-transparent px-4 py-1">
          <div className="flex min-w-0 items-center gap-3">
            {!detachedWindowId && <div className="flex shrink-0 items-center gap-1">
              <WorkbenchChromeButton
                icon={Home}
                label="Workbench home"
                onClick={returnToWorkbenchHome}
              />
              <WorkbenchChromeButton
                icon={X}
                label="Close current document"
                onClick={returnToWorkbenchHome}
              />
              <WorkbenchChromeButton
                icon={Plus}
                label="Open another Workbench tab"
                onClick={openNewWorkbenchTab}
              />
            </div>}
            <button
              type="button"
              aria-label="Show file location"
              title={currentDocumentPath ? 'Show file location' : 'This document has not been saved to a file'}
              disabled={!currentDocumentPath}
              onClick={revealCurrentDocument}
              className="shrink-0 rounded-sm p-0.5 text-primary outline-none transition-colors hover:bg-background-hover focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-default disabled:opacity-40"
            >
              <SessionIcon className="h-4 w-4" />
            </button>
            <div className="min-w-0 truncate text-sm font-semibold leading-5 text-foreground">
              {session.title}
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <ToolbarButton
              icon={History}
              label={currentVersion?.label ?? 'Versions'}
              active={inspectorOpen === 'versions'}
              onClick={() => setInspectorOpen('versions')}
            />
            {!isReadOnlySourceDocument && (
              <>
                <ToolbarButton
                  icon={GitCompare}
                  label={spreadsheetBusy ? 'Applying edit…' : 'Inspect changes'}
                  active={inspectorOpen === 'changes'}
                  onClick={() => setInspectorOpen('changes')}
                  disabled={spreadsheetBusy}
                />
                <ToolbarButton
                  icon={MessageSquare}
                  label={`${session.comments.length} comments`}
                  active={inspectorOpen === 'comments'}
                  onClick={() => setInspectorOpen('comments')}
                />
              </>
            )}
            <ToolbarButton
              icon={FileSearch}
              label="Source"
              active={Boolean(exactSource)}
              onClick={() => {
                if (session.provenance.length) setSourceOpen(true);
              }}
              disabled={!session.provenance.length}
            />
            {mode === 'word' && !isReadOnlySourceDocument && (
              <>
                <ToolbarButton
                  icon={exporting ? Loader2 : Download}
                  label={exporting ? 'Exporting…' : 'Export DOCX'}
                  onClick={exporting ? undefined : () => void exportActiveArtifact()}
                  disabled={exporting}
                  iconClassName={exporting ? 'animate-spin' : undefined}
                  title={exporting ? exportProgressMessage : 'Export DOCX with Track Changes markup'}
                />
                <ToolbarButton
                  icon={FileText}
                  label="Export PDF"
                  onClick={() => void exportWordPdf()}
                  disabled={exporting}
                  title="Export PDF redline layer"
                />
              </>
            )}
          </div>
        </div>
        )}
        <div className={cn('flex min-h-0 min-w-0 flex-1', !side && 'flex-col')}>
        {/* Artifact region: flex-1 + min-h-0 so it always yields exactly the
            space the bounded chat dock below needs and scrolls internally —
            the dock and the grid are laid out as siblings and can never
            overlap. */}
        <div
          className={cn(
            'relative min-h-0 min-w-0 flex-1',
            inspectorOpen ? 'overflow-hidden' : 'overflow-auto'
          )}
          data-testid="workbench-artifact-region"
        >
          {mode === 'spreadsheet' && (
            <SpreadsheetGrid
              ref={spreadsheetGridRef}
              session={session}
              activeSheetName={activeSpreadsheetSheetName}
              documentActions={(
                <>
                  <ToolbarButton
                    icon={saving ? Loader2 : Save}
                    label={saving ? 'Saving…' : 'Save'}
                    onClick={saveActiveSpreadsheet}
                    disabled={saving || exporting}
                    iconClassName={saving ? 'animate-spin' : undefined}
                    title={`${unsaved ? 'Save your changes to the file' : 'Save'} (${isMac ? '⌘S' : 'Ctrl+S'})`}
                  />
                  <ToolbarButton
                    icon={History}
                    label={currentVersion?.label ?? 'Versions'}
                    active={inspectorOpen === 'versions'}
                    onClick={() => setInspectorOpen('versions')}
                  />
                  <ToolbarButton
                    icon={GitCompare}
                    label={spreadsheetBusy ? 'Applying edit…' : 'Inspect changes'}
                    active={inspectorOpen === 'changes'}
                    onClick={() => setInspectorOpen('changes')}
                    disabled={spreadsheetBusy}
                  />
                  <ToolbarButton
                    icon={MessageSquare}
                    label={`${session.comments.length} comments`}
                    active={inspectorOpen === 'comments'}
                    onClick={() => setInspectorOpen('comments')}
                  />
                  <ToolbarButton
                    icon={FileSearch}
                    label="Source"
                    active={Boolean(exactSource)}
                    onClick={() => {
                      if (session.provenance.length) setSourceOpen(true);
                    }}
                    disabled={!session.provenance.length}
                  />
                  {exporting ? (
                    <ToolbarButton
                      icon={exportCanCancel ? X : Loader2}
                      label={exportCanCancel ? 'Cancel export' : 'Exporting…'}
                      onClick={exportCanCancel ? cancelActiveExport : undefined}
                      disabled={!exportCanCancel}
                      title={exportProgressMessage}
                      iconClassName={!exportCanCancel ? 'animate-spin' : undefined}
                    />
                  ) : (
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <button
                          type="button"
                          className="inline-flex h-7 items-center gap-1 rounded-md border border-transparent bg-transparent px-1.5 text-xs font-medium text-muted-foreground hover:bg-background-hover hover:text-foreground"
                          title="Export the current spreadsheet"
                        >
                          <Download className="h-3.5 w-3.5" />
                          <span className="hidden 2xl:inline">Export</span>
                          <ChevronDown className="h-3 w-3 opacity-70" />
                        </button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" className="w-44">
                        <DropdownMenuItem onSelect={() => void exportActiveArtifact('xlsx')}>Export XLSX</DropdownMenuItem>
                        <DropdownMenuItem onSelect={() => void exportActiveArtifact('csv')}>Export CSV</DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  )}
                </>
              )}
              footerAccessory={
                activeSpreadsheetModelId && (
                  <WorkbookChecks
                    key={activeSpreadsheetModelId}
                    modelId={activeSpreadsheetModelId}
                    onRevealCell={(sheetName, cellRef) =>
                      spreadsheetGridRef.current?.revealCell(sheetName, cellRef)
                    }
                  />
                )
              }
              focusCell={spreadsheetCitationTarget?.sessionId === session.id
                ? spreadsheetCitationTarget.cellRef
                : null}
              onSheetSelect={selectSpreadsheetSheet}
              onGridVersionChange={setSpreadsheetGridVersion}
              onCellCommit={commitSpreadsheetCell}
              onAddComment={addModeComment}
              onSourceOpen={(source, cell) => {
                setSelectedSpreadsheetSource({
                  provenance: spreadsheetCellSourceProvenance(
                    source,
                    activeSpreadsheetSheetName,
                    cell
                  ),
                  source,
                  cell,
                });
                setSourceOpen(true);
              }}
              codePanelOpen={codePanelOpen}
              onCodePanelToggle={
                session.importModel?.spreadsheet?.modelId
                  ? () => setCodePanelOpen((open) => {
                      if (open) setCodePanelExpanded(false);
                      // The code panel shares the chat's row, so opening it
                      // from a collapsed dock has to bring the dock back —
                      // otherwise the click looks like it did nothing.
                      else setChatDockCollapsed(false);
                      return !open;
                    })
                  : undefined
              }
              onBusyChange={setSpreadsheetBusy}
            />
          )}
          {mode === 'word' && (
            <WordWorkspace
              session={session}
              documentViewState={documentViewState}
              documentActions={(
                <>
                  <ToolbarButton icon={History} label="Versions" active={inspectorOpen === 'versions'} onClick={() => setInspectorOpen('versions')} />
                  <ToolbarButton icon={FileSearch} label="Source" disabled={!session.provenance.length} onClick={() => setSourceOpen(true)} />
                  <ToolbarButton icon={FolderOpen} label="Show file location" disabled={!currentDocumentPath} onClick={revealCurrentDocument} />
                </>
              )}
              onOpenSource={() => setSourceOpen(true)}
              onDocumentSaved={promoteAppliedDocument}
              onDocumentRestored={recordRestoredDocument}
              onPdfSaved={promoteAppliedPdf}
              onPdfHistoryStepped={recordPdfHistoryStep}
              pdfOriginal={pdfOriginal}
              onFindEarlierVersion={findEarlierDocumentVersion}
              documentRef={wordDocumentRef}
              citationAnchor={artifactCitationTarget?.sessionId === session.id
                ? artifactCitationTarget.anchor
                : null}
            />
          )}
          {mode === 'slides' && session.sourcePath && /^(pptx|pptm|potx)$/.test(session.importModel?.format ?? '') ? (
            <GlassSlidesWorkspace key={session.id} viewState={documentViewState} citationAnchor={artifactCitationTarget?.sessionId === session.id && artifactCitationTarget.anchor.kind === 'slides' ? artifactCitationTarget.anchor : null} path={session.sourcePath} onDocumentSaved={promoteAppliedSlides} onHistoryStep={recordSlidesHistoryStep} onFindEarlierVersion={findEarlierDocumentVersion} allSelected={allSlidesSelected} onSelectOne={() => setAllSlidesSelected(false)} />
          ) : mode === 'slides' ? (
            <SlidesWorkspace session={session} onOpenSource={() => setSourceOpen(true)} />
          ) : null}
          {inspectorOpen && (
            <ArtifactInspectorOverlay
              kind={inspectorOpen}
              session={session}
              spreadsheetModelId={session.importModel?.spreadsheet?.modelId ?? null}
              switchingVersionId={switchingVersionId}
              onSelectVersion={(version) => void openArtifactVersion(version)}
              onClose={() => setInspectorOpen(null)}
            />
          )}
        </div>
        <div
          className={cn('relative shrink-0', side ? 'max-w-[65%] border-l' : 'max-h-[70%] border-t', 'border-border', chatDockCollapsed && 'hidden')}
          style={side ? { width: dockWidth } : { height: dockHeight }}
          data-testid={side ? 'workbench-side-workspace' : 'workbench-bottom-workspace'}
        >
          <div role="separator" aria-label="Resize Workmate" aria-orientation={side ? 'vertical' : 'horizontal'}
            className={cn('absolute z-30 touch-none hover:bg-primary/40', side ? 'inset-y-0 -left-1 w-2 cursor-col-resize' : 'inset-x-0 -top-1 h-2 cursor-row-resize')}
            onPointerDown={(event) => event.currentTarget.setPointerCapture(event.pointerId)}
            onPointerMove={(event) => {
              if (!event.currentTarget.hasPointerCapture(event.pointerId)) return;
              const bounds = event.currentTarget.parentElement!.parentElement!.getBoundingClientRect();
              if (side) setDockWidth(Math.min(bounds.width * 0.65, Math.max(340, bounds.right - event.clientX)));
              else setDockHeight(Math.min(bounds.height * 0.7, Math.max(180, bounds.bottom - event.clientY)));
            }} />
          <button type="button" className="absolute right-3 top-1 z-20 rounded px-2 text-xs text-foreground-secondary hover:bg-background-hover"
            onClick={() => setSide(!side)}>
            {side ? 'Bottom Panel View' : 'Side Panel View'}
          </button>

          <div
            className={cn(
              'min-w-0 overflow-auto',
              side && 'pt-5',
              (side || dockHeight) && 'h-full',
              side ? 'pb-20' :
              // One padding, picked outright — two competing pr- utilities
              // let twMerge decide, and the orb-only reserve won.
              codePanelOpen
                // Leave the same column for the switch and orb with Code open.
                ? 'pr-[calc(clamp(20rem,38vw,36rem)+8.25rem)]'
                // Keep the view switch above the orb, beside the composer.
                : 'pr-32'
            )}
          >
            <WorkmateChatDock fill={side || !!dockHeight}
              session={session}
              focusRequest={chatDockFocusRequest}
              anchorLiveValue={(anchor) => {
                if (!anchor.sheetName || !anchor.cellRef || anchor.modelId !== session.importModel?.spreadsheet?.modelId) return null;
                return spreadsheetGridRef.current?.liveCellValue(
                  anchor.sheetName,
                  anchor.cellRef
                ) ?? null;
              }}
              onOpenAnchor={(anchor) => {
                const activeModelId = session.importModel?.spreadsheet?.modelId ?? null;
                if (anchor.modelId === activeModelId && anchor.sheetName && anchor.cellRef) {
                  spreadsheetGridRef.current?.revealCell(anchor.sheetName, anchor.cellRef);
                  return;
                }
                void openAnchorInWorkbench({ anchor, projectId: activeProjectId });
              }}
              onOpenCitation={(citation) => {
                const target = citationWorkbenchTarget(citation);
                const activeModelId = session.importModel?.spreadsheet?.modelId ?? null;
                const targetsActiveWorkbook = target?.mode === 'spreadsheet' &&
                  target.anchor &&
                  (
                    target.modelId === activeModelId ||
                    (!target.modelId && target.path === session.sourcePath)
                  );
                if (targetsActiveWorkbook && target.anchor) {
                  spreadsheetGridRef.current?.revealCell(
                    target.anchor.sheetName,
                    target.anchor.cellRef
                  );
                  return;
                }
                // A citation into this document — including one that names
                // the base file this session has since edited past — is
                // revealed in place, never re-imported beside itself.
                if (
                  target?.mode === 'word'
                  && target.artifactAnchor
                  && session.kind === 'word'
                  && artifactSessionHasPath(session, target.path)
                ) {
                  setArtifactCitationTarget({ sessionId: session.id, anchor: target.artifactAnchor });
                  return;
                }
                void openCitationInWorkbench({
                  citation,
                  projectId: activeProjectId,
                }).then((opened) => {
                  if (opened) return;
                  const url = citationSourceUrl(citation);
                  if (url) void openInBrowser(url);
                });
              }}
            />
          </div>
          {mode === 'spreadsheet' && session.importModel?.spreadsheet?.modelId && (
            <WorkmateCodePanel
              modelId={session.importModel.spreadsheet.modelId}
              open={codePanelOpen}
              onOpenChange={(open) => {
                setCodePanelOpen(open);
                if (!open) setCodePanelExpanded(false);
              }}
              expanded={codePanelExpanded || side}
              onExpandedChange={(expanded) => {
                if (!expanded) setSide(false);
                setCodePanelExpanded(expanded);
              }}
              getAnchor={() => spreadsheetGridRef.current?.getActiveCell() ?? null}
              className={codePanelExpanded || side
                ? 'fixed inset-x-4 bottom-4 top-16 z-[90]'
                // Docked, the panel stops short of the orb's corner instead
                // of sliding under it.
                : 'absolute bottom-3 right-32 z-20 h-[28vh] w-[clamp(20rem,38vw,36rem)]'}
            />
          )}
        </div>
        </div>
      </div>
      {/* One toggle, one place: the orb holds the bottom-right corner at the
          same size whether the chat is open or closed, so it never moves out
          from under the cursor. Panels below it keep clear (ORB_RESERVE). */}
      <button
        type="button"
        className="absolute bottom-4 right-4 z-40 flex h-14 w-14 items-center justify-center rounded-full border border-border bg-card/95 shadow-xl outline-none transition-[transform,background-color,border-color] hover:scale-105 hover:border-primary/45 hover:bg-background-secondary focus-visible:ring-2 focus-visible:ring-primary"
        onClick={() => {
          if (chatDockCollapsed) {
            setChatDockCollapsed(false);
            setChatDockFocusRequest((request) => request + 1);
            return;
          }
          setChatDockCollapsed(true);
        }}
        aria-label={chatDockCollapsed ? 'Expand Workmate' : 'Collapse Workmate'}
        title={chatDockCollapsed ? 'Expand Workmate' : 'Collapse Workmate'}
        data-testid="workmate-chat-launcher"
      >
        <img
          src={glassWorkLogoUrl}
          alt=""
          aria-hidden="true"
          className="h-10 w-10 object-contain"
        />
      </button>
      {sourceOpen && (selectedSpreadsheetSource?.provenance || exactSource || session.provenance[0]) && (
        <SourceOverlay
          provenance={selectedSpreadsheetSource?.provenance ?? exactSource ?? session.provenance[0]}
          onEdit={selectedSpreadsheetSource ? () => {
            spreadsheetGridRef.current?.editSource(
              selectedSpreadsheetSource.cell,
              selectedSpreadsheetSource.source
            );
            setSourceOpen(false);
            setSelectedSpreadsheetSource(null);
          } : undefined}
          onClose={() => {
            setSourceOpen(false);
            setSelectedSpreadsheetSource(null);
          }}
        />
      )}
      <AddGrSourceDialog
        open={sourceDialogOpen}
        onOpenChange={setSourceDialogOpen}
        projectId={activeProjectId ?? null}
        initialMode="file"
        sourceOptions={WORKBENCH_SOURCE_DIALOG_OPTIONS}
        onImportFiles={importArtifactPaths}
        onCreateBlankSpreadsheet={createBlankSpreadsheet}
        onCreateBlankPresentation={createBlankPresentation}
        onCreateBlankWord={(format) => createBlankDocument(format, format === 'pdf' ? 'Untitled PDF' : 'Untitled document')}
      />
      <RebuildConsentDialog
        consent={rebuildConsent?.consent ?? null}
        onAnswer={answerRebuildConsent}
      />
    </div>
    </EditorSession.Provider>
  );
}

function WorkbenchChromeButton({
  icon: Icon,
  label,
  onClick,
}: {
  icon: ComponentType<{ className?: string }>;
  label: string;
  onClick: () => void;
}) {
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon"
      className="h-8 w-8 text-muted-foreground hover:bg-background-hover hover:text-foreground"
      onClick={onClick}
      title={label}
      aria-label={label}
    >
      <Icon className="h-4 w-4" />
    </Button>
  );
}

function ToolbarButton({
  icon: Icon,
  label,
  active,
  onClick,
  disabled,
  title,
  iconClassName,
}: {
  icon: ComponentType<{ className?: string }>;
  label: string;
  active?: boolean;
  onClick?: () => void;
  disabled?: boolean;
  title?: string;
  iconClassName?: string;
}) {
  return (
    <button
      type="button"
      onClick={(event) => {
        // WebKit does not focus buttons on pointer activation. Establish the
        // opener before mounting a modal so dismissal has a stable destination.
        event.currentTarget.focus();
        onClick?.();
      }}
      disabled={disabled}
      className={cn(
        'inline-flex h-8 items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-xs font-medium text-muted-foreground hover:bg-background-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-45',
        active && 'bg-background-hover text-foreground'
      )}
      title={title ?? label}
    >
      <Icon className={cn('h-3.5 w-3.5', iconClassName)} />
      <span className="hidden lg:inline">{label}</span>
    </button>
  );
}


function SourceOverlay({
  provenance,
  onEdit,
  onClose,
}: {
  provenance?: ArtifactProvenance;
  onEdit?: () => void;
  onClose: () => void;
}) {
  const [resolution, setResolution] = useState<ArtifactModeResolveSourceResponse | null>(null);
  const [openingSource, setOpeningSource] = useState(false);

  useEffect(() => {
    if (!provenance) return;
    let cancelled = false;
    setResolution(null);
    api
      .artifactModeResolveSource({ source: sourceReferenceFromProvenance(provenance) })
      .then((response) => {
        if (!cancelled) setResolution(response);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [provenance]);

  if (!provenance) return null;
  const canOpen = resolution?.canOpen ?? sourceDrilldownAvailable(provenance);
  const openSource = async () => {
    if (!canOpen || openingSource) return;
    setOpeningSource(true);
    try {
      const response = await api.artifactModeOpenSource({ source: sourceReferenceFromProvenance(provenance) });
      if (response.openUri) {
        await openInBrowser(response.openUri);
      }
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not open source reference');
    } finally {
      setOpeningSource(false);
    }
  };
  const sourceLocation = resolution?.uri ?? provenance.connector?.uri ?? null;
  return (
    <div className="absolute inset-0 z-20 flex items-center justify-center bg-black/40 p-6">
      <div className="w-full max-w-2xl overflow-hidden rounded-lg border border-border bg-[var(--gw-solid-base)] shadow-2xl">
        <div className="flex items-center justify-between border-b border-border px-5 py-4">
          <div>
            <div className="text-sm font-semibold text-foreground">Source Reference</div>
          </div>
          <button type="button" onClick={onClose} className="rounded p-1 text-muted-foreground hover:bg-background-hover hover:text-foreground">
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="space-y-4 p-5">
          <div>
            <div className="text-sm font-medium text-foreground">{provenance.sourceTitle}</div>
            <div className="mt-1 text-xs text-muted-foreground">{anchorLabel(provenance.anchor)}</div>
          </div>
          {(provenance.excerpt || provenance.connector?.excerpt) && (
            <div className="rounded-md border border-border bg-background-secondary p-4 text-sm text-foreground-secondary">
              {provenance.excerpt || provenance.connector?.excerpt}
            </div>
          )}
          <div className="flex justify-end gap-2">
            {onEdit && (
              <Button type="button" variant="outline" onClick={onEdit}>Edit source</Button>
            )}
            {sourceLocation && (
              <Button
                type="button"
                disabled={!canOpen || openingSource}
                className="min-w-0 gap-2"
                title={`Open source: ${sourceLocation}`}
                onClick={() => void openSource()}
              >
                <ExternalLink className="h-4 w-4 shrink-0" />
                <span className="max-w-sm truncate">
                  {openingSource ? 'Opening' : `Open source: ${sourceLocation}`}
                </span>
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}


function ArtifactInspectorOverlay({
  kind,
  session,
  spreadsheetModelId,
  switchingVersionId,
  onSelectVersion,
  onClose,
}: {
  kind: ArtifactInspectorKind;
  session: WorkbenchSession;
  spreadsheetModelId: string | null;
  switchingVersionId: string | null;
  onSelectVersion: (version: ArtifactVersion) => void;
  onClose: () => void;
}) {
  const opener = useRef<HTMLElement | null>(document.activeElement instanceof HTMLElement ? document.activeElement : null);
  const title = {
    versions: 'Version history',
    changes: 'Change inspection',
    comments: 'Document comments',
  }[kind];
  const documentVersions = artifactDocumentVersions(session);
  const activeVersion = currentArtifactVersion(session);
  const activeVersionIndex = activeVersion
    ? documentVersions.findIndex((version) => version.id === activeVersion.id)
    : -1;
  const olderVersion = activeVersionIndex > 0 ? documentVersions[activeVersionIndex - 1] : null;
  const newerVersion = activeVersionIndex >= 0 && activeVersionIndex < documentVersions.length - 1
    ? documentVersions[activeVersionIndex + 1]
    : null;
  return (
    <DialogPrimitive.Root open onOpenChange={(open) => { if (!open) onClose(); }}>
    <div
      className="absolute inset-0 z-[70] flex items-center justify-center bg-black/40 p-3"
      data-testid="artifact-inspector-overlay"
    >
      <DialogPrimitive.Content asChild onCloseAutoFocus={(event) => {
        if (opener.current?.isConnected) { event.preventDefault(); opener.current.focus(); }
      }}>
      <div
        className="flex max-h-full w-full max-w-3xl flex-col overflow-hidden rounded-lg border border-border bg-[var(--gw-solid-base)] shadow-2xl"
        data-testid="artifact-inspector-panel"
      >
        <div className="flex items-center justify-between border-b border-border px-5 py-4">
          <div>
            <DialogPrimitive.Title asChild><div className="text-sm font-semibold text-foreground">{title}</div></DialogPrimitive.Title>
            <DialogPrimitive.Description asChild><div className="text-xs text-muted-foreground">{session.title}</div></DialogPrimitive.Description>
          </div>
          <button type="button" aria-label={`Close ${title}`} onClick={onClose} className="rounded p-1 text-muted-foreground hover:bg-background-hover hover:text-foreground">
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="min-h-0 flex-1 overflow-auto p-5">
          {kind === 'versions' && (
            <div className="space-y-3">
              <div className="flex items-center justify-between gap-3">
                <Button
                  type="button"
                  variant="outline"
                  className="gap-2"
                  disabled={!olderVersion || Boolean(switchingVersionId)}
                  onClick={() => olderVersion && onSelectVersion(olderVersion)}
                >
                  <ChevronLeft className="h-4 w-4" />
                  Older
                </Button>
                <div className="text-xs text-muted-foreground">
                  {activeVersionIndex >= 0 ? `${activeVersionIndex + 1} of ${documentVersions.length}` : `${documentVersions.length} versions`}
                </div>
                <Button
                  type="button"
                  variant="outline"
                  className="gap-2"
                  disabled={!newerVersion || Boolean(switchingVersionId)}
                  onClick={() => newerVersion && onSelectVersion(newerVersion)}
                >
                  Newer
                  <ChevronRight className="h-4 w-4" />
                </Button>
              </div>
              {[...documentVersions].reverse().map((version) => {
                const current = version.id === activeVersion?.id;
                const switching = version.id === switchingVersionId;
                // A version the reader saved into more than once is one entry
                // for all its saves; the ledger keeps a row for each.
                const lastSavedAt = (version.saves ?? 0) > 1 ? version.lastSavedAt : undefined;
                return (
                <button
                  type="button"
                  key={version.id}
                  data-artifact-version-id={version.id}
                  disabled={current || !version.path || Boolean(switchingVersionId)}
                  onClick={() => onSelectVersion(version)}
                  className={cn(
                    'w-full rounded-md border bg-background-secondary p-3 text-left transition-colors',
                    current ? 'border-primary/50 ring-1 ring-primary/25' : 'border-border hover:bg-background-hover',
                    !version.path && 'cursor-not-allowed opacity-60'
                  )}
                >
                  <div className="flex items-center justify-between gap-3">
                    <div className="font-medium text-foreground">{version.label}</div>
                    <span className="flex items-center gap-1 rounded border border-border bg-background-tertiary px-2 py-0.5 text-xs text-muted-foreground">
                      {current && <Check className="h-3 w-3 text-status-green" />}
                      {switching ? 'Opening…' : current ? 'Current' : version.path ? 'Open' : 'Unavailable'}
                    </span>
                  </div>
                  <div className="mt-1 text-xs text-muted-foreground" data-testid={lastSavedAt ? 'artifact-version-saves' : undefined}>
                    {lastSavedAt
                      ? `${version.saves} saves, ${new Date(version.createdAt).toLocaleString()} to ${new Date(lastSavedAt).toLocaleString()}`
                      : new Date(version.createdAt).toLocaleString()}
                  </div>
                  <div className="mt-2 text-sm text-foreground-secondary">{lastSavedAt ? `Latest: ${version.summary}` : version.summary}</div>
                  {version.path && <div className="mt-2 truncate font-mono text-xs text-muted-foreground">{version.path}</div>}
                </button>
              )})}
            </div>
          )}
          {kind === 'changes' && (
            spreadsheetModelId ? (
              <SpreadsheetChangeInspector modelId={spreadsheetModelId} />
            ) : (
              <div className="space-y-3">
                {session.patches.map((patch) => (
                <div key={patch.id} className="rounded-md border border-border bg-background-secondary p-3">
                  <div className="flex items-center justify-between gap-3">
                    <div className="font-medium text-foreground">{anchorLabel(patch.anchor)}</div>
                    <span className={cn('rounded border px-2 py-0.5 text-xs font-semibold', patchTone(patch.changeColor))}>
                      {patch.changeColor}
                    </span>
                  </div>
                  <div className="mt-3 grid gap-2 text-xs md:grid-cols-2">
                    <div className="rounded border border-border bg-background-tertiary p-2">
                      <div className="mb-1 text-muted-foreground">Before</div>
                      <div className="font-mono text-foreground-secondary">{patch.previousValue ?? 'empty'}</div>
                    </div>
                    <div className="rounded border border-border bg-background-tertiary p-2">
                      <div className="mb-1 text-muted-foreground">After</div>
                      <div className="font-mono text-foreground">{patch.nextValue ?? 'empty'}</div>
                    </div>
                  </div>
                  {patch.provenanceId && (
                    <div className="mt-2 text-xs text-muted-foreground">Provenance: {patch.provenanceId}</div>
                  )}
                </div>
                ))}
                {session.patches.length === 0 && (
                  <div className="rounded-md border border-border bg-background-secondary p-4 text-sm text-muted-foreground">
                    No tracked changes have been recorded for this document yet.
                  </div>
                )}
              </div>
            )
          )}
          {kind === 'comments' && (
            <div className="space-y-3">
              {session.comments.map((comment) => (
                <div key={comment.id} className="rounded-md border border-border bg-background-secondary p-3">
                  <div className="flex items-center justify-between gap-3">
                    <div className="font-medium text-foreground">{anchorLabel(comment.anchor)}</div>
                    <span className="rounded border border-border bg-background-tertiary px-2 py-0.5 text-xs text-muted-foreground">
                      {comment.author}
                    </span>
                  </div>
                  <div className="mt-2 text-sm text-foreground-secondary">{comment.body}</div>
                  <div className="mt-2 flex items-center justify-between text-xs text-muted-foreground">
                    <span>{new Date(comment.createdAt).toLocaleString()}</span>
                    <span>{comment.resolved ? 'Resolved' : 'Open'}</span>
                  </div>
                </div>
              ))}
              {session.comments.length === 0 && (
                <div className="rounded-md border border-border bg-background-secondary p-4 text-sm text-muted-foreground">
                  No comments have been left on this document yet.
                </div>
              )}
            </div>
          )}
        </div>
        <div className="flex justify-end border-t border-border px-5 py-3">
          <Button type="button" variant="outline" onClick={onClose}>Close</Button>
        </div>
      </div>
      </DialogPrimitive.Content>
    </div>
    </DialogPrimitive.Root>
  );
}

function openedFileDemoMetadataCleanup(session: WorkbenchSession): Partial<WorkbenchSession> | null {
  const patches = session.patches.filter(
    (patch) =>
      !(
        patch.provenanceId?.endsWith(':prov:aapl-10k') ||
        patch.previousValue === '3.0%' ||
        patch.nextValue === 'grew 5.8% year over year' ||
        patch.nextValue === 'Linked to Spreadsheet chart'
      )
  );
  const comments = session.comments.filter(
    (comment) =>
      !(
        comment.body.includes('Raised by 1ppt') ||
        comment.body.includes('Track Changes stays on') ||
        comment.body.includes('linked to the Spreadsheet artifact')
      )
  );
  const links = session.links.filter((link) => link.source.artifactId !== 'spreadsheet-demo');
  const provenance = session.provenance.filter(
    (item) => !(item.id.endsWith(':prov:aapl-10k') || item.id.endsWith(':prov:capiq'))
  );

  if (
    patches.length === session.patches.length &&
    comments.length === session.comments.length &&
    links.length === session.links.length &&
    provenance.length === session.provenance.length
  ) {
    return null;
  }

  return { patches, comments, links, provenance };
}


function sourceReferenceFromProvenance(provenance: ArtifactProvenance): ArtifactSourceReference {
  const connector = provenance.connector;
  return {
    provenanceState: provenance.provenanceState,
    connectorId: connector?.connectorId ?? null,
    sourceType: connector?.sourceType ?? null,
    externalId: connector?.externalId ?? null,
    sourceVersionHash: connector?.sourceVersionHash ?? null,
    title: connector?.title ?? provenance.sourceTitle,
    uri: connector?.uri ?? null,
    anchorKind: connector?.anchorKind ?? provenance.anchor.kind,
    page: connector?.page ?? null,
    table: connector?.table ?? null,
    row: connector?.row ?? null,
    column: connector?.column ?? null,
    xbrlFactId: connector?.xbrlFactId ?? null,
    excerpt: connector?.excerpt ?? provenance.excerpt ?? null,
    retrievedAt: connector?.retrievedAt ?? null,
  };
}

function spreadsheetCellSourceProvenance(
  source: SpreadsheetGridCellSource,
  sheetName: string | null,
  cell: string
): ArtifactProvenance {
  const anchor = source.anchor && typeof source.anchor === 'object'
    ? source.anchor as Record<string, unknown>
    : {};
  const stringField = (key: string) => typeof anchor[key] === 'string' ? anchor[key] as string : undefined;
  const numberField = (key: string) => typeof anchor[key] === 'number' ? anchor[key] as number : undefined;
  return {
    id: source.id,
    anchor: {
      kind: 'cell',
      sheetId: sheetName ?? undefined,
      cell,
      label: `${sheetName ? `${sheetName}!` : ''}${cell}`,
    },
    sourceTitle: source.title,
    displayLabel: `${source.title} · ${sheetName ? `${sheetName}!` : ''}${cell}`,
    provenanceState: 'exact_source',
    excerpt: source.excerpt,
    connector: source.uri ? {
      connectorId: 'spreadsheet-model',
      sourceType: source.sourceType ?? 'source',
      externalId: source.id,
      title: source.title,
      uri: source.uri,
      anchorKind: stringField('kind') ?? 'cell_source',
      page: numberField('page'),
      table: stringField('table'),
      row: stringField('row'),
      column: stringField('column'),
      xbrlFactId: stringField('xbrlFactId'),
      excerpt: source.excerpt,
      retrievedAt: source.retrievedAt,
      provenanceState: 'exact_source',
    } : undefined,
  };
}
