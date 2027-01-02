import { useBeforeWindowMove } from './windowMove';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Loader2, MessageSquare, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { useDocumentDrafts } from '@/hooks/useDocumentDrafts';
import { DocumentRecoveryNotice } from '@/components/common/DocumentRecoveryNotice';
import { useEarlierVersionRecovery, type FindEarlierVersion } from '@/hooks/useEarlierVersionRecovery';
import type { SlideRender, SlideShape, SlidesAnchor as SlidesAnchorRef, SlidesApplyResponse, SlidesAssertionPredicate, SlidesAssertionResult, SlidesChartSpec, SlidesDescriptor, SlidesOperation, SlidesOracleReport, SlidesPdfExport, SlidesPresetGeometry, SlidesRevision, SlidesTableCellRef, SlidesZOrder } from '@/lib/ipc/glassSlides';
import { fontSizeRefusal, geometryInheritedFrom, glassSlidesService, inheritedFontSizeLabel, layoutRemapSummary, openFailure, searchSlides, slideShapeFontSize, slideShapeMirror, slideShapeText, textFitNotice } from '@/lib/services/glassSlidesService';
import type { SlidesAnchor } from '@/lib/artifactAnchors';
import { cn } from '@/lib/utils';
import { fileBasename } from '@/lib/fileOpen';
import { recordToPaint, type PendingLatency } from '@/lib/latency';
import { WorkbenchRibbon, WorkbenchRibbonGroup } from './WorkbenchRibbon';
import {
  SlidesArrangeControls, SlidesChecksControl, SlidesCommentsControl, SlidesEditControls, SlidesExportPdfControl, SlidesFileControls, SlidesFindControls, SlidesFontControls, SlidesInsertControls, SlidesLayoutControls,
  SlidesChartControl, SlidesLayoutCheckControl, SlidesPictureControl, SlidesReviewControls, SlidesStructureControls, SlidesTableControl, SlidesViewControls,
} from './SlidesRibbonControls';
import { MissingFileRecovery } from './MissingFileRecovery';
import { SlidesCheckList } from './SlidesCheckList';
import { SlidesCommentList } from './SlidesCommentList';
import { TableInsertMenu } from './TableInsertMenu';
import { SlideImages, SLIDE_IMAGES_KEPT } from './slideImages';
import {
  capitalized, chartSummary, checkLabel, checkScope, editBlocker, newCheckId, emptyTableRows, historyStepBlocker, newChartRect, newObjectRect, newTableRect, notesLockReason, slideSelectionLabel, slideTextFormat, stagedFor, stagedLabel, stagedTextFormat,
  stageSlidesEdit, stageTextFormat, tableCellBoxes, textFormatSummary, zOrderRefusal, Z_ORDER_SUMMARIES, type SlidesCheckTarget, type SlidesTextFormatValues, type StagedSlidesEdit,
} from './slidesRibbonUtils';

export type SlidesFormat = 'pptx' | 'pptm' | 'potx';
export interface SlidesAppliedDocument extends SlidesApplyResponse { format: SlidesFormat; summary: string }
/** An undo or redo the host wrote into the working version, for the ledger: the revision it left and the one it restored. */
export interface SlidesHistoryStep { path: string; format: SlidesFormat; summary: string; step: 'undo' | 'redo'; from_revision: SlidesRevision; revision: SlidesRevision }
/** A change the host already wrote into the working version the reader shows, for the ledger. */
type WorkingVersionChange = { kind: 'apply'; record: SlidesAppliedDocument } | { kind: 'step'; record: SlidesHistoryStep };

function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

function slidesFormat(path: string): SlidesFormat {
  const suffix = path.split('.').pop()?.toLowerCase();
  return suffix === 'pptm' ? 'pptm' : suffix === 'potx' ? 'potx' : 'pptx';
}

/** A slide rendered and decoded: what the stage shows, kept in `SlideImages`. */
interface SlideImage { render: SlideRender; url: string; decoded: HTMLImageElement }

// A Blob URL, not a percent-encoded data URL: encoding and decoding the
// embedded faces doubled the webview's cost of showing a slide.
async function loadSlideImage(path: string, descriptor: SlidesDescriptor, slideIndex: number): Promise<SlideImage> {
  const render = await glassSlidesService.render(path, descriptor, slideIndex);
  const url = URL.createObjectURL(new Blob([render.svg], { type: 'image/svg+xml' }));
  const decoded = new Image();
  decoded.src = url;
  const image = { render, url, decoded };
  // Decode before publishing: WebKit can otherwise paint the SVG's shapes
  // before its embedded font/image resources and leave text blank. The
  // decoded element is kept with the URL, so showing the slide again finds
  // it decoded.
  try {
    await decoded.decode();
  } catch (cause) {
    releaseSlideImage(image);
    throw new Error(`The slide preview could not be displayed: ${messageOf(cause)}`);
  }
  return image;
}

function releaseSlideImage({ url, decoded }: SlideImage) {
  decoded.removeAttribute('src');
  URL.revokeObjectURL(url);
}

type SlidesRibbonTab = 'file' | 'home' | 'insert' | 'layout' | 'review' | 'view';

/** How the staged batch names a new shape of each outline. */
const NEW_SHAPE: Record<SlidesPresetGeometry, string> = { rect: 'A rectangle', round_rect: 'A rounded rectangle', ellipse: 'An oval' };

function fontSizeSupported(shape: SlideShape | undefined): shape is SlideShape {
  return Boolean(shape && shape.kind === 'text' && shape.paragraphs.some((paragraph) => paragraph.runs.length));
}

// Thumbnails own only a small raster while visible. They must never evict
// the stage's decoded SVG or its preloaded neighbor.
function SlideThumbnail({ path, descriptor, index, images }: { images: SlideImages<SlideImage> | null; path: string; descriptor: SlidesDescriptor; index: number }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current!;
    if (!images) return;
    const shared = descriptor.slides.length <= SLIDE_IMAGES_KEPT;
    let generation = 0;
    const observer = new IntersectionObserver(([entry]) => {
      const ticket = ++generation;
      canvas.width = 0;
      if (!entry.isIntersecting) return;
      void (shared ? images.get(index) : loadSlideImage(path, descriptor, index)).then((image) => {
        try {
          if (ticket !== generation) return;
          canvas.width = 256;
          canvas.height = Math.round(256 * descriptor.height / descriptor.width);
          canvas.getContext('2d')?.drawImage(image.decoded, 0, 0, canvas.width, canvas.height);
        } finally { if (!shared) releaseSlideImage(image); }
      }).catch(() => { /* The title remains available if rendering fails. */ });
    });
    observer.observe(canvas);
    return () => { generation++; observer.disconnect(); };
  }, [descriptor, index, images, path]);
  return <canvas ref={ref} aria-hidden className="mb-1 block w-full bg-white" style={{ aspectRatio: descriptor.width / descriptor.height }} />;
}

