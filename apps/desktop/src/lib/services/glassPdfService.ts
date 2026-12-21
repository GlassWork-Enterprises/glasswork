import {
  fromWireAnnotation,
  fromWireCapabilities,
  fromWireFormField,
  fromWireLimits,
  fromWirePageContent,
  fromWirePageDescriptor,
  fromWirePermissions,
  fromWireReceipt,
  fromWireResolvedAnchor,
  fromWireSearchHit,
  fromWireTransaction,
  toWireAnchor,
  toWireTransaction,
} from '@glasswork/glasspdf/wire';
import type {
  PdfAnchor,
  PdfAnnotationInfo,
  PdfFileRevision,
  PdfFileStatus,
  GlassPdfApplyEditsResponse,
  GlassPdfHistoryResponse,
  GlassPdfOpenResponse,
  PdfFormFieldInfo,
  PdfHandleError,
  PdfHandleErrorKind,
  PdfLimits,
  PdfLinkTarget,
  PdfPageContent,
  PdfPageDescriptor,
  PdfResolvedAnchor,
  PdfSaveMode,
  PdfSearchHit,
  PdfTransaction,
  WireGlassPdfApplyEditsRequest,
  WireGlassPdfApplyEditsResponse,
  WireGlassPdfHistoryResponse,
  WireGlassPdfOpenResponse,
  WirePdfFileRevision,
  WirePdfFileStatus,
} from '@/lib/ipc/glassPdf';
import { PDF_PAGE_IMAGE_MEDIA_TYPE } from '@/lib/ipc/glassPdf';
import { openInBrowser } from '@/lib/shell';
import { api } from '@/lib/tauri';

/** Identifies one page raster. The descriptor carries the handle id every
 *  call is made with and the revision hash every cache entry is scoped to, so
 *  an edited document never shows stale pixels while a reload of an unchanged
 *  one keeps its rasters. */
export interface PdfPageRasterRequest {
  descriptor: GlassPdfOpenResponse;
  pageNumber: number;
  targetWidthPx: number;
}

/** A handle error as the reader acts on it: always a kind, always a message. */
export interface PdfHandleFailure {
  kind: PdfHandleErrorKind;
  message: string;
}

export interface PdfPageImageHandlers {
  onImage: (image: Blob) => void;
  onError: (failure: PdfHandleFailure) => void;
}

export interface GlassPdfService {
  /** Opens `path`. `password` is the user's answer to the reader's prompt,
   *  passed straight to the host and kept nowhere. */
  open(path: string, password?: string): Promise<GlassPdfOpenResponse>;
  /** Releases the handle `open` minted. Fire-and-forget and idempotent:
   *  closing twice, or an id the host already evicted, is not an error. */
  close(descriptor: GlassPdfOpenResponse): Promise<void>;
  /**
   * Delivers a page image in up to two stages: a low-resolution frame that lets
   * the page paint immediately, then the full-resolution raster. `onImage` runs
   * once per stage, in order, and never after the returned cancel function.
   *
   * Whether a preview stage happens at all is this module's decision — a
   * thumbnail is already small enough that it would only add a round trip.
   */
  renderPage(request: PdfPageRasterRequest, handlers: PdfPageImageHandlers): () => void;
  /** Selectable text and links, in PDF points. Cached per page, not per zoom. */
  pageContent(args: {
    descriptor: GlassPdfOpenResponse;
    pageNumber: number;
  }): Promise<PdfPageContent>;
  search(args: {
    descriptor: GlassPdfOpenResponse;
    query: string;
    maxResults?: number;
  }): Promise<PdfSearchHit[]>;
  fileStatus(descriptor: GlassPdfOpenResponse): Promise<PdfFileStatus>;
  resolveAnchor(descriptor: GlassPdfOpenResponse, anchor: PdfAnchor): Promise<PdfResolvedAnchor>;
  /**
   * Applies an edit transaction against the handle's current revision. The
   * host guards on `transaction.baseRevision` and verifies every edit is
   * visible in the output: a failed verification writes nothing and the
   * response carries `outputPath: null` plus the failed buckets in
   * `receipt.verification`. Callers map rejections with `handleFailure` like
   * every other handle command.
   */
  applyEdits(args: {
    descriptor: GlassPdfOpenResponse;
    transaction: PdfTransaction;
    actor?: string;
    save?: PdfSaveMode;
  }): Promise<GlassPdfApplyEditsResponse>;
  /** The document's form widgets, in PDF points. Empty when the file has no
   *  form. */
  formFields(descriptor: GlassPdfOpenResponse): Promise<PdfFormFieldInfo[]>;
  /** Every annotation in the document the handle opened, in page and
   *  `/Annots` order, widgets and links included. One call, so the comments
   *  panel never reads every page's text to list them. */
  annotations(descriptor: GlassPdfOpenResponse): Promise<PdfAnnotationInfo[]>;
  /**
   * Steps the working version the handle names back (`undo`) or forward
   * (`redo`) through its in-memory history, rewriting it in place. Allowed
   * only when `descriptor.history` says so; the host refuses with `changed`
   * when the file or the handle's revision is no longer the history's.
   */
  stepHistory(descriptor: GlassPdfOpenResponse, step: 'undo' | 'redo'): Promise<GlassPdfHistoryResponse>;
  openExternal(path: string, app: 'preferred' | 'default'): Promise<void>;
  followLink(target: PdfLinkTarget): Promise<{ pageNumber?: number }>;
}

