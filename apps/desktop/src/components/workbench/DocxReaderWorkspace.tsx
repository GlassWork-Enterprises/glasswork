import { useBeforeWindowMove } from './windowMove';
import { TableInsertMenu } from './TableInsertMenu';
import { saveDocxCopy } from '@/lib/services/glassDocxService';
import { DocumentConversionRecoveryNotice } from './DocumentConversionRecoveryNotice';
import { useDocumentRecovery } from '@/hooks/useDocumentRecovery';
import { DocumentRecoveryNotice } from '@/components/common/DocumentRecoveryNotice';
import {
  AlertTriangle,
  ArrowDownToLine,
  ArrowUpToLine,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Columns2,
  ExternalLink,
  FileSearch,
  Save,
  Info,
  Loader2,
  Maximize2,
  MessageSquarePlus,
  MessageSquare,
  PanelBottom,
  PanelBottomClose,
  PanelTop,
  PanelTopClose,
  PencilLine,
  Pilcrow,
  ListChecks,
  Minus,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  RefreshCw,
  Search,
  Table2,
  X,
} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from 'react';
import { flushSync } from 'react-dom';
import type { DocxAnchor } from '@/lib/artifactAnchors';
import { useEarlierVersionRecovery, type FindEarlierVersion } from '@/hooks/useEarlierVersionRecovery';
import { Button } from '@/components/ui/button';
import { DocumentTableCaptureMenu } from './DocumentTableCaptureMenu';
import { DocumentConversionControl } from './DocumentConversionControl';
import { documentConversionService } from '@/lib/services/documentConversionService';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { WorkbenchRibbon, WorkbenchRibbonGroup, WorkbenchRibbonButton, WorkbenchRibbonToggle } from './WorkbenchRibbon';
import { DocxParagraphEditor } from './DocxParagraphEditor';
import { DocxReviewPanel } from './DocxReviewPanel';
import { MissingFileRecovery } from './MissingFileRecovery';
import { Textarea } from '@/components/ui/textarea';
import {
  editTableTransaction,
  formatParagraphsTransaction,
  formatTextRangeTransaction,
  headerFooterOptionsTransaction,
  headerFooterTransaction,
  hyperlinkTransaction,
  noteTransaction,
  breakTransaction,
  fieldTransaction,
  pageSetupTransaction,
  textRangeTransaction,
  replyCommentTransaction,
  setCommentResolvedTransaction,
  resolveChangeTransaction,
  deleteCommentTransaction,
  reviewTransaction,
  tableTransaction,
  replaceAllTransaction,
  noteSharedTexts,
  rereadAnchors,
  searchHitsAreStale,
  type DocxReviewAction,
  type DocxTextRange,
} from '@/lib/glassDocxTransactions';
import {
  parseReviewRefusal,
  trackedChangeAuthors,
  type DocxReviewRefusal,
} from '@/lib/glassDocxReview';
import {
  GlassDocxViewerSession,
  docxCaretFont,
  type DocxHistoryDirection,
  type DocxRenderedPage,
  type DocxSelectionRange,
  type DocxSelectionTarget,
} from '@/lib/glassDocxViewer';
import {
  DocxBreakControls, DocxChangeNavigator, DocxChangePictureControl, DocxCloseHeaderFooterButton, DocxFontControls, DocxHistoryControls, DocxImageControl, DocxLayoutControls,
  DocxFieldControl, DocxLinkControl, DocxMarkupMenu, DocxMergeControls, DocxNoteControl, DocxPageNumberControl, DocxParagraphControls, DocxParagraphLayoutControl, DocxPictureFormatControl, DocxReplaceControl, DocxStyleGallery, DocxTableControls,
  type DocxMarkupMode, type DocxReplaceRequest, type DocxParagraphLayoutState, type DocxRunFaceState, type DocxRunFormatKey, type DocxRunFormatState,
} from './DocxRibbonControls';
import { DocxLiveEditSession, type DocxLiveEditStatus } from '@/lib/docxLiveEdit';
import { showReceiptWarnings } from '@/lib/docxReceiptWarnings';
import type {
  DocxAppliedWireRecord,
  DocxApplyResult,
  DocxEditReceipt,
  DocxFileStatusKind,
  DocxBreakKind,
  DocxFieldSpec,
  DocxFormat,
  DocxHeaderFooterKind,
  DocxImagePlacement,
  DocxLimitationCode,
  DocxListKind,
  DocxParagraph,
  DocxParagraphFormat,
  DocxPartKind,
  DocxRun,
  DocxRunFormat,
  DocxSearchHit,
  DocxTableAction,
  DocxTransaction,
  GlassDocxOpenResponse,
  WireDocxRevision,
} from '@/lib/ipc/glassDocx';
import {
  pagedSurfaceScale,
  type PagedViewMode,
  type PagedZoomMode,
} from '@glasswork/paged-surface';
import { changePictureBlocker, pictureAgain, pictureBlocker, pictureFormatTransaction, picturesIn, type DocxPictureFormat } from '@/lib/docxPicture';
import { headerFooterSlotOf, pageHeaderFooterSlot, type DocxPageFacts } from '@/lib/docxPageSlot';
import { glassDocxService } from '@/lib/services/glassDocxService';
import { recordToPaint, type PendingLatency } from '@/lib/latency';
import { openInBrowser } from '@/lib/shell';
import { dismissToast, showError, showSuccess, showWarning } from '@/lib/toast';
import { cn } from '@/lib/utils';

const VIEWPORT_PADDING = 56;
/** How far past the pages sidebar's edges a row keeps its page copy: one
 *  sidebar height each way, so scrolling meets rows that are already drawn. */
const THUMBNAIL_KEEP_MARGIN = '100% 0px';
/** A rendered paragraph the viewer tied to a document paragraph. */
const STAMPED_PARAGRAPH = 'p[data-docx-ordinal]';
/** Numbers the toasts typing raises; see `typingNotices`. */
let typingNoticeCount = 0;
/** WordprocessingML's deepest list level (`w:ilvl` 8, Word's level 9). */
const DEEPEST_LIST_LEVEL = 8;

/** Insertions the core cannot yet record as tracked changes: it refuses each
 *  by name when asked to track. While Track changes is on, their controls say
 *  so instead of offering an edit that would be refused. The builders still
 *  pass `trackChanges` as asked, so the core stays the one refusal. Remove an
 *  entry when the core learns to track it. */
const UNTRACKED_INSERTIONS = {
  tableLayout: 'Column, merge and split edits', sectionBreak: 'Section breaks',
} as const;

/** The parts drawn as page text, which the ribbon edits as Word's does:
 *  the body, the headers and the footers. Notes and comments are not. */
const PAGE_TEXT_PARTS: ReadonlySet<DocxPartKind> = new Set(['main_document', 'header', 'footer']);

/** A page whose body paragraphs name no section, in a document of several. */
const UNMAPPED_PAGE = 'This page\u2019s section could not be identified. Click in this page\u2019s body text, then use Insert > Header or Footer.';

/** Word tracks a link on existing text as an inserted field holding that
 *  text, so rejecting it deletes the text; the core refuses to write it. */
const TRACKED_LINK_BLOCKER = 'A tracked link would take its text with it when rejected; turn off Track changes to add one';

function untrackedBlocker(trackChanges: boolean, insertion: keyof typeof UNTRACKED_INSERTIONS, verb: 'add' | 'make' = 'add'): string | null {
  return trackChanges
    ? `${UNTRACKED_INSERTIONS[insertion]} are not recorded as tracked changes yet; turn off Track changes to ${verb} one`
    : null;
}

/** A reader edit the host verified and wrote to a `_vNN` sibling. The
 *  transaction is the one that RAN (author and date stamped), so the
 *  session ledger records what happened, not what was sent — and it is the
 *  wire (snake_case) object, because the ledger row must replay through
 *  the core, which refuses camelCase keys by name. */
export interface DocxAppliedDocument extends DocxAppliedWireRecord {
  path: string;
  format: DocxFormat;
  summary: string;
  /** False when the editor that produced this save no longer owns the view. */
  activate?: boolean;
}

/** An undo or redo the host wrote into the working version: an earlier (or
 *  later) save's bytes, exactly, so there is no transaction to record. The
 *  ledger row names the revisions it moved between. `toRevision` is one an
 *  earlier row saved or started from, except another program's save the
 *  reader reloaded, which no row produced: the row gives only its hash. */
export interface DocxRestoredDocument {
  path: string;
  format: DocxFormat;
  direction: DocxHistoryDirection;
  summary: string;
  fromRevision: WireDocxRevision;
  toRevision: WireDocxRevision;
}

/** The host refuses a path that is not a file with this exact message
 *  (`docx_path` in commands/glass_docx.rs). A file that is gone is not a
 *  rendering failure, and the two dead ends have different ways out. */
function missingFilePath(message: string): string | null {
  const match = /DOCX\/DOCM file does not exist:\s*(.+)$/.exec(message.trim());
  return match ? match[1].trim() : null;
}

/** Transient view state owned by the Workbench session, independent of file versions. */
export interface DocxViewState {
  wordOpen?: { path: string; hash: string };
  scrollTop?: number;
  scrollLeft?: number;
  page?: number;
  sidebarOpen?: boolean;
  viewMode?: PagedViewMode;
  zoomMode?: PagedZoomMode;
  customScale?: number;
}

