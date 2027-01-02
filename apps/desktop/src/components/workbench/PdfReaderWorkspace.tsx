import { useBeforeWindowMove } from './windowMove';
import { DocumentConversionRecoveryNotice } from './DocumentConversionRecoveryNotice';
import { useDocumentRecovery } from '@/hooks/useDocumentRecovery';
import { DocumentRecoveryNotice } from '@/components/common/DocumentRecoveryNotice';
import { useVirtualizer } from '@tanstack/react-virtual';
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  ArchiveRestore,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ClipboardList,
  Columns2,
  ExternalLink,
  FileSearch,
  Highlighter,
  Loader2,
  Lock,
  Maximize2,
  MessageSquare,
  Minus,
  PanelLeftClose,
  PanelLeftOpen,
  Pencil,
  Plus,
  Redo2,
  RefreshCw,
  RotateCw,
  Search,
  StickyNote,
  Trash2,
  Type,
  Undo2,
  X,
} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import { Button } from '@/components/ui/button';
import { useEarlierVersionRecovery, type FindEarlierVersion } from '@/hooks/useEarlierVersionRecovery';
import { PdfTableInsertMenu } from './TableInsertMenu';
import { DocumentTableCaptureMenu } from './DocumentTableCaptureMenu';
import { DocumentConversionControl } from './DocumentConversionControl';
import { documentConversionService, pdfConversionBlocker } from '@/lib/services/documentConversionService';
import { MissingFileRecovery } from './MissingFileRecovery';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import {
  pagedSurfaceScale,
  normalizedRotation,
  rotatedPageSize,
  type PagedViewMode,
  type PagedZoomMode,
} from '@glasswork/paged-surface';
import {
  buildTransaction,
  choiceValue,
  contentsEditable,
  editSummary,
  fieldControl,
  fieldShows,
  fillChanges,
  groupOptionValue,
  highlightFromRects,
  isComment,
  overlayTextAt,
  removeComment,
  stickyNoteAt,
  updateCommentContents,
  verificationFailures,
  type OverlayTextStyle,
  type PdfFieldControl,
  type PdfFormEdits,
  type PdfVerificationFailures,
} from '@glasswork/glasspdf-editor';
import {
  pdfPointFromClient,
  positionPdfBox,
  selectedPageRects,
  spanBboxAttribute,
  textSpanStyle,
  type PdfTextSelection,
} from '@glasswork/glasspdf-viewer';
import type {
  PdfAccessPermissions,
  PdfAnchor,
  PdfAnnotationInfo,
  PdfAnnotationKind,
  PdfAppliedWireRecord,
  PdfEditHistory,
  PdfFileRevision,
  PdfFileStatusKind,
  PdfFormFieldInfo,
  PdfHistoryLimit,
  GlassPdfOpenResponse,
  PdfOperation,
  PdfPageDescriptor,
  PdfPageContent,
  PdfResolvedAnchor,
  PdfSearchHit,
} from '@/lib/ipc/glassPdf';
import {
  glassPdfService,
  handleFailure,
  type PdfHandleFailure,
} from '@/lib/services/glassPdfService';
import { showError, showSuccess } from '@/lib/toast';
import { recordToPaint, type PendingLatency } from '@/lib/latency';
import { cn } from '@/lib/utils';

const PAGE_GAP = 18;
const VIEWPORT_PADDING = 48;
const THUMBNAIL_WIDTH = 150;

/** A verified human edit the host should adopt as the session's document:
 *  the file the bytes landed in, plus the exact wire transaction and
 *  receipt so the ledger can replay what ran. Mirrors `DocxAppliedDocument`. */
export interface PdfAppliedDocument extends PdfAppliedWireRecord {
  path: string;
  format: 'pdf';
  summary: string;
}

/** An undo or redo the host should record: the working version the host
 *  rewrote in place and the revision now in it. */
export interface PdfHistoryStepRecord {
  path: string;
  step: 'undo' | 'redo';
  revision: PdfFileRevision;
}

/** The file this session started from, when the reader shows a later
 *  version of it: reopening it leaves every edited version on disk. */
export interface PdfOriginalDocument {
  path: string;
  /** Resolves true once the original is the open document; the host says
   *  why when it is not. */
  reopen: () => Promise<boolean>;
}

/** Why undo reaches no further back, worded for the Undo button. */
const HISTORY_LIMIT_COPY: Record<PdfHistoryLimit, string> = {
  released: 'Earlier edits were released to stay within the memory limit',
  password_protected: 'Undo is not kept for password-protected PDFs',
  too_large: 'Undo is not kept for PDFs this large',
};

/** The history lives in the host's memory only. */
const HISTORY_LIFETIME = 'Edit history lasts until GlassWork quits.';

/** What the comments panel calls each kind. Total over the core's kinds,
 *  though the panel never lists a widget, link or pop-up (`isComment`). */
const COMMENT_KIND_LABEL: Record<PdfAnnotationKind, string> = {
  sticky_note: 'Note',
  free_text: 'Text box',
  highlight: 'Highlight',
  underline: 'Underline',
  strikeout: 'Strikethrough',
  squiggly: 'Squiggly underline',
  square: 'Rectangle',
  circle: 'Ellipse',
  link: 'Link',
  stamp: 'Stamp',
  ink: 'Drawing',
  popup: 'Pop-up',
  widget: 'Form field',
  other: 'Annotation',
};

/** A listed comment's key: its page and `/Annots` position, which is also
 *  how an edit addresses it within the open revision. */
const commentKey = (annotation: PdfAnnotationInfo): string => `${annotation.page}:${annotation.index}`;

/** A form panel's text input and option list. */
type PdfDraftKind = 'form' | 'note' | 'text' | 'comment';
type PdfDraftCheckpoint = { path: string; revision: string };

const FORM_INPUT_CLASS =
  'w-full rounded border border-border bg-background px-2 py-1 text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-primary disabled:opacity-50';

/** Point sizes the text tool offers; 10pt is the core's default. */
const OVERLAY_TEXT_SIZES = [8, 9, 10, 11, 12, 14, 18, 24];

const OVERLAY_ALIGNMENTS = [
  { align: 'left', label: 'Start the text at the click', Icon: AlignLeft },
  { align: 'center', label: 'Center the text on the click', Icon: AlignCenter },
  { align: 'right', label: 'End the text at the click', Icon: AlignRight },
] as const;

function undoLabel(history: PdfEditHistory): string {
  const state = history.canUndo
    ? 'Undo last edit'
    : history.limit ? HISTORY_LIMIT_COPY[history.limit] : 'Nothing to undo';
  return `${state}. ${HISTORY_LIFETIME}`;
}