/** Wide enough to read as a page rather than a smudge, small enough that the
 *  render and encode together cost single-digit milliseconds. */
const PREVIEW_WIDTH_PX = 224;
/** Below this the full raster arrives fast enough that a preview stage would
 *  only add a round trip in front of it. */
const PREVIEW_WORTH_IT_WIDTH_PX = PREVIEW_WIDTH_PX * 2;
const MAX_CACHED_PAGE_RASTERS = 24;
/** Thumbnails and previews (at most `PREVIEW_WIDTH_PX` wide) are ~10 KB each
 *  and the sidebar asks for dozens at once. In the 24-entry page cache they
 *  evicted full-page rasters on a 10-page document — every scroll back
 *  re-rasterized — so they keep their own map: 256 entries is under 3 MB. */
const MAX_CACHED_THUMBNAILS = 256;
const MAX_CACHED_PAGE_CONTENT = 128;

const rasterCache = new Map<string, Promise<Blob>>();
const thumbnailCache = new Map<string, Promise<Blob>>();
const contentCache = new Map<string, Promise<PdfPageContent>>();

/** Quantization prevents a resize observer's sub-pixel churn from producing
 *  dozens of near-identical rasterizations. The bounds are the host's render
 *  width clamps (`limits`), so a request never asks past them. */
function quantizeWidth(targetWidthPx: number, limits: PdfLimits): number {
  return Math.max(
    limits.minRenderWidthPx,
    Math.min(limits.maxRenderWidthPx, Math.round(targetWidthPx / 32) * 32),
  );
}

/** The widest raster of `page`, on the same 32 px grid, whose pixel count
 *  stays within the host's `limits.maxRenderPixels`. The host refuses a
 *  larger render, so a very tall page is asked for narrower and upscaled
 *  rather than shown as an error. The height is rounded up here, never
 *  below the host's own rounding, so a width that fits here fits there. */
function budgetWidth(page: PdfPageDescriptor | undefined, maxPixels: number): number {
  if (!page || !(page.widthPoints > 0) || !(page.heightPoints > 0)) return Infinity;
  const aspect = page.heightPoints / page.widthPoints;
  let width = Math.floor(Math.sqrt(maxPixels / aspect) / 32) * 32;
  while (width > 32 && width * Math.ceil(width * aspect) > maxPixels) width -= 32;
  return width;
}

/** Insertion order doubles as a tiny LRU: a long document should not retain
 *  every visited page for the lifetime of the app. */
function touch<T>(cache: Map<string, T>, key: string, limit: number): T | undefined {
  const hit = cache.get(key);
  if (hit !== undefined) {
    cache.delete(key);
    cache.set(key, hit);
    return hit;
  }
  while (cache.size >= limit) {
    const oldest = cache.keys().next().value as string | undefined;
    if (oldest === undefined) break;
    cache.delete(oldest);
  }
  return undefined;
}

function cacheFor(width: number): { cache: Map<string, Promise<Blob>>; limit: number } {
  return width <= PREVIEW_WIDTH_PX
    ? { cache: thumbnailCache, limit: MAX_CACHED_THUMBNAILS }
    : { cache: rasterCache, limit: MAX_CACHED_PAGE_RASTERS };
}

function rasterKey(request: PdfPageRasterRequest, width: number): string {
  const { descriptor } = request;
  return `${descriptor.revision.contentHash} ${descriptor.path} ${request.pageNumber} ${width}`;
}

