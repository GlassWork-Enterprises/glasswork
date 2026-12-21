import { FileSpreadsheet, FileText, type LucideIcon } from 'lucide-react';
import { useEffect, useState } from 'react';

import type { WorkbenchSpreadsheetPreview } from '@/lib/ipc/artifacts';
import { PDF_PAGE_IMAGE_MEDIA_TYPE } from '@/lib/ipc/glassPdf';
import type { OutputPreviewKind } from '@/lib/outputPreview';
import { spreadsheetColumnLabel } from '@/lib/spreadsheetA1';
import { api } from '@/lib/tauri';

/** Twice the card's CSS width, so page text stays sharp on Retina. */
const PDF_PREVIEW_WIDTH_PX = 480;

export interface OutputFilePreviewProps {
  kind: Exclude<OutputPreviewKind, 'image'>;
  /** Absolute path the preview reads. */
  path: string;
  label: string;
  /** The version's extracted text; the .docx card shows it. */
  previewText?: string | null;
  onOpen: () => void | Promise<void>;
  /** Tooltip naming where a click goes. */
  openTitle: string;
}

/**
 * A run's PDF, Word or spreadsheet output, shown as a small picture of its
 * first page or first cells. Same frame as an output image so a row of
 * outputs lines up; a click opens the file rather than a viewer.
 */
export function OutputFilePreview({
  kind,
  path,
  label,
  previewText,
  onOpen,
  openTitle,
}: OutputFilePreviewProps) {
  const [pending, setPending] = useState(false);
  return (
    <span
      className="inline-flex w-full rounded-md border border-border bg-background/60 p-0.5"
      data-testid="artifact-output-preview"
    >
      <button
        type="button"
        disabled={pending}
        onClick={() => {
          if (pending) return;
          setPending(true);
          void Promise.resolve()
            .then(onOpen)
            .finally(() => setPending(false));
        }}
        title={openTitle}
        aria-label={`Open preview of ${label}`}
        className="inline-flex h-40 w-full items-center justify-center overflow-hidden rounded transition hover:ring-2 hover:ring-accent focus-visible:ring-2 focus-visible:ring-accent disabled:opacity-60"
      >
        {kind === 'pdf' && <PdfFirstPage path={path} label={label} />}
        {kind === 'docx' && <DocxPage text={previewText} />}
        {kind === 'spreadsheet' && <SheetCorner path={path} />}
      </button>
    </span>
  );
}

function PreviewIcon({ icon: Icon }: { icon: LucideIcon }) {
  return <Icon className="h-6 w-6 text-muted-foreground" aria-hidden />;
}

function PdfFirstPage({ path, label }: { path: string; label: string }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let disposed = false;
    let objectUrl: string | null = null;
    setUrl(null);
    void (async () => {
      const opened = await api.glassPdfOpen({ path });
      try {
        const bytes = await api.glassPdfRenderPage({
          pdf_id: opened.pdf_id,
          page_number: 1,
          target_width_px: PDF_PREVIEW_WIDTH_PX,
        });
        objectUrl = URL.createObjectURL(new Blob([bytes], { type: PDF_PAGE_IMAGE_MEDIA_TYPE }));
        if (disposed) URL.revokeObjectURL(objectUrl);
        else setUrl(objectUrl);
      } finally {
        void api.glassPdfClose({ pdf_id: opened.pdf_id }).catch(() => undefined);
      }
    })().catch(() => {
      // Unreadable or password-protected: the icon stays and a click
      // still opens the file, where the reader explains.
    });
    return () => {
      disposed = true;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [path]);
  return url ? (
    <img src={url} alt={label} className="h-full w-full object-contain" />
  ) : (
    <PreviewIcon icon={FileText} />
  );
}

/** About as much text as the card shows at this size. */
const DOCX_PREVIEW_CHARS = 900;

/** The document's opening text on a page. Paper is content, not chrome:
 *  it reads as a page beside a rendered PDF page. */
function DocxPage({ text }: { text?: string | null }) {
  const body = text?.trim();
  if (!body) return <PreviewIcon icon={FileText} />;
  return (
    <span className="h-full w-full overflow-hidden bg-[#f4f6fa] px-3 py-2 text-left text-[8px] leading-[11px] text-[#1f2633]">
      {body.slice(0, DOCX_PREVIEW_CHARS)}
    </span>
  );
}

function SheetCorner({ path }: { path: string }) {
  const [preview, setPreview] = useState<WorkbenchSpreadsheetPreview | null>(null);
  useEffect(() => {
    let disposed = false;
    setPreview(null);
    api
      .workbenchSpreadsheetPreview({ path })
      .then((next) => {
        if (!disposed) setPreview(next);
      })
      .catch(() => {
        // The icon stays; a click still opens the workbook.
      });
    return () => {
      disposed = true;
    };
  }, [path]);
  if (!preview || preview.rows.length === 0) return <PreviewIcon icon={FileSpreadsheet} />;
  const columns = Math.max(...preview.rows.map((row) => row.length));
  const header = 'truncate bg-background-tertiary px-1 text-center text-muted-foreground';
  // A grid of spans, not a table: a button may only hold phrasing content.
  return (
    <span
      className="grid h-full w-full auto-rows-[16px] content-start gap-px bg-border text-left text-[9px] leading-[16px]"
      style={{ gridTemplateColumns: `1.25rem repeat(${columns}, minmax(0, 1fr))` }}
    >
      <span className="bg-background-tertiary" />
      {Array.from({ length: columns }, (_, column) => (
        <span key={column} className={header}>
          {spreadsheetColumnLabel(preview.startColumn - 1 + column)}
        </span>
      ))}
      {preview.rows.map((row, rowOffset) => [
        <span key={`r${rowOffset}`} className={header}>
          {preview.startRow + rowOffset}
        </span>,
        ...Array.from({ length: columns }, (_, column) => (
          <span key={`${rowOffset}:${column}`} className="truncate bg-background px-1 text-foreground-secondary">
            {row[column] ?? ''}
          </span>
        )),
      ])}
    </span>
  );
}