function fileNameOf(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

export function PdfReaderWorkspace({
  path,
  projectId,
  documentRef,
  citationAnchor,
  onDocumentSaved,
  onFindEarlierVersion,
  onHistoryStepped,
  original,
}: {
  path: string;
  projectId: string | null;
  documentRef: RefObject<HTMLDivElement | null>;
  citationAnchor?: PdfAnchor | null;
  /** Called once a verified edit has been written, before the reader
   *  re-opens it. The reader knows nothing of sessions: the host decides
   *  what to record and which file the session now points at. */
  onDocumentSaved?: (saved: PdfAppliedDocument) => void | Promise<void>;
  /** Called once an undo or redo has rewritten the working version, for the
   *  host to record; the reader re-opens the file either way. */
  onHistoryStepped?: (step: PdfHistoryStepRecord) => void | Promise<void>;
  /** The session's original file, offered as "Revert to original" while the
   *  reader shows an edited version. */
  original?: PdfOriginalDocument | null;
  /** Asked only when this document's file is missing (see `FindEarlierVersion`). */
  onFindEarlierVersion: FindEarlierVersion;
}) {
  const [descriptor, setDescriptor] = useState<GlassPdfOpenResponse | null>(null);
  // Keyed by the path the host refused, so a switch to another file never
  // shows the old file's failure (or offers a recovery for the new one).
  const [openFailure, setOpenFailure] = useState<{ path: string; failure: PdfHandleFailure } | null>(null);
  // Why the reader is asking for a password, and what the last answer got.
  // The password itself is never React state: it goes from the uncontrolled
  // input to `pendingPasswordRef`, which the next open empties.
  const [passwordPrompt, setPasswordPrompt] = useState<{
    reason: string;
    error: string | null;
  } | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [viewMode, setViewMode] = useState<PagedViewMode>('continuous');
  const [zoomMode, setZoomMode] = useState<PagedZoomMode>('fit_width');
  const [customScale, setCustomScale] = useState(1);
  const [rotation, setRotation] = useState<0 | 90 | 180 | 270>(0);
  const [viewportSize, setViewportSize] = useState({ width: 900, height: 700 });
  const [currentPage, setCurrentPage] = useState(1);
  const [pageDraft, setPageDraft] = useState('1');
  const [query, setQuery] = useState('');
  const [searching, setSearching] = useState(false);
  const [searchHits, setSearchHits] = useState<PdfSearchHit[]>([]);
  const [activeSearchIndex, setActiveSearchIndex] = useState(-1);
  const [resolvedCitation, setResolvedCitation] = useState<PdfResolvedAnchor | null>(null);
  const [externalStatus, setExternalStatus] = useState<PdfFileStatusKind>('unchanged');
  const [editMode, setEditMode] = useState(false);
  const [noteComposer, setNoteComposer] = useState<{
    pageNumber: number;
    at: [number, number];
    clientX: number;
    clientY: number;
  } | null>(null);
  const [noteText, setNoteText] = useState('');
  const [textSelection, setTextSelection] = useState<PdfTextSelection | null>(null);
  /** The edit-mode panel on the right: the form or the comments, never both. */
  const [panel, setPanel] = useState<'form' | 'comments' | null>(null);
  const formOpen = panel === 'form';
  /** What a click on the page places in edit mode. */
  const [placeTool, setPlaceTool] = useState<'note' | 'text'>('note');
  const [textComposer, setTextComposer] = useState<{
    pageNumber: number;
    at: [number, number];
    clientX: number;
    clientY: number;
  } | null>(null);
  const [overlayText, setOverlayText] = useState('');
  // Kept across placements, so a run of entries shares one look.
  const [overlayStyle, setOverlayStyle] = useState<OverlayTextStyle>({ size: 10, align: 'left' });
  /** The open revision's comments; null while they load. */
  const [comments, setComments] = useState<PdfAnnotationInfo[] | null>(null);
  /** The comment being re-worded, by `commentKey`, and its draft text. */
  const [commentDraft, setCommentDraft] = useState<{ key: string; text: string } | null>(null);
  const [formFields, setFormFields] = useState<PdfFormFieldInfo[] | null>(null);
  const [formLoading, setFormLoading] = useState(false);
  const [formValues, setFormValues] = useState<PdfFormEdits>({});
  const [applyingEdits, setApplyingEdits] = useState(false);
  const { copy: recoveryCopy, durable: recoveryDurable, checkpoint: checkpointRecovery, saved: resolveCheckpoint, discard: discardRecovery } = useDocumentRecovery(descriptor?.path ?? path);
  const draftOwner = useRef(crypto.randomUUID());
  const draftCheckpoints = useRef<Partial<Record<PdfDraftKind, PdfDraftCheckpoint>>>({});
  const formValuesRef = useRef<PdfFormEdits>({});
  const checkpointDraft = useCallback((kind: PdfDraftKind, sourcePath: string, text: string) => {
    const revision = checkpointRecovery(sourcePath, text, `${draftOwner.current}:${kind}`);
    if (revision) draftCheckpoints.current[kind] = { path: sourcePath, revision };
  }, [checkpointRecovery]);
  // Only the exact submitted/cancelled draft is resolved. Other editors,
  // newer inputs and unrelated PDF draft types keep their recovery copies.
  const resolveDraft = useCallback((kind: PdfDraftKind, captured = draftCheckpoints.current[kind]) => {
    if (!captured) return;
    resolveCheckpoint(captured.path, captured.revision, `${draftOwner.current}:${kind}`);
    if (draftCheckpoints.current[kind]?.revision === captured.revision) delete draftCheckpoints.current[kind];
  }, [resolveCheckpoint]);
  useEffect(() => {
    if (!descriptor) return;
    if (textComposer && overlayText.trim()) checkpointDraft('text', descriptor.path, `Text draft on page ${textComposer.pageNumber}: ${overlayText}`);
    if (noteComposer && noteText.trim()) checkpointDraft('note', descriptor.path, `Note draft on page ${noteComposer.pageNumber}: ${noteText}`);
    if (commentDraft?.text.trim()) checkpointDraft('comment', descriptor.path, `Comment draft: ${commentDraft.text}`);
  }, [descriptor, checkpointDraft, textComposer, overlayText, noteComposer, noteText, commentDraft]);
  const hasPendingDraft = Boolean(noteComposer || textComposer || commentDraft || Object.keys(formValues).length);
  useBeforeWindowMove(() => {
    if (hasPendingDraft || applyingEdits) {
      throw new Error('Apply or cancel the pending PDF edits before moving the tab.');
    }
  });
  const pendingDraftRef = useRef(hasPendingDraft);
  pendingDraftRef.current = hasPendingDraft;
  const [verificationFailure, setVerificationFailure] = useState<PdfVerificationFailures | null>(null);
  /** A verified save's fill warnings (XFA, usage rights, AppendOnly), kept
   *  for the file they describe until dismissed or the next apply. */
  const [formWarnings, setFormWarnings] = useState<{ forPath: string; warnings: string[] } | null>(null);
  const [pathOverride, setPathOverride] = useState<{ forPath: string; path: string } | null>(null);
  // Guards applyEdits re-entry; mirrors applyingEdits for callbacks.
  const applyingRef = useRef(false);
  // The open or the edit that has not shown a page yet: recorded when the
  // first page image loads.
  const pendingLatency = useRef<PendingLatency | null>(null);
  const reportPageShown = useCallback(() => {
    const shown = pendingLatency.current;
    if (!shown) return;
    pendingLatency.current = null;
    recordToPaint('pdf', shown);
  }, []);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const viewportObserverRef = useRef<ResizeObserver | null>(null);
  const thumbnailsRef = useRef<HTMLDivElement>(null);
  const unknownHandleReloadRef = useRef(false);
  const passwordInputRef = useRef<HTMLInputElement>(null);
  // The submitted password, for exactly the next open; that open clears it
  // before it starts.
  const pendingPasswordRef = useRef<string | null>(null);
  // The handle whose calls are current. A result or refusal from an earlier
  // handle (a search still in flight across a reload) is dropped, not acted on.
  const descriptorRef = useRef<GlassPdfOpenResponse | null>(null);
  // Mirrors `externalStatus` so the poll can read the latest verdict inside a
  // promise callback without waiting for a render.
  const externalStatusRef = useRef<PdfFileStatusKind>('unchanged');
  const checkFileStatusRef = useRef<() => void>(() => undefined);
  // Held in a ref so a new callback identity never re-runs the apply path.
  const onDocumentSavedRef = useRef(onDocumentSaved);
  onDocumentSavedRef.current = onDocumentSaved;
  const onHistorySteppedRef = useRef(onHistoryStepped);
  onHistorySteppedRef.current = onHistoryStepped;

  // After a successful edit the new version is the document: re-opening it
  // mints a new pdf_id. Keyed on the prop path so a real path change drops
  // the override in the same render instead of opening a stale path.
  const [tablePoint, setTablePoint] = useState<{ x: number; y: number; page: number; path: string } | null>(null);
  const activePath = pathOverride && pathOverride.forPath === path ? pathOverride.path : path;
  // Once the prop moves (the host adopted the saved version, or switched the
  // session to another one), the override is spent: dropping it keeps a
  // later return to that same prop path, such as Revert to original, from
  // resurrecting the edited version it named.
  if (pathOverride && pathOverride.forPath !== path) setPathOverride(null);

  const markExternalStatus = useCallback((status: PdfFileStatusKind) => {
    externalStatusRef.current = status;
    setExternalStatus(status);
  }, []);

  useEffect(() => {
    let cancelled = false;
    let opened: GlassPdfOpenResponse | null = null;
    // An edit reopens its output through this effect: that wait began with
    // the edit, so its pending measure is kept.
    const opening: PendingLatency = pendingLatency.current
      ?? { interaction: 'open', started: performance.now(), stages: {} };
    pendingLatency.current = opening;
    const openStarted = performance.now();
    descriptorRef.current = null;
    setDescriptor(null);
    setOpenFailure(null);
    setPasswordPrompt(null);
    const password = pendingPasswordRef.current ?? undefined;
    pendingPasswordRef.current = null;
    markExternalStatus('unchanged');
    // A new handle means new pages: edit state addresses the old document.
    setFormFields(null);
    formValuesRef.current = {};
    setFormValues({});
    // The form panel closes; the comments panel stays and lists the new
    // revision, so a delete or re-word shows its result in place.
    setPanel((value) => (value === 'form' ? null : value));
    setComments(null);
    setCommentDraft(null);
    setNoteComposer(null);
    setNoteText('');
    setTextComposer(null);
    setOverlayText('');
    setTextSelection(null);
    setVerificationFailure(null);
    void glassPdfService.open(activePath, password)
      .then((value) => {
        if (cancelled) {
          // Arrived after this reader moved on (unmount, path change, reload,
          // StrictMode's discarded first mount): nothing will call it.
          void glassPdfService.close(value);
          return;
        }
        opened = value;
        descriptorRef.current = value;
        opening.stages.openMs = performance.now() - openStarted;
        // Only once the new id is live may another unknown_handle reload
        // again: a refusal of the old id that lands during the open is
        // still the reload already in progress, not a second one.
        unknownHandleReloadRef.current = false;
        setDescriptor(value);
      })
      .catch((error) => {
        if (pendingLatency.current === opening) pendingLatency.current = null;
        if (cancelled) return;
        const failure = handleFailure(error);
        if (failure.kind === 'password_incorrect') {
          setPasswordPrompt({
            reason: handleFailure({ kind: 'password_required' }).message,
            error: failure.message,
          });
        } else if (failure.kind === 'password_required' || failure.kind === 'password_released') {
          setPasswordPrompt({ reason: failure.message, error: null });
        } else {
          setOpenFailure({ path: activePath, failure });
        }
      });
    // The cleanup owns the handle's life: it runs on unmount, on a path change
    // (a version switch rewrites sourcePath) and on reload, and the host
    // forgets the id — and any bytes it pinned for it — right away.
    return () => {
      cancelled = true;
      // No page of this open was shown, and none will be.
      if (pendingLatency.current === opening) pendingLatency.current = null;
      if (opened) void glassPdfService.close(opened);
    };
  }, [markExternalStatus, activePath, reloadNonce]);

  const loadError = openFailure?.path === activePath ? openFailure.failure : null;
  // The host refuses an open of a path that is not on disk as `missing`:
  // a gone file, not a rendering failure, so ask for an earlier version.
  const missingPath = loadError?.kind === 'missing' ? activePath : null;
  const recovery = useEarlierVersionRecovery(missingPath, onFindEarlierVersion);

  // Per-call refusal is the reactive path: the host stat-checks the file on
  // every page, content, search and anchor call and answers with a kind the
  // reader maps to the same banners the 15 s status poll drives.
  const onHandleError = useCallback((failure: PdfHandleFailure) => {
    if (failure.kind === 'changed') {
      markExternalStatus('changed');
      // The host judged by size and mtime, which a touch moves too. Ask the
      // hash-based status now rather than at the next tick: the same bytes
      // mean one quiet reload, not a banner (see the poll below).
      checkFileStatusRef.current();
    } else if (failure.kind === 'missing') {
      markExternalStatus('missing');
    } else if (failure.kind === 'password_released') {
      // The host no longer holds this password-protected document and kept
      // no password: only the user can reopen it, so ask, saying why.
      setPasswordPrompt({ reason: failure.message, error: null });
    } else if (failure.kind === 'unknown_handle' && !unknownHandleReloadRef.current) {
      // The host's leak guard forgot this id. One automatic reload mints a
      // new one; the ref keeps the calls already in flight from stacking more.
      unknownHandleReloadRef.current = true;
      setReloadNonce((value) => value + 1);
    }
  }, [markExternalStatus]);

  // The viewport mounts only after the async open/password guards. Observe
  // its actual node lifecycle, including replacement after a reload/error.
  const attachViewport = useCallback((element: HTMLDivElement | null) => {
    viewportObserverRef.current?.disconnect();
    viewportObserverRef.current = null;
    viewportRef.current = element;
    if (!element) return;
    // Citation resolution can finish before ResizeObserver's first delivery.
    // Initialize geometry now so its scroll target uses mounted page sizes.
    setViewportSize({ width: element.clientWidth, height: element.clientHeight });
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      setViewportSize({
        width: entry.contentRect.width,
        height: entry.contentRect.height,
      });
    });
    observer.observe(element);
    viewportObserverRef.current = observer;
  }, []);

  const scaleForPage = useCallback((page: PdfPageDescriptor) => pagedSurfaceScale({
    page,
    rotationDegrees: rotation,
    mode: zoomMode,
    customScale,
    viewport: viewportSize,
    horizontalPadding: VIEWPORT_PADDING,
    verticalPadding: VIEWPORT_PADDING,
  }), [customScale, rotation, viewportSize, zoomMode]);

  const pageVirtualizer = useVirtualizer({
    count: viewMode === 'continuous' ? descriptor?.pages.length ?? 0 : 0,
    getScrollElement: () => viewportRef.current,
    estimateSize: (index) => {
      const page = descriptor?.pages[index];
      return page ? rotatedPageSize(page, rotation, scaleForPage(page)).height + PAGE_GAP : 800;
    },
    overscan: 2,
  });
  const thumbnailVirtualizer = useVirtualizer({
    count: descriptor?.pages.length ?? 0,
    getScrollElement: () => thumbnailsRef.current,
    estimateSize: (index) => {
      const page = descriptor?.pages[index];
      return page ? page.heightPoints * (THUMBNAIL_WIDTH / page.widthPoints) + 42 : 220;
    },
    overscan: 4,
  });

  useEffect(() => {
    pageVirtualizer.measure();
  }, [pageVirtualizer, rotation, scaleForPage, viewMode]);

  const visiblePages = pageVirtualizer.getVirtualItems();
  useEffect(() => {
    if (viewMode !== 'continuous' || visiblePages.length === 0) return;
    // Virtual items include overscan. Page selection tracks the first item
    // that actually intersects the viewport, not the first prefetched page.
    const viewportTop = viewportRef.current?.scrollTop ?? 0;
    const firstVisible = visiblePages.find((item) => item.end > viewportTop + PAGE_GAP)
      ?? visiblePages[0];
    const nextPage = firstVisible.index + 1;
    setCurrentPage((value) => value === nextPage ? value : nextPage);
  }, [viewMode, visiblePages]);

  useEffect(() => {
    setPageDraft(String(currentPage));
    if (sidebarOpen && descriptor) {
      thumbnailVirtualizer.scrollToIndex(currentPage - 1, { align: 'auto' });
    }
  }, [currentPage, descriptor, sidebarOpen, thumbnailVirtualizer]);

  const navigateToPage = useCallback((pageNumber: number) => {
    if (!descriptor) return;
    const next = Math.max(1, Math.min(descriptor.pages.length, Math.round(pageNumber)));
    setCurrentPage(next);
    if (viewMode === 'continuous') {
      pageVirtualizer.scrollToIndex(next - 1, { align: 'start' });
    }
  }, [descriptor, pageVirtualizer, viewMode]);

  useEffect(() => {
    if (!descriptor || !citationAnchor) {
      setResolvedCitation(null);
      return;
    }
    let cancelled = false;
    void glassPdfService.resolveAnchor(descriptor, citationAnchor)
      .then((resolved) => {
        if (cancelled) return;
        setResolvedCitation(resolved);
        navigateToPage(resolved.pageNumber);
      })
      .catch((error) => {
        if (cancelled) return;
        const failure = handleFailure(error);
        onHandleError(failure);
        showError(failure.message);
      });
    return () => {
      cancelled = true;
    };
  }, [citationAnchor, descriptor, navigateToPage, onHandleError]);

  // The poll judges by content hash; the per-call refusal above by size and
  // mtime. When they disagree — the file was touched but its bytes are the
  // same — the refusal has already retired the handle for good, so the
  // poll's `unchanged` means "reload", never "clear the banner": one open
  // mints a fresh id for the same hash and the revision-keyed caches all
  // hit. Anything else the poll says stands on its own.
  useEffect(() => {
    if (!descriptor) return;
    let cancelled = false;
    let reloaded = false;
    const check = () => {
      void glassPdfService.fileStatus(descriptor)
        .then((result) => {
          if (cancelled) return;
          if (result.status === 'unchanged' && externalStatusRef.current !== 'unchanged') {
            if (!reloaded && !pendingDraftRef.current) {
              reloaded = true;
              setReloadNonce((value) => value + 1);
            }
            return;
          }
          markExternalStatus(result.status);
        })
        .catch(() => undefined);
    };
    checkFileStatusRef.current = check;
    const onFocus = () => check();
    window.addEventListener('focus', onFocus);
    const timer = window.setInterval(check, 15_000);
    return () => {
      cancelled = true;
      checkFileStatusRef.current = () => undefined;
      window.removeEventListener('focus', onFocus);
      window.clearInterval(timer);
    };
  }, [descriptor, markExternalStatus]);

  const runSearch = useCallback(async () => {
    if (!descriptor || !query.trim() || searching) return;
    setSearching(true);
    try {
      const hits = await glassPdfService.search({
        descriptor,
        query: query.trim(),
      });
      if (descriptorRef.current !== descriptor) return;
      setSearchHits(hits);
      setActiveSearchIndex(hits.length ? 0 : -1);
      if (hits[0]) navigateToPage(hits[0].pageNumber);
    } catch (error) {
      // A refusal of a handle this reader has already replaced is not news.
      if (descriptorRef.current !== descriptor) return;
      const failure = handleFailure(error);
      onHandleError(failure);
      showError(failure.message);
    } finally {
      setSearching(false);
    }
  }, [descriptor, navigateToPage, onHandleError, query, searching]);

  const selectSearchHit = useCallback((index: number) => {
    if (!searchHits.length) return;
    const normalized = (index + searchHits.length) % searchHits.length;
    setActiveSearchIndex(normalized);
    navigateToPage(searchHits[normalized].pageNumber);
  }, [navigateToPage, searchHits]);

  // --- Human editing -------------------------------------------------------

  /** Applies an edit transaction against the handle open now, guarded on its
   *  revision. A passed verification re-opens the new version (a fresh
   *  pdf_id); a failed one surfaces the failed buckets and writes nothing,
   *  so the reader never reloads onto a file that was not written. */
  const applyTransaction = useCallback(async (edits: PdfOperation[], draftKind?: PdfDraftKind): Promise<boolean> => {
    const current = descriptorRef.current;
    if (!current || applyingRef.current) return false;
    const started = performance.now();
    const submittedDraft = draftKind ? draftCheckpoints.current[draftKind] : undefined;
    applyingRef.current = true;
    setApplyingEdits(true);
    setVerificationFailure(null);
    setFormWarnings(null);
    try {
      const response = await glassPdfService.applyEdits({
        descriptor: current,
        transaction: buildTransaction(current.revision, edits),
        // No actor from here: the host stamps the OS login, so the ledger
        // names a person rather than the constant "human".
        // A live editing session, like the docx reader: the first edit forks
        // the next `_vNN`, later edits save into that fork instead of
        // littering a new version per sticky note.
        save: 'working_version',
      });
      // A result from a handle this reader already replaced is dropped.
      if (descriptorRef.current !== current) return false;
      const { verification } = response.receipt;
      if (verification.passed && response.outputPath) {
        if (draftKind && submittedDraft) resolveDraft(draftKind, submittedDraft);
        const fileName = fileNameOf(response.outputPath);
        showSuccess(
          `Saved ${fileName}`,
          response.savedInPlace
            ? 'Saved into this editing session’s version.'
            : 'A new version of the document was written.'
        );
        pendingLatency.current = {
          interaction: 'edit',
          started,
          stages: { applyMs: performance.now() - started },
        };
        setPathOverride({ forPath: path, path: response.outputPath });
        setReloadNonce((value) => value + 1);
        if (verification.formWarnings.length > 0) {
          setFormWarnings({ forPath: response.outputPath, warnings: verification.formWarnings });
        }
        // The host owns the session: tell it which file is now the document,
        // so the version list, the title and a later reopen all point at the
        // edited version rather than the one this reader started from. The
        // bytes are already written and verified, so a host that cannot
        // record the version is a warning — never a failed edit, and never
        // a reason to leave the reader on the file it just replaced.
        try {
          await onDocumentSavedRef.current?.({
            path: response.outputPath,
            format: 'pdf',
            summary: editSummary(response.transaction),
            ...response.wire,
          });
        } catch (error) {
          showError(error, `Saved ${fileName}, but the session could not record the version`);
        }
        return true;
      } else {
        setVerificationFailure(verificationFailures(response.receipt));
      }
    } catch (error) {
      if (descriptorRef.current !== current) return false;
      const failure = handleFailure(error);
      onHandleError(failure);
      showError(failure.message);
    } finally {
      applyingRef.current = false;
      setApplyingEdits(false);
    }
    return false;
  }, [resolveDraft, onHandleError, path]);

  /** Undo or redo through the host's history of the working version open
   *  now. The host rewrites the file in place, so the reader re-opens the
   *  same path for a fresh handle, whose open reports the history again. */
  const stepHistory = useCallback(async (step: 'undo' | 'redo') => {
    const current = descriptorRef.current;
    if (!current || applyingRef.current) return;
    applyingRef.current = true;
    setApplyingEdits(true);
    setVerificationFailure(null);
    setFormWarnings(null);
    try {
      const response = await glassPdfService.stepHistory(current, step);
      if (descriptorRef.current !== current) return;
      showSuccess(
        step === 'undo' ? 'Undid the last edit' : 'Redid the edit',
        `${fileNameOf(response.outputPath)} was saved in place.`
      );
      setReloadNonce((value) => value + 1);
      try {
        await onHistorySteppedRef.current?.({ path: response.outputPath, step, revision: response.revision });
      } catch (error) {
        showError(error, `Saved ${fileNameOf(response.outputPath)}, but the session could not record the ${step}`);
      }
    } catch (error) {
      if (descriptorRef.current !== current) return;
      const failure = handleFailure(error);
      onHandleError(failure);
      showError(failure.message);
    } finally {
      applyingRef.current = false;
      setApplyingEdits(false);
    }
  }, [onHandleError]);

  /** Reopens the session's original through the host, which owns which
   *  file the session shows; the edited version stays on disk. The override
   *  goes too: when the host never recorded the edit, the session is already
   *  on the original, the prop path does not move, and only dropping the
   *  override takes the reader back to it. */
  const revertToOriginal = useCallback(async () => {
    if (!original || applyingRef.current) return;
    const edited = fileNameOf(activePath);
    if (await original.reopen()) {
      setPathOverride(null);
      showSuccess('Reopened the original', `Your edited version stays saved as ${edited}.`);
    }
  }, [activePath, original]);

  /** A click on the page in edit mode: a note's icon corner, or the
   *  baseline point of overlaid text, by the tool selected. */
  const handlePlaceAt = useCallback(
    (pageNumber: number, at: [number, number], clientX: number, clientY: number) => {
      if (placeTool === 'text') {
        setNoteComposer(null);
        setTextComposer({ pageNumber, at, clientX, clientY });
        setOverlayText('');
      } else {
        setTextComposer(null);
        setNoteComposer({ pageNumber, at, clientX, clientY });
        setNoteText('');
      }
    },
    [placeTool]
  );

  const closeTextComposer = useCallback(() => {
    resolveDraft('text');
    setTextComposer(null);
    setOverlayText('');
  }, [resolveDraft]);

  const submitOverlayText = useCallback(() => {
    if (!textComposer || !overlayText.trim() || applyingRef.current) return;
    const edit = overlayTextAt(textComposer.pageNumber, textComposer.at, overlayText, overlayStyle);
    void applyTransaction([edit], 'text').then((saved) => {
      if (saved) { setTextComposer(null); setOverlayText(''); }
    });
  }, [applyTransaction, overlayStyle, overlayText, textComposer]);

  // The comments panel lists the revision the handle opened, so a delete or
  // re-word composed from it addresses exactly what is shown. It reloads
  // with every new handle, which is how a saved edit shows its result.
  useEffect(() => {
    if (panel !== 'comments' || !descriptor) return;
    let cancelled = false;
    setComments(null);
    void glassPdfService
      .annotations(descriptor)
      .then((listed) => {
        if (!cancelled) setComments(listed.filter(isComment));
      })
      .catch((error) => {
        if (cancelled) return;
        const failure = handleFailure(error);
        onHandleError(failure);
        showError(failure.message);
        setPanel(null);
      });
    return () => {
      cancelled = true;
    };
  }, [descriptor, onHandleError, panel]);

  const deleteComment = useCallback((annotation: PdfAnnotationInfo) => {
    if (applyingRef.current) return;
    setCommentDraft(null);
    void applyTransaction([removeComment(annotation)]);
  }, [applyTransaction]);

  const saveCommentDraft = useCallback((annotation: PdfAnnotationInfo) => {
    if (!commentDraft || applyingRef.current) return;
    const edit = updateCommentContents(annotation, commentDraft.text);
    if (!edit) {
      resolveDraft('comment');
      setCommentDraft(null);
      return;
    }
    void applyTransaction([edit], 'comment').then((saved) => {
      if (saved) setCommentDraft(null);
    });
  }, [applyTransaction, commentDraft, resolveDraft]);

  const submitNote = useCallback(() => {
    if (!noteComposer || !noteText.trim() || applyingRef.current) return;
    const note = stickyNoteAt(noteComposer.pageNumber, noteComposer.at, noteText);
    void applyTransaction([note], 'note').then((saved) => {
      if (saved) {
        setNoteComposer(null);
        setNoteText('');
      }
    });
  }, [noteComposer, noteText, applyTransaction]);

  const applyHighlight = useCallback(() => {
    if (!textSelection || applyingRef.current) return;
    const highlight = highlightFromRects(textSelection.pageNumber, textSelection.rects);
    void applyTransaction([highlight]).then((saved) => {
      if (saved) {
        setTextSelection(null);
        window.getSelection()?.removeAllRanges();
      }
    });
  }, [textSelection, applyTransaction]);

  const openFormPanel = useCallback(() => {
    const current = descriptorRef.current;
    if (!current) return;
    setPanel('form');
    if (formFields || formLoading) return;
    setFormLoading(true);
    void glassPdfService
      .formFields(current)
      .then((fields) => {
        if (descriptorRef.current !== current) return;
        setFormFields(fields);
        // `formValues` holds ONLY what the human changed. Seeding it with
        // every field's current value would send untouched fields too, and
        // the host measures each sent field's visibility: an untouched blank
        // adds no ink, fails verification, and refuses the whole write.
        formValuesRef.current = {};
        setFormValues({});
      })
      .catch((error) => {
        if (descriptorRef.current !== current) return;
        const failure = handleFailure(error);
        onHandleError(failure);
        showError(failure.message);
        setPanel(null);
      })
      .finally(() => setFormLoading(false));
  }, [formFields, formLoading, onHandleError]);

  /** The `fill_form` edit for the fields the human actually changed, or
   *  null when none changed. Only these are sent: the host verifies every
   *  field in the transaction by measuring ink inside its widget rect, so
   *  an untouched field would be reported as not visible and sink the
   *  whole write. */
  const formFill = useMemo(() => fillChanges(formFields ?? [], formValues), [formFields, formValues]);

  const applyForm = useCallback(() => {
    if (!formFill || applyingRef.current) return;
    void applyTransaction([formFill], 'form');
  }, [formFill, applyTransaction]);

  const cancelForm = useCallback(() => {
    if (applyingRef.current) return;
    resolveDraft('form');
    formValuesRef.current = {};
    setFormValues({});
  }, [resolveDraft]);

  const toggleEditMode = useCallback(() => {
    if (editMode) {
      setNoteComposer(null);
      setNoteText('');
      closeTextComposer();
      setPlaceTool('note');
      setCommentDraft(null);
      setTextSelection(null);
      setPanel(null);
      window.getSelection()?.removeAllRanges();
    }
    setEditMode(!editMode);
  }, [closeTextComposer, editMode]);

  // In edit mode a non-collapsed text selection offers a Highlight button in
  // the toolbar. Spans carry their PDF-point bbox in `data-bbox` inside a
  // `data-page-number` page; a cross-page drag highlights the page holding
  // the most selected spans.
  useEffect(() => {
    if (!editMode) {
      setTextSelection(null);
      return;
    }
    const update = () => {
      const selection = window.getSelection();
      const viewport = viewportRef.current;
      setTextSelection(selection && viewport
        ? selectedPageRects(selection, viewport.querySelectorAll('.document-text-span'))
        : null);
    };
    document.addEventListener('selectionchange', update);
    return () => document.removeEventListener('selectionchange', update);
  }, [editMode]);

  /** Fields grouped by page, ordered top-to-bottom as a reader scans them,
   *  with document-order badge numbers shared with the on-page markers. */
  const formFieldsByPage = useMemo(() => {
    if (!formFields) return [];
    const sorted = [...formFields].sort(
      (a, b) => a.page - b.page || b.rect[3] - a.rect[3] || a.rect[0] - b.rect[0]
    );
    const groups = new Map<number, Array<{ field: PdfFormFieldInfo; badge: number }>>();
    sorted.forEach((field, index) => {
      const group = groups.get(field.page) ?? [];
      group.push({ field, badge: index + 1 });
      groups.set(field.page, group);
    });
    return [...groups.entries()].map(([page, fields]) => ({ page, fields }));
  }, [formFields]);

  /** Each widget's control (null: read-only) and, for a radio-group
   *  widget, how many widgets its group has. */
  const formControls = useMemo(() => {
    const controls = new Map<PdfFormFieldInfo, { control: PdfFieldControl | null; groupSize: number }>();
    for (const field of formFields ?? []) {
      controls.set(field, {
        control: fieldControl(field, formFields ?? []),
        groupSize: (formFields ?? []).filter((other) => other.name === field.name).length,
      });
    }
    return controls;
  }, [formFields]);

  const formFieldBadgesByPage = useMemo(() => {
    const map = new Map<number, Array<{ rect: [number, number, number, number]; badge: number }>>();
    for (const group of formFieldsByPage) {
      map.set(
        group.page,
        group.fields.map(({ field, badge }) => ({ rect: field.rect, badge }))
      );
    }
    return map;
  }, [formFieldsByPage]);

  const setExplicitScale = (next: number) => {
    setZoomMode('custom');
    setCustomScale(Math.max(0.25, Math.min(4, next)));
  };

  const currentDescriptor = descriptor?.pages[currentPage - 1];
  const currentScale = currentDescriptor ? scaleForPage(currentDescriptor) : 1;
  const activeSearchHit = activeSearchIndex >= 0 ? searchHits[activeSearchIndex] : null;

  const submitPassword = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const input = passwordInputRef.current;
    if (!input) return;
    // Handed to the next open and cleared from the field at once: it never
    // enters React state, storage or a URL.
    pendingPasswordRef.current = input.value;
    input.value = '';
    setReloadNonce((value) => value + 1);
  };

  if (missingPath) {
    return (
      <div className="flex h-full items-center justify-center p-8" data-testid="glass-pdf-reader-error">
        <MissingFileRecovery
          path={missingPath}
          recovery={recovery}
          onRetry={() => setReloadNonce((value) => value + 1)}
          testIdPrefix="glass-pdf"
        />
      </div>
    );
  }

  if (passwordPrompt) {
    return (
      <div className="flex h-full items-center justify-center p-8" data-testid="glass-pdf-password-prompt">
        <form
          className="w-full max-w-sm rounded-lg border border-border bg-card p-5 text-sm"
          onSubmit={submitPassword}
        >
          <div className="flex min-w-0 items-center gap-2 font-semibold text-foreground">
            <Lock className="h-4 w-4 shrink-0" />
            <span className="truncate">{activePath.split(/[\\/]/).pop()}</span>
          </div>
          <div className="mt-2 text-foreground-secondary">{passwordPrompt.reason}</div>
          <input
            ref={passwordInputRef}
            type="password"
            autoComplete="off"
            required
            autoFocus
            aria-label="PDF password"
            data-testid="glass-pdf-password-input"
            className="mt-3 h-8 w-full rounded border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-primary"
          />
          {passwordPrompt.error && (
            <div role="alert" className="mt-2 text-xs text-status-red" data-testid="glass-pdf-password-error">
              {passwordPrompt.error}
            </div>
          )}
          <div className="mt-4 flex gap-2">
            <Button type="submit" size="sm" className="h-8 text-xs" data-testid="glass-pdf-password-submit">
              <Lock className="mr-1.5 h-3.5 w-3.5" /> Open
            </Button>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-8 text-xs"
              onClick={() => void openExternal(activePath, 'default')}
            >
              <ExternalLink className="mr-1.5 h-3.5 w-3.5" /> Open in default app
            </Button>
          </div>
          <div className="mt-3 text-[11px] text-muted-foreground">GlassWork does not save the password.</div>
        </form>
      </div>
    );
  }

  if (loadError) {
    return (
      <div className="flex h-full items-center justify-center p-8" data-testid="glass-pdf-reader-error">
        <div className="max-w-lg rounded-lg border border-status-red/35 bg-card p-5 text-sm">
          <div className="font-semibold text-foreground">GlassWork could not open this document</div>
          <div className="mt-2 text-foreground-secondary">{loadError.message}</div>
          <div className="mt-4 flex gap-2">
            <Button variant="outline" onClick={() => setReloadNonce((value) => value + 1)}>
              <RefreshCw className="mr-2 h-4 w-4" /> Retry
            </Button>
            <Button onClick={() => void openExternal(activePath, 'default')}>
              <ExternalLink className="mr-2 h-4 w-4" /> Open in default app
            </Button>
          </div>
        </div>
      </div>
    );
  }

  if (!descriptor) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-muted-foreground" data-testid="glass-pdf-reader-loading">
        <Loader2 className="mr-2 h-4 w-4 animate-spin" /> Opening real document pages…
      </div>
    );
  }

  // Below the guards: `descriptor` is non-null from here down.
  // `edits`: the host lets this mode write (annotate or fill forms).
  // Notes and highlights also need `annotations`: a fill-only PDF opens the
  // form panel and offers nothing the host would refuse.
  const canAnnotate = descriptor.capabilities.annotations;
  // Overlaid text is page content: `/P` must grant modify_contents. `edits`
  // already means unsigned, and it is what opens edit mode at all.
  const canOverlay = descriptor.capabilities.edits && descriptor.permissions?.modifyContents === true;
  const onPlaceAt = (placeTool === 'text' ? canOverlay : canAnnotate) ? handlePlaceAt : undefined;
  // Permissions the host cannot read (AES-256) come only with encryption.
  const encrypted = descriptor.permissions?.encrypted ?? true;
  const editToggleLabel = !descriptor.capabilities.edits
    ? 'Editing is not available for this document'
    : editMode
      ? 'Exit edit mode'
      : canAnnotate ? 'Annotate and edit' : canOverlay ? 'Fill forms and add text' : 'Fill form fields';

  const verificationBanner = verificationFailure && (
    <div
      className="flex shrink-0 items-start justify-between gap-3 border-b border-status-red/35 bg-status-red/10 px-4 py-2 text-xs text-foreground"
      data-testid="glass-pdf-edit-verification-failure"
    >
      <div>
        <div className="font-semibold">Edits were not saved — verification failed. Nothing was written.</div>
        <ul className="mt-1 list-disc space-y-0.5 pl-4">
          {verificationFailure.buckets.map((bucket) => (
            <li key={bucket.key}>
              {bucket.label}: {bucket.items.join(', ')}
            </li>
          ))}
        </ul>
        {verificationFailure.collisions > 0 && (
          <div className="mt-1">
            The text would cover text already on the page ({verificationFailure.collisions} overlap
            {verificationFailure.collisions === 1 ? '' : 's'}). Place it in a blank area.
          </div>
        )}
      </div>
      <button
        type="button"
        aria-label="Dismiss edit failure"
        onClick={() => setVerificationFailure(null)}
        className="rounded p-1 text-muted-foreground hover:bg-background-hover hover:text-foreground"
      >
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );

  const formWarningsBanner = formWarnings && formWarnings.forPath === activePath && (
    <div
      className="flex shrink-0 items-start justify-between gap-3 border-b border-status-yellow/35 bg-status-yellow/10 px-4 py-2 text-xs text-foreground"
      data-testid="glass-pdf-edit-form-warnings"
    >
      <div>
        <div className="font-semibold">Saved and verified, with form warnings:</div>
        <ul className="mt-1 list-disc space-y-0.5 pl-4">
          {formWarnings.warnings.map((warning) => (
            <li key={warning}>{warning}</li>
          ))}
        </ul>
      </div>
      <button
        type="button"
        aria-label="Dismiss form warnings"
        onClick={() => setFormWarnings(null)}
        className="rounded p-1 text-muted-foreground hover:bg-background-hover hover:text-foreground"
      >
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );

  const formPanel = editMode && formOpen && (
    <aside
      className="flex w-72 shrink-0 flex-col border-l border-border bg-background-secondary/45"
      aria-label="Fill form"
      data-testid="glass-pdf-form-panel"
    >
      <div className="flex items-center justify-between border-b border-border px-3 py-2">
        <span className="text-xs font-semibold text-foreground">Fill form</span>
        <button
          type="button"
          aria-label="Close form panel"
          onClick={() => setPanel(null)}
          className="rounded p-1 text-muted-foreground hover:bg-background-hover hover:text-foreground"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {formLoading || !formFields ? (
          <div className="flex items-center justify-center py-8 text-xs text-muted-foreground">
            <Loader2 className="mr-2 h-4 w-4 animate-spin" /> Loading form fields…
          </div>
        ) : formFields.length === 0 ? (
          <div className="py-8 text-center text-xs text-muted-foreground">
            This document has no form fields.
          </div>
        ) : (
          formFieldsByPage.map((group) => (
            <div key={group.page} className="mb-4">
              <div className="mb-1.5 text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
                Page {group.page}
              </div>
              {group.fields.map(({ field, badge }) => {
                const { control, groupSize } = formControls.get(field) ?? { control: null, groupSize: 1 };
                const shown = fieldShows(field, formValues);
                const disabled = control === null || applyingEdits;
                const setEdit = (value: PdfFormEdits[string]) => {
                  const values = { ...formValuesRef.current, [field.name]: value };
                  formValuesRef.current = values;
                  // Synchronous input checkpoint; never execute this recovery
                  // text as a form transaction after restart.
                  if (descriptor) checkpointDraft('form', descriptor.path,
                    'Unapplied PDF form values (review before applying):\n' +
                    Object.entries(values).map(([name, edit]) => {
                      const label = typeof edit === 'boolean' ? (edit ? 'Checked' : 'Unchecked')
                        : typeof edit === 'string' ? JSON.stringify(edit)
                        : 'choice' in edit ? JSON.stringify(edit.choice)
                        : `Option ${edit.group_option + 1}`;
                      return `Field ${JSON.stringify(name)}: ${label}`;
                    }).join('\n'));
                  setFormValues(values);
                };
                return (
                  <div
                    key={`${field.name}:${badge}`}
                    className="mb-1.5 rounded border border-border bg-background p-2"
                    data-testid="glass-pdf-form-field"
                    data-field-name={field.name}
                  >
                    <button
                      type="button"
                      onClick={() => navigateToPage(field.page)}
                      className="mb-1 flex w-full items-center gap-1.5 text-left"
                      title={`Go to page ${field.page}`}
                    >
                      <span className="inline-flex h-4 min-w-4 items-center justify-center rounded bg-primary/15 px-1 text-[10px] font-semibold text-primary">
                        {badge}
                      </span>
                      <span className="truncate text-xs font-medium text-foreground" title={field.name}>
                        {field.name}
                      </span>
                      {control === null && (
                        <span className="ml-auto shrink-0 text-[10px] text-muted-foreground">read-only</span>
                      )}
                    </button>
                    {field.kind === 'radio_button' ? (
                      // A radio button, which a click turns on and never off,
                      // as fill_form does. A group gets one row per widget,
                      // matched to the page by its badge: the core reads no
                      // option labels.
                      <label className="flex cursor-pointer items-center gap-2 text-xs text-foreground-secondary">
                        <input
                          type="radio"
                          name={`glass-pdf-radio:${field.name}`}
                          checked={shown === true}
                          disabled={disabled}
                          onChange={() => setEdit(control === 'group_option' ? groupOptionValue(field) : true)}
                          aria-label={
                            groupSize > 1
                              ? `${field.name}, option ${(field.indexInGroup ?? 0) + 1} of ${groupSize}`
                              : field.name
                          }
                          data-testid="glass-pdf-form-field-input"
                        />
                        {groupSize > 1
                          ? `Option ${(field.indexInGroup ?? 0) + 1} of ${groupSize}`
                          : shown === true
                            ? 'Selected'
                            : 'Not selected'}
                      </label>
                    ) : field.kind === 'checkbox' ? (
                      <label className="flex cursor-pointer items-center gap-2 text-xs text-foreground-secondary">
                        <input
                          type="checkbox"
                          checked={shown === true}
                          disabled={disabled}
                          onChange={(event) => setEdit(event.target.checked)}
                          aria-label={field.name}
                          data-testid="glass-pdf-form-field-input"
                        />
                        {shown === true ? 'Checked' : 'Unchecked'}
                      </label>
                    ) : field.kind === 'combo_box' || field.kind === 'list_box' ? (
                      <ChoiceSelect
                        field={field}
                        shown={typeof shown === 'string' ? shown : null}
                        disabled={disabled}
                        onPick={(label) => setEdit(choiceValue(field, label))}
                      />
                    ) : (
                      <input
                        type="text"
                        value={typeof shown === 'string' ? shown : ''}
                        maxLength={field.maxLength ?? undefined}
                        disabled={disabled}
                        onChange={(event) => setEdit(event.target.value)}
                        aria-label={field.name}
                        data-testid="glass-pdf-form-field-input"
                        className={FORM_INPUT_CLASS}
                      />
                    )}
                  </div>
                );
              })}
            </div>
          ))
        )}
      </div>
      <div className="flex flex-col gap-2 border-t border-border p-3">
        <Button
          size="sm"
          variant="outline"
          disabled={applyingEdits || Object.keys(formValues).length === 0}
          onClick={cancelForm}
        >
          Cancel form edits
        </Button>
        <Button
          size="sm"
          className="w-full"
          disabled={applyingEdits || !formFill}
          onClick={applyForm}
          data-testid="glass-pdf-apply-form"
        >
          {applyingEdits && <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />} Apply form
        </Button>
      </div>
    </aside>
  );

  const noteComposerPopover = noteComposer && (
    <div
      className="fixed z-50 w-64 rounded-md border border-border bg-popover p-3 shadow-xl"
      style={{
        left: Math.max(8, Math.min(noteComposer.clientX, window.innerWidth - 272)),
        top: Math.max(8, Math.min(noteComposer.clientY, window.innerHeight - 232)),
      }}
      role="dialog"
      aria-label={`Sticky note on page ${noteComposer.pageNumber}`}
      data-testid="glass-pdf-note-composer"
    >
      <div className="mb-2 flex items-center gap-1.5 text-xs font-semibold text-foreground">
        <StickyNote className="h-3.5 w-3.5" /> Note · page {noteComposer.pageNumber}
      </div>
      <textarea
        value={noteText}
        disabled={applyingEdits}
        onChange={(event) => setNoteText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) submitNote();
          if (event.key === 'Escape') {
            resolveDraft('note');
            setNoteComposer(null);
            setNoteText('');
          }
        }}
        rows={3}
        autoFocus
        placeholder="Note contents…"
        aria-label="Note contents"
        data-testid="glass-pdf-note-contents"
        className="w-full resize-none rounded border border-border bg-background px-2 py-1.5 text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-primary"
      />
      <div className="mt-2 flex justify-end gap-2">
        <Button
          size="sm"
          variant="outline"
          className="h-7 text-xs"
          data-testid="glass-pdf-note-cancel"
          onClick={() => {
            resolveDraft('note');
            setNoteComposer(null);
            setNoteText('');
          }}
        >
          Cancel
        </Button>
        <Button
          size="sm"
          className="h-7 text-xs"
          data-testid="glass-pdf-note-submit"
          disabled={!noteText.trim() || applyingEdits}
          onClick={submitNote}
        >
          {applyingEdits && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />} Add note
        </Button>
      </div>
    </div>
  );

  const commentsByPage = (comments ?? []).reduce((pages, annotation) => {
    const group = pages.get(annotation.page) ?? [];
    group.push(annotation);
    return pages.set(annotation.page, group);
  }, new Map<number, PdfAnnotationInfo[]>());

  const commentsPanel = editMode && panel === 'comments' && (
    <aside
      className="flex w-72 shrink-0 flex-col border-l border-border bg-background-secondary/45"
      aria-label="Comments"
      data-testid="glass-pdf-comments-panel"
    >
      <div className="flex items-center justify-between border-b border-border px-3 py-2">
        <span className="text-xs font-semibold text-foreground">
          Comments{comments ? ` (${comments.length})` : ''}
        </span>
        <button
          type="button"
          aria-label="Close comments"
          onClick={() => setPanel(null)}
          className="rounded p-1 text-muted-foreground hover:bg-background-hover hover:text-foreground"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {!comments ? (
          <div className="flex items-center justify-center py-8 text-xs text-muted-foreground">
            <Loader2 className="mr-2 h-4 w-4 animate-spin" /> Loading comments…
          </div>
        ) : comments.length === 0 ? (
          <div className="py-8 text-center text-xs text-muted-foreground">This document has no comments.</div>
        ) : (
          [...commentsByPage.entries()].map(([pageNumber, onPage]) => (
            <div key={pageNumber} className="mb-4">
              <div className="mb-1.5 text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
                Page {pageNumber}
              </div>
              {onPage.map((annotation) => {
                const key = commentKey(annotation);
                const kind = annotation.kind === 'other' ? annotation.subtype : COMMENT_KIND_LABEL[annotation.kind];
                const editable = contentsEditable(annotation);
                const draft = commentDraft?.key === key ? commentDraft : null;
                return (
                  <div
                    key={key}
                    className="mb-1.5 rounded border border-border bg-background p-2"
                    data-testid="glass-pdf-comment"
                    data-comment-kind={annotation.kind}
                  >
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => navigateToPage(annotation.page)}
                        className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                        title={`Go to page ${annotation.page}`}
                      >
                        <span className="shrink-0 text-xs font-medium text-foreground">{kind}</span>
                        {annotation.author && (
                          <span className="truncate text-[11px] text-muted-foreground">{annotation.author}</span>
                        )}
                      </button>
                      {editable && !draft && (
                        <ReaderIconButton
                          label="Edit comment text"
                          disabled={applyingEdits}
                          onClick={() => setCommentDraft({ key, text: annotation.contents ?? '' })}
                          testId="glass-pdf-comment-edit"
                          size="sm"
                        >
                          <Pencil className="h-3.5 w-3.5" />
                        </ReaderIconButton>
                      )}
                      <ReaderIconButton
                        label="Delete comment"
                        disabled={applyingEdits}
                        onClick={() => deleteComment(annotation)}
                        testId="glass-pdf-comment-delete"
                        size="sm"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </ReaderIconButton>
                    </div>
                    {draft ? (
                      <div className="mt-1.5">
                        <textarea
                          value={draft.text}
                          disabled={applyingEdits}
                          onChange={(event) => setCommentDraft({ key, text: event.target.value })}
                          onKeyDown={(event) => {
                            if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) saveCommentDraft(annotation);
                            if (event.key === 'Escape') { resolveDraft('comment'); setCommentDraft(null); }
                          }}
                          rows={3}
                          autoFocus
                          aria-label="Comment text"
                          data-testid="glass-pdf-comment-text"
                          className="w-full resize-none rounded border border-border bg-background px-2 py-1.5 text-xs text-foreground outline-none focus:border-primary"
                        />
                        <div className="mt-1.5 flex justify-end gap-2">
                          <Button size="sm" variant="outline" className="h-7 text-xs" onClick={() => { resolveDraft('comment'); setCommentDraft(null); }}>
                            Cancel
                          </Button>
                          <Button
                            size="sm"
                            className="h-7 text-xs"
                            data-testid="glass-pdf-comment-save"
                            disabled={applyingEdits}
                            onClick={() => saveCommentDraft(annotation)}
                          >
                            Save
                          </Button>
                        </div>
                      </div>
                    ) : (
                      <div
                        className={cn(
                          'mt-1 whitespace-pre-wrap break-words text-xs',
                          annotation.contents ? 'text-foreground-secondary' : 'italic text-muted-foreground'
                        )}
                        title={editable ? undefined : 'Drawn into the page: delete it and add a new one to change it'}
                      >
                        {annotation.contents || 'No text'}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          ))
        )}
      </div>
    </aside>
  );

  const textComposerPopover = textComposer && (
    <div
      className="fixed z-50 w-72 rounded-md border border-border bg-popover p-3 shadow-xl"
      style={{
        left: Math.max(8, Math.min(textComposer.clientX, window.innerWidth - 296)),
        top: Math.max(8, Math.min(textComposer.clientY, window.innerHeight - 176)),
      }}
      role="dialog"
      aria-label={`Text on page ${textComposer.pageNumber}`}
      data-testid="glass-pdf-text-composer"
    >
      <div className="mb-2 flex items-center gap-1.5 text-xs font-semibold text-foreground">
        <Type className="h-3.5 w-3.5" /> Text · page {textComposer.pageNumber}
      </div>
      <input
        type="text"
        value={overlayText}
        disabled={applyingEdits}
        onChange={(event) => setOverlayText(event.target.value)}
        onKeyDown={(event) => {
          // Enter that confirms an input method's composition is not a submit.
          if (event.key === 'Enter' && !event.nativeEvent.isComposing) submitOverlayText();
          if (event.key === 'Escape') closeTextComposer();
        }}
        maxLength={descriptor.limits.maxDrawnTextChars}
        autoFocus
        placeholder="Text to add…"
        aria-label="Text to add"
        data-testid="glass-pdf-text-contents"
        className="h-8 w-full rounded border border-border bg-background px-2 text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-primary"
      />
      <div className="mt-2 flex items-center gap-2">
        <select
          value={overlayStyle.size}
          onChange={(event) => setOverlayStyle((style) => ({ ...style, size: Number(event.target.value) }))}
          aria-label="Text size"
          data-testid="glass-pdf-text-size"
          className="h-7 rounded border border-border bg-background px-1.5 text-xs text-foreground outline-none focus:border-primary"
        >
          {OVERLAY_TEXT_SIZES.map((size) => (
            <option key={size} value={size}>
              {size} pt
            </option>
          ))}
        </select>
        <div className="flex items-center rounded border border-border" role="group" aria-label="Text alignment">
          {OVERLAY_ALIGNMENTS.map(({ align, label, Icon }) => (
            <button
              key={align}
              type="button"
              aria-label={label}
              title={label}
              aria-pressed={overlayStyle.align === align}
              data-testid={`glass-pdf-text-align-${align}`}
              onClick={() => setOverlayStyle((style) => ({ ...style, align }))}
              className={cn(
                'inline-flex h-7 w-7 items-center justify-center text-muted-foreground hover:bg-background-hover hover:text-foreground',
                overlayStyle.align === align && 'bg-background-hover text-primary'
              )}
            >
              <Icon className="h-3.5 w-3.5" />
            </button>
          ))}
        </div>
      </div>
      <div className="mt-3 flex justify-end gap-2">
        <Button size="sm" variant="outline" className="h-7 text-xs" onClick={closeTextComposer}>
          Cancel
        </Button>
        <Button
          size="sm"
          className="h-7 text-xs"
          data-testid="glass-pdf-text-submit"
          disabled={!overlayText.trim() || applyingEdits}
          onClick={submitOverlayText}
        >
          {applyingEdits && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />} Add text
        </Button>
      </div>
    </div>
  );

  return (
    <div ref={documentRef} className="flex h-full min-h-0 flex-col" data-testid="glass-pdf-reader">
      <DocumentConversionRecoveryNotice path={descriptor.path} projectId={projectId} />
      <div className="flex min-h-11 shrink-0 flex-wrap items-center gap-1 border-y border-border bg-background-secondary/70 px-2 py-1">
        <ReaderIconButton
          label={sidebarOpen ? 'Hide thumbnails' : 'Show thumbnails'}
          onClick={() => setSidebarOpen((value) => !value)}
        >
          {sidebarOpen ? <PanelLeftClose className="h-4 w-4" /> : <PanelLeftOpen className="h-4 w-4" />}
        </ReaderIconButton>
        <div className="mx-1 h-5 w-px bg-border" />
        <ReaderIconButton label="Previous page" disabled={currentPage <= 1} onClick={() => navigateToPage(currentPage - 1)}>
          <ChevronLeft className="h-4 w-4" />
        </ReaderIconButton>
        <div className="flex h-8 shrink-0 items-center whitespace-nowrap rounded border border-border bg-background px-1.5 text-xs">
          <input
            value={pageDraft}
            onChange={(event) => setPageDraft(event.target.value.replace(/\D/g, ''))}
            onBlur={() => navigateToPage(Number(pageDraft) || currentPage)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') navigateToPage(Number(pageDraft) || currentPage);
            }}
            className="w-8 bg-transparent text-center text-foreground outline-none"
            aria-label="Page number"
          />
          <span className="text-muted-foreground">/ {descriptor.pages.length}</span>
        </div>
        <ReaderIconButton label="Next page" disabled={currentPage >= descriptor.pages.length} onClick={() => navigateToPage(currentPage + 1)}>
          <ChevronRight className="h-4 w-4" />
        </ReaderIconButton>
        <div className="mx-1 h-5 w-px bg-border" />
        <ReaderIconButton label="Zoom out" onClick={() => setExplicitScale(currentScale - 0.1)}>
          <Minus className="h-4 w-4" />
        </ReaderIconButton>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button className="inline-flex h-8 min-w-16 items-center justify-center gap-1 rounded px-2 text-xs text-foreground hover:bg-background-hover">
              {Math.round(currentScale * 100)}% <ChevronDown className="h-3 w-3" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            {[50, 75, 100, 125, 150, 200].map((percent) => (
              <DropdownMenuItem key={percent} onSelect={() => setExplicitScale(percent / 100)}>
                {percent}%
              </DropdownMenuItem>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
        <ReaderIconButton label="Zoom in" onClick={() => setExplicitScale(currentScale + 0.1)}>
          <Plus className="h-4 w-4" />
        </ReaderIconButton>
        <ReaderIconButton label="Fit width" active={zoomMode === 'fit_width'} onClick={() => setZoomMode('fit_width')}>
          <Columns2 className="h-4 w-4" />
        </ReaderIconButton>
        <ReaderIconButton label="Fit page" active={zoomMode === 'fit_page'} onClick={() => setZoomMode('fit_page')}>
          <Maximize2 className="h-4 w-4" />
        </ReaderIconButton>
        <ReaderIconButton label="Rotate clockwise" onClick={() => setRotation((value) => normalizedRotation(value + 90))}>
          <RotateCw className="h-4 w-4" />
        </ReaderIconButton>
        <div className="mx-1 h-5 w-px bg-border" />
        <ReaderIconButton
          label={editToggleLabel}
          active={editMode}
          disabled={!descriptor.capabilities.edits}
          onClick={toggleEditMode}
          testId="glass-pdf-edit-toggle"
        >
          <Pencil className="h-4 w-4" />
        </ReaderIconButton>
        {editMode && (
          <>
            <ReaderIconButton
              label={undoLabel(descriptor.history)}
              disabled={applyingEdits || !descriptor.history.canUndo}
              onClick={() => void stepHistory('undo')}
              testId="glass-pdf-undo"
            >
              <Undo2 className="h-4 w-4" />
            </ReaderIconButton>
            <ReaderIconButton
              label={descriptor.history.canRedo ? 'Redo' : 'Nothing to redo'}
              disabled={applyingEdits || !descriptor.history.canRedo}
              onClick={() => void stepHistory('redo')}
              testId="glass-pdf-redo"
            >
              <Redo2 className="h-4 w-4" />
            </ReaderIconButton>
          </>
        )}
        {editMode && original && original.path !== activePath && (
          <Button
            variant="ghost"
            size="sm"
            className="h-8 shrink-0 gap-1.5 px-2 text-xs"
            data-testid="glass-pdf-revert-original"
            title={`Reopen the original; your edited version stays saved as ${fileNameOf(activePath)}`}
            disabled={applyingEdits}
            onClick={() => void revertToOriginal()}
          >
            <ArchiveRestore className="h-3.5 w-3.5" /> Revert to original
          </Button>
        )}
        {editMode && canAnnotate && textSelection && (
          <Button
            variant="ghost"
            size="sm"
            className="h-8 shrink-0 gap-1.5 px-2 text-xs"
            data-testid="glass-pdf-highlight-selection"
            disabled={applyingEdits}
            onMouseDown={(event) => event.preventDefault()}
            onClick={applyHighlight}
          >
            <Highlighter className="h-3.5 w-3.5" /> Highlight
          </Button>
        )}
        {editMode && (
          <Button
            variant={formOpen ? 'secondary' : 'ghost'}
            size="sm"
            className="h-8 shrink-0 gap-1.5 px-2 text-xs"
            data-testid="glass-pdf-fill-form"
            disabled={applyingEdits}
            onClick={() => (formOpen ? setPanel(null) : openFormPanel())}
          >
            <ClipboardList className="h-3.5 w-3.5" /> Fill form
          </Button>
        )}
        {editMode && canOverlay && (
          <ReaderIconButton
            label={placeTool === 'text' ? 'Stop adding text' : 'Add text: click where the line starts'}
            active={placeTool === 'text'}
            disabled={applyingEdits}
            onClick={() => {
              setPlaceTool((tool) => (tool === 'text' ? 'note' : 'text'));
              setNoteComposer(null);
              closeTextComposer();
            }}
            testId="glass-pdf-text-tool"
          >
            <Type className="h-4 w-4" />
          </ReaderIconButton>
        )}
        {editMode && canAnnotate && (
          <ReaderIconButton
            label={panel === 'comments' ? 'Hide comments' : 'Show comments'}
            active={panel === 'comments'}
            onClick={() => setPanel((value) => (value === 'comments' ? null : 'comments'))}
            testId="glass-pdf-comments"
          >
            <MessageSquare className="h-4 w-4" />
          </ReaderIconButton>
        )}
        <ReaderIconButton
          label={viewMode === 'continuous' ? 'Use single-page view' : 'Use continuous view'}
          active={viewMode === 'single_page'}
          onClick={() => setViewMode((value) => value === 'continuous' ? 'single_page' : 'continuous')}
        >
          <FileSearch className="h-4 w-4" />
        </ReaderIconButton>
        <DocumentTableCaptureMenu path={activePath} projectId={projectId} />
        <form
          className="ml-1 flex h-8 min-w-36 max-w-72 flex-1 items-center rounded border border-border bg-background px-2"
          onSubmit={(event) => {
            event.preventDefault();
            void runSearch();
          }}
        >
          {searching ? <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground" /> : <Search className="h-3.5 w-3.5 text-muted-foreground" />}
          <input
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              if (!event.target.value) {
                setSearchHits([]);
                setActiveSearchIndex(-1);
              }
            }}
            placeholder="Search document"
            aria-label="Search document"
            className="min-w-0 flex-1 bg-transparent px-2 text-xs text-foreground outline-none placeholder:text-muted-foreground"
          />
          {searchHits.length > 0 && (
            <span className="shrink-0 text-[11px] text-muted-foreground">
              {activeSearchIndex + 1}/{searchHits.length}
            </span>
          )}
          {query && (
            <button type="button" aria-label="Clear search" onClick={() => {
              setQuery('');
              setSearchHits([]);
              setActiveSearchIndex(-1);
            }}>
              <X className="h-3.5 w-3.5 text-muted-foreground" />
            </button>
          )}
        </form>
        <ReaderIconButton label="Previous search result" disabled={!searchHits.length} onClick={() => selectSearchHit(activeSearchIndex - 1)}>
          <ChevronLeft className="h-4 w-4" />
        </ReaderIconButton>
        <ReaderIconButton label="Next search result" disabled={!searchHits.length} onClick={() => selectSearchHit(activeSearchIndex + 1)}>
          <ChevronRight className="h-4 w-4" />
        </ReaderIconButton>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <DocumentConversionControl key={descriptor.path} target="docx" projectId={projectId} sourceEncrypted={encrypted}
            modeBlockers={{ editable_text: pdfConversionBlocker(descriptor.permissions, 'editable_text'), page_images: pdfConversionBlocker(descriptor.permissions, 'page_images') }}
            blocker={externalStatus !== 'unchanged' ? 'Reload the PDF before converting' : applyingEdits ? 'Wait for the current edit to finish'
              : formFill || noteComposer || textComposer || commentDraft ? 'Apply or cancel pending PDF edits before converting' : null}
            convert={(mode) => documentConversionService.pdfToDocx(descriptor, mode)} />
          {encrypted && (
            <span
              className="inline-flex h-6 items-center gap-1 rounded border border-border px-1.5 text-[11px] text-foreground-secondary"
              title={encryptionSummary(descriptor.permissions)}
              data-testid="glass-pdf-encrypted-badge"
            >
              <Lock className="h-3 w-3" /> Encrypted
            </span>
          )}
          {descriptor.preferredExternalApp && (
            <Button variant="ghost" size="sm" className="h-8 gap-1.5 px-2 text-xs" onClick={() => void openExternal(activePath, 'preferred')}>
              <ExternalLink className="h-3.5 w-3.5" /> Open in {descriptor.preferredExternalApp}
            </Button>
          )}
          <Button variant="ghost" size="sm" className="h-8 gap-1.5 px-2 text-xs" onClick={() => void openExternal(activePath, 'default')}>
            <ExternalLink className="h-3.5 w-3.5" /> Default app
          </Button>
        </div>
      </div>

      {recoveryCopy && !hasPendingDraft && <div data-testid="glass-pdf-recovery"><DocumentRecoveryNotice
        copy={recoveryCopy} durable={recoveryDurable} onDiscard={() => discardRecovery()}
      /></div>}
      {!recoveryDurable && hasPendingDraft && <p role="alert" className="bg-background-tertiary px-4 py-2 text-xs text-status-yellow">Draft recovery could not be stored. Copy your draft before leaving.</p>}

      {externalStatus !== 'unchanged' && (
        <div className="flex shrink-0 items-center justify-between border-b border-status-yellow/35 bg-status-yellow/10 px-4 py-2 text-xs text-foreground">
          <span>
            {externalStatus === 'missing'
              ? 'The source file was moved or deleted outside GlassWork.'
              : 'The source file changed outside GlassWork. Reload to view the external version.'}
            {hasPendingDraft && ' Your pending edit is retained. Copy or cancel it before reloading.'}
          </span>
          {externalStatus === 'changed' && (
            <Button disabled={hasPendingDraft || applyingEdits} size="sm" variant="outline" className="h-7" onClick={() => setReloadNonce((value) => value + 1)}>
              <RefreshCw className="mr-1.5 h-3.5 w-3.5" /> Reload
            </Button>
          )}
        </div>
      )}

      {verificationBanner}
      {formWarningsBanner}

      <div className="flex min-h-0 flex-1">
        {sidebarOpen && (
          <aside className="w-48 shrink-0 border-r border-border bg-background-secondary/45" aria-label="Page thumbnails">
            <div className="border-b border-border px-3 py-2 text-xs font-semibold text-foreground">Thumbnails</div>
            <div ref={thumbnailsRef} className="h-[calc(100%-33px)] overflow-auto">
              <div className="relative w-full" style={{ height: thumbnailVirtualizer.getTotalSize() }}>
                {thumbnailVirtualizer.getVirtualItems().map((item) => {
                  const page = descriptor.pages[item.index];
                  return (
                    <button
                      type="button"
                      key={page.pageNumber}
                      onClick={() => navigateToPage(page.pageNumber)}
                      className={cn(
                        'absolute left-2 right-2 flex flex-col items-center rounded-md border p-2 text-xs transition-colors',
                        currentPage === page.pageNumber
                          ? 'border-primary ring-1 ring-primary/30'
                          : 'border-transparent hover:bg-background-hover'
                      )}
                      style={{ transform: `translateY(${item.start}px)` }}
                      aria-label={`Page ${page.pageNumber}`}
                      data-testid="document-thumbnail"
                    >
                      <PdfPage
                        descriptor={descriptor}
                        page={page}
                        scale={THUMBNAIL_WIDTH / page.widthPoints}
                        rotation={0}
                        thumbnail
                        onNavigate={navigateToPage}
                        onHandleError={onHandleError}
                      />
                      <span className="mt-2 text-muted-foreground">{page.label}</span>
                    </button>
                  );
                })}
              </div>
            </div>
          </aside>
        )}
        {tablePoint?.path === activePath && <PdfTableInsertMenu point={tablePoint} path={activePath} projectId={projectId} close={() => setTablePoint(null)} />}
        <main onContextMenu={(event) => {
          const element = (event.target as Element).closest<HTMLElement>('[data-testid="document-page"]');
          if (!element || !window.getSelection()?.isCollapsed || !descriptor?.permissions?.extract) return;
          event.preventDefault();
          setTablePoint({ x: event.clientX, y: event.clientY, page: Number(element.dataset.pageNumber), path: activePath });
        }} ref={attachViewport} tabIndex={0} aria-label="Document pages" className="min-w-0 flex-1 overflow-auto bg-[#171d2a]" data-testid="document-page-viewport">
          {viewMode === 'continuous' ? (
            <div className="relative mx-auto" style={{ height: pageVirtualizer.getTotalSize() }}>
              {visiblePages.map((item) => {
                const page = descriptor.pages[item.index];
                return (
                  <div
                    key={page.pageNumber}
                    className="absolute left-0 flex w-full justify-center py-2"
                    style={{ transform: `translateY(${item.start}px)` }}
                    data-page-number={page.pageNumber}
                  >
                    <PdfPage
                      descriptor={descriptor}
                      page={page}
                      scale={scaleForPage(page)}
                      rotation={rotation}
                      highlightBoxes={highlightBoxesForPage(page.pageNumber, resolvedCitation, activeSearchHit)}
                      onNavigate={navigateToPage}
                      onHandleError={onHandleError}
                      onShown={reportPageShown}
                      editMode={editMode}
                      onPlaceAt={onPlaceAt}
                      formFieldBadges={editMode && formOpen ? formFieldBadgesByPage.get(page.pageNumber) : undefined}
                    />
                  </div>
                );
              })}
            </div>
          ) : currentDescriptor ? (
            <div className="flex min-h-full min-w-full items-center justify-center p-6">
              <PdfPage
                descriptor={descriptor}
                page={currentDescriptor}
                scale={scaleForPage(currentDescriptor)}
                rotation={rotation}
                highlightBoxes={highlightBoxesForPage(currentPage, resolvedCitation, activeSearchHit)}
                onNavigate={navigateToPage}
                onHandleError={onHandleError}
                onShown={reportPageShown}
                editMode={editMode}
                onPlaceAt={onPlaceAt}
                formFieldBadges={editMode && formOpen ? formFieldBadgesByPage.get(currentDescriptor.pageNumber) : undefined}
              />
            </div>
          ) : null}
        </main>
        {formPanel}
        {commentsPanel}
      </div>
      {noteComposerPopover}
      {textComposerPopover}
    </div>
  );
}

function PdfPage({
  descriptor,
  page,
  scale,
  rotation,
  highlightBoxes = [],
  thumbnail = false,
  onNavigate,
  onHandleError,
  onShown,
  editMode = false,
  onPlaceAt,
  formFieldBadges,
}: {
  descriptor: GlassPdfOpenResponse;
  page: PdfPageDescriptor;
  scale: number;
  rotation: 0 | 90 | 180 | 270;
  highlightBoxes?: Array<[number, number, number, number]>;
  thumbnail?: boolean;
  onNavigate: (page: number) => void;
  onHandleError: (failure: PdfHandleFailure) => void;
  /** An image of this page, preview frame or full raster, has loaded. */
  onShown?: () => void;
  editMode?: boolean;
  /** Edit-mode placement of a note or overlaid text: page number, PDF
   *  points (bottom-left), click client coords. */
  onPlaceAt?: (pageNumber: number, at: [number, number], clientX: number, clientY: number) => void;
  /** Numbered markers rendered at widget rects while the form panel is open. */
  formFieldBadges?: Array<{ rect: [number, number, number, number]; badge: number }>;
}) {
  const [image, setImage] = useState<Blob | null>(null);
  const [content, setContent] = useState<PdfPageContent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const baseWidth = page.widthPoints * scale;
  const baseHeight = page.heightPoints * scale;
  const rotated = rotatedPageSize(page, rotation, scale);
  const targetWidthPx = Math.ceil(baseWidth * (
    thumbnail || typeof window === 'undefined' ? 1 : window.devicePixelRatio || 1
  ));

  // Keyed on the descriptor: a reload mints a new handle id, so every call has
  // to move with it. The service's cache keys on the revision hash, so a
  // reload of unchanged bytes still paints from cache.
  useEffect(() => {
    setImage(null);
    setError(null);
    return glassPdfService.renderPage(
      { descriptor, pageNumber: page.pageNumber, targetWidthPx },
      {
        onImage: setImage,
        onError: (failure) => {
          setError(failure.message);
          onHandleError(failure);
        },
      },
    );
  }, [descriptor, onHandleError, page.pageNumber, targetWidthPx]);

  // The raster is what the reader waits on; text and links are only needed on
  // full pages and never change with zoom, so they load on their own schedule.
  useEffect(() => {
    if (thumbnail) return;
    let cancelled = false;
    setContent(null);
    void glassPdfService
      .pageContent({ descriptor, pageNumber: page.pageNumber })
      .then((value) => {
        if (!cancelled) setContent(value);
      })
      .catch((failure: unknown) => {
        // Selection and links degrade to unavailable; the page itself still
        // reads. A changed or missing file is still worth the banner.
        if (!cancelled) onHandleError(handleFailure(failure));
      });
    return () => {
      cancelled = true;
    };
  }, [descriptor, onHandleError, page.pageNumber, thumbnail]);

  // The blob owns the pixels; this URL is just a handle to it, alive for
  // exactly as long as the <img> that points at it.
  const imageUrl = useMemo(() => (image ? URL.createObjectURL(image) : null), [image]);
  useEffect(() => () => {
    if (imageUrl) URL.revokeObjectURL(imageUrl);
  }, [imageUrl]);

  // The selection a press found, to tell one it made from one it inherited.
  const pressSelectionRef = useRef<Range | null>(null);
  const handlePagePress = () => {
    pressSelectionRef.current = selectedRange();
  };

  const handlePageClick = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (!onPlaceAt) return;
    const target = event.target as HTMLElement | null;
    // Links, buttons and inputs keep their own behavior in edit mode.
    if (target?.closest('button, a, input, textarea, select')) return;
    // A drag or double-click selects text; it places nothing. A selection
    // the press found is stale: WebKit and current Chrome clear it only after
    // a click that lands inside it, so that click still places.
    const selection = selectedRange();
    if (selection && !sameRange(selection, pressSelectionRef.current)) return;
    const point = pdfPointFromClient(event, event.currentTarget.getBoundingClientRect(), page, scale, rotation);
    if (!point) return;
    onPlaceAt(page.pageNumber, point, event.clientX, event.clientY);
  };

  return (
    <div
      className={cn('relative shrink-0', !thumbnail && 'shadow-2xl', editMode && onPlaceAt && !thumbnail && 'cursor-crosshair')}
      style={{ width: rotated.width, height: rotated.height }}
      data-testid={thumbnail ? 'document-thumbnail-page' : 'document-page'}
      data-page-number={page.pageNumber}
      onMouseDown={editMode && onPlaceAt && !thumbnail ? handlePagePress : undefined}
      onClick={editMode && onPlaceAt && !thumbnail ? handlePageClick : undefined}
    >
      <div
        className="absolute left-1/2 top-1/2 overflow-hidden bg-white"
        style={{
          width: baseWidth,
          height: baseHeight,
          transform: `translate(-50%, -50%) rotate(${rotation}deg)`,
        }}
      >
        {imageUrl ? (
          <>
            <img
              src={imageUrl}
              alt={`Rendered ${descriptor.format.toUpperCase()} page ${page.pageNumber}`}
              draggable={false}
              className="absolute inset-0 h-full w-full select-none"
              onLoad={onShown}
            />
            {!thumbnail && (
              <>
                <div className="absolute inset-0" role="group" aria-label={`Selectable text for page ${page.pageNumber}`}>
                  {(content?.textSpans ?? []).map((span, index) => {
                    const box = positionPdfBox(span.bbox, page);
                    return (
                      <span
                        key={`${index}:${span.text.slice(0, 8)}`}
                        className="document-text-span absolute z-[1] cursor-text whitespace-pre text-transparent selection:bg-primary/35"
                        data-bbox={spanBboxAttribute(span.bbox)}
                        style={{
                          left: `${box.leftPercent}%`,
                          top: `${box.topPercent}%`,
                          width: `${box.widthPercent}%`,
                          height: `${box.heightPercent}%`,
                          ...textSpanStyle(span.bbox, page, scale),
                          lineHeight: 1,
                        }}
                      >
                        {span.text}
                      </span>
                    );
                  })}
                </div>
                {(content?.links ?? []).map((link, index) => {
                  const box = positionPdfBox(link.bbox, page);
                  return (
                    <button
                      type="button"
                      key={`link:${index}`}
                      className="absolute z-[3] cursor-pointer rounded-sm outline-none hover:ring-1 hover:ring-primary focus-visible:ring-2 focus-visible:ring-primary"
                      style={{
                        left: `${box.leftPercent}%`,
                        top: `${box.topPercent}%`,
                        width: `${box.widthPercent}%`,
                        height: `${box.heightPercent}%`,
                      }}
                      aria-label={link.target.kind === 'external_url' ? `Open link ${link.target.uri}` : `Go to page ${link.target.pageNumber}`}
                      onClick={() => void glassPdfService.followLink(link.target).then((result) => {
                        if (result.pageNumber) onNavigate(result.pageNumber);
                      })}
                    />
                  );
                })}
                {(content?.annotations ?? [])
                  .filter((annotation) => annotation.kind !== 'widget' && annotation.kind !== 'link')
                  .map((annotation) => {
                    // The raster already shows the appearance (pages render
                    // with FPDF_ANNOT); this box only carries what a raster
                    // cannot — the comment text — and never blocks selection.
                    const box = positionPdfBox(annotation.rect, page);
                    const label = [annotation.author, annotation.contents].filter(Boolean).join(': ');
                    const isComment = annotation.kind === 'sticky_note' || annotation.kind === 'free_text';
                    return (
                      <div
                        key={`annotation:${annotation.id ?? `${annotation.page}:${annotation.index}`}`}
                        className={cn(
                          'pointer-events-none absolute z-[2] rounded-sm',
                          isComment && 'pointer-events-auto cursor-help',
                        )}
                        style={{
                          left: `${box.leftPercent}%`,
                          top: `${box.topPercent}%`,
                          width: `${box.widthPercent}%`,
                          height: `${box.heightPercent}%`,
                        }}
                        title={isComment && label ? label : undefined}
                        role="note"
                        aria-label={label ? `${annotation.kind.replace('_', ' ')} annotation — ${label}` : `${annotation.kind.replace('_', ' ')} annotation`}
                        data-testid="document-annotation"
                        data-annotation-kind={annotation.kind}
                      />
                    );
                  })}
                {highlightBoxes.map((bbox, index) => {
                  const box = positionPdfBox(bbox, page);
                  return (
                    <div
                      key={`highlight:${index}`}
                      className="pointer-events-none absolute z-[2] rounded-sm border border-status-yellow bg-status-yellow/25 shadow-[0_0_0_2px_rgba(232,194,102,.12)]"
                      style={{
                        left: `${box.leftPercent}%`,
                        top: `${box.topPercent}%`,
                        width: `${box.widthPercent}%`,
                        height: `${box.heightPercent}%`,
                      }}
                      data-testid="document-anchor-highlight"
                    />
                  );
                })}
                {(formFieldBadges ?? []).map(({ rect, badge }) => {
                  const box = positionPdfBox(rect, page);
                  return (
                    <div
                      key={`form-badge:${badge}`}
                      className="pointer-events-none absolute z-[4] flex h-4 min-w-4 items-center justify-center rounded-full bg-primary px-1 text-[10px] font-bold text-primary-foreground shadow"
                      style={{
                        left: `${box.leftPercent}%`,
                        top: `${box.topPercent}%`,
                        transform: 'translate(-50%, -50%)',
                      }}
                      data-testid="glass-pdf-form-field-marker"
                      aria-hidden="true"
                    >
                      {badge}
                    </div>
                  );
                })}
              </>
            )}
          </>
        ) : error ? (
          <div className="flex h-full items-center justify-center p-4 text-center text-xs text-red-700">{error}</div>
        ) : (
          <div className="flex h-full items-center justify-center text-slate-500">
            <Loader2 className="h-5 w-5 animate-spin" />
          </div>
        )}
      </div>
    </div>
  );
}

/** The Encrypted badge's tooltip: what the file's `/P` lets this reader
 *  do, as the host read it for the password the document was opened with. */
function encryptionSummary(permissions: PdfAccessPermissions | null): string {
  if (!permissions) {
    return 'Encrypted with a security handler whose permissions GlassWork cannot read (AES-256); every edit is refused.';
  }
  const rows: Array<[string, boolean]> = [
    ['print', permissions.print],
    ['copy text', permissions.extract],
    ['add comments', permissions.annotate],
    ['fill forms', permissions.fillForms],
    ['change contents', permissions.modifyContents],
    ['assemble pages', permissions.assemble],
  ];
  const list = (allowed: boolean) =>
    rows.filter(([, value]) => value === allowed).map(([label]) => label).join(', ');
  return [
    'Encrypted.',
    list(true) && `Allowed: ${list(true)}.`,
    list(false) && `Not allowed: ${list(false)}.`,
  ].filter(Boolean).join(' ');
}

function ReaderIconButton({
  label,
  active,
  disabled,
  onClick,
  testId,
  size = 'md',
  children,
}: {
  label: string;
  /** A toggle's state; absent on a plain action. */
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  testId?: string;
  /** `sm` for a row inside a panel, `md` for the toolbar. */
  size?: 'sm' | 'md';
  children: ReactNode;
}) {
  // A disabled button takes no pointer events, so its title never shows;
  // the wrapper's does, which is how a disabled control says why. The
  // wrapper is always there, so toggling `disabled` never remounts the
  // button and takes keyboard focus with it.
  return (
    <span className="inline-flex shrink-0" title={disabled ? label : undefined}>
      <button
        type="button"
        data-testid={testId}
        className={cn(
          'inline-flex shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-35',
          size === 'sm' ? 'h-6 w-6' : 'h-8 w-8',
          active && 'bg-background-hover text-primary'
        )}
        aria-label={label}
        aria-pressed={active}
        title={label}
        disabled={disabled}
        onClick={onClick}
      >
        {children}
      </button>
    </span>
  );
}

/** A combo or list box's options as one dropdown, picked by position so an
 *  option whose label is empty still has a value. When the file selects no
 *  listed option, that shows as a first entry that cannot be picked back:
 *  `fill_form` selects listed options only. The core reports no typed text,
 *  so an editable combo box holding text it typed reads as no selection. */
function ChoiceSelect({
  field,
  shown,
  disabled,
  onPick,
}: {
  field: PdfFormFieldInfo;
  /** The selected option's label; null when none is selected. */
  shown: string | null;
  disabled: boolean;
  onPick: (label: string) => void;
}) {
  const selected = shown === null ? -1 : field.options.indexOf(shown);
  return (
    <select
      value={selected >= 0 ? String(selected) : ''}
      disabled={disabled}
      onChange={(event) => onPick(field.options[Number(event.target.value)])}
      aria-label={field.name}
      data-testid="glass-pdf-form-field-input"
      className={FORM_INPUT_CLASS}
    >
      {selected < 0 && (
        <option value="" disabled>
          No listed option selected
        </option>
      )}
      {field.options.map((label, index) => (
        <option key={index} value={String(index)}>
          {label || '(blank)'}
        </option>
      ))}
    </select>
  );
}

async function openExternal(path: string, app: 'preferred' | 'default'): Promise<void> {
  try {
    await glassPdfService.openExternal(path, app);
  } catch (error) {
    showError(error instanceof Error ? error.message : String(error));
  }
}

function highlightBoxesForPage(
  pageNumber: number,
  citation: PdfResolvedAnchor | null | undefined,
  searchHit: PdfSearchHit | null
): Array<[number, number, number, number]> {
  if (searchHit?.pageNumber === pageNumber) return searchHit.bboxes;
  if (citation?.pageNumber === pageNumber) return citation.bboxes;
  return [];
}

/** A copy of the document's text selection, or null when nothing is selected. */
function selectedRange(): Range | null {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
  return selection.getRangeAt(0).cloneRange();
}

function sameRange(a: Range, b: Range | null): boolean {
  return b !== null
    && a.compareBoundaryPoints(Range.START_TO_START, b) === 0
    && a.compareBoundaryPoints(Range.END_TO_END, b) === 0;
}