function pageRaster(request: PdfPageRasterRequest, width: number): Promise<Blob> {
  const key = rasterKey(request, width);
  const { cache, limit } = cacheFor(width);
  const cached = touch(cache, key, limit);
  if (cached) return cached;
  const pending = api
    .glassPdfRenderPage({
      pdf_id: request.descriptor.pdfId,
      page_number: request.pageNumber,
      target_width_px: width,
    })
    .then((bytes) => new Blob([bytes], { type: PDF_PAGE_IMAGE_MEDIA_TYPE }))
    .catch((error) => {
      cache.delete(key);
      throw error;
    });
  cache.set(key, pending);
  return pending;
}

// ---------------------------------------------------------------------------
// Host wire mappers: the host speaks snake_case (commands/glass_pdf.rs,
// glass_pdf/mod.rs); the reader reads the camelCase types. The core's own
// shapes map through `@glasswork/glasspdf/wire`.
// ---------------------------------------------------------------------------

export function fromWireFileRevision(revision: WirePdfFileRevision): PdfFileRevision {
  return {
    byteSize: revision.byte_size,
    modifiedMillis: revision.modified_millis,
    contentHash: revision.content_hash,
  };
}

export function toWireFileRevision(revision: PdfFileRevision): WirePdfFileRevision {
  return {
    byte_size: revision.byteSize,
    modified_millis: revision.modifiedMillis,
    content_hash: revision.contentHash,
  };
}

export function fromWireDescriptor(response: WireGlassPdfOpenResponse): GlassPdfOpenResponse {
  return {
    pdfId: response.pdf_id,
    path: response.path,
    title: response.title,
    format: response.format,
    capabilities: fromWireCapabilities(response.capabilities),
    hostCapabilities: { versionedSaving: response.host_capabilities.versioned_saving },
    permissions: response.permissions ? fromWirePermissions(response.permissions) : null,
    limits: fromWireLimits(response.limits),
    revision: fromWireFileRevision(response.revision),
    pages: response.pages.map(fromWirePageDescriptor),
    preferredExternalApp: response.preferred_external_app,
    history: {
      canUndo: response.history.can_undo,
      canRedo: response.history.can_redo,
      limit: response.history.limit,
    },
  };
}

export function fromWireHistoryResponse(response: WireGlassPdfHistoryResponse): GlassPdfHistoryResponse {
  return {
    outputPath: response.output_path,
    revision: fromWireFileRevision(response.revision),
  };
}

export function fromWireFileStatus(status: WirePdfFileStatus): PdfFileStatus {
  return {
    status: status.status,
    currentRevision: status.current_revision ? fromWireFileRevision(status.current_revision) : null,
  };
}

/** The applied transaction always carries the actor the host stamped. */
export function fromWireApplyResponse(response: WireGlassPdfApplyEditsResponse): GlassPdfApplyEditsResponse {
  return {
    outputPath: response.output_path,
    savedInPlace: response.saved_in_place,
    revision: response.revision ? fromWireFileRevision(response.revision) : null,
    transaction: { ...fromWireTransaction(response.transaction), actor: response.actor },
    receipt: fromWireReceipt(response.receipt),
    actor: response.actor,
    wire: { transaction: response.transaction, receipt: response.receipt },
  };
}

/** The Rust `PdfHandleError` messages, verbatim (contract lock
 *  `pdf_handle_error_kinds_agree_across_the_boundary`). */
const HANDLE_ERROR_MESSAGES: Record<PdfHandleErrorKind, string> = {
  unknown_handle: 'The document handle is no longer open. Reload the document.',
  changed: 'The source file changed outside GlassWork. Reload to view the external version.',
  missing: 'The source file was moved or deleted outside GlassWork.',
  password_required: 'This PDF is protected by a password. Enter it to open the document.',
  password_incorrect: 'Incorrect password.',
  password_released:
    'GlassWork released this password-protected PDF from memory and keeps no password. Enter the password to reopen it.',
  failed: 'The PDF operation failed.',
};

function isHandleErrorKind(value: unknown): value is PdfHandleErrorKind {
  return typeof value === 'string' && value in HANDLE_ERROR_MESSAGES;
}

/** Every handle command rejects with a typed `PdfHandleError`; anything else
 *  (a transport failure, a mock's thrown `Error`) is `failed` with whatever
 *  text it carried. A `failed` never loses its message. */
export function handleFailure(error: unknown): PdfHandleFailure {
  if (error && typeof error === 'object' && 'kind' in error) {
    const { kind, message } = error as PdfHandleError;
    if (isHandleErrorKind(kind)) {
      return {
        kind,
        message: typeof message === 'string' && message ? message : HANDLE_ERROR_MESSAGES[kind],
      };
    }
  }
  return {
    kind: 'failed',
    message: error instanceof Error ? error.message : String(error),
  };
}

