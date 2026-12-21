import { useEffect, useRef, useState, type RefObject } from 'react';
import { ExternalLink, FolderOpen, Maximize, Minus, Plus } from 'lucide-react';
import { api } from '@/lib/tauri';
import { fileBasename, openFileViaOs, revealFileInFolder } from '@/lib/fileOpen';

/** File-backed raster preview, using the existing document session lifecycle.
 * Pixels have no editable text/shape objects; do not offer document exports. */

/** Horizontal/vertical padding inside the image viewport (p-4), subtracted
 * when fitting the image to the available space. */
const VIEWPORT_PADDING_PX = 32;

function sameBytes(left: Uint8Array, right: Uint8Array): boolean {
  if (left.length !== right.length) return false;
  for (let index = 0; index < left.length; index += 1) {
    if (left[index] !== right[index]) return false;
  }
  return true;
}

export function ImagePreviewWorkspace({
  path,
  projectId,
  documentRef,
}: {
  path: string;
  projectId: string | null;
  documentRef: RefObject<HTMLDivElement | null>;
}) {
  const viewportRef = useRef<HTMLDivElement>(null);
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dimensions, setDimensions] = useState({ width: 0, height: 0 });
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  const [zoom, setZoom] = useState<number | null>(null);

  useEffect(() => {
    let disposed = false;
    let objectUrl: string | null = null;
    let shown: Uint8Array | null = null;
    let latestRead = 0;
    setUrl(null);
    setError(null);
    setDimensions({ width: 0, height: 0 });
    setZoom(null);
    const read = () => {
      const readId = ++latestRead;
      void api.workbenchImageRead({ path }).then((bytes) => {
        if (disposed || readId !== latestRead) return;
        setError(null);
        const next = new Uint8Array(bytes);
        if (shown && sameBytes(shown, next)) return;
        shown = next;
        // The backend validates that the bytes match the extension before
        // returning them (image_preview::read rejects mismatches), so the
        // extension alone determines the Blob MIME type here.
        const type = /\.png$/i.test(path) ? 'image/png' : 'image/jpeg';
        const previousUrl = objectUrl;
        objectUrl = URL.createObjectURL(new Blob([next], { type }));
        setUrl(objectUrl);
        if (previousUrl) URL.revokeObjectURL(previousUrl);
      }).catch((failure: unknown) => {
        if (disposed || readId !== latestRead) return;
        setError(failure instanceof Error ? failure.message : String(failure));
        setDimensions({ width: 0, height: 0 });
      });
    };
    read();
    // "Open externally" invites edits the preview cannot see, so re-read on
    // focus like the PDF, DOCX and Slides readers. Same bytes keep the view
    // and zoom; a missing file replaces the stale pixels with the error.
    window.addEventListener('focus', read);
    return () => {
      disposed = true;
      window.removeEventListener('focus', read);
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [path]);

  useEffect(() => {
    const element = viewportRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => {
      setViewport({ width: entry.contentRect.width, height: entry.contentRect.height });
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const fit = dimensions.width > 0 && dimensions.height > 0 && viewport.width > 0 && viewport.height > 0
    ? Math.min(1, Math.max(1, viewport.width - VIEWPORT_PADDING_PX) / dimensions.width,
      Math.max(1, viewport.height - VIEWPORT_PADDING_PX) / dimensions.height)
    : 1;
  const scale = zoom ?? fit;
  const measuredPreview = dimensions.width > 0 && dimensions.height > 0 && viewport.width > 0 && viewport.height > 0;
  const buttonClass = 'inline-flex h-7 items-center justify-center gap-1 rounded px-2 text-xs text-foreground-secondary hover:bg-background-hover focus-visible:ring-1 focus-visible:ring-primary disabled:opacity-40';
  return (
    <div ref={documentRef} className="flex h-full min-h-0 flex-col" data-testid="workbench-image-preview">
      <div className="flex h-9 shrink-0 items-center gap-1 border-b border-border px-3">
        <button className={buttonClass} type="button" aria-label="Zoom out" disabled={!url || scale <= 0.1}
          onClick={() => setZoom(Math.max(0.1, scale / 1.25))}><Minus className="h-3.5 w-3.5" /></button>
        <span className="w-12 text-center text-xs tabular-nums text-muted-foreground">{Math.round(scale * 100)}%</span>
        <button className={buttonClass} type="button" aria-label="Zoom in" disabled={!url || scale >= 4}
          onClick={() => setZoom(Math.min(4, scale * 1.25))}><Plus className="h-3.5 w-3.5" /></button>
        <button className={buttonClass} type="button" onClick={() => setZoom(null)} disabled={!url}>
          <Maximize className="h-3.5 w-3.5" />Fit</button>
        <span className="ml-2 truncate text-xs text-muted-foreground">
          {dimensions.width > 0 ? `${dimensions.width} × ${dimensions.height} · Read-only image` : 'Read-only image'}
        </span>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <button className={buttonClass} type="button" onClick={() => void revealFileInFolder(path, { projectId })}
            aria-label="Show image in folder" title="Show image in folder"><FolderOpen className="h-3.5 w-3.5" /></button>
          <button className={buttonClass} type="button" onClick={() => void openFileViaOs(path, { projectId })}>
            <ExternalLink className="h-3.5 w-3.5" />Open externally</button>
        </div>
      </div>
      <div ref={viewportRef} className="min-h-0 flex-1 overflow-auto" tabIndex={0} aria-label="Image preview viewport">
        {error ? (
          <div role="alert" className="p-6 text-sm text-status-red">{error}</div>
        ) : url ? (
          <div className="flex min-h-full min-w-full w-max items-center justify-center p-4">
            {!measuredPreview && <div className="p-6 text-sm text-muted-foreground">Loading image…</div>}
            <img src={url} alt={fileBasename(path)} draggable={false}
              style={measuredPreview ? { width: dimensions.width * scale, height: dimensions.height * scale } : { width: 0, height: 0, visibility: 'hidden' }}
              className="block max-w-none shrink-0"
              onLoad={(event) => setDimensions({ width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight })}
              onError={() => setError('Could not display this image. Try opening it externally.')} />
          </div>
        ) : <div className="p-6 text-sm text-muted-foreground">Loading image…</div>}
      </div>
    </div>
  );
}
