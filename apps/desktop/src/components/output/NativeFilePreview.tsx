import { useEffect, useRef, useState } from 'react';
import { ChevronLeft, ChevronRight, Loader2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { ImagePreviewWorkspace } from '@/components/workbench/ImagePreviewWorkspace';
import { loadSlideImage, releaseSlideImage } from '@/components/workbench/slideImages';
import { fileExtension, openFileViaOs } from '@/lib/fileOpen';
import { GlassDocxViewerSession } from '@/lib/glassDocxViewer';
import type { WorkbenchSpreadsheetPreview } from '@/lib/ipc/artifacts';
import type { GlassPdfOpenResponse } from '@/lib/ipc/glassPdf';
import type { SlidesDescriptor } from '@/lib/ipc/glassSlides';
import { glassDocxService } from '@/lib/services/glassDocxService';
import { glassPdfService, handleFailure } from '@/lib/services/glassPdfService';
import { glassSlidesService } from '@/lib/services/glassSlidesService';
import { openInBrowser } from '@/lib/shell';
import { spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import { api } from '@/lib/tauri';
import { isWorkbenchImageFormat, workbenchModeForPath } from '@/lib/workbench';
import type { OutputTab } from '@/stores/outputTabsStore';

type FileTab = Extract<OutputTab, { kind: 'file' }>;

function Loading() {
  return <Loader2 className="m-auto h-4 w-4 animate-spin" aria-label="Loading preview" />;
}

function PreviewError({ error, path }: { error: unknown; path: string }) {
  const message = error && typeof error === 'object' && 'message' in error ? error.message : error;
  return (
    <div role="alert" className="m-auto flex flex-col items-center gap-2 p-4 text-center text-sm">
      <span>Preview unavailable</span>
      <span className="break-words text-xs text-muted-foreground">{String(message)}</span>
      <Button size="sm" variant="outline" onClick={() => void openFileViaOs(path)}>Open externally</Button>
    </div>
  );
}

/** Read the saved file without creating a session or a second editable model.
 * Only the explicit Workbench handoff can bind the run's live workbook. */
export default function NativeFilePreview({ tab }: { tab: FileTab }) {
  const imageRef = useRef<HTMLDivElement>(null);
  const { path } = tab;
  const extension = fileExtension(path);
  const mode = workbenchModeForPath(path);
  if (isWorkbenchImageFormat(extension)) {
    return <ImagePreviewWorkspace path={path} projectId={tab.projectId ?? null} documentRef={imageRef} />;
  }
  if (mode === 'spreadsheet') return <SheetPreview path={path} />;
  if (extension === 'docx' || extension === 'docm') return <DocxPreview path={path} />;
  if (extension === 'pdf' || (mode === 'slides' && extension !== 'ppt')) {
    return <PagedPreview path={path} pdf={extension === 'pdf'} />;
  }
  return <LegacyPreview path={path} />;
}

function SheetPreview({ path }: { path: string }) {
  const [index, setIndex] = useState(0);
  const [sheet, setSheet] = useState<WorkbenchSpreadsheetPreview | null>(null);
  const [error, setError] = useState<unknown>();
  useEffect(() => {
    let current = true;
    setSheet(null);
    api.workbenchSpreadsheetPreview({ path, sheetIndex: index }).then(
      (result) => { if (current) setSheet(result); },
      (cause) => { if (current) setError(cause); },
    );
    return () => { current = false; };
  }, [path, index]);
  if (error) return <PreviewError path={path} error={error} />;
  if (!sheet) return <Loading />;
  const columns = Array.from({ length: Math.max(0, ...sheet.rows.map((row) => row.length)) },
    (_, offset) => spreadsheetColumnLabel(sheet.startColumn - 1 + offset));
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="output-sheet">
      <div className="flex items-center gap-2 border-b border-border px-2 py-1">
        <select aria-label="Preview sheet" value={index} onChange={(event) => setIndex(Number(event.target.value))}
          className="h-7 min-w-0 rounded border border-border bg-control px-2 text-xs">
          {sheet.sheetNames.map((name, i) => <option key={name} value={i}>{name}</option>)}
        </select>
        {sheet.truncated && <span className="text-xs text-muted-foreground">Partial workbook preview</span>}
      </div>
      <div className="min-h-0 flex-1 overflow-auto">
        {columns.length ? (
          <table className="w-full border-separate border-spacing-0 text-xs tabular-nums">
            <thead className="sticky top-0 z-10 bg-[var(--gw-solid-base)] text-muted-foreground">
              <tr><th />{columns.map((name) => <th key={name} className="h-6 border-b border-r border-border">{name}</th>)}</tr>
            </thead>
            <tbody>
              {sheet.rows.map((row, offset) => (
                <tr key={offset} className="hover:bg-background-hover">
                  <th className="sticky left-0 border-b border-r border-border bg-[var(--gw-solid-base)] px-2 font-normal text-muted-foreground">{sheet.startRow + offset}</th>
                  {columns.map((name, i) => (
                    <td key={name} title={row[i]} className="h-7 min-w-24 max-w-64 truncate border-b border-r border-border px-2">{row[i]}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        ) : <p className="p-3 text-xs text-muted-foreground">Empty sheet</p>}
      </div>
    </div>
  );
}

function DocxPreview({ path }: { path: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [error, setError] = useState<unknown>();
  const [ready, setReady] = useState(false);
  useEffect(() => {
    const container = host.current!;
    let current = true;
    let viewer: GlassDocxViewerSession | undefined;
    // Observe the unscaled viewport. The renderer is max-content and zooms
    // its pages while keeping its gutters fixed.
    const viewport = container.parentElement!;
    let observer: ResizeObserver | undefined;
    void (async () => {
      const descriptor = await glassDocxService.open(path);
      const source = await glassDocxService.readSource(descriptor);
      if (!current) return;
      viewer = await GlassDocxViewerSession.render(container, source, descriptor, { openExternalUrl: openInBrowser });
      if (!current) return viewer.dispose();
      const width = Math.max(1, ...viewer.describePages().map((page) => page.width));
      const style = getComputedStyle(container);
      const gutters = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
      const fit = () => viewer?.setScale(Math.min(1, (viewport.clientWidth - gutters) / width));
      fit();
      observer = new ResizeObserver(fit);
      observer.observe(viewport);
      setReady(true);
    })().catch((cause) => { if (current) setError(cause); });
    return () => {
      current = false;
      observer?.disconnect();
      viewer?.dispose();
    };
  }, [path]);
  if (error) return <PreviewError path={path} error={error} />;
  return (
    <div className="h-full overflow-auto" data-testid="output-docx">
      {!ready && <Loading />}
      <div ref={host} className="glass-docx-render-root" />
    </div>
  );
}

type Pages = { kind: 'pdf'; descriptor: GlassPdfOpenResponse } | { kind: 'slides'; descriptor: SlidesDescriptor };

function PagedPreview({ path, pdf }: { path: string; pdf: boolean }) {
  const [pages, setPages] = useState<Pages>();
  const [index, setIndex] = useState(0);
  const [error, setError] = useState<unknown>();
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    let current = true;
    let handle: GlassPdfOpenResponse | undefined;
    void (async () => {
      if (pdf) {
        handle = await glassPdfService.open(path);
        if (!current) return glassPdfService.close(handle);
        setPages({ kind: 'pdf', descriptor: handle });
      } else {
        const descriptor = await glassSlidesService.open(path);
        if (current) setPages({ kind: 'slides', descriptor });
      }
    })().catch((cause) => { if (current) setError(pdf ? handleFailure(cause) : cause); });
    return () => {
      current = false;
      if (handle) void glassPdfService.close(handle);
    };
  }, [path, pdf]);
  const count = pages?.kind === 'pdf' ? pages.descriptor.pages.length : pages?.descriptor.slides.length;
  useEffect(() => {
    if (!pages || !count) return;
    let current = true;
    let release: (() => void) | undefined;
    const fail = (cause: unknown) => { if (current) setError(cause); };
    if (pages.kind === 'pdf') {
      const cancel = glassPdfService.renderPage({
        descriptor: pages.descriptor, pageNumber: index + 1, targetWidthPx: 1200,
      }, {
        onImage: (blob) => {
          if (!current) return;
          release?.();
          const next = URL.createObjectURL(blob);
          release = () => URL.revokeObjectURL(next);
          setUrl(next);
        },
        onError: fail,
      });
      return () => { current = false; cancel(); release?.(); };
    }
    void loadSlideImage(path, pages.descriptor, index).then((image) => {
      if (!current) return releaseSlideImage(image);
      release = () => releaseSlideImage(image);
      setUrl(image.url);
    }, fail);
    return () => { current = false; release?.(); };
  }, [path, pages, count, index]);
  if (error || count === 0) return <PreviewError path={path} error={error ?? 'No pages to display.'} />;
  if (!count) return <Loading />;
  const unit = pdf ? 'Page' : 'Slide';
  const navigate = (next: number) => {
    setUrl(undefined);
    setIndex(next);
  };
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center justify-center gap-2 border-b border-border py-1 text-xs tabular-nums">
        <Button variant="ghost" size="icon" className="h-7 w-7" aria-label={`Previous ${unit.toLowerCase()}`}
          disabled={!index} onClick={() => navigate(index - 1)}><ChevronLeft className="h-4 w-4" /></Button>
        {unit} {index + 1} of {count}
        <Button variant="ghost" size="icon" className="h-7 w-7" aria-label={`Next ${unit.toLowerCase()}`}
          disabled={index + 1 >= count} onClick={() => navigate(index + 1)}><ChevronRight className="h-4 w-4" /></Button>
      </div>
      <div key={index} className="flex min-h-0 flex-1 overflow-auto p-2">
        {url ? <img className="my-auto h-auto w-full" alt={`${unit} ${index + 1}`} src={url} /> : <Loading />}
      </div>
    </div>
  );
}

/** Legacy Word and PowerPoint imports expose extracted text only. */
function LegacyPreview({ path }: { path: string }) {
  const [text, setText] = useState<string>();
  const [error, setError] = useState<unknown>();
  useEffect(() => {
    let current = true;
    const kind = workbenchModeForPath(path);
    if (kind !== 'word' && kind !== 'slides') return;
    api.artifactModeImport({ path, kind }).then(
      (result) => { if (current) setText(result.textPreview); },
      (cause) => { if (current) setError(cause); },
    );
    return () => { current = false; };
  }, [path]);
  if (error) return <PreviewError path={path} error={error} />;
  if (text === undefined) return <Loading />;
  return <div className="h-full overflow-auto whitespace-pre-wrap p-3 text-sm"><p className="mb-2 text-xs text-muted-foreground">Extracted text preview</p>{text}</div>;
}