export const glassPdfService: GlassPdfService = {
  async open(path, password) {
    return fromWireDescriptor(
      await api.glassPdfOpen(password === undefined ? { path } : { path, password }),
    );
  },

  close(descriptor) {
    return api.glassPdfClose({ pdf_id: descriptor.pdfId }).catch(() => {
      // Nothing to recover: the host forgets an id on its own once the
      // reader stops calling it, and a failed close leaves no handle to act on.
    });
  },

  renderPage(request, { onImage, onError }) {
    let cancelled = false;
    let fullArrived = false;
    const fullWidth = Math.min(
      quantizeWidth(request.targetWidthPx, request.descriptor.limits),
      budgetWidth(
        request.descriptor.pages[request.pageNumber - 1],
        request.descriptor.limits.maxRenderPixels,
      ),
    );
    // Read before rendering: `pageRaster` populates the cache, so asking
    // afterwards would always say hit.
    const alreadyRastered = cacheFor(fullWidth).cache.has(rasterKey(request, fullWidth));

    // The preview is requested BEFORE the full raster, not after. PDFium is
    // serialized process-wide, so whichever request reaches the native library
    // first holds it; asking for the expensive one first would park the cheap
    // frame behind it and there would be no ready frame at all.
    if (!alreadyRastered && fullWidth >= PREVIEW_WORTH_IT_WIDTH_PX) {
      void pageRaster(request, PREVIEW_WIDTH_PX)
        .then((image) => {
          if (!cancelled && !fullArrived) onImage(image);
        })
        .catch(() => {
          // A preview is an optimization: the full raster still reports its own
          // failure, and reporting this one too would race a usable image.
        });
    }

    void pageRaster(request, fullWidth)
      .then((image) => {
        fullArrived = true;
        if (!cancelled) onImage(image);
      })
      .catch((error) => {
        if (!cancelled) onError(handleFailure(error));
      });

    return () => {
      cancelled = true;
    };
  },

  pageContent({ descriptor, pageNumber }) {
    const key = `${descriptor.revision.contentHash} ${descriptor.path} ${pageNumber}`;
    const cached = touch(contentCache, key, MAX_CACHED_PAGE_CONTENT);
    if (cached) return cached;
    const pending = api
      .glassPdfPageContent({ pdf_id: descriptor.pdfId, page_number: pageNumber })
      .then(fromWirePageContent)
      .catch((error) => {
        contentCache.delete(key);
        throw error;
      });
    contentCache.set(key, pending);
    return pending;
  },

  async search({ descriptor, query, maxResults = 200 }) {
    const hits = await api.glassPdfSearch({ pdf_id: descriptor.pdfId, query, max_results: maxResults });
    return hits.map(fromWireSearchHit);
  },

  async fileStatus(descriptor) {
    return fromWireFileStatus(
      await api.glassPdfFileStatus({
        path: descriptor.path,
        expected_revision: toWireFileRevision(descriptor.revision),
      })
    );
  },

  async resolveAnchor(descriptor, anchor) {
    return fromWireResolvedAnchor(
      await api.glassPdfResolveAnchor({ pdf_id: descriptor.pdfId, anchor: toWireAnchor(anchor) })
    );
  },

  async applyEdits({ descriptor, transaction, actor, save = 'new_version' }) {
    const request: WireGlassPdfApplyEditsRequest = {
      pdf_id: descriptor.pdfId,
      transaction: toWireTransaction(transaction),
      save,
    };
    if (actor != null) request.actor = actor;
    return fromWireApplyResponse(await api.glassPdfApplyEdits(request));
  },

  async formFields(descriptor) {
    return (await api.glassPdfFormFields({ pdf_id: descriptor.pdfId })).map(fromWireFormField);
  },

  async annotations(descriptor) {
    return (await api.glassPdfAnnotations({ pdf_id: descriptor.pdfId })).map(fromWireAnnotation);
  },

  async stepHistory(descriptor, step) {
    const request = { pdf_id: descriptor.pdfId };
    return fromWireHistoryResponse(
      await (step === 'undo' ? api.glassPdfUndoEdit(request) : api.glassPdfRedoEdit(request)),
    );
  },

  async openExternal(path, app) {
    await api.glassPdfOpenExternal({ path, app });
  },

  async followLink(target) {
    if (target.kind === 'internal_page') {
      return { pageNumber: target.pageNumber };
    }
    await openInBrowser(target.uri);
    return {};
  },
};