export function DocxReaderWorkspace({
  path,
  projectId,
  documentRef,
  citationAnchor,
  onDocumentSaved,
  onDocumentRestored,
  onFindEarlierVersion,
  documentActions,
  viewState,
}: {
  path: string;
  viewState?: DocxViewState;
  documentActions?: ReactNode;
  projectId: string | null;
  documentRef: RefObject<HTMLDivElement | null>;
  citationAnchor?: DocxAnchor | null;
  onDocumentSaved?: (saved: DocxAppliedDocument) => void | Promise<void>;
  /** An undo or redo landed in the working version; record it. */
  onDocumentRestored?: (restored: DocxRestoredDocument) => void | Promise<void>;
  /** Asked only when this document's file is missing (see `FindEarlierVersion`). */
  onFindEarlierVersion: FindEarlierVersion;
}) {
  // `descriptor` is the document as the core reads it NOW and drives every
  // control. `rendered` is the descriptor and bytes the pages were laid out
  // from: typing moves the first on every save and the second only when the
  // pages are genuinely re-rendered, so a save never disturbs the caret.
  const [descriptor, setDescriptor] = useState<GlassDocxOpenResponse | null>(null);
  const [rendered, setRendered] = useState<{
    descriptor: GlassDocxOpenResponse;
    source: Uint8Array;
    /** Set for a re-render of the document already on the page: the live
     *  session's activity count when it was asked for. */
    staleAfter: number | null;
    /** The save this shows changed the main document alone, so the pages
     *  may only need its paragraphs drawn again. */
    patchable?: boolean;
  } | null>(null);
  // Two render hosts. A re-render is laid out in the hidden one and swapped
  // in whole, so the page never blanks and is never replaced mid-keystroke.
  const [activeHost, setActiveHost] = useState<0 | 1>(0);
  const [viewer, setViewer] = useState<GlassDocxViewerSession | null>(null);
  const [trackChanges, setTrackChanges] = useState(false);
  const saveAction = useRef<(action: 'save' | 'saveAs') => void>(() => undefined);
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey || event.key.toLowerCase() !== 's' || event.defaultPrevented) return;
      if (!viewportRef.current?.getClientRects().length || document.querySelector('[role="dialog"]')) return;
      event.preventDefault();
      if (!event.repeat) saveAction.current(event.shiftKey ? 'saveAs' : 'save');
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
  const [notice, setNotice] = useState<string | { title: string; detail: string }>('');
  const noticeTitle = typeof notice === 'string' ? notice : notice.title;
  const noticeDetail = typeof notice === 'string' ? '' : notice.detail;
  const [cellMenu, setCellMenu] = useState<{ x: number; y: number; ordinal: number } | null>(null);
  const [saveStatus, setSaveStatus] = useState<DocxLiveEditStatus>('idle');
  const [typingFailure, setTypingFailure] = useState<string | null>(null);
  const { copy: recoveryCopy, durable: recoveryDurable, retain: retainRecovery, discard: discardRecovery, checkpoint: checkpointRecovery, saved: savedRecovery } = useDocumentRecovery(descriptor?.path ?? path);
  const [rerendering, setRerendering] = useState(false);
  const [ribbonPopover, setRibbonPopover] = useState<'link' | 'image' | 'changeImage' | 'pictureFormat' | 'footnote' | 'endnote' | 'paragraph' | 'replace' | 'field' | null>(null);
  // Word's header and footer editing: which one the caret is in (its part,
  // null until one is created) and the page the user is editing it on,
  // which names its section. It follows the caret (see the selection
  // effect) and stays on while the caret is nowhere, so a ribbon command
  // does not end it.
  const [headerFooter, setHeaderFooter] = useState<HeaderFooterTarget | null>(null);
  // A header or footer to put the caret in once the pages an edit saved
  // are up: the one it created, or the one a page shows after an option.
  const [pendingHeaderFooter, setPendingHeaderFooter] = useState<{ kind: DocxHeaderFooterKind; pageNumber: number } | null>(null);
  // Word shows the Header & Footer tab once, on entering a header or
  // footer; a tab chosen while editing one stays chosen. Cleared wherever
  // editing ends, not by an effect after it: a save's effects can end it
  // (the caret put back in the body) and enter it again (the caret put in
  // the header the save created) in one commit, and that is entering.
  const headerFooterTabShown = useRef(false);
  const [activeComment, setActiveComment] = useState(-1);
  const [markup, setMarkup] = useState<DocxMarkupMode>('all');
  const [activeChange, setActiveChange] = useState(-1);
  // The body paragraphs the selection touches (one for a caret), and where
  // the caret is inside its paragraph: what ribbon commands act on.
  const [caretParagraphs, setCaretParagraphs] = useState<{ part: string; paragraphId: string; ordinal: number }[]>([]);
  const [caretRange, setCaretRange] = useState<DocxSelectionRange | null>(null);
  const [caretFont, setCaretFont] = useState<ReturnType<typeof docxCaretFont>>(null);
  /** Layout's "Apply to" when the document has several sections. */
  const [pageSetupApplyTo, setPageSetupApplyTo] = useState<'document' | 'section'>('document');
  // The body paragraph of a picture the caret is on, when that paragraph
  // shows only the picture: the pages cannot stamp a paragraph with no text.
  const [caretPictureOrdinal, setCaretPictureOrdinal] = useState<number | null>(null);
  const [pages, setPages] = useState<DocxRenderedPage[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [sidebarOpen, setSidebarOpen] = useState(viewState?.sidebarOpen ?? true);
  const [ribbonTab, setRibbonTab] = useState<'file' | 'home' | 'insert' | 'layout' | 'review' | 'view' | 'headerFooter'>('home');
  const [reviewPanel, setReviewPanel] = useState<'comments' | 'changes' | null>(null);
  const [paragraphEditor, setParagraphEditor] = useState<{ mode: 'edit' | 'insert'; paragraph: DocxParagraph | null; range?: DocxTextRange } | null>(null);
  const [viewMode, setViewMode] = useState<PagedViewMode>(viewState?.viewMode ?? 'continuous');
  const [zoomMode, setZoomMode] = useState<PagedZoomMode>(viewState?.zoomMode ?? 'fit_width');
  const [customScale, setCustomScale] = useState(viewState?.customScale ?? 1);
  const [viewportSize, setViewportSize] = useState({ width: 900, height: 700 });
  const [currentPage, setCurrentPage] = useState(viewState?.page ?? 1);
  const [pageDraft, setPageDraft] = useState('1');
  const [query, setQuery] = useState('');
  const [searching, setSearching] = useState(false);
  const [searchHits, setSearchHits] = useState<DocxSearchHit[]>([]);
  const [activeSearchIndex, setActiveSearchIndex] = useState(-1);
  // After Replace on a search result: search the saved revision again and
  // show the next result after that paragraph.
  const [replaceNext, setReplaceNext] = useState<{ path: string; revision: string; afterOrdinal: number } | null>(null);
  const [externalStatus, setExternalStatus] = useState<DocxFileStatusKind>('unchanged');
  const [selectionTarget, setSelectionTarget] = useState<DocxSelectionTarget>({ status: 'none' });
  const [commentOpen, setCommentOpen] = useState(false);
  const [commentDraft, setCommentDraft] = useState('');
  const [tableOpen, setTableOpen] = useState(false);
  const [tableDraft, setTableDraft] = useState('');
  const [tableHeader, setTableHeader] = useState(true);
  const [tableAfter, setTableAfter] = useState<DocxAnchor | null>(null);
  const [applying, setApplying] = useState(false);
  const [exportingPdf, setExportingPdf] = useState(false);
  // An undo or redo of a save, from its key until it is recorded.
  const [historyBusy, setHistoryBusy] = useState<DocxHistoryDirection | null>(null);
  // A review the core PLANNED and rejected: nothing was written and the
  // source is untouched, so this is a state of the document, not a failed
  // call — it belongs in the surface with its next step, not in a toast
  // that disappears.
  const [reviewRefusal, setReviewRefusal] = useState<{
    action: DocxReviewAction;
    detail: DocxReviewRefusal;
    scope: DocxAnchor | null;
  } | null>(null);
  // The paragraph an edit left behind, highlighted once the reader has
  // reopened THAT file — the old viewer must not resolve it.
  const [pendingReveal, setPendingReveal] = useState<{ path: string; revision: string; anchor: DocxAnchor } | null>(null);
  const viewportRef = useRef<HTMLDivElement>(null);
  const thumbnailsRef = useRef<HTMLDivElement>(null);
  const hostRefs = [useRef<HTMLDivElement>(null), useRef<HTMLDivElement>(null)];
  const activeHostRef = useRef<0 | 1>(0);
  activeHostRef.current = activeHost;
  const currentPath = useRef(path);
  currentPath.current = path;
  const descriptorRef = useRef<GlassDocxOpenResponse | null>(null);
  descriptorRef.current = descriptor;
  // Paragraph texts a part has held twice in any revision shown here: an
  // anchor read beside a twin is never restamped (see `rereadAnchors`).
  const sharedTexts = useRef(new Set<string>());
  useEffect(() => {
    if (descriptor) noteSharedTexts(sharedTexts.current, descriptor.paragraphs);
  }, [descriptor]);
  const trackChangesRef = useRef(trackChanges);
  trackChangesRef.current = trackChanges;
  // An edit, undo or redo of this reader's is writing the file or its pages
  // are being laid out: the file can hold what the pages do not show yet.
  const writingRef = useRef(false);
  writingRef.current = applying || rerendering;
  const onDocumentSavedRef = useRef(onDocumentSaved);
  onDocumentSavedRef.current = onDocumentSaved;
  // Assigned where the undo is defined; the live session asks through it.
  const stepHistoryRef = useRef<(direction: DocxHistoryDirection, before: number | null) => void>(() => undefined);
  const liveEdit = useRef<DocxLiveEditSession | null>(null);
  useBeforeWindowMove(async () => {
    if (typingFailure || (liveEdit.current && !(await liveEdit.current.flush()))) {
      throw new Error('Resolve the document save error before moving the tab.');
    }
    if (writingRef.current || historyBusy || unrecordedSave.current) {
      throw new Error('Finish saving the document before moving the tab.');
    }
  });
  const wordRevision = useRef(viewState?.wordOpen);
  // A path this reader already holds because its own edit forked it: the
  // host's switch to it must not reload the pages out from under the caret.
  const adoptedPath = useRef<string | null>(null);
  // Bumped to abandon a re-render that is still reading the file.
  const rerenderToken = useRef(0);
  const lastNonce = useRef(0);
  // Where the caret or selection goes once the re-rendered pages are up.
  const pendingSelection = useRef<DocxSelectionRange | null>(null);
  const lastBlockedAt = useRef(0);
  const activeApply = useRef<symbol | null>(null);
  const unrecordedSave = useRef<{
    key: string;
    result: Awaited<ReturnType<typeof glassDocxService.apply>>;
  } | null>(null);
  // What typing says (the fork, a save's warnings) stays up until the next
  // click or until the reader leaves the document: sonner removes a
  // timed-out toast's node, and Chrome ends its typing group on ANY node
  // removal, so a timeout would split what the browser's undo takes back.
  // A click already ends that group (a new caret, or a command).
  const typingNotices = useRef<string[]>([]);
  // The open or the ribbon edit whose pages are not up yet: recorded once
  // they are, and dropped when they will not be the ones it asked for.
  const pendingLatency = useRef<PendingLatency | null>(null);

  // An ordinary load: a different document, or an explicit Reload/Retry.
  useEffect(() => {
    const explicit = lastNonce.current !== reloadNonce;
    lastNonce.current = reloadNonce;
    // The host catching up with a version this reader forked itself: the
    // pages for it are already up (or being re-rendered).
    if (!explicit && adoptedPath.current === path) return;
    adoptedPath.current = null;
    typingNotices.current.splice(0).forEach(dismissToast);
    rerenderToken.current += 1;
    let cancelled = false;
    setDescriptor(null);
    setRendered(null);
    setViewer(null);
    setNotice('');
    setCellMenu(null);
    setPages([]);
    setSaveStatus('idle');
    setTypingFailure(null);
    setRerendering(false);
    pendingSelection.current = null;
    setCommentOpen(false);
    setTableOpen(false);
    setRibbonPopover(null);
    headerFooterTabShown.current = false;
    setHeaderFooter(null);
    setPendingHeaderFooter(null);
    setParagraphEditor(null);
    setReviewRefusal(null);
    setActiveChange(-1);
    setLoadError(null);
    setExternalStatus('unchanged');
    // Paragraph ids are content-derived; search hits from the previous
    // file (or revision) point nowhere in this one.
    setQuery('');
    setSearchHits([]);
    setActiveSearchIndex(-1);
    setApplying(false);
    activeApply.current = null;
    unrecordedSave.current = null;
    const opening: PendingLatency = { interaction: 'open', started: performance.now(), stages: {} };
    pendingLatency.current = opening;
    void glassDocxService.open(path)
      .then(async (opened) => {
        const bytes = await glassDocxService.readSource(opened);
        if (cancelled) return;
        opening.stages.readMs = performance.now() - opening.started;
        setDescriptor(opened);
        setRendered({ descriptor: opened, source: bytes, staleAfter: null });
      })
      .catch((error) => {
        if (pendingLatency.current === opening) pendingLatency.current = null;
        if (!cancelled) setLoadError(error instanceof Error ? error.message : String(error));
      });
    // Only the load is cancelled here. An edit in flight is NOT: the host
    // switching to the version that edit forked re-runs this effect, and the
    // edit must still get to say it has finished.
    return () => {
      cancelled = true;
    };
  }, [path, reloadNonce]);

  /** Re-render the document that is up from `target` — the file as saved —
   *  keeping the reader's state. The pages are laid out off-screen and only
   *  swapped in when that is safe; their descriptor is adopted with them,
   *  because a save landing meanwhile would make this one stale. A
   *  `patchable` save is first tried on the pages that are up. */
  const rerenderFrom = useCallback((target: string, staleAfter: number, patchable = false) => {
    const token = rerenderToken.current + 1;
    rerenderToken.current = token;
    void glassDocxService.open(target)
      .then(async (opened) => {
        const bytes = await glassDocxService.readSource(opened);
        if (rerenderToken.current === token) setRendered({ descriptor: opened, source: bytes, staleAfter, patchable });
      })
      .catch((error) => {
        if (rerenderToken.current !== token) return;
        pendingLatency.current = null;
        setRerendering(false);
        // The user acted on the page since this was asked for, so its pages
        // would be thrown away anyway — and the file may have moved on under
        // this read by a save of their own. Ask again after the next save.
        const live = liveEdit.current;
        if (live && live.activity() !== staleAfter) {
          live.deferRerender();
          return;
        }
        showError(error instanceof Error ? error : new Error(String(error)), 'The saved document could not be shown');
      });
  }, []);

  // The file this reader was asked to open is not on disk. Ask the host
  // whether an earlier version of the same document is.
  const missingPath = loadError ? missingFilePath(loadError) : null;
  const recovery = useEarlierVersionRecovery(missingPath, onFindEarlierVersion);

  // The session holding the visible host. A re-render is laid out in the
  // hidden host and swapped in whole — and thrown away if the user typed
  // while it was being laid out, because those keystrokes are on the OLD page.
  const hostSession = useRef<GlassDocxViewerSession | null>(null);
  const renderQueue = useRef<Promise<void>>(Promise.resolve());
  /** The pages now show the open or the edit being timed. */
  const recordShown = (session: GlassDocxViewerSession) => {
    const shown = pendingLatency.current;
    if (!shown) return;
    pendingLatency.current = null;
    shown.stages.renderMs = session.renderEvidence().renderMillis;
    recordToPaint('docx', shown);
  };
  useEffect(() => {
    if (!rendered) return;
    let cancelled = false;
    renderQueue.current = renderQueue.current.then(async () => {
      if (cancelled) return;
      const target: 0 | 1 = hostSession.current ? (activeHostRef.current === 0 ? 1 : 0) : activeHostRef.current;
      const host = hostRefs[target].current;
      if (!host) return;
      const stale = () => {
        const live = liveEdit.current;
        return cancelled || (rendered.staleAfter !== null && live !== null && live.activity() !== rendered.staleAfter);
      };
      try {
        // A ribbon edit to a few plain paragraphs redraws those alone, in
        // the pages that are up; the session refuses whatever it doubts, and
        // a full render answers for a refusal or a failure alike.
        const current = hostSession.current;
        let held: TopPageAnchor | null = null;
        if (current && rendered.patchable && await current.patchParagraphs(rendered.source, rendered.descriptor, () => {
          if (stale()) return false;
          held = topPageAnchor(viewportRef.current, hostRefs[activeHostRef.current].current);
          return true;
        }).catch(() => false)) {
          const shownHost = hostRefs[activeHostRef.current].current;
          const described = current.describePages();
          const placed = pendingSelection.current !== null;
          // In one task, as the swap below: the page takes a key again only
          // with the caret back in it.
          flushSync(() => {
            setRerendering(false);
            setDescriptor(rendered.descriptor);
            setPages(described);
          });
          // A selection across paragraphs is still there, but switching
          // typing off let go of the focus its keys need.
          if (!placed && document.activeElement === document.body && shownHost?.contains(window.getSelection()?.anchorNode ?? null)) shownHost.focus({ preventScroll: true });
          restoreTopPageAnchor(viewportRef.current, shownHost, held);
          recordShown(current);
          return;
        }
        const session = await GlassDocxViewerSession.render(host, rendered.source, rendered.descriptor, {
          openExternalUrl: openInBrowser,
        });
        const live = liveEdit.current;
        if (stale()) {
          session.dispose();
          if (!cancelled) {
            // The user typed since: these are no longer one wait.
            pendingLatency.current = null;
            live?.deferRerender();
            setRerendering(false);
          }
          return;
        }
        // Where the user is NOW, not where they were when this was asked for.
        // A caret in a header or footer copy held while another page's was
        // typed in counts: the new pages let it be typed in again.
        if (rendered.staleAfter !== null) pendingSelection.current = live?.selectionToRestore() ?? pendingSelection.current;
        // Measured while the old pages still hold the viewport open: a
        // layout read once they are let go of scrolls it back to the top.
        const described = session.describePages();
        const anchor = topPageAnchor(viewportRef.current, hostRefs[activeHostRef.current].current);
        hostSession.current?.dispose();
        hostSession.current = session;
        activeHostRef.current = target;
        // Letting go of the old pages takes the focus with them. Until the
        // new ones are editable and hold the caret, a key reaches no page,
        // and a key pressed during this layout arrives just then: so the
        // swap, the live session and the caret land in this one task.
        flushSync(() => {
          setRerendering(false);
          setActiveHost(target);
          setDescriptor(rendered.descriptor);
          setViewer(session);
          setPages(described);
        });
        restoreTopPageAnchor(viewportRef.current, host, anchor);
        recordShown(session);
      } catch (error) {
        pendingLatency.current = null;
        if (!cancelled) setLoadError(error instanceof Error ? error.message : String(error));
      }
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- host refs are stable
  }, [rendered]);


  useEffect(() => {
    const element = viewportRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      setViewportSize({
        width: entry.contentRect.width,
        height: entry.contentRect.height,
      });
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [descriptor]);

  const scale = useMemo(() => {
    const page = pages[currentPage - 1] ?? pages[0];
    if (!page) return 1;
    return pagedSurfaceScale({
      page: { widthPoints: page.width, heightPoints: page.height },
      rotationDegrees: 0,
      mode: zoomMode,
      customScale,
      viewport: viewportSize,
      horizontalPadding: VIEWPORT_PADDING,
      verticalPadding: VIEWPORT_PADDING,
    });
  }, [currentPage, customScale, pages, viewportSize, zoomMode]);

  useLayoutEffect(() => {
    viewer?.setScale(scale);
  }, [scale, viewer]);

  useEffect(() => {
    viewer?.setViewMode(viewMode, currentPage);
  }, [currentPage, viewMode, viewer]);

  useEffect(() => {
    setPageDraft(String(currentPage));
  }, [currentPage]);

  const viewRestored = useRef(false);
  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    if (!viewer || !viewport || !viewState || viewRestored.current) return;
    // Restore after fit-to-width has measured the mounted viewport.
    const frame = requestAnimationFrame(() => {
      viewport.scrollTop = viewState.scrollTop ?? 0;
      viewport.scrollLeft = viewState.scrollLeft ?? 0;
      viewRestored.current = true;
    });
    return () => cancelAnimationFrame(frame);
  }, [viewer, scale, viewState]);

  useEffect(() => {
    if (viewState) Object.assign(viewState, { page: currentPage, sidebarOpen, viewMode, zoomMode, customScale });
  }, [currentPage, sidebarOpen, viewMode, zoomMode, customScale, viewState]);

  useEffect(() => {
    const viewport = viewportRef.current;
    if (!viewport || !viewer || viewMode !== 'continuous') return;
    let frame = 0;
    const update = () => {
      window.cancelAnimationFrame(frame);
      frame = window.requestAnimationFrame(() => {
        setCurrentPage(viewer.currentPage(viewport));
      });
    };
    viewport.addEventListener('scroll', update, { passive: true });
    return () => {
      viewport.removeEventListener('scroll', update);
      window.cancelAnimationFrame(frame);
    };
  }, [viewMode, viewer]);

  const navigateToPage = useCallback((pageNumber: number) => {
    if (!pages.length) return;
    const next = Math.max(1, Math.min(pages.length, Math.round(pageNumber)));
    setCurrentPage(next);
    viewer?.setViewMode(viewMode, next);
    if (viewMode === 'continuous') {
      window.requestAnimationFrame(() => viewer?.navigateToPage(next));
    }
  }, [pages.length, viewMode, viewer]);

  const revealAnchor = useCallback(async (anchor: DocxAnchor) => {
    if (!descriptor || !viewer) return;
    const resolved = await glassDocxService.resolveAnchor(descriptor.path, anchor);
    const viewAnchor = viewer.highlight(resolved.anchor);
    if (!viewAnchor) {
      throw new Error(`The DOCX citation resolved to ${resolved.label}, but its rendered paragraph is not visible.`);
    }
    navigateToPage(viewAnchor.pageNumber);
    window.requestAnimationFrame(() => {
      viewAnchor.element.scrollIntoView({ block: 'center' });
    });
  }, [descriptor, navigateToPage, viewer]);

  useEffect(() => {
    if (!citationAnchor || !viewer) {
      viewer?.highlight(null);
      return;
    }
    void revealAnchor(citationAnchor).catch((error) => {
      showError(error instanceof Error ? error.message : String(error));
    });
  }, [citationAnchor, revealAnchor, viewer]);

  useEffect(() => {
    if (!viewer || !descriptor || !pendingReveal || pendingReveal.path !== descriptor.path) return;
    // A save into the open version keeps the path, so the path alone no
    // longer says these pages are the ones the edit produced.
    if (viewer.renderEvidence().descriptorRevision.contentHash !== pendingReveal.revision) return;
    setPendingReveal(null);
    void revealAnchor(pendingReveal.anchor).catch(() => undefined);
  }, [descriptor, pendingReveal, revealAnchor, viewer]);

  // Click into the page and type. The pages are edited optimistically and
  // the live session makes them true: the first change forks a version, and
  // the document is saved into it about every two seconds after that.
  // Not while a ribbon edit is applying or its pages are coming in: the
  // page would not yet show what the document says, so a keystroke could
  // land on the wrong paragraph. It is dropped instead, for a moment.
  const canType = Boolean(descriptor?.capabilities.edits) && externalStatus === 'unchanged' && !applying && !rerendering && !typingFailure;
  useEffect(() => {
    const opened = descriptorRef.current;
    if (!viewer || !opened || !canType) return;
    // Typing saves every two seconds; a warning such as a broken signature
    // is said once for the session, not once per save.
    const shownWarnings = new Set<string>();
    const held = () => {
      typingNoticeCount += 1;
      const id = `glass-docx-typing-notice-${typingNoticeCount}`;
      typingNotices.current.push(id);
      return { id, duration: Infinity };
    };
    // Keep a per-session copy while the page exists: a refusal may arrive
    // after the reader unmounts or switches documents.
    let draftText = '';
    const checkpointOwner = crypto.randomUUID();
    const checkpointPaths = new Map<string, string>();
    // The paragraphs changed on these pages since typing was turned on: the
    // text a recovery copy holds. Every key writes that copy, so it is never
    // read from the whole document.
    const changed = new Set<HTMLElement>();
    const noteChanges = (records: MutationRecord[]) => {
      for (const record of records) {
        const within = (record.target instanceof Element ? record.target : record.target.parentElement)?.closest<HTMLElement>(STAMPED_PARAGRAPH);
        if (within) changed.add(within);
        // The paragraph Enter makes arrives whole, holding text typed before it.
        record.addedNodes.forEach((node) => {
          if (node instanceof HTMLElement && node.matches(STAMPED_PARAGRAPH)) changed.add(node);
        });
      }
    };
    const changes = new MutationObserver(noteChanges);
    const session = new DocxLiveEditSession(opened, {
      apply: (current, transaction) => glassDocxService.apply(current, transaction, 'working_version'),
      open: (target) => glassDocxService.open(target),
      trackChanges: () => trackChangesRef.current,
      onSaved: async ({ result, descriptor: saved, summary }) => {
        if (!result.outputPath) return;
        const activate = liveEdit.current === session;
        if (activate) {
          if (!result.savedInPlace) {
            adoptedPath.current = result.outputPath;
            setNotice('Autosaving a copy · original unchanged');
          }
          descriptorRef.current = saved;
          setDescriptor(saved);
        }
        showReceiptWarnings(result.receipt, shownWarnings, held);
        await onDocumentSavedRef.current?.({ path: result.outputPath, format: saved.format, summary, activate, ...result.wire });
        if (!activate) showSuccess(`Saved ${basename(result.outputPath)}`, 'The saved version is in Versions. Your current editing view was kept.');
      },
      onStatus: (status) => {
        if ((status === 'pending' || status === 'saving') && liveEdit.current === session) {
          noteChanges(changes.takeRecords());
          const renderedText = [...changed].filter((paragraph) => paragraph.isConnected)
            .sort((left, right) => (left.compareDocumentPosition(right) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1))
            .map((paragraph) => paragraph.textContent ?? '').join('\n');
          if (renderedText) {
            draftText = renderedText;
            const target = session.current().path;
            const revision = checkpointRecovery(target, renderedText, checkpointOwner);
            if (revision) checkpointPaths.set(target, revision);
          }
        }
        if (status === 'saved' || status === 'idle') {
          for (const [target, revision] of checkpointPaths) savedRecovery(target, revision, checkpointOwner);
          checkpointPaths.clear();
        }
        setSaveStatus(status);
      },
      onAdopted: () => undefined,
      onRerenderNeeded: () => rerenderFrom(session.current().path, session.activity()),
      onFailure: (message) => {
        // Never replace optimistic typing with the saved file on refusal.
        // This copy is deliberately text only: no stale operations are replayed.
        const text = draftText;
        retainRecovery(session.current().path, text, message);
        setTypingFailure(message);
      },
      onHistory: (direction, _origin, before) => stepHistoryRef.current(direction, before),
      onBlocked: (reason) => {
        // One keystroke can be refused many times a second; say it once.
        const now = Date.now();
        if (now - lastBlockedAt.current < 4000) return;
        lastBlockedAt.current = now;
        showWarning('Not editable here', reason);
      },
    }, (paragraphs) => viewer.adoptParagraphs(paragraphs));
    const editing = viewer.enableEditing(session);
    session.attach(editing);
    liveEdit.current = session;
    if (pendingSelection.current) {
      const target = pendingSelection.current;
      pendingSelection.current = null;
      // At once, in the swap's task: a frame later it would move a caret the
      // user placed meanwhile. A paragraph an undo took back is not there:
      // the caret goes to the end of the one before it, so the next key
      // still lands in the page.
      if (!editing.placeSelection(target)) editing.placeCaret({ ordinal: target.ordinal - 1, offset: Number.MAX_SAFE_INTEGER, page: target.page });
    }
    // From here on: turning typing on writes to the pages itself.
    const typedPages = hostRefs[activeHostRef.current].current;
    if (typedPages) changes.observe(typedPages, { subtree: true, childList: true, characterData: true });
    return () => {
      // Whatever is typed is captured now, before the page stops being
      // editable; the save itself finishes in the background.
      void session.finishInBackground().finally(() => session.dispose());
      // After that capture, whose status still reads what changed.
      changes.disconnect();
      if (liveEdit.current === session) liveEdit.current = null;
      viewer.disableEditing();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- host refs are stable
  }, [canType, checkpointRecovery, retainRecovery, rerenderFrom, savedRecovery, viewer]);

  // Declared AFTER the live-edit effect on purpose: cleanups run in order,
  // and what was typed has to be captured from the host before it is cleared.
  useEffect(() => () => {
    hostSession.current?.dispose();
    hostSession.current = null;
  }, []);
  useEffect(() => {
    const notices = typingNotices.current;
    const dismiss = () => notices.splice(0).forEach(dismissToast);
    window.addEventListener('pointerdown', dismiss, true);
    return () => {
      window.removeEventListener('pointerdown', dismiss, true);
      dismiss();
    };
  }, []);

  // Ctrl/Cmd+B, I, U on the page, and Escape out of a header or footer.
  // The handlers are assigned further down, where what they act on is known.
  const formatShortcut = useRef<(key: DocxRunFormatKey) => void>(() => undefined);
  const closeHeaderFooterRef = useRef<() => boolean>(() => false);
  const enterHeaderFooterRef = useRef<(kind: DocxHeaderFooterKind, page: HTMLElement, create: boolean, tab: 'show' | 'once') => void>(() => undefined);
  useEffect(() => {
    const viewport = viewportRef.current;
    if (!viewport || !viewer) return;
    const keys: Record<string, DocxRunFormatKey> = { b: 'bold', i: 'italic', u: 'underline' };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
        if (closeHeaderFooterRef.current()) event.preventDefault();
        return;
      }
      const key = keys[event.key.toLowerCase()];
      if (!key || !(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return;
      event.preventDefault();
      formatShortcut.current(key);
    };
    viewport.addEventListener('keydown', onKeyDown);
    return () => viewport.removeEventListener('keydown', onKeyDown);
  }, [viewer]);

  // The selection is read on change and frozen while the comment popover
  // is open: focusing its textarea collapses the document selection, and
  // the target must survive that.
  useEffect(() => {
    if (!viewer) {
      setSelectionTarget({ status: 'none' });
      return;
    }
    if (commentOpen || tableOpen || paragraphEditor || ribbonPopover) return;
    const pictureOrdinals = (descriptor?.imagePlacements ?? [])
      .filter((placement) => placement.partKind === 'main_document' && !placement.parentParagraphId)
      .map((placement) => placement.paragraphOrdinal);
    const partKinds = new Map((descriptor?.paragraphs ?? []).map((paragraph) => [paragraph.anchor.part, paragraph.partKind]));
    // The pages may have been laid out again: read the caret's page afresh.
    let pageRead = false;
    const update = () => {
      const selection = window.getSelection();
      const named = viewer.paragraphsInSelection(selection);
      setSelectionTarget(viewer.selectionTarget(selection));
      setCaretParagraphs(named);
      // Header and footer editing follows the caret, as Word's does once
      // the margin is double-clicked: on while the selection is in a header
      // or footer, off once it is in body text. A selection naming no
      // paragraph (a click on the ribbon or in the search box) leaves it.
      if (named.length) {
        const anchor = selection?.anchorNode;
        const element = anchor instanceof Element ? anchor : anchor?.parentElement;
        const region = element?.closest('header, footer');
        const page = element?.closest<HTMLElement>('.glass-docx-page');
        if (region && page && named.every((target) => ['header', 'footer'].includes(partKinds.get(target.part) ?? ''))) {
          const kind: DocxHeaderFooterKind = region.tagName === 'HEADER' ? 'header' : 'footer';
          const fresh = !pageRead;
          pageRead = true;
          setHeaderFooter((previous) => headerFooterAt(previous, kind, named[0].part, page, fresh));
        } else {
          headerFooterTabShown.current = false;
          setHeaderFooter(null);
          setRibbonTab((tab) => (tab === 'headerFooter' ? 'home' : tab));
        }
      }
      setCaretPictureOrdinal(viewer.pictureParagraphAt(selection, pictureOrdinals));
      setCaretRange(liveEdit.current?.selection() ?? null);
      const host = viewportRef.current?.querySelector<HTMLElement>('.glass-docx-render-root:not(.glass-docx-staging)');
      setCaretFont(host ? docxCaretFont(host, selection) : null);
    };
    update();
    document.addEventListener('selectionchange', update);
    return () => document.removeEventListener('selectionchange', update);
    // `descriptor`: a save re-stamps paragraph identities on the page, and
    // the target has to name the paragraph as it is called now.
  }, [commentOpen, descriptor, tableOpen, paragraphEditor, ribbonPopover, viewer]);

  // Once the pages an edit saved are up and typing is on again (after the
  // live session has put the caret back), the header or footer it was for.
  useEffect(() => {
    if (!pendingHeaderFooter || !viewer || !canType) return;
    const page = hostRefs[activeHostRef.current].current
      ?.querySelector<HTMLElement>(`.glass-docx-page[data-page-number="${pendingHeaderFooter.pageNumber}"]`);
    setPendingHeaderFooter(null);
    if (page) enterHeaderFooterRef.current(pendingHeaderFooter.kind, page, false, 'once');
    // eslint-disable-next-line react-hooks/exhaustive-deps -- host refs are stable
  }, [canType, pendingHeaderFooter, viewer]);

  useEffect(() => {
    if (!descriptor) return;
    let cancelled = false;
    const check = () => {
      void glassDocxService.fileStatus(descriptor)
        .then((result) => {
          // This reader's own save moves the file on; an answer about the
          // revision it held before that save says nothing about now, and
          // neither does one given while a save of its own is on its way.
          if (!cancelled && descriptorRef.current === descriptor && !writingRef.current && !liveEdit.current?.saving()) {
            setExternalStatus(result.status);
          }
        })
        .catch(() => undefined);
    };
    window.addEventListener('focus', check);
    const timer = window.setInterval(check, 15_000);
    return () => {
      cancelled = true;
      window.removeEventListener('focus', check);
      window.clearInterval(timer);
    };
  }, [descriptor]);

  const runSearch = useCallback(async () => {
    if (!descriptor || !viewer || !query.trim() || searching) return;
    setSearching(true);
    try {
      const hits = await glassDocxService.search({
        path: descriptor.path,
        query: query.trim(),
      });
      setSearchHits(hits);
      setActiveSearchIndex(hits.length ? 0 : -1);
      if (hits[0]) await revealAnchor(hits[0].anchor);
      else viewer.highlight(null);
    } catch (error) {
      showError(error instanceof Error ? error.message : String(error));
    } finally {
      setSearching(false);
    }
  }, [descriptor, query, revealAnchor, searching, viewer]);

  // Results outlive the revision they were read from when a save lands
  // without a reload (typing, a ribbon edit). They point at text that may
  // have moved, and the core refuses a Replace scoped to one; clear them
  // as a reload does, so the next search reads the saved document.
  useEffect(() => {
    if (!descriptor || !searchHitsAreStale(searchHits, descriptor.revision)) return;
    setSearchHits([]);
    setActiveSearchIndex(-1);
    viewer?.highlight(null);
  }, [descriptor, searchHits, viewer]);

  const selectSearchHit = useCallback((index: number) => {
    if (!searchHits.length) return;
    const normalized = (index + searchHits.length) % searchHits.length;
    setActiveSearchIndex(normalized);
    void revealAnchor(searchHits[normalized].anchor).catch((error) => {
      showError(error instanceof Error ? error.message : String(error));
    });
  }, [revealAnchor, searchHits]);

  useEffect(() => {
    // Wait for the saved revision's pages, and for the reveal of the edit
    // itself, so the next result is what stays on screen.
    if (!replaceNext || !descriptor || !viewer || pendingReveal) return;
    const saved = descriptor.path !== replaceNext.path || descriptor.revision.contentHash !== replaceNext.revision;
    if (!saved || !query.trim()) return;
    const after = replaceNext.afterOrdinal;
    setReplaceNext(null);
    void glassDocxService.search({ path: descriptor.path, query: query.trim() })
      .then(async (hits) => {
        const next = hits.findIndex((hit) => hit.paragraphOrdinal > after);
        const index = hits.length ? (next === -1 ? 0 : next) : -1;
        setSearchHits(hits);
        setActiveSearchIndex(index);
        if (index >= 0) await revealAnchor(hits[index].anchor);
        else viewer.highlight(null);
      })
      .catch((error) => showError(error instanceof Error ? error.message : String(error)));
  }, [descriptor, pendingReveal, query, replaceNext, revealAnchor, viewer]);

  const setExplicitScale = (next: number) => {
    setZoomMode('custom');
    setCustomScale(Math.max(0.25, Math.min(4, next)));
  };

  const targetParagraph = useMemo(() => {
    if (!descriptor || selectionTarget.status !== 'ready') return null;
    return descriptor.paragraphs.find((paragraph) =>
      paragraph.anchor.part === selectionTarget.part
      && paragraph.anchor.paragraphId === selectionTarget.paragraphId
    ) ?? null;
  }, [descriptor, selectionTarget]);

  /** Every ribbon and dialog edit: save what is typed, run ONE host edit
   *  against the newest revision, record the version, bring its pages in.
   *  `edit` is what is being done, for the retry key of a save whose
   *  version could not be recorded. */
  const applyEdit = useCallback(async (
    run: (base: GlassDocxOpenResponse) => Promise<DocxApplyResult>,
    edit: unknown,
    /** What was done, or how to say it from the receipt (Replace All's count). */
    describe: string | ((receipt: DocxEditReceipt) => string),
    /** Set for accept/reject, so a planned refusal can be told apart from
     *  a failure and shown as one. */
    review?: DocxReviewAction,
    reviewScope: DocxAnchor | null = null,
  ): Promise<boolean> => {
    if (!descriptor || activeApply.current) return false;
    const started = performance.now();
    const requestId = Symbol('docx-apply');
    activeApply.current = requestId;
    let writtenPath: string | null = null;
    setReviewRefusal(null);
    const live = liveEdit.current;
    // A caret in a paragraph the page cannot type in (a footer holding a
    // page number) comes back at that paragraph's start, on its page.
    const caretOn = viewer?.paragraphsInSelection(window.getSelection()) ?? [];
    const restore = live?.selectionToRestore()
      ?? (caretOn.length === 1 ? { ordinal: caretOn[0].ordinal, start: 0, end: 0, page: pageNumberOf(window.getSelection()?.anchorNode) } : null);
    // Held, not switched off: applying switches typing off, which lets go of
    // the pages, and a save still in flight could no longer be adopted.
    live?.hold('Wait for the edit to finish.');
    // Typing not yet saved goes first, as its own transactions. If that
    // moved the document on, this edit was composed against the revision
    // before it: the core will say so, and the user retries on what they see.
    if (live && !(await live.flush())) {
      activeApply.current = null;
      return false;
    }
    // Flushing can swap the rendered pages and replace their live session.
    // The descriptor adopted by onSaved is authoritative; the captured
    // session may now belong to the previous source/version. Never pair
    // a new change identity with that old session's base revision.
    if (activeApply.current !== requestId) return false;
    setApplying(true);
    const base = descriptorRef.current ?? live?.current() ?? descriptor;
    const sourcePath = base.path;
    const key = JSON.stringify({ path: sourcePath, revision: base.revision, edit });
    try {
      const applyStarted = performance.now();
      const result = unrecordedSave.current?.key === key
        ? unrecordedSave.current.result
        : await run(base);
      const applyMs = performance.now() - applyStarted;
      const { receipt } = result;
      if (!result.outputPath) {
        showError(
          new Error(
            `Nothing was written. ${receipt.verification.checksFailed.join('; ') || 'The reopened document did not show the expected result.'}`
          ),
          'DOCX edit not verified'
        );
        return false;
      }
      writtenPath = result.outputPath;
      if (activeApply.current === requestId) unrecordedSave.current = { key, result };
      // Before the host hears of it: its switch to a version this reader
      // forked must not reload the pages out from under the user.
      if (!result.savedInPlace) adoptedPath.current = result.outputPath;
      const revealed = receipt.steps.find((step) => step.anchor)?.anchor;
      const summary = typeof describe === 'string' ? describe : describe(receipt);
      await onDocumentSaved?.({
        path: result.outputPath,
        format: descriptor.format,
        summary,
        ...result.wire,
      });
      if (unrecordedSave.current?.key === key) unrecordedSave.current = null;
      if (currentPath.current === sourcePath || currentPath.current === result.outputPath) {
        setPendingReveal(revealed ? { path: result.outputPath, revision: receipt.outputRevision.contentHash, anchor: revealed } : null);
      }
      // Bring the saved pages in behind the ones that are up, and put the
      // selection back where it was: bold, then italic, is two clicks.
      pendingSelection.current = restore;
      setRerendering(true);
      pendingLatency.current = { interaction: 'edit', started, stages: { applyMs } };
      rerenderFrom(result.outputPath, 0, changedOnlyMainDocument(receipt));
      setNotice({
        title: `Saved ${basename(result.outputPath)}`,
        detail: `${summary} as ${result.transaction.author ?? 'unknown author'} · verification passed`,
      });
      showReceiptWarnings(receipt);
      if (!receipt.preservation.untouchedPartsByteIdentical) {
        showWarning(
          'Untouched parts are not byte-identical',
          receipt.preservation.mismatchedParts.join(', ')
        );
      }
      return currentPath.current === sourcePath || currentPath.current === result.outputPath;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const refusal = writtenPath || !review ? null : parseReviewRefusal(message);
      if (refusal && review) {
        setReviewRefusal({ action: review, detail: refusal, scope: reviewScope });
      } else {
        showError(
          writtenPath
            ? new Error(`Saved ${writtenPath}, but the version could not be recorded: ${message}. Retry the same edit to record this saved version.`)
            : error instanceof Error ? error : new Error(message),
          writtenPath ? 'DOCX version could not be recorded' : 'DOCX edit refused'
        );
      }
      // A stale-revision refusal means the file moved on; the status poll
      // is what puts the Reload banner up.
      void glassDocxService.fileStatus(descriptor)
        .then((status) => {
          if (currentPath.current === sourcePath) setExternalStatus(status.status);
        })
        .catch(() => undefined);
      return false;
    } finally {
      if (activeApply.current === requestId) {
        activeApply.current = null;
        setApplying(false);
      }
    }
  }, [descriptor, onDocumentSaved, rerenderFrom, viewer]);

  const applyTransaction = useCallback((
    transaction: DocxTransaction,
    summary: string | ((receipt: DocxEditReceipt) => string),
    review?: DocxReviewAction,
    reviewScope: DocxAnchor | null = null,
  ) => applyEdit(
    // Composed against the revision the user saw. If typing saved since,
    // the revision moved: anchors of paragraphs the typing left alone are
    // re-read from the saved document; one naming a paragraph the typing
    // changed keeps its old revision and is refused by the core.
    (base) => glassDocxService.apply(base, { ...rereadAnchors(transaction, base, sharedTexts.current), baseRevision: { byteSize: base.revision.byteSize, contentHash: base.revision.contentHash } }, 'working_version'),
    transaction, summary, review, reviewScope,
  ), [applyEdit]);

  /** Undo or redo a save in the working version: save what was typed
   *  before the key, write the earlier (or later) save's bytes back, lay
   *  the pages out again from the file and record it. The step is taken at
   *  the key: from then until the new pages are up, the page takes no input
   *  and Undo and Redo are off, so nothing typed or pressed after the key
   *  reaches the file before the step does, or is taken back in its place.
   *  `before` skips back past the save the pages were drawn from. */
  const stepHistory = useCallback(async (direction: DocxHistoryDirection, before: number | null) => {
    if (!descriptor) return;
    const nothing = direction === 'undo' ? 'Nothing was undone' : 'Nothing was redone';
    // The page has already kept the key from the browser (a structural undo
    // is never the browser's), so say why nothing happened.
    if (activeApply.current) {
      showWarning(nothing, 'Wait for the previous edit to finish, then try again.');
      return;
    }
    const requestId = Symbol('docx-history');
    activeApply.current = requestId;
    setHistoryBusy(direction);
    const live = liveEdit.current;
    const restore = live?.selectionToRestore() ?? null;
    // Held, not switched off: switching typing off lets go of the pages, and
    // a save still in flight could no longer be adopted.
    live?.hold(`Wait for the ${direction} to finish.`);
    try {
      if (live && !(await live.flush())) return;
      setApplying(true);
      const base = live?.current() ?? descriptor;
      let result: Awaited<ReturnType<typeof glassDocxService.undo>>;
      try {
        result = direction === 'undo' ? await glassDocxService.undo(base, before) : await glassDocxService.redo(base);
      } catch (error) {
        // Nothing changed, so no new pages come: the page takes typing again.
        live?.release();
        showWarning(nothing, error instanceof Error ? error.message : String(error));
        return;
      }
      // The file changed under the pages: they are laid out again from it
      // whatever the ledger says.
      pendingSelection.current = restore;
      setRerendering(true);
      rerenderFrom(result.outputPath, 0);
      const summary = direction === 'undo' ? 'Undid the last change' : 'Redid a change';
      try {
        await onDocumentRestored?.({
          path: result.outputPath, format: base.format, direction, summary,
          fromRevision: result.wire.from_revision, toRevision: result.wire.to_revision,
        });
      } catch (error) {
        showError(new Error(`${summary} in ${basename(result.outputPath)}, but it could not be recorded: ${error instanceof Error ? error.message : String(error)}`), 'DOCX history not recorded');
      }
    } finally {
      if (activeApply.current === requestId) {
        activeApply.current = null;
        setApplying(false);
      }
      setHistoryBusy(null);
    }
  }, [descriptor, onDocumentRestored, rerenderFrom]);
  stepHistoryRef.current = (direction, before) => void stepHistory(direction, before);

  /** Replace in the search result on show (scoped to its paragraph), or
   *  everywhere in the body: one core operation either way, whose receipt
   *  counts what it replaced and names what it skipped. */
  const submitReplace = useCallback(async (request: DocxReplaceRequest, where: 'result' | 'all') => {
    const hit = where === 'result' ? searchHits[activeSearchIndex] : null;
    if (!descriptor || (where === 'result' && !hit)) return false;
    const saved = await applyTransaction(
      replaceAllTransaction({ revision: descriptor.revision, ...request, scope: hit?.anchor ?? null, trackChanges }),
      (receipt) => {
        const counts = receipt.steps[0]?.replacements;
        const replaced = counts ? `Replaced ${counts.replaced} of "${request.find}"` : `Replaced "${request.find}"`;
        return counts?.skipped ? `${replaced}; skipped ${counts.skipped}` : replaced;
      },
    );
    if (saved) {
      // Paragraph ids are content-derived: these results point at text
      // that is no longer there.
      setSearchHits([]);
      setActiveSearchIndex(-1);
      if (hit) setReplaceNext({ path: descriptor.path, revision: descriptor.revision.contentHash, afterOrdinal: hit.paragraphOrdinal });
    }
    return saved;
  }, [activeSearchIndex, applyTransaction, descriptor, searchHits, trackChanges]);

  /** Every review the reader runs — whole document or one author — goes
   *  through the same builder and the same core operation. */
  const runReview = useCallback((action: DocxReviewAction, byAuthor: string | null, scope: DocxAnchor | null = null) => {
    if (!descriptor) return;
    const verb = action === 'accept_changes' ? 'Accepted' : 'Rejected';
    void applyTransaction(
      reviewTransaction({ revision: descriptor.revision, action, byAuthor, scope }),
      scope ? `${verb} paragraph changes` : byAuthor ? `${verb} tracked changes by ${byAuthor}` : `${verb} all tracked changes`,
      action,
      scope,
    );
  }, [applyTransaction, descriptor]);

  const refusedAuthors = useMemo(() => {
    const names = new Set<string>();
    for (const change of reviewRefusal?.detail.changes ?? []) {
      if (change.author) names.add(change.author);
    }
    return names;
  }, [reviewRefusal]);

  // Whose changes a narrower review could still resolve: the authors the
  // read model carries, minus the ones the core just refused.
  const resolvableAuthors = useMemo(
    () => (descriptor ? trackedChangeAuthors(descriptor.paragraphs) : [])
      .filter((entry) => !refusedAuthors.has(entry.author)),
    [descriptor, refusedAuthors]
  );

  const submitComment = useCallback(async () => {
    const text = commentDraft.trim();
    if (!descriptor || !targetParagraph || !text || applying || selectionTarget.status !== 'ready' || !selectionTarget.range) return;
    const saved = await applyTransaction(
      textRangeTransaction({ revision: descriptor.revision, anchor: targetParagraph.anchor, range: selectionTarget.range, text, comment: true }),
      'Added a comment'
    );
    if (saved) {
      setCommentOpen(false);
      setCommentDraft('');
    }
  }, [applying, applyTransaction, commentDraft, descriptor, targetParagraph, selectionTarget]);

  const capabilities = descriptor?.capabilities;
  const submitTable = async () => {
    if (!descriptor || applying) return;
    try {
      const transaction = tableTransaction({ revision: descriptor.revision, after: tableAfter, text: tableDraft, headerRow: tableHeader, trackChanges });
      if (await applyTransaction(transaction, 'Inserted a table')) {
        setTableOpen(false);
        setTableDraft('');
      }
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Table could not be inserted');
    }
  };
  const editBlocker = !capabilities?.edits
    ? 'This document cannot be edited'
    : externalStatus !== 'unchanged'
      ? 'Reload the document before editing it'
      : historyBusy
        ? historyBusy === 'undo' ? 'Undoing the last change' : 'Redoing a change'
        : exportingPdf
          ? 'Exporting PDF'
        : applying
          ? 'Applying the previous edit'
          : null;
  const save = async (action: 'save' | 'saveAs' | 'word') => {
    if (externalStatus !== 'unchanged' || applying || historyBusy || rerendering || exportingPdf || typingFailure) {
      showWarning(typingFailure ? 'Resolve the typing error before continuing' : editBlocker ?? 'Wait for the document to finish loading');
      return;
    }
    const live = liveEdit.current;
    try {
      if (live && !(await live.flush())) throw new Error('Resolve the typing error before continuing.');
      const current = live?.current() ?? descriptorRef.current;
      if (!current || live !== liveEdit.current) return;
      if (action === 'saveAs') {
        const copy = await saveDocxCopy(current, action);
        if (copy) setNotice(`Saved copy to ${copy} · editing ${basename(current.path)}`);
      } else if (action === 'word') {
        // Word focuses an existing window for a path it already has open.
        const previous = wordRevision.current;
        const snapshot = previous?.path === current.path && previous.hash !== current.revision.contentHash
          ? await saveDocxCopy(current, action) : null;
        if (snapshot) setNotice(`Opening a Word copy · ${basename(snapshot)}`);
        else {
          wordRevision.current = { path: current.path, hash: current.revision.contentHash };
          if (viewState) viewState.wordOpen = wordRevision.current;
        }
        await openExternal(snapshot ?? current.path, 'preferred');
      } else {
        const status = await glassDocxService.fileStatus(current);
        if (status.status !== 'unchanged') throw new Error('The document changed on disk. Reload before saving.');
        setNotice(`Saved ${basename(current.path)} · ${new Date().toLocaleTimeString()}`);
      }
    } catch (error) { showError(error, 'Could not save the document'); }
  };
  saveAction.current = save;
  const historyControls = <DocxHistoryControls blocker={editBlocker ?? (canType ? null : 'Laying out the saved document')}
    onStep={(direction) => liveEdit.current?.historyStep(direction)} />;
  const commentBlocker = editBlocker ?? (
    !capabilities?.comments
      ? 'This document does not accept comments'
      : !viewer
        ? 'The document is still laying out'
        : selectionTarget.status === 'none'
          ? 'Select text in a paragraph to comment on it'
          : selectionTarget.status === 'outside'
            ? 'Select text inside the document pages'
            : selectionTarget.status === 'spans_paragraphs'
              ? 'Select text within one paragraph'
              : selectionTarget.rangeBlocker
                ? selectionTarget.rangeBlocker
              : !targetParagraph
                ? 'The selected paragraph is not in the document model'
                : targetParagraph.partKind !== 'main_document'
                  ? 'Comments attach to body paragraphs only'
                  : null
  );
  const reviewBlocker = editBlocker ?? (
    !capabilities?.review || !capabilities.trackedChanges
      ? 'This document does not support accepting or rejecting changes'
      : null
  );

  if (loadError) {
    // A file that is gone and a document that would not render are different
    // dead ends: one is escaped by opening another version, the other by
    // opening this file elsewhere. Offering the wrong way out is worse than
    // offering none.
    if (missingPath) {
      return (
        <ReaderStatusFrame documentActions={documentActions} testId="glass-docx-reader-error">
          <MissingFileRecovery
            path={missingPath}
            recovery={recovery}
            onRetry={() => setReloadNonce((value) => value + 1)}
            testIdPrefix="glass-docx"
          />
        </ReaderStatusFrame>
      );
    }
    return (
      <ReaderStatusFrame documentActions={documentActions} testId="glass-docx-reader-error">
        <div className="max-w-lg rounded-lg border border-status-red/35 bg-card p-5 text-sm">
          <div className="font-semibold text-foreground">GlassWork could not open this document</div>
          <div className="mt-2 text-foreground-secondary">{loadError}</div>
          <div className="mt-4 flex gap-2">
            <Button variant="outline" onClick={() => setReloadNonce((value) => value + 1)}>
              <RefreshCw className="mr-2 h-4 w-4" /> Retry
            </Button>
            <Button onClick={() => void openExternal(path, 'default')}>
              <ExternalLink className="mr-2 h-4 w-4" /> Open in default app
            </Button>
          </div>
        </div>
      </ReaderStatusFrame>
    );
  }

  if (!descriptor || !rendered) {
    return (
      <ReaderStatusFrame documentActions={documentActions} testId="glass-docx-reader-loading">
        <Loader2 className="mr-2 h-4 w-4 animate-spin" /> Opening retained DOCX package…
      </ReaderStatusFrame>
    );
  }

  const pageControls = (<>
        <ReaderIconButton label="Previous page" disabled={currentPage <= 1} onClick={() => navigateToPage(currentPage - 1)}>
          <ChevronLeft className="h-4 w-4" />
        </ReaderIconButton>
        <div className="flex h-8 items-center rounded border border-border bg-background px-1.5 text-xs">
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
          <span className="text-muted-foreground">/ {pages.length || '…'}</span>
        </div>
        <ReaderIconButton label="Next page" disabled={currentPage >= pages.length} onClick={() => navigateToPage(currentPage + 1)}>
          <ChevronRight className="h-4 w-4" />
        </ReaderIconButton>
  </>);

  const viewControls = (<>
        <ReaderIconButton
          label={sidebarOpen ? 'Hide page navigation' : 'Show page navigation'}
          onClick={() => setSidebarOpen((value) => !value)}
        >
          {sidebarOpen ? <PanelLeftClose className="h-4 w-4" /> : <PanelLeftOpen className="h-4 w-4" />}
        </ReaderIconButton>
        <div className="mx-1 h-5 w-px bg-border" />
        <ReaderIconButton label="Zoom out" disabled={!viewer} onClick={() => setExplicitScale(scale - 0.1)}>
          <Minus className="h-4 w-4" />
        </ReaderIconButton>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button className="inline-flex h-8 min-w-16 items-center justify-center gap-1 rounded px-2 text-xs text-foreground hover:bg-background-hover">
              {Math.round(scale * 100)}% <ChevronDown className="h-3 w-3" />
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
        <ReaderIconButton label="Zoom in" disabled={!viewer} onClick={() => setExplicitScale(scale + 0.1)}>
          <Plus className="h-4 w-4" />
        </ReaderIconButton>
        <ReaderIconButton label="Fit width" active={zoomMode === 'fit_width'} onClick={() => setZoomMode('fit_width')}>
          <Columns2 className="h-4 w-4" />
        </ReaderIconButton>
        <ReaderIconButton label="Fit page" active={zoomMode === 'fit_page'} onClick={() => setZoomMode('fit_page')}>
          <Maximize2 className="h-4 w-4" />
        </ReaderIconButton>
        <div className="mx-1 h-5 w-px bg-border" />
        <ReaderIconButton
          label={viewMode === 'continuous' ? 'Use single-page view' : 'Use continuous view'}
          active={viewMode === 'single_page'}
          onClick={() => setViewMode((value) => value === 'continuous' ? 'single_page' : 'continuous')}
        >
          <FileSearch className="h-4 w-4" />
        </ReaderIconButton>
  </>);

  const containsNestedParagraphs = Boolean(targetParagraph && descriptor.paragraphs.some((paragraph) => paragraph.anchor.part === targetParagraph.anchor.part && paragraph.parentParagraphId === targetParagraph.anchor.paragraphId));
  const structuralBlocker = editBlocker ?? (targetParagraph?.parentParagraphId || containsNestedParagraphs ? 'Insertion beside text-box content is not supported' : null);
  const tableControl = (<>
        <Popover open={tableOpen} onOpenChange={setTableOpen}>
          <PopoverTrigger asChild>
            <button
              type="button"
              aria-label="Insert table"
              title={structuralBlocker ?? 'Insert table'}
              data-testid="glass-docx-insert-table"
              disabled={Boolean(structuralBlocker)}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                setTableAfter(targetParagraph?.partKind === 'main_document' && !targetParagraph.inTable ? targetParagraph.anchor : null);
                setTableOpen(true);
              }}
              className="flex h-11 shrink-0 flex-col items-center justify-center gap-0.5 rounded-md px-2 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed disabled:opacity-40"
            ><Table2 className="h-4 w-4" /><span>Table</span></button>
          </PopoverTrigger>
          <PopoverContent align="start" className="w-96 p-3">
            <div className="text-xs font-semibold">Insert table</div>
            <p className="mt-1 text-xs text-muted-foreground">{tableAfter ? 'After the selected paragraph.' : 'At the end of the document.'} Paste cells copied from a spreadsheet.</p>
            <Textarea
              aria-label="Table cells"
              autoFocus
              value={tableDraft}
              disabled={applying}
              onChange={(event) => setTableDraft(event.target.value)}
              placeholder={'Metric\tValue\nRevenue\t125'}
              className="mt-2 min-h-28 font-mono text-xs"
            />
            <label className="mt-2 flex items-center gap-2 text-xs">
              <input type="checkbox" checked={tableHeader} disabled={applying} onChange={(event) => setTableHeader(event.target.checked)} />
              Repeat first row as header
            </label>
            <div className="mt-3 flex justify-end gap-2">
              <Button variant="ghost" size="sm" disabled={applying} onClick={() => setTableOpen(false)}>Cancel</Button>
              <Button size="sm" disabled={Boolean(editBlocker) || !tableDraft.trim()} onClick={() => void submitTable()}>
                {applying && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}Insert table
              </Button>
            </div>
          </PopoverContent>
        </Popover>
  </>);

  const commentControl = (<>
        <Popover
          open={commentOpen}
          onOpenChange={(open) => {
            if (!open) setCommentOpen(false);
          }}
        >
          <PopoverTrigger asChild>
            <button
              type="button"
              data-testid="glass-docx-comment"
              aria-label="Comment on selected text"
              title={commentBlocker ?? 'Comment on selected text'}
              disabled={Boolean(commentBlocker)}
              // Taking focus would collapse the selection the comment is for.
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => setCommentOpen(true)}
              className="flex h-11 shrink-0 flex-col items-center justify-center gap-0.5 rounded-md px-2 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground focus-visible:ring-1 focus-visible:ring-primary disabled:cursor-not-allowed disabled:opacity-40"
            >
              <MessageSquarePlus className="h-4 w-4" /><span>Comment</span>
            </button>
          </PopoverTrigger>
          <PopoverContent align="start" className="w-80 p-3" data-testid="glass-docx-comment-popover">
            <div className="text-xs font-semibold text-foreground">Comment on selected text</div>
            {selectionTarget.status === 'ready' && (
              <blockquote
                className="mt-1 truncate border-l-2 border-border pl-2 text-[11px] text-muted-foreground"
                title={selectionTarget.selectedText}
              >
                {selectionTarget.selectedText.length > 120
                  ? `${selectionTarget.selectedText.slice(0, 120)}…`
                  : selectionTarget.selectedText}
              </blockquote>
            )}
            <Textarea
              aria-label="Comment text"
              autoFocus
              value={commentDraft}
              disabled={applying}
              placeholder="Comment"
              className="mt-2 min-h-[72px] text-xs"
              onChange={(event) => setCommentDraft(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
                  event.preventDefault();
                  void submitComment();
                }
              }}
            />
            <div className="mt-2 flex justify-end gap-2">
              <Button variant="ghost" size="sm" className="h-7 text-xs" disabled={applying} onClick={() => setCommentOpen(false)}>
                Cancel
              </Button>
              <Button
                size="sm"
                className="h-7 text-xs"
                disabled={!commentDraft.trim() || applying || Boolean(commentBlocker)}
                onClick={() => void submitComment()}
              >
                {applying && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
                Add comment
              </Button>
            </div>
          </PopoverContent>
        </Popover>
  </>);

  const searchControls = (<>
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
                viewer?.highlight(null);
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
              viewer?.highlight(null);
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
  </>);

  const externalControls = (<>
        <div className="ml-auto flex shrink-0 items-center gap-1">
            <Button variant="ghost" size="sm" className="h-8 gap-1.5 px-2 text-xs"
              title="Open in Microsoft Word, or your default app if Word is not installed"
              onClick={() => void save('word')}>
              <ExternalLink className="h-3.5 w-3.5" /> Open in Microsoft Word
            </Button>
        </div>
  </>);

  const paragraphBlocker = editBlocker ?? (!targetParagraph
    ? 'Select text in a paragraph to edit it'
    : targetParagraph.partKind !== 'main_document' ? 'Edit body paragraphs only' : containsNestedParagraphs ? 'Select text inside the text box to edit it' : null);
  const editControl = <WorkbenchRibbonButton icon={<PencilLine className="h-4 w-4" />} label="Edit paragraph"
    title={paragraphBlocker ?? 'Edit the selected paragraph'} disabled={Boolean(paragraphBlocker)}
    testId="glass-docx-edit-paragraph" onClick={() => setParagraphEditor({ mode: 'edit', paragraph: targetParagraph })} />;
  const selectionBlocker = paragraphBlocker ?? (selectionTarget.status === 'ready' ? selectionTarget.rangeBlocker : 'Select text within one paragraph');
  const selectionControl = <WorkbenchRibbonButton icon={<PencilLine className="h-4 w-4" />} label="Edit selection"
    title={selectionBlocker ?? 'Edit only the selected text'} disabled={Boolean(selectionBlocker)}
    testId="glass-docx-edit-selection" onClick={() => {
      if (selectionTarget.status === 'ready' && selectionTarget.range) setParagraphEditor({ mode: 'edit', paragraph: targetParagraph, range: selectionTarget.range });
    }} />;
  const insertControl = <WorkbenchRibbonButton icon={<Pilcrow className="h-4 w-4" />} label="Paragraph"
    title={structuralBlocker ?? 'Insert paragraph'} disabled={Boolean(structuralBlocker)} testId="glass-docx-insert-paragraph"
    onClick={() => setParagraphEditor({ mode: 'insert', paragraph: targetParagraph?.partKind === 'main_document' && !targetParagraph.inTable ? targetParagraph : null })} />;
  const reviewControls = (<>
    <WorkbenchRibbonButton icon={<MessageSquare className="h-4 w-4" />} label="Comments" pressed={reviewPanel === 'comments'}
      onClick={() => setReviewPanel((panel) => panel === 'comments' ? null : 'comments')} testId="glass-docx-show-comments" />
    <WorkbenchRibbonButton icon={<ListChecks className="h-4 w-4" />} label="Changes" pressed={reviewPanel === 'changes'}
      onClick={() => setReviewPanel((panel) => panel === 'changes' ? null : 'changes')} testId="glass-docx-show-changes" />
  </>);
  // ---- Word-shaped ribbon commands ------------------------------------
  const paragraphAt = (ordinal: number) => {
    const direct = descriptor.paragraphs[ordinal];
    return direct?.ordinal === ordinal ? direct : descriptor.paragraphs.find((candidate) => candidate.ordinal === ordinal) ?? null;
  };
  const unsavedTyping = saveStatus === 'pending' || saveStatus === 'saving';

  /** The selection as the document reads it NOW: typing not yet saved is
   *  saved first, so a word typed a moment ago can be made bold. */
  const freshSelection = async () => {
    if (liveEdit.current && !(await liveEdit.current.flush())) return null;
    const target = viewer?.selectionTarget(window.getSelection()) ?? { status: 'none' as const };
    const current = liveEdit.current?.current() ?? descriptor;
    if (target.status !== 'ready' || !target.range) {
      showWarning('Select text within one paragraph', target.status === 'ready' ? target.rangeBlocker ?? undefined : undefined);
      return null;
    }
    const paragraph = current.paragraphs.find((candidate) =>
      candidate.anchor.part === target.part && candidate.anchor.paragraphId === target.paragraphId);
    return paragraph ? { paragraph, range: target.range, revision: current.revision } : null;
  };

  // A range that cannot be mapped YET because of unsaved typing is not a
  // reason to grey the button out: the command saves first, then maps it.
  const characterBlocker = editBlocker ?? (selectionTarget.status !== 'ready'
    ? 'Select text within one paragraph'
    : targetParagraph && !PAGE_TEXT_PARTS.has(targetParagraph.partKind) ? 'Format body, header or footer text only'
      : selectionTarget.rangeBlocker && !unsavedTyping ? selectionTarget.rangeBlocker : null);

  const selectedRuns = (() => {
    if (!targetParagraph || selectionTarget.status !== 'ready' || !selectionTarget.range) return [];
    const { start, end } = selectionTarget.range;
    let offset = 0;
    return targetParagraph.runs.filter((run) => {
      const from = offset;
      offset += Array.from(run.text).length;
      return run.text.length > 0 && from < end && offset > start;
    });
  })();
  const formatState: DocxRunFormatState = {
    bold: selectedRuns.length > 0 && selectedRuns.every((run) => run.bold),
    italic: selectedRuns.length > 0 && selectedRuns.every((run) => run.italic),
    underline: selectedRuns.length > 0 && selectedRuns.every((run) => run.underline),
    strike: selectedRuns.length > 0 && selectedRuns.every((run) => run.strike),
  };
  // Direct values only: a size the style gives reads as null, so the
  // ribbon shows blank rather than claim what it cannot read.
  const sharedRun = <T,>(read: (run: DocxRun) => T | null | undefined): T | null => {
    const values = new Set(selectedRuns.map((run) => read(run) ?? null));
    return values.size === 1 ? [...values][0] : null;
  };
  const faceState: DocxRunFaceState = {
    fontFamily: caretFont?.fontFamily ?? sharedRun((run) => run.fontFamily),
    fontSizeHalfPoints: caretFont?.fontSizeHalfPoints ?? sharedRun((run) => run.fontSizeHalfPoints),
    color: sharedRun((run) => run.color),
    highlight: sharedRun((run) => run.highlight),
    verticalAlign: sharedRun((run) => run.verticalAlign),
  };
  const applyRunFormat = async (format: DocxRunFormat, summary: string) => {
    if (characterBlocker) return;
    const fresh = await freshSelection();
    if (!fresh) return;
    await applyTransaction(
      formatTextRangeTransaction({ revision: fresh.revision, anchor: fresh.paragraph.anchor, range: fresh.range, format, trackChanges }),
      summary,
    );
  };
  const toggleFormat = async (key: DocxRunFormatKey) => {
    const wanted = !formatState[key];
    await applyRunFormat({ [key]: wanted }, `${wanted ? 'Applied' : 'Removed'} ${key === 'strike' ? 'strikethrough' : key}`);
  };
  formatShortcut.current = (key) => { void toggleFormat(key); };

  const formatTargets = caretParagraphs
    .map((target) => paragraphAt(target.ordinal))
    .filter((paragraph): paragraph is DocxParagraph => Boolean(paragraph) && PAGE_TEXT_PARTS.has(paragraph!.partKind));
  const paragraphFormatBlocker = editBlocker ?? (formatTargets.length ? null : 'Place the caret in a paragraph');
  const shared = <T,>(read: (paragraph: DocxParagraph) => T): T | null => {
    const values = new Set(formatTargets.map(read));
    return values.size === 1 ? [...values][0] : null;
  };
  const listKindOf = (paragraph: DocxParagraph): DocxListKind =>
    !paragraph.numberingId ? 'none' : paragraph.listLabel?.format === 'bullet' ? 'bullet' : 'numbered';
  // One format for every paragraph, or one per paragraph (an indent step
  // starts from each paragraph's own indent), chosen against the document as
  // it is once typing is saved; `targets` are the paragraphs in edit order.
  // Resolves to whether it saved.
  type PerParagraphFormat = (paragraph: DocxParagraph, paragraphs: DocxParagraph[], targets: DocxParagraph[]) => DocxParagraphFormat;
  const formatParagraphs = async (format: DocxParagraphFormat | PerParagraphFormat, summary: string) => {
    if (paragraphFormatBlocker) return false;
    // Save typing first: a paragraph typed in a moment ago is named by the
    // identity it has once that typing is saved.
    if (liveEdit.current && !(await liveEdit.current.flush())) return false;
    const current = liveEdit.current?.current() ?? descriptor;
    const selected = (viewer?.paragraphsInSelection(window.getSelection()) ?? [])
      .map((target) => current.paragraphs.find((candidate) => candidate.ordinal === target.ordinal))
      .filter((paragraph): paragraph is DocxParagraph => Boolean(paragraph) && PAGE_TEXT_PARTS.has(paragraph!.partKind));
    const targets = selected.length ? selected : formatTargets;
    const byAnchor = new Map(targets.map((paragraph) => [paragraph.anchor, paragraph]));
    return applyTransaction(formatParagraphsTransaction({
      revision: current.revision, anchors: targets.map((paragraph) => paragraph.anchor), trackChanges,
      format: typeof format === 'function' ? (anchor) => format(byAnchor.get(anchor)!, current.paragraphs, targets) : format,
    }), summary);
  };
  // Direct values only, as the font controls: a style's indent reads blank.
  const layoutState: DocxParagraphLayoutState = {
    leftTwips: shared((paragraph) => paragraph.layout?.indent?.leftTwips ?? null),
    rightTwips: shared((paragraph) => paragraph.layout?.indent?.rightTwips ?? null),
    firstLineTwips: shared((paragraph) => paragraph.layout?.indent?.firstLineTwips ?? null),
    beforeTwips: shared((paragraph) => paragraph.layout?.spacing?.beforeTwips ?? null),
    afterTwips: shared((paragraph) => paragraph.layout?.spacing?.afterTwips ?? null),
    keepWithNext: shared((paragraph) => paragraph.layout?.keepWithNext ?? null),
    keepLines: shared((paragraph) => paragraph.layout?.keepLines ?? null),
    pageBreakBefore: shared((paragraph) => paragraph.layout?.pageBreakBefore ?? null),
  };
  const lineSpacing = shared((paragraph) => {
    const line = paragraph.layout?.spacing?.line;
    return line?.kind === 'multiple' ? line.linesX100 : null;
  });
  // As Word's: Increase and Decrease Indent move a list item a level, and
  // step any other paragraph's own left indent by half an inch.
  const leftOf = (paragraph: DocxParagraph) => paragraph.layout?.indent?.leftTwips ?? 0;
  const levelOf = (paragraph: DocxParagraph) => (paragraph.numberingId ? paragraph.numberingLevel ?? 0 : null);
  const indentStep = 720;
  const stepIndent = (direction: 1 | -1) => void formatParagraphs((paragraph) => {
    const level = levelOf(paragraph);
    if (level !== null) return { listLevel: Math.min(DEEPEST_LIST_LEVEL, Math.max(0, level + direction)) };
    const left = leftOf(paragraph);
    // To the next or previous half inch, as Word's default tab stops.
    const next = direction === 1 ? Math.floor(left / indentStep) * indentStep + indentStep : Math.max(0, Math.ceil(left / indentStep) * indentStep - indentStep);
    return { indent: { leftTwips: next } };
  }, direction === 1 ? 'Increased the indent' : 'Decreased the indent');
  const increaseBlocker = formatTargets.some((paragraph) => levelOf(paragraph) === DEEPEST_LIST_LEVEL)
    ? 'A list item here is already at the deepest level (9)' : null;
  const decreaseBlocker = formatTargets.some((paragraph) => leftOf(paragraph) > 0 || (levelOf(paragraph) ?? 0) > 0)
    ? null : 'No paragraph here has a left indent of its own or a list level to decrease';
  // A list the ribbon starts defines all nine levels (the core does so when
  // it is given a level), so Tab and Increase Indent can nest it. A
  // paragraph that is, or sits directly above or below, an item of the same
  // kind joins that list at that item's level, exactly as before, whatever
  // levels the list defines. The core picks the list (`list_for`); this
  // reads the same neighbours only to know whether it joins, and a real-core
  // ribbon e2e locks the two together. The core reads each edit's neighbours
  // after the edits before it, so a target this transaction already listed
  // counts as the kind: a selection starts at most one list per run of
  // paragraphs, and the rest of the run joins it. Follow-up (recorded in the
  // S20 evidence): move this start-or-join choice into the core and retire
  // the copy.
  const listFormat = (list: DocxListKind): PerParagraphFormat => (paragraph, paragraphs, targets) => {
    if (list === 'none') return { list };
    const inPart = (candidate: DocxParagraph) => candidate.anchor.part === paragraph.anchor.part;
    const part = paragraphs.filter(inPart);
    const listed = new Set(targets.slice(0, targets.indexOf(paragraph)).filter(inPart).map((candidate) => candidate.ordinal));
    const kindOf = (candidate: DocxParagraph) => (listed.has(candidate.ordinal) ? list : listKindOf(candidate));
    const at = part.findIndex((candidate) => candidate.ordinal === paragraph.ordinal);
    const joins = at < 0 || [at - 1, at, at + 1].some((index) => part[index] && kindOf(part[index]) === list);
    return joins ? { list } : { list, listLevel: 0 };
  };

  const caretParagraph = caretRange ? paragraphAt(caretRange.ordinal) : null;
  const noteBlocker = editBlocker ?? (!caretRange || !caretParagraph
    ? 'Click where the note\u2019s reference mark should go'
    : caretParagraph.partKind !== 'main_document' ? 'Notes are referenced from body text only' : null);
  const submitNote = async (kind: 'footnote' | 'endnote', text: string) => {
    if (!caretRange || !caretParagraph) return false;
    try {
      return await applyTransaction(
        noteTransaction({ revision: descriptor.revision, kind, anchor: caretParagraph.anchor, offset: caretRange.end, text, trackChanges }),
        kind === 'footnote' ? 'Inserted a footnote' : 'Inserted an endnote',
      );
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Note could not be inserted');
      return false;
    }
  };
  const submitLink = async (url: string) => {
    if (selectionTarget.status !== 'ready' || !selectionTarget.range || !targetParagraph) return false;
    try {
      return await applyTransaction(
        hyperlinkTransaction({ revision: descriptor.revision, anchor: targetParagraph.anchor, range: selectionTarget.range, url, trackChanges }),
        'Added a link',
      );
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Link could not be added');
      return false;
    }
  };
  // A picture goes after the paragraph the caret is in, or above it with the
  // caret at the start of its text: in the body, a header or a footer, the
  // same rule. In a body table cell or text box, or with no caret, it goes
  // at the end of the document; while a header or footer is being edited it
  // never goes into the body. A caret in a paragraph the page cannot type in
  // (a footer holding a page number) still names it.
  const pictureParagraph = caretParagraph ?? (caretParagraphs.length === 1 ? paragraphAt(caretParagraphs[0].ordinal) : null);
  const pictureBeside = pictureParagraph && PAGE_TEXT_PARTS.has(pictureParagraph.partKind) && !pictureParagraph.inTable && !pictureParagraph.parentParagraphId
    ? pictureParagraph : null;
  const imagePlacement = pictureBeside ? {
    ordinal: pictureBeside.ordinal,
    before: caretParagraph === pictureBeside && caretRange?.start === 0 && caretRange.end === 0 && pictureBeside.text !== '',
    inHeaderFooter: pictureBeside.partKind !== 'main_document',
  } : null;
  const imageBlocker = editBlocker ?? (!headerFooter || imagePlacement ? null
    : pictureParagraph && pictureParagraph.partKind !== 'main_document' ? 'Pictures go beside a header or footer line, not in its table or text box'
      : 'Place the caret in the header or footer line the picture goes beside');
  const chooseImage = async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog');
      const chosen = await open({ multiple: false, filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg'] }] });
      return typeof chosen === 'string' ? chosen : null;
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'The file chooser could not be opened');
      return null;
    }
  };
  // The paragraph is named as the saved document names it when the picture
  // goes in: typing saved first moves a header paragraph's id on with its text.
  const submitImage = (image: { imagePath: string; altText: string }) => {
    const placement = imagePlacement;
    return applyEdit((base) => {
      const paragraph = placement && base.paragraphs.find((candidate) => candidate.ordinal === placement.ordinal);
      if (placement && !paragraph) throw new Error('The paragraph with the caret is no longer in the document; click in it again.');
      const anchor = paragraph ? paragraph.anchor : null;
      return glassDocxService.insertImage(base, { ...image, after: placement?.before ? null : anchor, before: placement?.before ? anchor : null, trackChanges }, 'working_version');
    }, { image, placement, trackChanges }, 'Inserted a picture');
  };
  // Picture commands act on the pictures of the paragraph the caret is on:
  // in a paragraph with text, the paragraph the pages name; alone in its
  // paragraph, the one the viewer places by position. Only the body's
  // pictures are on the page to click.
  const caretPictures = caretParagraphs.length === 1 ? picturesIn(descriptor.imagePlacements, caretParagraphs[0])
    : caretPictureOrdinal === null ? []
      : (descriptor.imagePlacements ?? []).filter((placement) => placement.partKind === 'main_document' && placement.paragraphOrdinal === caretPictureOrdinal);
  const caretPicture = caretPictures.length === 1 ? caretPictures[0] : null;
  const changePictureOff = editBlocker ?? changePictureBlocker(descriptor.imagePlacements, caretPictures);
  // Track changes does not record a picture's size, alt text or position
  // (Word does not either): the core writes them and its warning says so.
  const formatPictureOff = editBlocker ?? pictureBlocker(descriptor.imagePlacements, caretPictures, 'format');
  /** One edit to the caret's picture, addressed by its placement index in
   *  the revision it is applied to — typing saved first may have moved the
   *  document on, so the picture is named as the saved document names it,
   *  or the edit is refused rather than guessed. */
  const editPicture = (run: (base: GlassDocxOpenResponse, picture: DocxImagePlacement) => Promise<DocxApplyResult>, edit: unknown, summary: string) => {
    if (!caretPicture) return Promise.resolve(false);
    const picture = caretPicture;
    const target = { part: picture.anchor.part, paragraphId: picture.anchor.paragraphId, ordinal: picture.paragraphOrdinal };
    return applyEdit((base) => run(base, pictureAgain(base.imagePlacements, picture)), { edit, target, trackChanges }, summary);
  };
  const submitChangePicture = (image: { imagePath: string; altText: string }) => editPicture(
    (base, picture) => glassDocxService.replaceImage(base, { ...image, anchor: picture.anchor, placementIndex: picture.placementIndex, trackChanges }, 'working_version'),
    image, 'Changed a picture',
  );
  const submitPictureFormat = (format: DocxPictureFormat) => editPicture(
    (base, picture) => glassDocxService.apply(base, pictureFormatTransaction({ revision: base.revision, picture, format, trackChanges }), 'working_version'),
    format, 'Formatted a picture',
  );

  const changes = descriptor.trackedChanges ?? [];
  const stepChange = (delta: 1 | -1) => {
    if (!changes.length) return;
    const next = activeChange < 0 ? (delta === 1 ? 0 : changes.length - 1) : (activeChange + delta + changes.length) % changes.length;
    setActiveChange(next);
    // A structural change (a table row, say) names several paragraphs and
    // no single one: show the first it touches.
    const ordinal = changes[next].paragraphOrdinal ?? changes[next].paragraphOrdinals[0];
    const paragraph = ordinal == null ? null : paragraphAt(ordinal);
    if (paragraph) void revealAnchor(paragraph.anchor).catch((error) => showError(error instanceof Error ? error.message : String(error)));
  };
  const resolveActiveChange = (action: 'accept' | 'reject') => {
    const change = changes[activeChange];
    if (!change || reviewBlocker) return;
    void applyTransaction(
      resolveChangeTransaction({ revision: descriptor.revision, identity: change.identity, action }),
      action === 'accept' ? 'Accepted a change' : 'Rejected a change',
    ).then((saved) => { if (saved) setActiveChange(-1); });
  };
  const commentRoots = descriptor.comments.filter((comment) => !comment.parentId);
  const stepComment = (delta: 1 | -1) => {
    if (!commentRoots.length) return;
    const next = activeComment < 0 ? (delta === 1 ? 0 : commentRoots.length - 1) : (activeComment + delta + commentRoots.length) % commentRoots.length;
    setActiveComment(next);
    setReviewPanel('comments');
    const paragraph = descriptor.paragraphs.find((candidate) => candidate.commentIds.includes(commentRoots[next].id));
    if (paragraph) void revealAnchor(paragraph.anchor).catch(() => undefined);
  };
  const popover = (name: NonNullable<typeof ribbonPopover>) => ({
    open: ribbonPopover === name,
    onOpenChange: (open: boolean) => setRibbonPopover(open ? name : null),
  });

  const fontControls = <DocxFontControls format={formatState} face={faceState} fonts={descriptor.fonts ?? []} blocker={characterBlocker}
    onToggle={(key) => void toggleFormat(key)} onFormat={(format, summary) => void applyRunFormat(format, summary)} />;
  const paragraphControls = <DocxParagraphControls alignment={shared((paragraph) => paragraph.alignment ?? null)} list={shared(listKindOf)}
    lineSpacing={lineSpacing} blocker={paragraphFormatBlocker} increaseBlocker={increaseBlocker} decreaseBlocker={decreaseBlocker}
    onAlign={(alignment) => void formatParagraphs({ alignment }, `Aligned ${alignment === 'justify' ? 'justified' : alignment}`)}
    onList={(list) => void formatParagraphs(listFormat(list), list === 'none' ? 'Removed the list' : list === 'bullet' ? 'Made a bulleted list' : 'Made a numbered list')}
    onIndent={stepIndent}
    onLineSpacing={(linesX100) => void formatParagraphs({ spacing: { line: { kind: 'multiple', linesX100 } } }, `Set line spacing to ${linesX100 / 100}`)} />;
  const paragraphLayoutControl = <DocxParagraphLayoutControl {...popover('paragraph')} blocker={paragraphFormatBlocker} layout={layoutState}
    applying={applying} onSubmit={(format) => formatParagraphs(format, 'Set paragraph indents and spacing')} />;
  // Layout > Rows & Columns and Merge, while the selection is in one table.
  // The core refuses what it cannot do (a merged cell split, a comment's
  // row) by name, and the toast shows that reason.
  const tableCaret = (() => {
    const paragraphs = caretParagraphs.map((target) => paragraphAt(target.ordinal));
    const first = paragraphs[0];
    if (!first?.inTable || first.tableOrdinal == null
      || paragraphs.some((paragraph) => !paragraph || paragraph.tableOrdinal !== first.tableOrdinal)) return null;
    const table = descriptor.tables[first.tableOrdinal];
    // Every cell by row and index, with the grid columns it covers.
    const placed = table.rows.flatMap((row, rowIndex) => {
      let column = 0;
      return row.cells.map((cell, index) => {
        const start = column;
        column += cell.columnSpan;
        return { row: rowIndex, index, start, end: column, cell };
      });
    });
    const cellOf = (ordinal: number) => placed.find(({ cell }) => cell.paragraphOrdinals.includes(ordinal));
    // As in Word, a selection from one cell to another selects the rectangle
    // between them, not the cells between them in reading order.
    const from = cellOf(first.ordinal);
    const to = cellOf(paragraphs[paragraphs.length - 1]?.ordinal ?? first.ordinal);
    if (!from || !to) return null;
    const [top, bottom] = [Math.min(from.row, to.row), Math.max(from.row, to.row)];
    const [left, right] = [Math.min(from.start, to.start), Math.max(from.end, to.end)];
    const inside = placed.filter(({ row, start, end }) => row >= top && row <= bottom && start >= left && end <= right);
    // The rectangle's top-left cell anchors every edit; a merge counts the
    // top row's cells from it rightwards.
    const corner = inside.find(({ row, start }) => row === top && start === left);
    const anchor = from === to ? from : corner ?? from;
    let across = 0;
    for (let index = anchor.index, column = anchor.start; index < table.rows[top].cells.length && column < right; index += 1) {
      column += table.rows[top].cells[index].columnSpan;
      across += 1;
    }
    const paragraph = paragraphAt(anchor.cell.paragraphOrdinals[0]);
    return paragraph ? {
      paragraph,
      caret: {
        row: anchor.row, rowCount: table.rows.length, headerRows: table.headerRows,
        columnSpan: anchor.cell.columnSpan, columns: table.columnWidthsTwips.length,
        mergedDown: anchor.cell.verticalMerge != null, selectedCells: from === to ? 1 : inside.length,
        merge: from !== to && corner ? { rows: bottom - top + 1, columns: across } : null,
      },
    } : null;
  })();
  const tableEditBlocker = editBlocker ?? (tableCaret?.paragraph.partKind !== 'main_document' ? 'Edit tables in the document body'
    : tableCaret.paragraph.parentParagraphId ? 'Tables in a text box are not edited here' : null);
  const tableLayoutUntracked = untrackedBlocker(trackChanges, 'tableLayout', 'make');
  const editTable = async (action: DocxTableAction, summary: string, ordinal = tableCaret?.paragraph.ordinal) => {
    if (ordinal == null || editBlocker || (ordinal === tableCaret?.paragraph.ordinal && tableEditBlocker)) return;
    // Save typing first: the caret's cell is named by the identity it has
    // once that typing is saved.
    if (liveEdit.current && !(await liveEdit.current.flush())) return;
    const current = liveEdit.current?.current() ?? descriptor;
    const paragraph = current.paragraphs.find((candidate) => candidate.ordinal === ordinal);
    if (paragraph) await applyTransaction(editTableTransaction({ revision: current.revision, anchor: paragraph.anchor, action, trackChanges }), summary);
  };
  const tableControls = tableCaret && <DocxTableControls caret={tableCaret.caret} blocker={tableEditBlocker}
    untracked={tableLayoutUntracked} onEdit={(action, summary) => void editTable(action, summary)} />;
  const mergeControls = tableCaret && <DocxMergeControls caret={tableCaret.caret} blocker={tableEditBlocker}
    untracked={tableLayoutUntracked} onEdit={(action, summary) => void editTable(action, summary)} />;
  // A paragraph naming no style takes the document's default, which every
  // Word document calls Normal — so that is what the gallery shows for it.
  const styleGallery = <DocxStyleGallery styles={descriptor.paragraphStyles ?? []} current={shared((paragraph) => paragraph.styleId ?? 'Normal')}
    blocker={paragraphFormatBlocker} onSelect={(style) => void formatParagraphs({ style }, `Applied the ${style} style`)} />;
  const linkBlocker = editBlocker ?? (trackChanges ? TRACKED_LINK_BLOCKER : null) ?? characterBlocker
    ?? (selectionTarget.status === 'ready' && !selectionTarget.range ? selectionTarget.rangeBlocker : null);
  const activeHit = searchHits[activeSearchIndex];
  const activeHitPart = activeHit && descriptor.paragraphs.find((paragraph) => paragraph.ordinal === activeHit.paragraphOrdinal)?.partKind;
  const replaceControl = <DocxReplaceControl {...popover('replace')} blocker={editBlocker} applying={applying}
    resultBlocker={!activeHit ? "Search first: Replace changes the matches in the result's paragraph"
      : activeHitPart !== 'main_document' ? 'This result is in a header, footer or note, which Replace does not change' : null}
    find={query} onFindChange={(next) => {
      setQuery(next);
      setSearchHits([]);
      setActiveSearchIndex(-1);
    }} onReplace={submitReplace} />;
  const linkControl = <DocxLinkControl {...popover('link')} blocker={linkBlocker} applying={applying}
    selectedText={selectionTarget.status === 'ready' ? selectionTarget.selectedText : ''} onSubmit={submitLink} />;
  const changePictureControl = <DocxChangePictureControl key={caretPicture ? `${caretPicture.anchor.part}:${caretPicture.placementIndex}` : 'none'}
    {...popover('changeImage')} blocker={changePictureOff} applying={applying} altText={caretPicture?.altText ?? ''}
    onChoose={chooseImage} onSubmit={submitChangePicture} />;
  // Word's Picture Format, while the caret is on a picture: Format picture
  // (size, alt text, position) and Change picture.
  const pictureControls = caretPictures.length > 0 && (<>
    <DocxPictureFormatControl {...popover('pictureFormat')} blocker={formatPictureOff} picture={caretPicture}
      trackChanges={trackChanges} applying={applying} onSubmit={submitPictureFormat} />
    {changePictureControl}
  </>);
  const imageControl = (<>
    <DocxImageControl {...popover('image')} blocker={imageBlocker} applying={applying}
      placement={!imagePlacement ? 'At the end of the document.'
        : `${imagePlacement.before ? 'Above' : 'After'} the ${imagePlacement.inHeaderFooter ? 'header or footer line' : 'paragraph'} the caret is in${imagePlacement.inHeaderFooter ? ', at most an inch tall' : ''}.`}
      onChoose={chooseImage} onSubmit={submitImage} />
    {changePictureControl}
  </>);
  const noteControls = (<>
    <DocxNoteControl kind="footnote" {...popover('footnote')} blocker={noteBlocker} applying={applying} onSubmit={(text) => submitNote('footnote', text)} />
    <DocxNoteControl kind="endnote" {...popover('endnote')} blocker={noteBlocker} applying={applying} onSubmit={(text) => submitNote('endnote', text)} />
  </>);
  // The core's limitations, in its own words.
  const limitation = (code: DocxLimitationCode) => descriptor.limitations.find((entry) => entry.code === code)?.detail ?? null;
  // The section holding the caret, for "Apply to: This section". Typing
  // saved first moves the revision on but never the sections (a join
  // refuses a section's end; a split keeps its break), so an ordinal read
  // here names the same section in the revision an edit is applied to.
  const sections = descriptor.sections ?? [];
  const caretSection = caretParagraph?.partKind === 'main_document'
    ? sections.findIndex((section) => section.firstParagraphOrdinal !== null && section.lastParagraphOrdinal !== null
      && section.firstParagraphOrdinal <= caretParagraph.ordinal && caretParagraph.ordinal <= section.lastParagraphOrdinal)
    : -1;
  const setupTarget = sections.length > 1 ? {
    sections: sections.length,
    section: caretSection < 0 ? null : caretSection,
    value: caretSection < 0 ? 'document' as const : pageSetupApplyTo,
    onChange: setPageSetupApplyTo,
  } : null;
  const setupSection = setupTarget?.value === 'section' ? setupTarget.section : null;
  const layoutControls = <DocxLayoutControls blocker={editBlocker} scope={limitation('multiple_sections')} target={setupTarget}
    onSetup={(setup, summary) => void applyTransaction(pageSetupTransaction({ revision: descriptor.revision, setup, section: setupSection, trackChanges }),
      setupSection === null ? summary : `${summary} in section ${setupSection + 1}`)} />;
  // Breaks go at a caret in body text. The paragraph is named as the saved
  // document names it when the break runs: typing saved first moves the
  // revision and the paragraph's id on, never its ordinal or the caret.
  const breakBlocker = editBlocker ?? (!caretRange || !caretParagraph ? 'Click where the break should go'
    : caretRange.start !== caretRange.end ? 'Clear the selection to break at the caret'
      : caretParagraph.partKind !== 'main_document' || caretParagraph.inTable || caretParagraph.parentParagraphId
        ? 'Breaks go in body text, not in a table cell, a text box, a header or a note' : null);
  const submitBreak = (kind: DocxBreakKind, summary: string) => {
    if (!caretRange || !caretParagraph) return;
    const { ordinal } = caretParagraph;
    const offset = caretRange.end;
    void applyEdit((base) => {
      const paragraph = base.paragraphs.find((candidate) => candidate.ordinal === ordinal);
      if (!paragraph) throw new Error('The paragraph with the caret is no longer in the document; click in it again.');
      return glassDocxService.apply(base, breakTransaction({ revision: base.revision, anchor: paragraph.anchor, offset, kind, trackChanges }), 'working_version');
    }, { kind, ordinal, offset, trackChanges }, summary);
  };
  const breakControls = <DocxBreakControls blocker={breakBlocker} sectionBlocker={untrackedBlocker(trackChanges, 'sectionBreak')} onBreak={submitBreak} />;
  // Insert > Field at the caret in page text, a table cell's included. As
  // with a break, the paragraph is named as the saved document names it when
  // the field goes in, since typing saved first moves the revision on.
  const fieldBlocker = editBlocker ?? (!caretRange || !caretParagraph ? 'Click where the field should go'
    : caretRange.start !== caretRange.end ? 'Clear the selection to insert at the caret'
      : !PAGE_TEXT_PARTS.has(caretParagraph.partKind) ? 'Fields go in body, header or footer text, not a note or comment' : null);
  const bodyBookmarks = [...new Set(descriptor.paragraphs
    .filter((paragraph) => paragraph.partKind === 'main_document')
    // Word's Cross-reference list leaves out hidden bookmarks (_Toc, _GoBack).
    .flatMap((paragraph) => paragraph.bookmarks.filter((name) => !name.startsWith('_'))))];
  const submitField = (field: DocxFieldSpec, summary: string) => {
    if (!caretRange || !caretParagraph) return Promise.resolve(false);
    const { ordinal } = caretParagraph;
    const offset = caretRange.end;
    return applyEdit((base) => {
      const paragraph = base.paragraphs.find((candidate) => candidate.ordinal === ordinal);
      if (!paragraph) throw new Error('The paragraph with the caret is no longer in the document; click in it again.');
      return glassDocxService.apply(base, fieldTransaction({ revision: base.revision, anchor: paragraph.anchor, offset, field, trackChanges }), 'working_version');
    }, { field, ordinal, offset, trackChanges }, summary);
  };
  const fieldControl = <DocxFieldControl {...popover('field')} blocker={fieldBlocker} bookmarks={bodyBookmarks} applying={applying} onSubmit={submitField} />;
  const signed = limitation('digitally_signed');
  const commentNavigation = (<>
    <WorkbenchRibbonButton compact icon={<ChevronLeft className="h-4 w-4" />} label="Previous comment" disabled={!commentRoots.length}
      testId="glass-docx-comment-previous" onClick={() => stepComment(-1)} />
    <WorkbenchRibbonButton compact icon={<ChevronRight className="h-4 w-4" />} label="Next comment" disabled={!commentRoots.length}
      testId="glass-docx-comment-next" onClick={() => stepComment(1)} />
  </>);
  const changeNavigator = <DocxChangeNavigator count={changes.length} index={activeChange} blocker={reviewBlocker}
    onPrevious={() => stepChange(-1)} onNext={() => stepChange(1)}
    onAccept={() => resolveActiveChange('accept')} onReject={() => resolveActiveChange('reject')} />;

  const trackingControl = <WorkbenchRibbonButton icon={<PencilLine className="h-4 w-4" />} label="Track changes"
    pressed={trackChanges} disabled={!capabilities?.trackedChanges}
    title={!capabilities?.trackedChanges ? 'This document does not support tracked changes'
      : trackChanges ? 'Tracking: typing, text, formatting, fields, new pictures, tables and notes, changed pictures and table row edits are recorded as tracked changes, in headers and footers too; a new or removed header or footer, Different First Page, Different Odd & Even Pages, page setup, table header rows and a picture\u2019s size, alt text and position save untracked, with a warning; links, section breaks, table columns, merges and splits wait until tracking is off'
        : 'Record typing, text, formatting, pictures, tables, notes and table row edits as tracked changes'}
    testId="glass-docx-track-changes" onClick={() => setTrackChanges((value) => !value)} />;
  const reviewActions = (<>
    <WorkbenchRibbonButton icon={<Check className="h-4 w-4" />} label="Accept all" title={reviewBlocker ?? 'Accept all tracked changes'}
      disabled={Boolean(reviewBlocker) || !descriptor.structure.trackedChangeCount} testId="glass-docx-accept-all" onClick={() => runReview('accept_changes', null)} />
    <WorkbenchRibbonButton icon={<X className="h-4 w-4" />} label="Reject all" title={reviewBlocker ?? 'Reject all tracked changes'}
      disabled={Boolean(reviewBlocker) || !descriptor.structure.trackedChangeCount} testId="glass-docx-reject-all" onClick={() => runReview('reject_changes', null)} />
  </>);

  // ---- Header and footer editing, as Word's -----------------------------
  const activeRoot = () => hostRefs[activeHostRef.current].current;
  /** A collapsed caret at the start or end of a rendered paragraph, through
   *  the live session where it is on (it puts the caret where typing
   *  lands), on the page itself where it is not. */
  const placeCaret = (node: HTMLElement, where: 'start' | 'end') => {
    const ordinal = Number(node.dataset.docxOrdinal);
    // A header or footer is drawn on every page: the copy on this node's page.
    if (!liveEdit.current?.placeCaret({ ordinal, offset: where === 'start' ? 0 : Number.MAX_SAFE_INTEGER, page: pageNumberOf(node) })) placeCaretIn(node, where);
    node.scrollIntoView({ block: 'nearest' });
  };
  /** `once` for a double-click or the caret's return after a save, `show`
   *  for a ribbon command that names a header or footer. */
  const showHeaderFooterTab = (tab: 'show' | 'once') => {
    if (tab === 'show' || !headerFooterTabShown.current) setRibbonTab('headerFooter');
    headerFooterTabShown.current = true;
  };
  /** Word's double-click into a page's header or footer (or Insert > Header
   *  or Footer): put the caret in the one that page shows, in that page's
   *  own copy: a header is drawn on every page from one part, and every
   *  copy is typed in. A copy held while another page's is edited still
   *  takes the caret, and the next key says why it types nothing there.
   *  Where the page shows none, a blank one is created (`create`) and the
   *  caret goes in once its pages are up. */
  const enterHeaderFooter = async (kind: DocxHeaderFooterKind, page: HTMLElement, create: boolean, tab: 'show' | 'once') => {
    const host = activeRoot();
    if (!host?.contains(page)) return;
    const facts = pageFacts(page);
    const slot = pageHeaderFooterSlot(sections, kind, facts);
    if (!slot) {
      showWarning(UNMAPPED_PAGE);
      return;
    }
    // Without the core's sections, the part the page draws is the one.
    const part = descriptor.sections ? headerFooterSlotOf(sections, kind, slot)?.part ?? null
      : page.querySelector<HTMLElement>(`${kind} p[data-docx-part]`)?.dataset.docxPart ?? null;
    setHeaderFooter({ kind, part, page: facts });
    showHeaderFooterTab(tab);
    if (part) {
      const inPart = (within: Element) => Array.from(within.querySelectorAll<HTMLElement>(`${kind} p[data-docx-part]`)).filter((node) => node.dataset.docxPart === part);
      // The page's own copy; another page's only where the renderer drew
      // this page without the part the core says it shows.
      const own = inPart(page);
      const copies = own.length ? own : inPart(host);
      const node = copies.find((copy) => copy.dataset.docxEditable !== undefined) ?? copies[0];
      if (node) placeCaret(node, 'end');
      return;
    }
    if (!create) return;
    const { pageNumber } = facts;
    try {
      // One section is the first, which a row naming none means.
      const saved = await applyTransaction(headerFooterTransaction({
        revision: descriptor.revision, kind, variant: slot.variant, section: sections.length > 1 ? slot.section : null,
        lines: [], pageNumber: false, trackChanges,
      }), kind === 'header' ? 'Added a header' : 'Added a footer');
      if (saved) setPendingHeaderFooter({ kind, pageNumber });
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), kind === 'header' ? 'Header could not be added' : 'Footer could not be added');
    }
  };
  enterHeaderFooterRef.current = (kind, page, create, tab) => void enterHeaderFooter(kind, page, create, tab);
  const pageNumbered = (pageNumber: number) => activeRoot()?.querySelector<HTMLElement>(`.glass-docx-page[data-page-number="${pageNumber}"]`) ?? null;
  /** The page a ribbon command's header or footer is on: the one being
   *  edited (the caret's page, unless that header was entered from a page
   *  drawing no copy of it), else the page the caret is on, else the page
   *  in view. */
  const targetPage = () => {
    if (headerFooter) return pageNumbered(headerFooter.page.pageNumber);
    const anchor = window.getSelection()?.anchorNode;
    const element = anchor instanceof Element ? anchor : anchor?.parentElement;
    const page = element?.closest<HTMLElement>('.glass-docx-page');
    return page && activeRoot()?.contains(page) ? page : pageNumbered(currentPage);
  };
  const enterFromRibbon = (kind: DocxHeaderFooterKind) => {
    const page = targetPage();
    if (page) void enterHeaderFooter(kind, page, true, 'show');
  };
  /** Close Header and Footer (or Escape): the caret goes to the start of
   *  the body text on the page, as Word's does. */
  const closeHeaderFooter = () => {
    if (!headerFooter || ribbonPopover || commentOpen || tableOpen || paragraphEditor) return false;
    const page = pageNumbered(headerFooter.page.pageNumber);
    const body = page?.querySelector<HTMLElement>('article p[data-docx-editable]') ?? activeRoot()?.querySelector<HTMLElement>('article p[data-docx-editable]');
    headerFooterTabShown.current = false;
    setHeaderFooter(null);
    setRibbonTab((tab) => (tab === 'headerFooter' ? 'home' : tab));
    if (body) placeCaret(body, 'start');
    else window.getSelection()?.removeAllRanges();
    return true;
  };
  closeHeaderFooterRef.current = closeHeaderFooter;
  const onPageDoubleClick = (event: React.MouseEvent<HTMLElement>) => {
    if (editBlocker || !(event.target instanceof Element)) return;
    const page = event.target.closest<HTMLElement>('.glass-docx-page');
    if (!page || !activeRoot()?.contains(page)) return;
    const rect = page.getBoundingClientRect();
    const style = getComputedStyle(page);
    const kind = event.target.closest('header') || event.clientY < rect.top + parseFloat(style.paddingTop) * scale ? 'header'
      : event.target.closest('footer') || event.clientY > rect.bottom - parseFloat(style.paddingBottom) * scale ? 'footer' : null;
    if (!kind) return;
    // A double-click on header text selects a word there, natively.
    const line = event.target.closest<HTMLElement>(`${kind} p[data-docx-editable]`);
    if (line) {
      setHeaderFooter({ kind, part: line.dataset.docxPart ?? null, page: pageFacts(page) });
      showHeaderFooterTab('once');
      return;
    }
    void enterHeaderFooter(kind, page, true, 'once');
  };
  // The Header & Footer tab acts on the section of the page being edited.
  const headerFooterSlot = headerFooter ? pageHeaderFooterSlot(sections, headerFooter.kind, headerFooter.page) : null;
  const optionsBlocker = editBlocker ?? (!descriptor.sections ? 'The document\u2019s sections could not be read' : !headerFooterSlot ? UNMAPPED_PAGE : null);
  const differentFirstPage = headerFooterSlot ? sections[headerFooterSlot.section]?.titlePage ?? false : false;
  // Odd and even pages differ for the whole document, or not at all.
  const differentOddEven = sections[0]?.headers.find((slot) => slot.variant === 'even')?.shown ?? false;
  const setHeaderFooterOption = (option: 'differentFirstPage' | 'differentOddEven', on: boolean, summary: string) => {
    if (!headerFooter || !headerFooterSlot || optionsBlocker) return;
    const { kind } = headerFooter;
    const { pageNumber } = headerFooter.page;
    // Different First Page is the section's own; odd and even pages are the document's.
    const section = option === 'differentFirstPage' && sections.length > 1 ? headerFooterSlot.section : null;
    // Word's Different First Page gives the first page a blank header of
    // its own to type in. Where the section has no first-page part of this
    // kind, its own or inherited, one save creates it, which also turns the
    // option on; the other kind's draws blank until it is entered.
    const blankFirst = option === 'differentFirstPage' && on
      && !headerFooterSlotOf(sections, kind, { section: headerFooterSlot.section, variant: 'first' })?.part;
    void applyTransaction(blankFirst
      ? headerFooterTransaction({ revision: descriptor.revision, kind, variant: 'first', section, lines: [], pageNumber: false, trackChanges })
      : headerFooterOptionsTransaction({ revision: descriptor.revision, [option]: on, trackChanges, section }), summary)
      .then((saved) => { if (saved) setPendingHeaderFooter({ kind, pageNumber }); });
  };
  // Word's Remove Header and Remove Footer: the way to rewrite one holding a
  // page number, which the page cannot be typed into. It leaves one empty
  // line to type in. A section linked to an earlier one draws that one's
  // part, so it is cleared there, on every page that draws it, as Word's is.
  const shownSlot = headerFooter && headerFooterSlot ? headerFooterSlotOf(sections, headerFooter.kind, headerFooterSlot) : null;
  const removeBlocker = optionsBlocker ?? (!shownSlot?.part ? `This page shows no ${headerFooter?.kind ?? 'header'} to remove` : null);
  const removeHeaderFooter = () => {
    if (!headerFooter || !headerFooterSlot || !shownSlot || removeBlocker) return;
    const { kind } = headerFooter;
    const { pageNumber } = headerFooter.page;
    const section = shownSlot.inheritedFrom ?? headerFooterSlot.section;
    void applyTransaction(headerFooterTransaction({
      revision: descriptor.revision, kind, variant: headerFooterSlot.variant, section: sections.length > 1 ? section : null,
      lines: [], pageNumber: false, trackChanges,
    }), kind === 'header' ? 'Removed the header' : 'Removed the footer').then((saved) => { if (saved) setPendingHeaderFooter({ kind, pageNumber }); });
  };
  const pageNumberBlocker = editBlocker ?? (!headerFooter ? 'Double-click the header or footer, or use Header or Footer, then place the caret' : fieldBlocker);
  const pageNumberControl = (testId: string) => <DocxPageNumberControl blocker={pageNumberBlocker} testId={testId}
    onInsert={(pageCount) => void submitField({ kind: 'page_number', pageCount }, pageCount ? 'Inserted Page X of Y' : 'Inserted a page number')} />;
  const headerFooterButtons = (['header', 'footer'] as const).map((kind) => (
    <WorkbenchRibbonButton key={kind} icon={kind === 'header' ? <PanelTop className="h-4 w-4" /> : <PanelBottom className="h-4 w-4" />}
      label={kind === 'header' ? 'Header' : 'Footer'} title={editBlocker ?? `Edit this page\u2019s ${kind}`} disabled={Boolean(editBlocker)}
      testId={`glass-docx-insert-${kind}`} onClick={() => enterFromRibbon(kind)} />
  ));
  const headerFooterTab = headerFooter && (<>
    <WorkbenchRibbonGroup label="Header & Footer">{pageNumberControl('glass-docx-page-number')}
      <WorkbenchRibbonButton icon={headerFooter.kind === 'header' ? <PanelTopClose className="h-4 w-4" /> : <PanelBottomClose className="h-4 w-4" />}
        label={headerFooter.kind === 'header' ? 'Remove Header' : 'Remove Footer'} disabled={Boolean(removeBlocker)}
        title={removeBlocker ?? `Clear this ${headerFooter.kind}’s text and page numbers on every page that shows it, leaving a line to type in; a leading picture stays`}
        testId="glass-docx-remove-header-footer" onClick={removeHeaderFooter} />
    </WorkbenchRibbonGroup>
    <WorkbenchRibbonGroup label="Insert">{imageControl}</WorkbenchRibbonGroup>
    <WorkbenchRibbonGroup label="Navigation">
      <WorkbenchRibbonButton icon={headerFooter.kind === 'header' ? <ArrowDownToLine className="h-4 w-4" /> : <ArrowUpToLine className="h-4 w-4" />}
        label={headerFooter.kind === 'header' ? 'Go to Footer' : 'Go to Header'} title={editBlocker ?? undefined} disabled={Boolean(editBlocker)}
        testId="glass-docx-goto-header-footer" onClick={() => enterFromRibbon(headerFooter.kind === 'header' ? 'footer' : 'header')} />
    </WorkbenchRibbonGroup>
    <WorkbenchRibbonGroup label="Options">
      <WorkbenchRibbonToggle label="Different First Page" checked={differentFirstPage} disabled={Boolean(optionsBlocker)}
        title={optionsBlocker ?? 'A different header and footer on the first page of this section'} testId="glass-docx-different-first-page"
        onChange={(on) => setHeaderFooterOption('differentFirstPage', on, on ? 'Turned on Different First Page' : 'Turned off Different First Page')} />
      <WorkbenchRibbonToggle label="Different Odd & Even Pages" checked={differentOddEven} disabled={Boolean(optionsBlocker)}
        title={optionsBlocker ?? 'Different headers and footers on odd and even pages'} testId="glass-docx-different-odd-even"
        onChange={(on) => setHeaderFooterOption('differentOddEven', on, on ? 'Turned on Different Odd & Even Pages' : 'Turned off Different Odd & Even Pages')} />
    </WorkbenchRibbonGroup>
    <WorkbenchRibbonGroup label="Close"><DocxCloseHeaderFooterButton onClose={() => closeHeaderFooter()} /></WorkbenchRibbonGroup>
  </>);
  const visibleTab = ribbonTab === 'headerFooter' && !headerFooter ? 'home' : ribbonTab;

  return (
    <div ref={documentRef} className="flex h-full min-h-0 flex-col" data-testid="glass-docx-reader">
      <DocumentConversionRecoveryNotice path={descriptor.path} projectId={projectId} />
      <WorkbenchRibbon idPrefix="glass-docx-ribbon" ariaLabel="Document ribbon" activeTab={visibleTab} onTabChange={setRibbonTab}
        tabs={[{ id: 'file', label: 'File' }, { id: 'home', label: 'Home' }, { id: 'insert', label: 'Insert' }, { id: 'layout', label: 'Layout' }, { id: 'review', label: 'Review' }, { id: 'view', label: 'View' },
          // Word's contextual tab, while a header or footer is being edited.
          ...(headerFooter ? [{ id: 'headerFooter' as const, label: 'Header & Footer' }] : [])]}
        panels={{
          file: <><WorkbenchRibbonGroup label="Document">
            <WorkbenchRibbonButton icon={<Save className="h-4 w-4" />} label="Save" onClick={() => void save('save')} />
            <WorkbenchRibbonButton icon={<Save className="h-4 w-4" />} label="Save As" onClick={() => void save('saveAs')} />
            {documentActions}</WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Export"><DocumentConversionControl key={descriptor.path} target="pdf" ribbon projectId={projectId}
              blocker={externalStatus !== 'unchanged' ? 'Reload the document before exporting' : exportingPdf ? 'Exporting PDF' : applying || historyBusy || rerendering ? 'Wait for the current edit to finish' : null}
              convert={async () => {
                const live = liveEdit.current;
                setExportingPdf(true);
                live?.hold('Wait for PDF export to finish.');
                try {
                  if (live && !(await live.flush())) throw new Error('Could not save your latest typing. Resolve the save error before exporting.');
                  return await documentConversionService.docxToPdf(live?.current() ?? descriptor);
                } finally {
                  live?.release();
                  setExportingPdf(false);
                }
              }} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Open">{externalControls}</WorkbenchRibbonGroup></>,
          // Word's Home: Font, Paragraph, Styles, Editing (Find). They act
          // on body, header and footer text alike.
          home: <><WorkbenchRibbonGroup label="Undo">{historyControls}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Font">{fontControls}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Paragraph">{paragraphControls}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Styles">{styleGallery}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Find">{searchControls}{replaceControl}</WorkbenchRibbonGroup></>,
          // A native table is retained OOXML, so it opens in GlassSheet as is.
          insert: <><WorkbenchRibbonGroup label="Text">{insertControl}{fieldControl}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Header & Footer">{headerFooterButtons}{pageNumberControl('glass-docx-insert-page-number')}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Tables">{tableControl}<DocumentTableCaptureMenu path={descriptor.path} projectId={projectId} showLabel /></WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Illustrations">{imageControl}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Links">{linkControl}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Comments">{commentControl}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Footnotes">{noteControls}</WorkbenchRibbonGroup></>,
          layout: <><WorkbenchRibbonGroup label="Page setup">{layoutControls}{breakControls}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Paragraph">{paragraphLayoutControl}</WorkbenchRibbonGroup>{tableControls && <WorkbenchRibbonGroup label="Rows & Columns">{tableControls}</WorkbenchRibbonGroup>}{mergeControls && <WorkbenchRibbonGroup label="Merge">{mergeControls}</WorkbenchRibbonGroup>}{pictureControls && <WorkbenchRibbonGroup label="Picture">{pictureControls}</WorkbenchRibbonGroup>}</>,
          // The dialogs for paragraphs the page cannot be typed into directly
          // sit with the review tools.
          review: <><WorkbenchRibbonGroup label="Comments">{commentControl}{commentNavigation}{reviewControls}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Tracking">{trackingControl}<DocxMarkupMenu value={markup} onChange={setMarkup} /></WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Changes">{changeNavigator}{reviewActions}</WorkbenchRibbonGroup><WorkbenchRibbonGroup label="Editing">{selectionControl}{editControl}</WorkbenchRibbonGroup></>,
          view: <WorkbenchRibbonGroup label="Page view">{viewControls}</WorkbenchRibbonGroup>,
          headerFooter: headerFooterTab,
        }} />
      {paragraphEditor && <DocxParagraphEditor {...paragraphEditor} revision={descriptor.revision} applying={applying}
        blocker={editBlocker} onApply={applyTransaction} onClose={() => setParagraphEditor(null)} />}


      {recoveryCopy && <div data-testid="glass-docx-recovery"><DocumentRecoveryNotice
        copy={recoveryCopy} durable={recoveryDurable} paused={Boolean(typingFailure)}
        onReload={typingFailure ? () => setReloadNonce((value) => value + 1) : undefined}
        onDiscard={() => discardRecovery()}
      /></div>}

      {externalStatus !== 'unchanged' && (
        <div className="flex shrink-0 items-center justify-between border-b border-status-yellow/35 bg-status-yellow/10 px-4 py-2 text-xs text-foreground">
          <span>
            {externalStatus === 'missing'
              ? 'The source file was moved or deleted outside GlassWork.'
              : 'The source file changed outside GlassWork. Reload to view the external version.'}
          </span>
          {externalStatus === 'changed' && (
            <Button size="sm" variant="outline" className="h-7" onClick={() => setReloadNonce((value) => value + 1)}>
              <RefreshCw className="mr-1.5 h-3.5 w-3.5" /> Reload
            </Button>
          )}
        </div>
      )}

      {signed && (
        <div className="flex shrink-0 items-start gap-2 border-b border-status-yellow/35 bg-status-yellow/10 px-4 py-2 text-xs text-foreground"
          data-testid="glass-docx-signed">
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-status-yellow" />
          <span>{signed}</span>
        </div>
      )}

      {reviewRefusal && (
        <div
          className="flex shrink-0 items-start gap-2 border-b border-status-yellow/35 bg-status-yellow/10 px-4 py-2 text-[11px] text-foreground"
          data-testid="glass-docx-refusal"
        >
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-status-yellow" />
          <div className="min-w-0 flex-1">
            <div data-testid="glass-docx-refusal-summary">
              <span className="font-semibold">
                Nothing was changed — {basename(descriptor.path)} is untouched.
              </span>{' '}
              <span className="text-foreground-secondary">
                {reviewRefusal.detail.count} of {descriptor.structure.trackedChangeCount} tracked
                changes cannot be {reviewRefusal.action === 'accept_changes' ? 'accepted' : 'rejected'} here,
                so GlassWork wrote no version.
              </span>
              <ul className="mt-1 list-disc space-y-0.5 pl-4 text-foreground-secondary">
                {reviewRefusal.detail.changes.map((change) => (
                  <li key={change.raw}>
                    {change.author && <span className="text-foreground">{change.author}: </span>}
                    {change.reason}
                  </li>
                ))}
              </ul>
            </div>
            {resolvableAuthors.length > 0 && (
              <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                <span className="text-foreground-secondary">Resolve the rest one author at a time:</span>
                {resolvableAuthors.map((entry) => (
                  <button
                    key={entry.author}
                    type="button"
                    data-testid="glass-docx-refusal-author"
                    disabled={Boolean(reviewBlocker)}
                    title={reviewBlocker ?? undefined}
                    onClick={() => runReview(reviewRefusal.action, entry.author, reviewRefusal.scope)}
                    className="inline-flex h-5 items-center rounded border border-border px-1.5 text-foreground transition-colors hover:bg-background-hover disabled:cursor-not-allowed disabled:opacity-35"
                  >
                    {reviewRefusal.action === 'accept_changes' ? 'Accept' : 'Reject'} {reviewRefusal.scope ? 'paragraph changes' : 'all'} by {entry.author} ({entry.count})
                  </button>
                ))}
              </div>
            )}
            <details className="mt-1.5">
              <summary className="cursor-pointer text-foreground-secondary">What GlassDocx reported</summary>
              <pre
                data-testid="glass-docx-refusal-raw"
                className="mt-1 whitespace-pre-wrap break-words font-mono text-[10px] text-foreground-secondary"
              >{reviewRefusal.detail.raw}</pre>
            </details>
          </div>
          <button
            type="button"
            aria-label="Dismiss"
            data-testid="glass-docx-refusal-dismiss"
            onClick={() => setReviewRefusal(null)}
            className="shrink-0 rounded p-0.5 text-foreground-secondary hover:bg-background-hover"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      <div className="flex min-h-0 flex-1">
        {sidebarOpen && (
          <aside className="w-48 shrink-0 border-r border-border bg-background-secondary/45" aria-label="Page navigation">
            <div className="flex h-9 items-center justify-between border-b border-border px-3 text-xs font-semibold text-foreground">
              Pages
              <ReaderIconButton label="Collapse pages" onClick={() => setSidebarOpen(false)}><PanelLeftClose className="h-4 w-4" /></ReaderIconButton>
            </div>
            <div ref={thumbnailsRef} className="h-[calc(100%-33px)] overflow-auto p-2">
              {pages.map((page) => (
                <button
                  type="button"
                  key={page.pageNumber}
                  onClick={() => navigateToPage(page.pageNumber)}
                  className={cn(
                    'mb-2 w-full rounded-md border p-2 text-left transition-colors',
                    currentPage === page.pageNumber
                      ? 'border-primary ring-1 ring-primary/30'
                      : 'border-border/60 hover:bg-background-hover'
                  )}
                  aria-label={`Page ${page.pageNumber}`}
                  data-testid="document-thumbnail"
                >
                  {viewer && <DocxPageThumbnail viewer={viewer} page={page} scroller={thumbnailsRef} />}
                  <div className="mt-1.5 text-center text-[11px] text-muted-foreground">{page.pageNumber}</div>
                </button>
              ))}
            </div>
          </aside>
        )}
        {!sidebarOpen && <div className="shrink-0 border-r border-border bg-background-secondary/45 p-1">
          <ReaderIconButton label="Show pages" onClick={() => setSidebarOpen(true)}><PanelLeftOpen className="h-4 w-4" /></ReaderIconButton>
        </div>}
        {cellMenu && <TableInsertMenu point={cellMenu} close={() => setCellMenu(null)}>
            {(['above', 'below', 'left', 'right'] as const).map((position) => {
              const row = position === 'above' || position === 'below';
              const label = row ? `Insert row ${position}` : `Insert column ${position}`;
              return <button key={position} disabled={!!editBlocker || (!row && !!tableLayoutUntracked)}
                className="block w-full rounded p-2 text-left hover:bg-background-hover disabled:opacity-50"
                onClick={() => {
                  setCellMenu(null);
                  void editTable(row ? { kind: 'insert_rows', count: 1, position } : { kind: 'insert_column', position }, label, cellMenu.ordinal);
                }}>{label}</button>;
            })}
        </TableInsertMenu>}
        <main onContextMenu={(e) => {
          const cell = (e.target as Element).closest('td,th');
          const node = cell?.querySelector<HTMLElement>('p[data-docx-ordinal]');
          const paragraph = node && paragraphAt(Number(node.dataset.docxOrdinal));
          if (!paragraph?.inTable || paragraph.partKind !== 'main_document' || paragraph.parentParagraphId) return;
          e.preventDefault();
          setCellMenu({ x: e.clientX, y: e.clientY, ordinal: paragraph.ordinal });
        }} ref={viewportRef} className={cn('relative min-w-0 flex-1 overflow-auto bg-[#171d2a]', markup === 'none' && 'glass-docx-no-markup')} data-testid="document-page-viewport"
          onDoubleClick={onPageDoubleClick}
          onScroll={(event) => {
            if (viewState && viewRestored.current) {
              viewState.scrollTop = event.currentTarget.scrollTop;
              viewState.scrollLeft = event.currentTarget.scrollLeft;
            }
          }}>
          {!viewer && (
            <div className="absolute inset-0 z-10 flex items-center justify-center text-sm text-muted-foreground">
              <Loader2 className="mr-2 h-4 w-4 animate-spin" /> Laying out document pages…
            </div>
          )}
          {([0, 1] as const).map((index) => (
            <div
              key={index}
              ref={hostRefs[index]}
              className={cn('glass-docx-render-root', index !== activeHost && 'glass-docx-staging')}
              data-testid={index === activeHost ? 'glass-docx-render-root' : undefined}
              data-header-footer-editing={index === activeHost && headerFooter ? '' : undefined}
              aria-hidden={index !== activeHost || undefined}
            />
          ))}
        </main>
        {reviewPanel && <DocxReviewPanel descriptor={descriptor} mode={reviewPanel} onModeChange={setReviewPanel}
          onReveal={(anchor) => { void revealAnchor(anchor).catch((error) => showError(error)); }}
          onReview={runReview} reviewBlocker={reviewBlocker}
          onResolveChange={(identity, action) => {
            if (!reviewBlocker) void applyTransaction(
              resolveChangeTransaction({ revision: descriptor.revision, identity, action }),
              action === 'accept' ? 'Accepted selected change' : 'Rejected selected change'
            );
          }}
          commentBlocker={editBlocker ?? descriptor.commentThreadWarning ?? (!capabilities?.comments ? 'This document does not support comments' : null)}
          onReply={async (parentId, text) => {
            if (editBlocker || descriptor.commentThreadWarning || !capabilities?.comments) return false;
            return applyTransaction(replyCommentTransaction({ revision: descriptor.revision, parentId, text }), 'Replied to a comment');
          }}
          onSetResolved={(commentId, resolved) => {
            if (!editBlocker && !descriptor.commentThreadWarning && capabilities?.comments) void applyTransaction(
              setCommentResolvedTransaction({ revision: descriptor.revision, commentId, resolved }), resolved ? 'Resolved comment thread' : 'Reopened comment thread'
            );
          }}
          onDeleteComment={(commentId) => {
            if (!editBlocker && !descriptor.commentThreadWarning && capabilities?.comments) void applyTransaction(
              deleteCommentTransaction({ revision: descriptor.revision, commentId }), 'Deleted a comment'
            );
          }} onClose={() => setReviewPanel(null)} />}
      </div>
      <div className="flex h-9 shrink-0 items-center gap-2 border-t border-border bg-background-secondary/70 px-3 text-[11px] text-muted-foreground">
        <div className="flex shrink-0 items-center">{pageControls}</div>
        <span className="mx-1 h-4 w-px bg-border" />
        <Info className="h-3.5 w-3.5 shrink-0" />
        <span className="min-w-0 truncate" title={descriptor.readerCompatibility.fidelityWarnings.join(' · ')}>Estimated page breaks · Word may reflow with different fonts</span>
        {historyBusy && (
          <span className="flex shrink-0 items-center gap-1" data-testid="glass-docx-history-status" role="status">
            <Loader2 className="h-3 w-3 animate-spin" />{historyBusy === 'undo' ? 'Undoing…' : 'Redoing…'}
          </span>
        )}
        {/* Always mounted, its parts shown and hidden: Chrome ends its
            typing group when any node is removed, so a save landing
            mid-word, or the next key after it, must not swap one out.
            Hidden, it still says what it is, and never '' (React removes
            an emptied text node). An undo or redo ends the typing group
            anyway, so its status is mounted only while it runs. */}
        <span role="status" title={noticeDetail || noticeTitle}
          className={cn('max-w-xs truncate text-status-green', unsavedTyping && 'hidden')}>
          <span>{noticeTitle}</span>
          <span className="ml-2 empty:hidden">{noticeDetail}</span>
        </span>
        <span className={cn('flex shrink-0 items-center gap-1', (historyBusy || !canType || saveStatus === 'idle') && 'hidden')} data-testid="glass-docx-save-status" role="status">
          <Check className={cn('h-3 w-3 text-status-green', saveStatus !== 'saved' && 'hidden')} />
          <Loader2 className={cn('h-3 w-3', saveStatus === 'saved' && 'hidden', saveStatus === 'saving' && 'animate-spin')} />
          {saveStatus === 'saved' ? `Saved to ${basename(descriptor.path)}`
            : saveStatus === 'saving' ? 'Saving…'
              : saveStatus === 'pending' ? 'Unsaved changes' : 'Nothing to save'}
        </span>
        <button type="button" className="ml-auto shrink-0 rounded px-1.5 py-1 hover:bg-background-hover hover:text-foreground"
          onClick={() => setReviewPanel('comments')}>{descriptor.structure.commentCount} {descriptor.structure.commentCount === 1 ? 'comment' : 'comments'}</button>
        <button type="button" className="shrink-0 rounded px-1.5 py-1 hover:bg-background-hover hover:text-foreground"
          onClick={() => setReviewPanel('changes')}>{descriptor.structure.trackedChangeCount} tracked changes</button>
      </div>
    </div>
  );
}

/** A thumbnail is a copy of its whole page, laid out again, so a row holds
 *  one only while the sidebar shows it or is about to. A row that never held
 *  one has the page's measured shape; one that let its copy go keeps the
 *  height the copy had, which typing in the page may have changed. */
function DocxPageThumbnail({ viewer, page, scroller }: {
  viewer: GlassDocxViewerSession; page: DocxRenderedPage; scroller: RefObject<HTMLElement | null>;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const pageNumber = page.pageNumber;
  useEffect(() => {
    const host = ref.current;
    if (!host) return;
    let unmount: (() => void) | null = null;
    const observer = new IntersectionObserver((entries) => {
      const shown = entries[entries.length - 1].isIntersecting;
      if (shown && !unmount) unmount = viewer.mountThumbnail(host, pageNumber, host.clientWidth);
      if (!shown && unmount) {
        const height = host.style.height;
        unmount();
        unmount = null;
        host.style.height = height;
      }
    }, { root: scroller.current, rootMargin: THUMBNAIL_KEEP_MARGIN });
    observer.observe(host);
    return () => {
      observer.disconnect();
      unmount?.();
    };
  }, [viewer, pageNumber, scroller]);
  return <div ref={ref} aria-hidden="true" style={{ aspectRatio: `${page.width} / ${page.height}` }}
    className="pointer-events-none overflow-hidden rounded-sm bg-white shadow-sm" />;
}

function ReaderStatusFrame({ documentActions, testId, children }: { documentActions?: ReactNode; testId: string; children: ReactNode }) {
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid={testId}>
      {documentActions && <WorkbenchRibbon idPrefix="glass-docx-file-ribbon" ariaLabel="Document ribbon"
        tabs={[{ id: 'file', label: 'File' }]} activeTab="file" onTabChange={() => undefined}
        panels={{ file: <WorkbenchRibbonGroup label="Document">{documentActions}</WorkbenchRibbonGroup> }} />}
      <div className="flex min-h-0 flex-1 items-center justify-center overflow-auto p-8 text-sm text-muted-foreground">{children}</div>
    </div>
  );
}

function ReaderIconButton({
  label,
  active = false,
  disabled = false,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      aria-pressed={active || undefined}
      disabled={disabled}
      onClick={onClick}
      className={cn(
        'inline-flex h-8 w-8 shrink-0 items-center justify-center rounded text-foreground transition-colors hover:bg-background-hover disabled:cursor-not-allowed disabled:opacity-35',
        active && 'bg-primary/15 text-primary'
      )}
    >
      {children}
    </button>
  );
}

/** The header or footer being edited, and the page it is edited on. */
interface HeaderFooterTarget {
  kind: DocxHeaderFooterKind;
  part: string | null;
  page: DocxPageFacts;
}

/**
 * The header or footer the caret is in, as the Header & Footer tab's
 * target: every page's copy is typed in, so the caret's page is the one.
 * Entered from a page that draws no copy of the part it shows (the
 * renderer draws no header a later section links to), the caret is in
 * another page's copy, and the page it was entered from (that page's
 * section) stays the target. `fresh`: the pages may have been laid out
 * again, so the target page is read afresh.
 */
function headerFooterAt(previous: HeaderFooterTarget | null, kind: DocxHeaderFooterKind, part: string, page: HTMLElement, fresh: boolean): HeaderFooterTarget {
  const root = page.closest('.glass-docx-render-root');
  const same = previous !== null && previous.kind === kind && previous.part === part;
  const entered = same ? root?.querySelector<HTMLElement>(`.glass-docx-page[data-page-number="${previous.page.pageNumber}"]`) : null;
  const target = entered && !entered.querySelector(`${kind} p[data-docx-part="${CSS.escape(part)}"]`) ? entered : page;
  if (same && !fresh && previous.page.pageNumber === Number(target.dataset.pageNumber)) return previous;
  return { kind, part, page: pageFacts(target) };
}

/** A rendered page as `pageHeaderFooterSlot` reads it. */
function pageFacts(page: HTMLElement): DocxPageFacts {
  const ordinalsOn = (drawn: Element) => Array.from(drawn.querySelectorAll<HTMLElement>('article p[data-docx-ordinal]'), (node) => Number(node.dataset.docxOrdinal));
  let previousOrdinal: number | null = null;
  for (const earlier of Array.from(page.closest('.glass-docx-render-root')?.querySelectorAll('.glass-docx-page') ?? [])) {
    if (earlier === page) break;
    for (const ordinal of ordinalsOn(earlier)) previousOrdinal = Math.max(previousOrdinal ?? ordinal, ordinal);
  }
  return { pageNumber: Number(page.dataset.pageNumber), bodyOrdinals: ordinalsOn(page), previousOrdinal };
}

/** Whether a save wrote the main document part and nothing else. */
function changedOnlyMainDocument({ preservation }: DocxEditReceipt): boolean {
  return preservation.partsPatched.length === 1 && preservation.partsPatched[0] === 'word/document.xml'
    && !preservation.partsAdded.length && !preservation.partsRemoved.length;
}

/** The `data-page-number` of the page a node is drawn on. */
function pageNumberOf(node: Node | null | undefined): number | undefined {
  const element = node instanceof Element ? node : node?.parentElement;
  return Number(element?.closest<HTMLElement>('.glass-docx-page')?.dataset.pageNumber) || undefined;
}

/** The page at the top of the viewport, and how far its top sits from the
 *  viewport's: what a re-render swap must hold still. */
interface TopPageAnchor { index: number; offset: number }

function topPageAnchor(viewport: HTMLElement | null, host: HTMLElement | null): TopPageAnchor | null {
  if (!viewport || !host) return null;
  const top = viewport.getBoundingClientRect().top;
  const pages = Array.from(host.querySelectorAll<HTMLElement>('.glass-docx-page'));
  const index = pages.findIndex((page) => page.getBoundingClientRect().bottom > top);
  return index < 0 ? null : { index, offset: pages[index].getBoundingClientRect().top - top };
}

/** Put the anchored page back where it was. Chromium's scroll anchoring
 *  does this by itself; WebKit, the macOS app's engine, has none, so a swap
 *  moved the view by a few hundred pixels on every save. */
function restoreTopPageAnchor(viewport: HTMLElement | null, host: HTMLElement | null, anchor: TopPageAnchor | null) {
  const page = anchor && host?.querySelectorAll<HTMLElement>('.glass-docx-page')[anchor.index];
  if (!viewport || !anchor || !page) return;
  const shift = page.getBoundingClientRect().top - viewport.getBoundingClientRect().top - anchor.offset;
  if (Math.abs(shift) >= 1) viewport.scrollTop += shift;
}

/** A collapsed caret at the start or end of a rendered paragraph, focused
 *  as typing needs it: a paragraph in a read-only region (a header, a
 *  footer) is an editing host of its own. */
function placeCaretIn(node: HTMLElement, where: 'start' | 'end') {
  const host = node.getAttribute('contenteditable') === 'plaintext-only' ? node : node.closest<HTMLElement>('.glass-docx-render-root');
  host?.focus({ preventScroll: true });
  const range = document.createRange();
  range.selectNodeContents(node);
  range.collapse(where === 'start');
  window.getSelection()?.removeAllRanges();
  window.getSelection()?.addRange(range);
}

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

async function openExternal(path: string, app: 'preferred' | 'default') {
  try {
    await glassDocxService.openExternal(path, app);
  } catch (error) {
    showError(error instanceof Error ? error.message : String(error));
  }
}