export function GlassSlidesWorkspace({ path, viewState, onDocumentSaved, onHistoryStep, onFindEarlierVersion, allSelected = false, onSelectOne, citationAnchor }: {
  path: string;
  viewState?: { page?: number };
  citationAnchor?: SlidesAnchor | null;
  allSelected?: boolean;
  onSelectOne?: () => void;
  onDocumentSaved: (saved: SlidesAppliedDocument) => Promise<void>;
  onHistoryStep: (step: SlidesHistoryStep) => Promise<void>;
  /** Asked only when this deck's file is missing (see `FindEarlierVersion`). */
  onFindEarlierVersion: FindEarlierVersion;
}) {
  const [descriptor, setDescriptor] = useState<SlidesDescriptor | null>(null);
  const [slideIndex, setSlideIndex] = useState((viewState?.page ?? 1) - 1);
  const rail = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!descriptor) return;
    if (viewState) viewState.page = slideIndex + 1;
    rail.current?.children[slideIndex]?.scrollIntoView({ block: 'nearest' });
  }, [descriptor, slideIndex, viewState]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  // The table cell picked on the slide or from a search hit, for the table
  // object it names; selecting another object leaves it behind.
  const [tableMenu, setTableMenu] = useState<{ x: number; y: number } | null>(null);
  const [pickedCell, setPickedCell] = useState<(SlidesTableCellRef & { anchor: SlidesAnchorRef }) | null>(null);
  const [query, setQuery] = useState('');
  const [text, setText] = useState('');
  const [fontSize, setFontSize] = useState('');
  const [notes, setNotes] = useState('');
  const [notesOpen, setNotesOpen] = useState(false);
  const [commentsOpen, setCommentsOpen] = useState(false);
  const [checksOpen, setChecksOpen] = useState(false);
  // The deck's checks evaluated against the revision shown, for that
  // revision's descriptor; null while the host is checking.
  const [checks, setChecks] = useState<{ descriptor: SlidesDescriptor; results: SlidesAssertionResult[] | null; error: string | null } | null>(null);
  // Review > Layout's browser check of one slide of one revision; report and
  // error are null while the host is checking.
  const [layoutCheck, setLayoutCheck] = useState<{ descriptor: SlidesDescriptor; slideIndex: number; report: SlidesOracleReport | null; error: string | null } | null>(null);
  const [pdfExport, setPdfExport] = useState<{ descriptor: SlidesDescriptor; result: SlidesPdfExport | null; error: string | null } | null>(null);
  // The Insert tab's text for a new object, and a new shape's fill (null
  // takes the theme's accent colour).
  const [insertText, setInsertText] = useState('');
  const [shapeFill, setShapeFill] = useState<string | null>(null);
  // The staged batch: every edit applies in one transaction, and any one
  // can be removed before then.
  const [staged, setStaged] = useState<StagedSlidesEdit[]>([]);
  // A staged batch is a reviewable draft, not permission to replay it after
  // restart. Persist its exact operations as plain text before returning
  // from a staging action. Each editor owns only its checkpoint.
  const draft = useDocumentDrafts(path);
  const stagedRef = useRef<StagedSlidesEdit[]>([]);
  const updateStaged = (change: (batch: StagedSlidesEdit[]) => StagedSlidesEdit[]) => {
    const batch = change(stagedRef.current);
    stagedRef.current = batch;
    const stored = batch.length ? draft.write('batch', `Unapplied presentation edits. Review against the saved deck; do not replay automatically.\n${JSON.stringify(batch.map(({ op }) => op), null, 2)}`) : null;
    if (!batch.length) draft.forget('batch');
    setStaged(batch);
    return !batch.length || stored !== null;
  };
  const nextStagedId = useRef(1);
  // Whether the working version at `path` can undo or redo an applied
  // batch, as the host last said; null until a batch is applied there.
  const [history, setHistory] = useState<{ path: string; canUndo: boolean; canRedo: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The path the host refused to open as `missing`: keyed by path so a
  // switch to another file never shows the old one as gone.
  const [missingFor, setMissingFor] = useState<string | null>(null);
  const [status, setStatus] = useState<'unchanged' | 'changed' | 'missing'>('unchanged');
  const [reload, setReload] = useState(0);
  const [ribbonTab, setRibbonTab] = useState<SlidesRibbonTab>('home');
  const context = useRef({ path, reload, generation: 0 });
  if (context.current.path !== path || context.current.reload !== reload) {
    context.current = { path, reload, generation: context.current.generation + 1 };
  }
  // A batch forked into a new version whose ledger row failed. The reader
  // still shows the opened file, so Apply batch retries the row instead of
  // forking again.
  const unrecordedFork = useRef<{ requestKey: string; record: SlidesAppliedDocument } | null>(null);
  // A batch saved in place, or an undo or redo, already in the file the
  // reader shows but not yet in the ledger. It is recorded before any
  // further change, and discarding a staged batch keeps it, so the ledger
  // keeps the file's order.
  const unrecorded = useRef<WorkingVersionChange | null>(null);
  const [lastReceipt, setLastReceipt] = useState<{ path: string; receipt: SlidesApplyResponse['receipt'] } | null>(null);
  // The file `descriptor` was read from, and the citation already followed.
  const descriptorPath = useRef(path);
  const followedCitation = useRef<SlidesAnchor | null>(null);
  // The open or the applied batch whose slide is not up yet: recorded when
  // the next slide image is.
  const pendingLatency = useRef<PendingLatency | null>(null);

  useEffect(() => {
    let cancelled = false;
    // A batch that forked a version reopens it through this effect: that
    // wait began with the batch, so its pending measure is kept.
    const opening: PendingLatency = pendingLatency.current
      ?? { interaction: 'open', started: performance.now(), stages: {} };
    pendingLatency.current = opening;
    const openStarted = performance.now();
    setDescriptor(null); setError(null); setMissingFor(null); setStaged([]); stagedRef.current = []; setStatus('unchanged'); setBusy(false);
    void glassSlidesService.open(path).then((opened) => {
      if (cancelled) return;
      opening.stages.openMs = performance.now() - openStarted;
      descriptorPath.current = path;
      setDescriptor(opened); setSlideIndex((index) => Math.min(index, opened.slides.length - 1));
    }).catch((cause) => {
      if (pendingLatency.current === opening) pendingLatency.current = null;
      if (cancelled) return;
      const refusal = openFailure(cause);
      if (refusal.kind === 'missing') setMissingFor(path);
      else setError(refusal.message);
    });
    return () => {
      cancelled = true;
      // No slide of this open was shown, and none will be.
      if (pendingLatency.current === opening) pendingLatency.current = null;
    };
  }, [path, reload]);

  // The slide images of the revision shown. A new revision starts empty,
  // and the old one's images are released with it.
  const images = useMemo(() => descriptor && new SlideImages<SlideImage>(
    (index) => loadSlideImage(path, descriptor, index), releaseSlideImage), [path, descriptor]);
  useEffect(() => () => images?.clear(), [images]);
  // Bumped when the open slide's image lands, to show it.
  const [, setImagesLoaded] = useState(0);
  useEffect(() => {
    if (!images || !descriptor) return;
    let cancelled = false;
    void images.get(slideIndex).then(() => {
      if (cancelled) return;
      setImagesLoaded((count) => count + 1);
      const shown = pendingLatency.current;
      if (shown) {
        pendingLatency.current = null;
        recordToPaint('slides', shown);
      }
      // With this slide up, prepare the next. A failure is reported when
      // that slide is opened, which asks again.
      if (slideIndex + 1 < descriptor.slides.length) void images.get(slideIndex + 1).catch(() => {});
    }).catch((cause) => { if (!cancelled) setError(messageOf(cause)); });
    return () => { cancelled = true; };
  }, [images, descriptor, slideIndex]);
  // Read by slide number from this revision's images, so the stage never
  // shows one slide's image under another's number.
  const slideImage = images?.peek(slideIndex);
  const render = slideImage?.render ?? null;
  const imageUrl = slideImage?.url;

  // Every revision shown re-runs the deck's checks: the host evaluates them
  // all, whoever made the last change.
  useEffect(() => {
    if (!descriptor) return;
    if (!descriptor.assertions.length) { setChecks({ descriptor, results: [], error: null }); return; }
    let cancelled = false;
    setChecks({ descriptor, results: null, error: null });
    void glassSlidesService.checkAssertions(path, descriptor).then((results) => {
      if (!cancelled) setChecks({ descriptor, results, error: null });
    }).catch((cause) => { if (!cancelled) setChecks({ descriptor, results: null, error: messageOf(cause) }); });
    return () => { cancelled = true; };
  }, [path, descriptor]);

  useEffect(() => {
    if (!descriptor) return;
    let cancelled = false;
    const check = () => { void glassSlidesService.fileStatus(path, descriptor).then((status) => {
      if (!cancelled) setStatus(status);
    }).catch((cause) => { if (!cancelled) setError(String(cause)); }); };
    window.addEventListener('focus', check);
    return () => { cancelled = true; window.removeEventListener('focus', check); };
  }, [path, descriptor]);

  const slide = descriptor?.slides[slideIndex];
  const selected = slide?.shapes.find((shape) => shape.anchor.shape_id === selectedId);
  const selectedCell = selected?.table && pickedCell?.anchor.part === selected.anchor.part && pickedCell.anchor.shape_id === selected.anchor.shape_id ? pickedCell : null;
  const cell = selectedCell ? selected?.table?.rows[selectedCell.row]?.cells[selectedCell.column] : undefined;
  const matches = useMemo(() => descriptor ? searchSlides(descriptor, query) : [], [descriptor, query]);
  // Layout effects, so the fields never commit editable with the previous
  // selection's values: a passive effect's update lands a task later, and
  // typing in that gap merged into the seeded text.
  useLayoutEffect(() => {
    // A picked table cell shows its own text; a table without one, or a
    // retained object, shows its inner text read-only.
    setText(cell ? slideShapeText(cell) : selected ? slideShapeText(selected) || selected.retained_text : '');
    setFontSize(selected ? String(slideShapeFontSize(selected)?.size ?? '') : '');
  }, [selected, cell]);
  useLayoutEffect(() => { setNotes(slide?.notes ?? ''); }, [slide]);
  const shown = useRef({ slideIndex, selectedId });
  useEffect(() => { shown.current = { slideIndex, selectedId }; }, [slideIndex, selectedId]);
  useEffect(() => {
    // Each citation navigates once; later saves and reloads keep the user's place.
    if (!descriptor || !citationAnchor || followedCitation.current === citationAnchor) return;
    let cancelled = false;
    const requestedFrom = shown.current;
    // The core resolves the anchor in the file this descriptor was read from.
    void glassSlidesService.resolveAnchor(descriptorPath.current, descriptor, { part: citationAnchor.part, shape_id: citationAnchor.shapeId }).then((resolved) => {
      if (cancelled) return;
      followedCitation.current = citationAnchor;
      // A result landing after the user moved does not pull them back.
      if (shown.current !== requestedFrom) return;
      setSlideIndex(resolved.slide_index); setSelectedId(resolved.anchor.shape_id);
    }).catch((cause) => {
      if (!cancelled) setError(`The cited slide object could not be shown. ${cause instanceof Error ? cause.message : String(cause)}`);
    });
    return () => { cancelled = true; };
  }, [descriptor, citationAnchor]);
  // A gone file, not an unreadable one: ask for an earlier version.
  const missingPath = missingFor === path ? path : null;
  const recovery = useEarlierVersionRecovery(missingPath, onFindEarlierVersion);
  const stage = (op: SlidesOperation) => {
    const id = nextStagedId.current++;
    return updateStaged((batch) => stageSlidesEdit(batch, { id, op }));
  };
  const unstage = (id: number) => updateStaged((batch) => batch.filter((item) => item.id !== id));

  // Record a change already in the file. A failure leaves it pending, to be
  // recorded before the next change; the failure is returned, not thrown.
  const recordChange = async (change: WorkingVersionChange): Promise<Error | null> => {
    unrecorded.current = change;
    try {
      await (change.kind === 'apply' ? onDocumentSaved(change.record) : onHistoryStep(change.record));
    } catch (cause) {
      return cause instanceof Error ? cause : new Error(String(cause));
    }
    if (unrecorded.current === change) unrecorded.current = null;
    return null;
  };
  const recordPending = async () => {
    const pending = unrecorded.current;
    if (!pending) return;
    const failure = await recordChange(pending);
    if (failure) throw new Error(`The last ${pending.kind === 'apply' ? 'applied batch' : pending.record.step} is not in the version history yet (${failure.message}). Retry to record it first.`);
  };
  // The host rewrote the working version the reader shows. Its path did
  // not change, so nothing else rereads it; false if the reader moved on.
  const reopenInPlace = async (generation: number): Promise<boolean> => {
    const reopened = await glassSlidesService.open(path).catch((cause) => {
      throw new Error(`the deck could not be reread (${messageOf(cause)}); reload to show it`);
    });
    if (context.current.generation !== generation) return false;
    descriptorPath.current = path;
    setDescriptor(reopened); setSlideIndex((index) => Math.min(index, reopened.slides.length - 1));
    return true;
  };

  // Write one batch with `run`, record it in the ledger, and show the
  // result. A fork whose ledger row failed is kept under `requestKey`, so
  // the same request retries the row instead of forking again.
  const commit = async (requestKey: string, run: () => Promise<SlidesApplyResponse>): Promise<boolean> => {
    if (!descriptor) return false;
    const started = performance.now();
    const generation = context.current.generation;
    const checkpoint = draft.capture('batch');
    setBusy(true); setError(null);
    let written: SlidesApplyResponse | null = null;
    try {
      await recordPending();
      const applyStarted = performance.now();
      const saved = unrecordedFork.current?.requestKey === requestKey ? unrecordedFork.current.record : await run();
      written = saved;
      pendingLatency.current = { interaction: 'edit', started, stages: { applyMs: performance.now() - applyStarted } };
      if (!saved.receipt.verification.passed || !saved.receipt.preservation.untouched_parts_byte_identical) throw new Error('Presentation verification did not pass.');
      const edits = saved.transaction.edits;
      const record: SlidesAppliedDocument = { ...saved, format: slidesFormat(saved.path), summary: `GlassSlides: ${edits.map(stagedLabel).join(', ')}` };
      // The file is written, so the host's history holds whether or not the ledger records it.
      setHistory({ path: saved.path, canUndo: saved.can_undo, canRedo: saved.can_redo });
      // This message belongs to the output path; it cannot alter the current draft.
      const receipt = { path: saved.path, receipt: saved.receipt };
      if (saved.saved_in_place) {
        // The batch is now in the file the reader shows, so it leaves the
        // staged list whether or not the ledger records it now.
        setLastReceipt(receipt);
        draft.confirmed(checkpoint);
        if (context.current.generation === generation) { setStaged([]); stagedRef.current = []; }
        const unrecordedCause = await recordChange({ kind: 'apply', record });
        // Written, whether or not the reader is still on this file.
        if (!await reopenInPlace(generation)) return true;
        if (unrecordedCause) throw new Error(`the version history could not record it (${unrecordedCause.message}); it is recorded before the next change`);
      } else {
        // The session moves to the fork, and the reader reopens it there.
        unrecordedFork.current = { requestKey, record };
        await onDocumentSaved(record);
        if (unrecordedFork.current?.requestKey === requestKey) unrecordedFork.current = null;
        setLastReceipt(receipt);
        draft.confirmed(checkpoint);
        if (context.current.generation === generation) { setStaged([]); stagedRef.current = []; }
      }
      // Open the slide added last, or keep the slide moved last open; else
      // open the slide of the object added last. Shape ids are per slide, so
      // the object is selected only when its slide is the one opened.
      const created = saved.receipt.created_slides.at(-1);
      const moved = edits.filter((op) => op.op === 'move_slide').at(-1);
      const addedShape = created ? undefined : saved.receipt.created_shapes.at(-1);
      const opened = created ?? (moved?.op === 'move_slide' ? moved.part : addedShape?.part);
      const order = saved.receipt.slide_order ?? descriptor.slides.map((item) => item.part);
      const openedIndex = opened ? order.indexOf(opened) : -1;
      if (openedIndex >= 0) setSlideIndex(openedIndex);
      if (created) setSelectedId(null);
      if (addedShape) setSelectedId(addedShape.part === opened ? addedShape.shape_id : null);
      return true;
    } catch (cause) {
      pendingLatency.current = null;
      if (context.current.generation !== generation) return false;
      setError(!written ? String(cause)
        : written.saved_in_place ? `The batch was saved in ${written.path}, but ${messageOf(cause)}.`
        : `Saved ${written.path}, but the version could not be recorded: ${String(cause)}. Retry to record this saved version.`);
      return false;
    } finally {
      if (context.current.generation === generation) setBusy(false);
    }
  };
  const save = async () => {
    if (!descriptor || !staged.length || busy || status !== 'unchanged') return;
    const edits = staged.map((item) => item.op);
    await commit(JSON.stringify([path, descriptor.revision, edits]), () => glassSlidesService.apply(path, descriptor, edits));
  };
  // A picture is its own batch: the host reads the file and writes it at
  // once, so nothing else may be staged. The request names the file, never
  // its bytes.
  const insertPicture = async (image: { imagePath: string; altText: string }) => {
    if (pictureBlocker || !descriptor || !slide) return false;
    const part = slide.part;
    return commit(JSON.stringify([path, descriptor.revision, 'insert_image', part, image]),
      () => glassSlidesService.insertImage(path, descriptor, part, image));
  };
  const choosePicture = async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog');
      const chosen = await open({ multiple: false, filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg'] }] });
      return typeof chosen === 'string' ? chosen : null;
    } catch (cause) {
      setError(`The file chooser could not be opened: ${messageOf(cause)}`);
      return null;
    }
  };
  // A batch saved in place is not staged any more, so discarding never
  // drops its pending ledger row; only a forked row's retry goes.
  const discard = () => { updateStaged(() => []); unrecordedFork.current = null; };

  // Undo and redo step whole applied batches in the working version. The
  // host writes the restored bytes; the reader then rereads that file.
  const stepHistory = async (step: 'undo' | 'redo') => {
    if (!descriptor || busy || status !== 'unchanged' || staged.length) return;
    const generation = context.current.generation;
    setBusy(true); setError(null);
    let stepped = false;
    try {
      await recordPending();
      const moved = await (step === 'undo' ? glassSlidesService.undo : glassSlidesService.redo)(path, descriptor)
        .catch((cause) => {
          // Refused: the history is gone, empty, or no longer this file's.
          setHistory({ path, canUndo: false, canRedo: false });
          throw cause;
        });
      stepped = true;
      setHistory({ path, canUndo: moved.can_undo, canRedo: moved.can_redo });
      setLastReceipt(null);
      const record: SlidesHistoryStep = {
        path, format: slidesFormat(path), step, from_revision: descriptor.revision, revision: moved.revision,
        summary: step === 'undo' ? 'GlassSlides: undid the last applied batch' : 'GlassSlides: redid the batch last undone',
      };
      const unrecordedCause = await recordChange({ kind: 'step', record });
      if (!await reopenInPlace(generation)) return;
      if (unrecordedCause) throw new Error(`the version history could not record it (${unrecordedCause.message}); it is recorded before the next change`);
    } catch (cause) {
      if (context.current.generation !== generation) return;
      setError(stepped ? `The ${step} was saved in ${path}, but ${messageOf(cause)}.` : messageOf(cause));
    } finally {
      if (context.current.generation === generation) setBusy(false);
    }
  };

  // Ribbon staging: each control only DESCRIBES the retained operation the
  // workspace (or an agent) would send and adds it to the staged batch; the
  // review panel below applies the whole batch as one transaction.
  const shapeDraftKey = selected ? `shape:${JSON.stringify([selected.anchor, selectedCell?.row, selectedCell?.column])}` : null;
  const notesDraftKey = slide ? `notes:${slide.part}` : null;
  useBeforeWindowMove(() => {
    const currentText = cell ? slideShapeText(cell) : selected ? slideShapeText(selected) || selected.retained_text : '';
    const editingShape = shapeDraftKey && draft.capture(shapeDraftKey) && text !== currentText;
    const editingNotes = notesDraftKey && draft.capture(notesDraftKey) && notes !== (slide?.notes ?? '');
    const inserting = insertText && draft.capture('insert');
    if (busy || stagedRef.current.length || unrecorded.current || !draft.durable ||
        editingShape || editingNotes || inserting) {
      throw new Error('Finish or discard the pending presentation edits before moving the tab.');
    }
  });
  const stageText = () => {
    if (textBlocker || !selected) return;
    const stored = stage(selectedCell ? { op: 'set_table_cell_text', anchor: selected.anchor, row: selectedCell.row, column: selectedCell.column, text }
      : { op: 'set_text', anchor: selected.anchor, text });
    if (stored && shapeDraftKey) draft.forget(shapeDraftKey);
  };
  const stageNotes = () => {
    if (notesBlocker || !slide) return;
    if (stage({ op: 'set_notes', part: slide.part, text: notes }) && notesDraftKey) draft.forget(notesDraftKey);
  };
  const stageLayout = (layoutPart: string) => {
    if (layoutBlocker || !slide) return;
    stage({ op: 'set_layout', part: slide.part, layout_part: layoutPart });
  };
  const stageReset = () => {
    if (resetBlocker || !slide) return;
    stage({ op: 'reset_placeholders', part: slide.part });
  };
  const stageDelete = () => {
    if (deleteBlocker || !selected) return;
    stage({ op: 'delete_shape', anchor: selected.anchor });
  };
  // Font changes to one object merge into its one staged set_text_format,
  // read against the object as opened.
  const stageFormat = (change: SlidesTextFormatValues) => {
    if (formatBlocker || !selected) return;
    const id = nextStagedId.current++;
    updateStaged((batch) => stageTextFormat(batch, id, slideTextFormat(selected), selected.anchor, change));
  };
  // Restaging an arrangement for the same object replaces it: one move per
  // object per batch, read against the deck as opened.
  const stageArrange = (position: SlidesZOrder) => {
    if (arrangeBlocker || !selected || zOrderRefusal(position, stackIndex, stackCount)) return;
    stage({ op: 'set_z_order', anchor: selected.anchor, position });
  };
  // Moving up places the slide after the one two places above it (or
  // first); moving down places it after the next slide.
  const stageMove = (offset: -1 | 1) => {
    const slides = descriptor?.slides ?? [];
    if (!slide || (offset < 0 ? moveUpBlocker : moveDownBlocker)) return;
    const after = offset < 0 ? slides[slideIndex - 2]?.part : slides[slideIndex + 1]?.part;
    stage(after ? { op: 'move_slide', part: slide.part, after } : { op: 'move_slide', part: slide.part });
  };
  const stageDeleteSlide = () => {
    if (deleteSlideBlocker || !slide) return;
    stage({ op: 'delete_slide', part: slide.part });
  };
  // A new slide follows the open one; set_notes adds its notes later.
  const stageInsert = (layoutPart: string) => {
    if (insertBlocker || !slide) return;
    stage({ op: 'insert_slide', layout_part: layoutPart, after: slide.part });
  };
  const stageDuplicate = () => {
    if (duplicateBlocker || !slide) return;
    stage({ op: 'duplicate_slide', part: slide.part, after: slide.part });
  };
  // A new object goes in the middle of the open slide; its text is the
  // Insert tab's, and a shape without text gets an empty body to fill later.
  const stageTextBox = () => {
    if (textBoxBlocker || !slide || !descriptor) return;
    if (stage({ op: 'insert_text_box', part: slide.part, rect: newObjectRect(descriptor.width, descriptor.height), text: insertText })) draft.forget('insert');
  };
  const stageShape = (geometry: SlidesPresetGeometry) => {
    if (authoringBlocker || !slide || !descriptor) return;
    const stored = stage({ op: 'insert_shape', part: slide.part, rect: newObjectRect(descriptor.width, descriptor.height), geometry,
      ...(shapeFill ? { fill: shapeFill } : {}), ...(insertText ? { text: insertText } : {}) });
    if (stored && insertText) draft.forget('insert');
  };
  // A new table is empty, like PowerPoint's; its cells are typed into once
  // the batch is applied.
  const stageTable = (rows: number, columns: number) => {
    if (tableBlocker || !slide || !descriptor) return;
    stage({ op: 'insert_table', part: slide.part, rect: newTableRect(descriptor.width, descriptor.height, rows), rows: emptyTableRows(rows, columns), header: true });
  };
  // A new chart goes in the middle of the slide; a chart's new table
  // redraws it where it is.
  const stageChart = (chart: SlidesChartSpec) => {
    if (chartBlocker || !slide || !descriptor) return;
    const { width, height, limits } = descriptor;
    stage({ op: 'insert_chart', part: slide.part, rect: newChartRect(width, height, limits.min_chart_width, limits.min_chart_height), chart });
  };
  // A new check takes an id no stored or staged check has.
  const checkBlocker = editBlocker({ busy, status, detail: !descriptor ? 'Opening…'
    : !descriptor.capabilities.deck_assertions ? 'This engine cannot keep checks' : null });
  const stageCheck = (target: SlidesCheckTarget, predicate: SlidesAssertionPredicate) => {
    if (checkBlocker || !descriptor) return;
    const scoped = checkScope(predicate.kind, target, slide, selected);
    if ('refusal' in scoped) { setError(scoped.refusal); return; }
    const taken = [...descriptor.assertions.map((assertion) => assertion.id),
      ...staged.flatMap(({ op }) => (op.op === 'add_assertion' ? [op.assertion.id] : []))];
    stage({ op: 'add_assertion', assertion: { id: newCheckId(predicate.kind, taken), scope: scoped.scope, predicate } });
  };
  const showCheckSubject = (part: string, shapeId: string | null) => {
    const index = descriptor?.slides.findIndex((item) => item.part === part) ?? -1;
    if (index < 0) return;
    setSlideIndex(index); setSelectedId(shapeId); setPickedCell(null);
  };
  useEffect(() => {
    if (!descriptor || busy) return;
    const navigate = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.altKey || event.shiftKey || event.ctrlKey || event.metaKey || event.isComposing) return;
      const target = event.target;
      if (target !== document.body && (!(target instanceof Element) || !target.closest('[data-testid="glass-slides-reader"]')
        || target.closest('input, textarea, select, [contenteditable], [role="slider"], [role="menu"], [role="tablist"], [role="dialog"]'))) return;
      const delta = ['ArrowRight', 'ArrowDown'].includes(event.key) ? 1 : ['ArrowLeft', 'ArrowUp'].includes(event.key) ? -1 : 0;
      if (!delta || document.querySelector('[role="dialog"]')) return;
      event.preventDefault();
      const next = Math.max(0, Math.min(slideIndex + delta, descriptor.slides.length - 1));
      onSelectOne?.();
      setSlideIndex(next);
      setSelectedId(null);
      setPickedCell(null);
      rail.current?.children[next]?.querySelector('button')?.focus({ preventScroll: true });
    };
    window.addEventListener('keydown', navigate);
    return () => window.removeEventListener('keydown', navigate);
  }, [busy, descriptor, onSelectOne, slideIndex]);
  const openTableMenu = (event: React.MouseEvent, shape: SlideShape) => {
    if (!descriptor || !shape.table) return;
    const bounds = event.currentTarget.parentElement!.getBoundingClientRect();
    const x = (event.clientX - bounds.left) * descriptor.width / bounds.width;
    const y = (event.clientY - bounds.top) * descriptor.height / bounds.height;
    const target = tableCellBoxes(shape).find(({ rect }) => x >= rect.x && x <= rect.x + rect.width && y >= rect.y && y <= rect.y + rect.height);
    if (!target) return;
    event.preventDefault();
    setSelectedId(shape.anchor.shape_id);
    setPickedCell({ row: target.row, column: target.column, anchor: shape.anchor });
    setTableMenu({ x: event.clientX, y: event.clientY });
  };
  const stageChartData = (chart: SlidesChartSpec) => {
    if (chartDataBlocker || !selected?.chart) return;
    stage({ op: 'update_chart_data', anchor: selected.anchor, chart });
  };
  const parsedFontSize = Number(fontSize);
  // Setting an inherited size writes it on every run, so only a size every
  // run already sets itself is unchanged.
  const currentFontSize = selected ? slideShapeFontSize(selected) : null;
  const fontSizeOrigin = inheritedFontSizeLabel(currentFontSize);
  // A placeholder inheriting its box gets its own transform when a position is saved.
  const geometryFrom = selected ? geometryInheritedFrom(selected) : null;
  const mirror = selected ? slideShapeMirror(selected) : null;
  // Each field builds on the geometry edit already staged for the object.
  const stageGeometry = (shape: SlideShape, key: keyof NonNullable<SlideShape['rect']>, value: number) => {
    const id = nextStagedId.current++;
    updateStaged((batch) => stageSlidesEdit(batch, { id, op: { op: 'set_geometry', anchor: shape.anchor,
      rect: { ...(stagedFor(batch, 'set_geometry', shape.anchor)?.rect ?? shape.rect!), [key]: value } } }));
  };
  const formatBlocker = editBlocker({ busy, status, detail:
    !descriptor ? 'Opening…'
    : !descriptor.capabilities.text_formatting ? 'This engine cannot format text'
    : !fontSizeSupported(selected) ? 'Select a text object with text to format' : null });
  const shownFormat = fontSizeSupported(selected)
    ? stagedTextFormat(slideTextFormat(selected), stagedFor(staged, 'set_text_format', selected.anchor)) : null;
  const fontSizeBlocker = editBlocker({ busy, status, detail:
    !descriptor || !fontSizeSupported(selected)
      ? 'Select a supported text object'
      : fontSizeRefusal(descriptor.limits, parsedFontSize)
        ?? (currentFontSize?.source === 'run' && parsedFontSize === currentFontSize.size ? 'Change the font size first' : null) });

  const textBlocker = editBlocker({ busy, status, detail:
    !selected ? 'Select a text object to edit'
    : selected.table ? (!descriptor?.capabilities.table_editing ? 'This engine cannot edit table cells'
      : !cell ? 'Pick a cell on the slide to edit its text'
      : !cell.editable_text ? 'This cell holds a link or field and cannot be rewritten here'
      : text === slideShapeText(cell) ? 'Edit the cell text first' : null)
    : !selected.editable_text ? 'This object\u2019s interior is retained and cannot be edited here'
    : text === slideShapeText(selected) ? 'Edit the text first' : null });
  // Notes holding links, fields or line breaks refuse a plain-text rewrite;
  // a slide without notes gets a notes part when they are saved.
  const notesLock = slide ? notesLockReason(slide) : null;
  const notesLocked = notesLock !== null;
  const notesBlocker = editBlocker({ busy, status, detail:
    !slide ? 'Open a slide first'
    : notesLock ?? (notes === slide.notes ? 'Edit the notes first' : null) });
  const deleteBlocker = editBlocker({ busy, status, detail:
    !selected ? 'Select an object to delete' : null });
  const stackCount = slide?.shapes.length ?? 0;
  const stackIndex = selected && slide ? slide.shapes.findIndex((shape) => shape.anchor.shape_id === selected.anchor.shape_id) : -1;
  const arrangeBlocker = editBlocker({ busy, status, detail:
    !selected ? 'Select an object to arrange' : stackCount < 2 ? 'This slide has no other object to arrange it against' : null });
  const slideCount = descriptor?.slides.length ?? 0;
  const structureRefusal = !descriptor ? 'Opening…'
    : !descriptor.capabilities.slide_structure_edits ? 'This engine cannot change the slide order'
    : !slide ? 'Open a slide first' : null;
  const moveUpBlocker = editBlocker({ busy, status, detail:
    structureRefusal ?? (slideIndex === 0 ? 'This is already the first slide' : null) });
  const moveDownBlocker = editBlocker({ busy, status, detail:
    structureRefusal ?? (slideIndex + 1 >= slideCount ? 'This is already the last slide' : null) });
  const deleteSlideBlocker = editBlocker({ busy, status, detail:
    structureRefusal ?? (slideCount <= 1 ? 'A presentation keeps at least one slide' : null) });
  const insertionRefusal = !descriptor ? 'Opening…'
    : !descriptor.capabilities.slide_insertion ? 'This engine cannot add slides'
    : !slide ? 'Open a slide first' : null;
  const insertBlocker = editBlocker({ busy, status, detail:
    insertionRefusal ?? ((descriptor?.layouts ?? []).length === 0 ? 'This deck exposes no layouts' : null) });
  const duplicateBlocker = editBlocker({ busy, status, detail: insertionRefusal });
  const authoringBlocker = editBlocker({ busy, status, detail:
    !descriptor ? 'Opening…'
    : !descriptor.capabilities.shape_authoring ? 'This engine cannot add objects'
    : !slide ? 'Open a slide first' : null });
  const textBoxBlocker = authoringBlocker ?? (insertText ? null : 'Type the text for the new box first');
  const chartBlocker = authoringBlocker ?? (descriptor?.capabilities.charts ? null : 'This engine cannot draw charts');
  const chartDataBlocker = editBlocker({ busy, status, detail:
    !descriptor ? 'Opening…'
    : !descriptor.capabilities.charts ? 'This engine cannot draw charts'
    : !selected?.chart ? 'Select a chart to edit its data' : null });
  const tableBlocker = authoringBlocker ?? (descriptor?.capabilities.table_editing ? null : 'This engine cannot add tables');
  const pictureBlocker = authoringBlocker ?? (staged.length ? 'Apply or discard the staged batch first' : null);
  const layoutBlocker = editBlocker({ busy, status, detail:
    !descriptor ? 'Opening…'
    : (descriptor.layouts ?? []).length === 0 ? 'This deck exposes no layouts'
    : !slide ? 'Open a slide first' : null });
  // Only the core knows which placeholders have a slot in the layout; the
  // button needs one with a position of its own, and the core refuses,
  // naming why, when none of them can follow the layout.
  const resetBlocker = editBlocker({ busy, status, detail:
    !descriptor ? 'Opening…'
    : !slide ? 'Open a slide first'
    : !slide.layout_part ? 'This slide has no layout'
    : !slide.shapes.some((shape) => shape.placeholder && shape.geometry_source === 'explicit') ? 'No placeholder on this slide has a position of its own' : null });
  const layouts = descriptor?.layouts ?? [];
  const undoBlocker = historyStepBlocker({ busy, status, staged: staged.length, available: history?.path === path ? history.canUndo : null, step: 'undo' });
  const redoBlocker = historyStepBlocker({ busy, status, staged: staged.length, available: history?.path === path ? history.canRedo : null, step: 'redo' });
  // What one staged edit will do, read against the deck as opened: a batch
  // applies in order, so a later edit sees the slides an earlier one moved.
  const slides = descriptor?.slides ?? [];
  const slideAt = (part: string | undefined) => slides.findIndex((item) => item.part === part);
  const layoutName = (part: string) => layouts.find((layout) => layout.part === part)?.name ?? part;
  const stagedDetail = (op: SlidesOperation) => {
    if (op.op === 'add_assertion') return <p>{checkLabel(op.assertion, slides)}. The file keeps it, and every later edit re-runs it.</p>;
    if (op.op === 'remove_assertion') {
      const stored = descriptor?.assertions.find((assertion) => assertion.id === op.id);
      return <p>{stored ? checkLabel(stored, slides) : op.id} stops being checked.</p>;
    }
    if ('anchor' in op) {
      const index = slideAt(op.anchor.part);
      const shape = slides[index]?.shapes.find((item) => item.anchor.shape_id === op.anchor.shape_id);
      const inheritedFrom = shape && op.op === 'set_geometry' ? geometryInheritedFrom(shape) : null;
      return <>
        <p>{shape?.name ?? `Object ${op.anchor.shape_id}`} · slide {index + 1}</p>
        {op.op === 'set_geometry' && <p>x {op.rect.x}, y {op.rect.y}, width {op.rect.width}, height {op.rect.height}, rotation {op.rect.rotation}°</p>}
        {inheritedFrom && <p>This object gets its own position and stops following {inheritedFrom}.</p>}
        {op.op === 'set_font_size' && <p>{op.font_size} pt · All text runs. Other formatting, links and fields are preserved.</p>}
        {op.op === 'set_text_format' && <p>{textFormatSummary(op)} · All text runs and paragraphs. Other formatting, links and fields are preserved.</p>}
        {op.op === 'insert_table_row' && <p>Insert below row {op.row + 1}, sharing its height.</p>}
        {op.op === 'insert_table_column' && <p>Insert after column {op.column + 1}, sharing its width.</p>}
        {op.op === 'set_table_cell_text' && <p>Row {op.row + 1}, column {op.column + 1} · The cell keeps its first paragraph and run style.</p>}
        {(op.op === 'set_text' || op.op === 'set_table_cell_text') && <p className="max-h-40 overflow-auto whitespace-pre-wrap">{op.text}</p>}
        {op.op === 'set_z_order' && <p>{Z_ORDER_SUMMARIES[op.position]}</p>}
        {op.op === 'update_chart_data' && <p>Redrawn in its box as {chartSummary(op.chart)} from the new table.</p>}
      </>;
    }
    if (op.op === 'insert_slide') return <p>A new slide from the {layoutName(op.layout_part)} layout becomes slide {slideAt(op.after) + 2}. Its placeholders take their boxes from the layout or its master.</p>;
    if (op.op === 'insert_text_box' || op.op === 'insert_shape') {
      const what = op.op === 'insert_text_box' ? 'A text box' : `${NEW_SHAPE[op.geometry]} filled ${op.fill ?? 'with the theme\u2019s accent colour'}`;
      return <>
        <p>{what} goes on top of slide {slideAt(op.part) + 1} at x {op.rect.x}, y {op.rect.y}, width {op.rect.width}, height {op.rect.height}.</p>
        {op.text && <p className="max-h-40 overflow-auto whitespace-pre-wrap">{op.text}</p>}
      </>;
    }
    if (op.op === 'insert_chart') {
      return <p>{capitalized(chartSummary(op.chart))} goes on top of slide {slideAt(op.part) + 1} at x {op.rect.x}, y {op.rect.y}, width {op.rect.width}, height {op.rect.height}, drawn as shapes. The deck keeps its table; PowerPoint&apos;s Edit Data is unavailable.</p>;
    }
    if (op.op === 'insert_table') {
      const empty = op.rows.every((row) => row.every((text) => text === ''));
      return <p>{empty ? 'An empty table' : 'A table'} of {op.rows.length} rows by {op.rows[0]?.length ?? 0} columns, header row {op.header ? 'on' : 'off'}, goes on top of slide {slideAt(op.part) + 1} at x {op.rect.x}, y {op.rect.y}, width {op.rect.width}, height {op.rect.height}. After applying, select a cell to type in it.</p>;
    }
    const index = slideAt(op.part);
    const target = slides[index];
    switch (op.op) {
      case 'delete_slide': return <p>Slide {index + 1}: {target?.title}. Its speaker notes go with it; pictures and other parts it used stay in the file.</p>;
      case 'move_slide': return <p>Slide {index + 1} moves to position {op.after ? slides.filter((item) => item.part !== op.part).findIndex((item) => item.part === op.after) + 2 : 1}.</p>;
      case 'set_layout': return <p>Placeholders the {layoutName(op.layout_part)} layout has a slot for take its positions unless moved by hand. Any it has no slot for keep their position.</p>;
      case 'reset_placeholders': return <p>Placeholders that match this slide&apos;s layout drop their own position and follow the layout again. Text and its formatting stay as they are.</p>;
      case 'duplicate_slide': return <p>Slide {index + 1}: {target?.title} is copied to slide {slideAt(op.after) + 2}{target?.notes_part ? ', with its speaker notes' : ''}. Pictures and the layout are shared, not copied.</p>;
      case 'set_notes': return <>{!target?.notes_part && <p>This slide has no notes page yet; saving adds one.</p>}<p className="max-h-40 overflow-auto whitespace-pre-wrap">{op.text}</p></>;
      default: return null;
    }
  };
  const remapSummary = lastReceipt?.path === path && descriptor ? layoutRemapSummary(lastReceipt.receipt.layout_remap ?? [], descriptor.slides) : null;
  const fitNotice = render ? textFitNotice(render.text_fit) : null;
  // Results for another revision are never shown as this one's.
  const shownChecks = checks?.descriptor === descriptor ? checks : null;
  // Nor a layout check of another revision or slide.
  const shownLayoutCheck = layoutCheck?.descriptor === descriptor && layoutCheck.slideIndex === slideIndex ? layoutCheck : null;
  const checkLayout = () => {
    if (!descriptor) return;
    const key = { descriptor, slideIndex };
    setLayoutCheck({ ...key, report: null, error: null });
    void glassSlidesService.checkLayout(path, descriptor, slideIndex)
      .then((report) => setLayoutCheck((current) => current?.descriptor === key.descriptor && current.slideIndex === key.slideIndex ? { ...key, report, error: null } : current))
      .catch((cause) => setLayoutCheck((current) => current?.descriptor === key.descriptor && current.slideIndex === key.slideIndex ? { ...key, report: null, error: messageOf(cause) } : current));
  };

  // Nor an export of another revision.
  const shownExport = pdfExport?.descriptor === descriptor ? pdfExport : null;
  const exportBlocker = editBlocker({ busy, status, detail: !descriptor ? 'Open a presentation first'
    : staged.length ? 'Apply or discard the staged edits first: the PDF prints the saved deck' : null });
  const exportPdf = (allowGaps: boolean) => {
    if (!descriptor) return;
    setPdfExport({ descriptor, result: null, error: null });
    void glassSlidesService.exportPdf(path, descriptor, allowGaps)
      .then((result) => setPdfExport((current) => current?.descriptor === descriptor ? { descriptor, result, error: null } : current))
      .catch((cause) => setPdfExport((current) => current?.descriptor === descriptor ? { descriptor, result: null, error: messageOf(cause) } : current));
  };

  if (missingPath) {
    return (
      <div className="flex h-full items-center justify-center p-8" data-testid="glass-slides-reader-error">
        <MissingFileRecovery path={missingPath} recovery={recovery}
          onRetry={() => setReload((value) => value + 1)} testIdPrefix="glass-slides" />
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="glass-slides-reader">
      {draft.copy && <DocumentRecoveryNotice copy={draft.copy} durable={draft.durable} onDiscard={draft.dismissRecovered} />}
      {!draft.copy && !draft.durable && <p role="alert" className="p-3 text-destructive">The presentation draft could not be stored. Keep this window open and copy your edits before leaving.</p>}
      <WorkbenchRibbon idPrefix="glass-slides-ribbon" ariaLabel="Presentation ribbon"
        activeTab={ribbonTab} onTabChange={setRibbonTab}
        tabs={[{ id: 'file', label: 'File' }, { id: 'home', label: 'Home' }, { id: 'insert', label: 'Insert' }, { id: 'layout', label: 'Layout' }, { id: 'review', label: 'Review' }, { id: 'view', label: 'View' }]}
        panels={{
          file: <><WorkbenchRibbonGroup label="Version"><SlidesFileControls stagedCount={staged.length} busy={busy} status={status}
            onApply={() => { void save(); }} onDiscard={discard} undoBlocker={undoBlocker} redoBlocker={redoBlocker}
            onUndo={() => { void stepHistory('undo'); }} onRedo={() => { void stepHistory('redo'); }}
            onOpenExternal={() => { void glassSlidesService.openExternal(path).catch((cause) => setError(String(cause))); }}
            onReload={() => setReload((value) => value + 1)} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Export"><SlidesExportPdfControl blocker={exportBlocker}
              exporting={Boolean(shownExport && !shownExport.result && !shownExport.error)} result={shownExport?.result ?? null}
              error={shownExport?.error ?? null} onExport={exportPdf} /></WorkbenchRibbonGroup></>,
          home: <><WorkbenchRibbonGroup label="Editing"><SlidesEditControls textBlocker={textBlocker} notesBlocker={notesBlocker}
            deleteBlocker={deleteBlocker} onStageText={stageText} onStageNotes={stageNotes} onStageDelete={stageDelete} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Font"><SlidesFontControls blocker={formatBlocker} format={shownFormat} onChange={stageFormat} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Arrange"><SlidesArrangeControls blocker={arrangeBlocker}
              refusal={(position) => zOrderRefusal(position, stackIndex, stackCount)} onArrange={stageArrange} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Slides"><SlidesStructureControls layouts={layouts} insertBlocker={insertBlocker}
              duplicateBlocker={duplicateBlocker} moveUpBlocker={moveUpBlocker} moveDownBlocker={moveDownBlocker}
              deleteBlocker={deleteSlideBlocker} onInsert={stageInsert} onDuplicate={stageDuplicate}
              onMoveUp={() => stageMove(-1)} onMoveDown={() => stageMove(1)} onDelete={stageDeleteSlide} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Find"><SlidesFindControls query={query} busy={busy} onQuery={setQuery} /></WorkbenchRibbonGroup></>,
          insert: <><WorkbenchRibbonGroup label="Objects"><SlidesInsertControls text={insertText} fill={shapeFill}
            blocker={authoringBlocker} textBoxBlocker={textBoxBlocker} onText={(value) => { draft.write('insert', `Unstaged new-object text for ${path}:\n${value}`); setInsertText(value); }} onFill={setShapeFill}
            onTextBox={stageTextBox} onShape={stageShape} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Tables"><SlidesTableControl blocker={tableBlocker}
              maxCells={descriptor?.limits.max_table_cells ?? 0}
              slideHeight={descriptor?.height ?? 0} onInsert={stageTable} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Charts">
              <SlidesChartControl mode="insert" chart={null} blocker={chartBlocker} limits={descriptor?.limits ?? null} onStage={stageChart} />
              <SlidesChartControl mode="edit" chart={selected?.chart ?? null} blocker={chartDataBlocker} limits={descriptor?.limits ?? null} onStage={stageChartData} />
            </WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Images"><SlidesPictureControl blocker={pictureBlocker} applying={busy}
              maxMiB={(descriptor?.limits.max_image_preview_bytes ?? 0) / (1024 * 1024)} onChoose={choosePicture}
              onInsert={insertPicture} /></WorkbenchRibbonGroup></>,
          layout: <WorkbenchRibbonGroup label="Slide layout"><SlidesLayoutControls layouts={layouts}
            currentLayoutPart={slide?.layout_part ?? null} blocker={layoutBlocker} resetBlocker={resetBlocker}
            onSelect={stageLayout} onReset={stageReset} /></WorkbenchRibbonGroup>,
          review: <><WorkbenchRibbonGroup label="Verification"><SlidesReviewControls
            verification={lastReceipt?.receipt.verification ?? null}
            preservation={lastReceipt?.receipt.preservation ?? null} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Comments"><SlidesCommentsControl count={slide?.comments.length ?? 0} open={commentsOpen}
              onToggle={() => setCommentsOpen((value) => !value)} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Checks"><SlidesChecksControl results={shownChecks?.results ?? null} open={checksOpen}
              onToggle={() => setChecksOpen((value) => !value)} blocker={checkBlocker}
              objectBlocker={selected ? null : 'Select an object on the slide first'} limits={descriptor?.limits ?? null}
              onStage={stageCheck} /></WorkbenchRibbonGroup>
            <WorkbenchRibbonGroup label="Layout"><SlidesLayoutCheckControl report={shownLayoutCheck?.report ?? null}
              checking={Boolean(shownLayoutCheck && !shownLayoutCheck.report && !shownLayoutCheck.error)} error={shownLayoutCheck?.error ?? null}
              blocker={!descriptor ? 'Open a presentation first' : status !== 'unchanged' ? `The source is ${status}; reload first` : null}
              onCheck={checkLayout} /></WorkbenchRibbonGroup></>,
          view: <WorkbenchRibbonGroup label="Slides"><SlidesViewControls slideIndex={slideIndex}
            slideCount={descriptor?.slides.length ?? 0} busy={busy}
            onPrev={() => setSlideIndex((index) => index - 1)} onNext={() => setSlideIndex((index) => index + 1)}
            notesOpen={notesOpen} onToggleNotes={() => setNotesOpen((value) => !value)} /></WorkbenchRibbonGroup>,
        }} />
      {error && <div role="alert" className="border-b border-destructive/30 bg-destructive/10 p-3 text-xs text-destructive">{error}</div>}
      {status !== 'unchanged' && <div role="alert" className="border-b border-status-yellow/30 bg-status-yellow/10 p-3 text-xs">The source is {status}. Reload before editing.</div>}
      {descriptor && <details className="border-b border-border px-3 py-2 text-xs text-muted-foreground"><summary>Preview fidelity and preserved objects</summary><p className="pt-2">{descriptor.warnings.join(' ')}</p>{render?.warnings.map((warning, index) => <p key={index} className="pt-1">{warning}</p>)}</details>}
      {query.trim() && <div className="max-h-36 overflow-auto border-b border-border p-2 text-xs">{matches.length ? matches.map((hit) => <button key={`${hit.slide_index}:${hit.anchor.shape_id}:${hit.source}:${hit.cell?.row}:${hit.cell?.column}`} disabled={busy} className="block w-full rounded p-1 text-left hover:bg-background-hover" onClick={() => { setSlideIndex(hit.slide_index); setSelectedId(hit.anchor.shape_id); setPickedCell(hit.cell ? { ...hit.cell, anchor: hit.anchor } : null); }}>Slide {hit.slide_index + 1} · {hit.cell && `Row ${hit.cell.row + 1}, column ${hit.cell.column + 1} · `}{hit.text.slice(0, 120)}{!hit.editable && <span className="text-muted-foreground"> · read-only</span>}</button>) : 'No matching slide text.'}</div>}
      <div className="flex min-h-0 flex-1 gap-3 p-3">
        <div className="w-36 shrink-0 space-y-1 overflow-auto" aria-label="Slides" ref={rail}>
          {descriptor?.slides.map((slide, index) => <div key={slide.part} className="relative">
            <button disabled={busy} data-testid="workbench-slide-thumbnail" aria-selected={allSelected || slideIndex === index} className={cn('block w-full rounded border border-border px-2 py-3 text-left text-xs hover:bg-background-hover', slide.comments.length > 0 && 'pr-8', slideIndex === index && 'border-primary ring-1 ring-primary/30')} onClick={() => { onSelectOne?.(); setSlideIndex(index); setSelectedId(null); }}><SlideThumbnail images={slideImage ? images : null} path={path} descriptor={descriptor} index={index} />{index + 1}. {slide.title.slice(0, 80)}</button>
            {/* Beside the thumbnail, not in it, so its label stays the slide's. */}
            {slide.comments.length > 0 && <span className="pointer-events-none absolute right-1.5 top-1.5 inline-flex items-center gap-0.5 text-[10px] text-muted-foreground" aria-label={slide.comments.length === 1 ? '1 comment' : `${slide.comments.length} comments`}><MessageSquare className="h-3 w-3" />{slide.comments.length}</span>}
          </div>)}
        </div>
        <div className="min-w-0 flex-1">
          <div className="relative w-full overflow-auto rounded border border-border bg-white" style={{ aspectRatio: descriptor ? `${descriptor.width} / ${descriptor.height}` : '16 / 9' }} data-testid="glass-slides-stage">
            {imageUrl ? <img src={imageUrl} alt={`Slide ${slideIndex + 1}: ${slide?.title ?? ''}`} className="block h-full w-full" draggable={false} /> : <div className="flex h-full items-center justify-center text-slate-600"><Loader2 className="h-5 w-5 animate-spin" /></div>}
            {descriptor && render && slide?.shapes.map((shape) => shape.rect && <button key={shape.anchor.shape_id} disabled={busy} aria-label={`Select ${shape.name}`} title={shape.name} data-testid="glass-slides-shape" onContextMenu={(event) => openTableMenu(event, shape)} onClick={() => setSelectedId(shape.anchor.shape_id)} className={cn('absolute border border-transparent hover:border-blue-500', selectedId === shape.anchor.shape_id && 'border-blue-500 ring-2 ring-blue-500/30')} style={{ left: `${shape.rect.x / descriptor.width * 100}%`, top: `${shape.rect.y / descriptor.height * 100}%`, width: `${shape.rect.width / descriptor.width * 100}%`, height: `${shape.rect.height / descriptor.height * 100}%`, transform: `rotate(${shape.rect.rotation}deg)` }} />)}
            {/* The selected table's cells, over it, so a click picks the cell to edit. */}
            {descriptor && render && selected && tableCellBoxes(selected).map(({ row, column, rect }) => <button key={`${row}:${column}`} disabled={busy} aria-label={`Select row ${row + 1}, column ${column + 1} of ${selected.name}`} data-testid="glass-slides-table-cell" onContextMenu={(event) => openTableMenu(event, selected)} onClick={() => setPickedCell({ row, column, anchor: selected.anchor })} className={cn('absolute border border-transparent hover:border-blue-500', selectedCell?.row === row && selectedCell.column === column && 'border-blue-500 ring-2 ring-blue-500/30')} style={{ left: `${rect.x / descriptor.width * 100}%`, top: `${rect.y / descriptor.height * 100}%`, width: `${rect.width / descriptor.width * 100}%`, height: `${rect.height / descriptor.height * 100}%` }} />)}
          </div>
          {tableMenu && selectedCell && selected?.table && <TableInsertMenu point={tableMenu} close={() => setTableMenu(null)}>
            {selected.table.rows.some((row) => row.cells.some((item) => item.merged || item.row_span > 1 || item.grid_span > 1))
              ? <p className="p-2">Unmerge this table in PowerPoint before inserting rows or columns.</p>
              : <>
                <button disabled={busy || status !== 'unchanged'} onClick={() => { stage({ op: 'insert_table_row', anchor: selected.anchor, row: selectedCell.row }); setTableMenu(null); }}>Insert row below</button>
                <button disabled={busy || status !== 'unchanged'} onClick={() => { stage({ op: 'insert_table_column', anchor: selected.anchor, column: selectedCell.column }); setTableMenu(null); }}>Insert column right</button>
              </>}
          </TableInsertMenu>}
          {fitNotice && <p className="mt-2 text-xs text-status-yellow" data-testid="glass-slides-fit-notice">{fitNotice}</p>}
          {lastReceipt?.path === path && <p className="mt-2 text-xs text-status-green" data-testid="glass-slides-verification">Saved and reopened. {lastReceipt.receipt.preservation.parts_copied} untouched parts preserved.{lastReceipt.receipt.retained_unreferenced_parts?.length ? ` ${lastReceipt.receipt.retained_unreferenced_parts.length} parts the deleted slide used stay in the file, unreferenced.` : ''}{remapSummary ? ` ${remapSummary}` : ''} Undo reverts the last applied batch; earlier files are in Versions.</p>}
          {notesOpen && slide && <details className="mt-3 text-xs" open={Boolean(slide.notes) || notesLocked}><summary className="text-muted-foreground">Speaker notes</summary><textarea aria-label="Speaker notes" disabled={busy || notesLocked} value={notes} onChange={(event) => { if (notesDraftKey) draft.write(notesDraftKey, `Unstaged speaker notes for ${slide.part}:\n${event.target.value}`); setNotes(event.target.value); }} className="mt-2 min-h-20 w-full rounded border border-border bg-background-secondary p-2" />{notesLock && <p className="mt-1 text-muted-foreground">{notesLock}</p>}</details>}
          {checksOpen && descriptor && <SlidesCheckList assertions={descriptor.assertions} results={shownChecks?.results ?? null}
            error={shownChecks?.error ?? null} slides={descriptor.slides} busy={busy} removeBlocker={checkBlocker}
            onShow={showCheckSubject} onRemove={(id) => stage({ op: 'remove_assertion', id })} />}
          {commentsOpen && slide && <SlidesCommentList comments={slide.comments} shapes={slide.shapes} busy={busy} onSelectObject={(shapeId) => { setSelectedId(shapeId); setPickedCell(null); }} />}
        </div>
        <div className="w-64 shrink-0 space-y-3 text-xs">
          {selected ? <>
            <div className="font-medium">{selected.name}</div><div className="text-muted-foreground" data-testid="glass-slides-selection-kind">{slideSelectionLabel(selected, selectedCell)}</div>
            <textarea aria-label="Selected shape text" value={text} readOnly={busy || !(cell ? cell.editable_text : !selected.table && selected.editable_text)} onChange={(event) => { if (shapeDraftKey) draft.write(shapeDraftKey, `Unstaged object text for ${shapeDraftKey}:\n${event.target.value}`); setText(event.target.value); }} className="min-h-40 w-full rounded border border-border bg-background-secondary p-2" />
            {selected.table ? <p className="text-muted-foreground">{!cell ? 'Click a cell on the slide to edit its text.'
              : cell.editable_text ? 'Replacing a cell\u2019s text keeps its first paragraph and run style. Stage the edit from the Home tab.'
              : 'This cell holds a link or field, so its text cannot be replaced here.'}</p>
              : selected.editable_text ? <p className="text-muted-foreground">Whole-shape replacement keeps the first paragraph and run style. Mixed formatting is replaced. Stage the edit from the Home tab.</p> : <p className="text-muted-foreground">Whole-shape text replacement is unavailable for this object.</p>}
            {fontSizeSupported(selected) && <div className="space-y-2">
              <label className="block">Font size (pt)<input aria-label="Shape font size" type="number" min={descriptor?.limits.min_font_size} max={descriptor?.limits.max_font_size} step={descriptor ? 10 ** -descriptor.limits.font_size_decimals : undefined} value={fontSize} placeholder="Mixed" disabled={busy || status !== 'unchanged'} onChange={(event) => setFontSize(event.target.value)} className="mt-1 w-full rounded border border-border bg-transparent p-1" /></label>
              {fontSizeOrigin && <p className="text-muted-foreground" data-testid="glass-slides-font-size-origin">{fontSizeOrigin}</p>}
              <Button size="sm" variant="outline" disabled={Boolean(fontSizeBlocker)} title={fontSizeBlocker ?? undefined} onClick={() => stage({ op: 'set_font_size', anchor: selected.anchor, font_size: parsedFontSize })}>Set font size</Button>
            </div>}
            {selected.rect && <fieldset disabled={busy || status !== 'unchanged' || !selected.geometry_editable} className="grid grid-cols-2 gap-2"><legend className="mb-2 text-muted-foreground">Position (pt) and rotation (°)</legend>{!selected.geometry_editable && <p className="col-span-2 text-muted-foreground" data-testid="glass-slides-geometry-locked">This object&apos;s position is retained and cannot be edited here.</p>}{geometryFrom && <p className="col-span-2 text-muted-foreground" data-testid="glass-slides-geometry-origin">Inherited from {geometryFrom}</p>}{mirror && <p className="col-span-2 text-muted-foreground" data-testid="glass-slides-geometry-mirror">{mirror}</p>}{(['x', 'y', 'width', 'height', 'rotation'] as const).map((key) => <label key={key}>{key}<input aria-label={`Shape ${key}`} type="number" defaultValue={selected.rect?.[key]} key={`${selected.anchor.shape_id}:${selected.rect?.[key]}`} className="mt-1 w-full rounded border border-border bg-transparent p-1" onBlur={(event) => { const value = Number(event.target.value); if (selected.rect && Number.isFinite(value)) stageGeometry(selected, key, value); }} /></label>)}</fieldset>}
          </> : <p className="text-muted-foreground">Select an object to inspect its text and geometry.</p>}
          {staged.length > 0 && <div className="rounded border border-primary/40 bg-primary/5 p-3" data-testid="glass-slides-review">
            <div className="mb-2 font-medium">Staged batch · {staged.length} {staged.length === 1 ? 'edit' : 'edits'}</div>
            <ol className="divide-y divide-border">
              {staged.map(({ id, op }) => <li key={id} className="space-y-1 py-2" data-testid="glass-slides-staged-edit">
                <div className="flex items-center justify-between gap-2"><span className="font-medium first-letter:uppercase">{stagedLabel(op)}</span><Button size="icon" variant="ghost" className="h-6 w-6" aria-label={`Remove ${stagedLabel(op)}`} title="Remove from the batch" disabled={busy} onClick={() => unstage(id)}><X className="h-4 w-4" /></Button></div>
                {stagedDetail(op)}
              </li>)}
            </ol>
            <p className="my-3 text-muted-foreground" data-testid="glass-slides-batch-target">{history?.path === path
              ? `The batch applies as one verified change. This session\u2019s version (${fileBasename(path)}) is updated in place; the original file stays as it was.`
              : 'The batch applies as one verified change, saved as a new version; the file you opened stays as it was.'} Undo reverts the last applied batch; earlier files are in Versions.</p>
            <div className="flex gap-2"><Button size="sm" disabled={busy || status !== 'unchanged'} onClick={() => { void save(); }}>{busy ? 'Applying…' : 'Apply batch'}</Button><Button size="sm" variant="ghost" disabled={busy} onClick={discard}>Discard all</Button></div>
          </div>}
        </div>
      </div>
    </div>
  );
}
