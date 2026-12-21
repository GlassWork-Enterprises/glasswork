import type { ConversationCitation } from '@/lib/ipc/research';
/** Citation presentation shared by Workroom, Workbench, and general chat. */
import type { ReactNode } from 'react';
import { useState } from 'react';
import { ChevronDown, ChevronUp } from 'lucide-react';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import {
  citationMetadataString,
  citationQuote,
  citationSourceTitle,
  citationSourceUrl,
  isSpreadsheetCitationRecord,
  visibleCitationAnchorLabel,
} from '@/lib/citations';
import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';

function citationChipTitle(citation: ConversationCitation): string {
  return citationSourceTitle(citation);
}

function citationHost(citation: ConversationCitation): string | null {
  const uri = citationSourceUrl(citation);
  return uri ? new URL(uri).host.replace(/^www\./, '') : null;
}

function openCitation(citation: ConversationCitation, onOpen?: () => void) {
  if (onOpen) {
    onOpen();
    return;
  }
  const url = citationSourceUrl(citation);
  if (!url) return;
  void openInBrowser(url).catch((cause) => {
    showError(cause instanceof Error ? cause : new Error(String(cause)), 'Could not open source');
  });
}

export function CitationHoverContent({ citation }: { citation: ConversationCitation }) {
  const anchor = visibleCitationAnchorLabel(citation);
  const host = citationHost(citation);
  const passage = citationQuote(citation) || null;
  const spreadsheet = isSpreadsheetCitationRecord(citation);
  return (
    <>
      <div className="text-xs font-semibold text-foreground">{citationChipTitle(citation)}</div>
      {(anchor || (!spreadsheet && host)) && (
        <div className="mt-1 text-[11px] text-muted-foreground">
          {[anchor, spreadsheet ? null : host].filter(Boolean).join(' · ')}
        </div>
      )}
      {!spreadsheet && passage && (
        <div className="mt-2 line-clamp-5 text-xs text-foreground-secondary">{passage}</div>
      )}
    </>
  );
}

/**
 * Inline numbered citation chip with a hover card (source title, anchor,
 * quoted passage) rendered from local citation data. Callers must only
 * render a chip for markers backed by a citation record — a marker without
 * one is omitted from the rendered answer. Uses aria-disabled instead of
 * disabled so the hover card still opens on chips with no open target.
 */
export function CitationChip({
  label,
  citation,
  onOpen,
}: {
  label: ReactNode;
  citation: ConversationCitation;
  onOpen?: () => void;
}) {
  const canOpen = Boolean(onOpen || citationSourceUrl(citation));
  return (
    <TooltipProvider delayDuration={0}>
      <Tooltip>
        <TooltipTrigger asChild>
          <button
            type="button"
            aria-disabled={!canOpen}
            className={cn(
              'mx-0.5 inline-flex h-5 min-w-5 items-center justify-center rounded-full border px-1 text-[11px] font-semibold leading-none',
              canOpen
                ? 'border-primary/45 bg-primary/15 text-primary hover:bg-primary/25'
                : 'cursor-default border-border bg-background text-muted-foreground'
            )}
            onClick={() => {
              if (canOpen) openCitation(citation, onOpen);
            }}
          >
            {label}
          </button>
        </TooltipTrigger>
        <TooltipContent
          side="top"
          align="start"
          className="max-w-sm border-border bg-[var(--gw-solid-base)] p-3 text-left"
        >
          <CitationHoverContent citation={citation} />
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}

/**
 * Spreadsheet evidence produces one record per query capture, so several
 * chips can share one workbook title: label those by the live cell they
 * anchor ("Projections!O20") — the distinguishing fact — and keep the
 * workbook title in the hover card.
 */
function sourceRowLabel(citation: ConversationCitation): string {
  const sheet = citationMetadataString(citation, 'sheetName');
  const cell = citationMetadataString(citation, 'cellRef');
  if (sheet && cell) return `${sheet}!${cell}`;
  return citationChipTitle(citation);
}

function sourceRowKey(citation: ConversationCitation): string {
  return (
    citation.sourceId ??
    citationMetadataString(citation, 'uri') ??
    citationMetadataString(citation, 'url') ??
    citation.sourceTitle ??
    citation.id
  );
}

/**
 * Compact "Sources" strip for turns whose citations were gathered from tool
 * results but whose text carries no inline [n] markers — the common shape
 * for Work and Plan runs. One pill per distinct source, hover card and
 * click-to-open like inline chips.
 */
export function CitationSourcesRow({
  citations,
  onOpenCitation,
  initialVisibleCount = 4,
}: {
  citations: ConversationCitation[];
  onOpenCitation?: (citation: ConversationCitation) => void;
  initialVisibleCount?: number;
}) {
  const [expanded, setExpanded] = useState(false);
  const unique: ConversationCitation[] = [];
  const seen = new Set<string>();
  for (const citation of citations) {
    if (citation.metadata?.anchorSurface === true) continue;
    const key = sourceRowKey(citation);
    if (seen.has(key)) continue;
    seen.add(key);
    unique.push(citation);
  }
  if (unique.length === 0) return null;
  const visible = expanded ? unique : unique.slice(0, initialVisibleCount);
  const hiddenCount = unique.length - visible.length;
  return (
    <div aria-label="Citation sources" className="mt-2 flex flex-wrap items-center gap-1.5">
      <span className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
        Sources
      </span>
      {visible.map((citation, index) => (
        <TooltipProvider key={citation.id} delayDuration={0}>
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-disabled={!onOpenCitation && !citationSourceUrl(citation)}
                className={cn(
                  'inline-flex h-6 max-w-[16rem] items-center gap-1.5 rounded-full border border-border bg-background px-2 text-[11px] text-foreground-secondary',
                  (onOpenCitation || citationSourceUrl(citation))
                    ? 'hover:border-primary/45 hover:bg-primary/10 hover:text-primary'
                    : 'cursor-default',
                )}
                onClick={() => openCitation(
                  citation,
                  onOpenCitation ? () => onOpenCitation(citation) : undefined,
                )}
              >
                <span className="font-semibold">{index + 1}</span>
                <span className="min-w-0 truncate">{sourceRowLabel(citation)}</span>
              </button>
            </TooltipTrigger>
            <TooltipContent
              side="top"
              align="start"
              className="max-w-sm border-border bg-[var(--gw-solid-base)] p-3 text-left"
            >
              <CitationHoverContent citation={citation} />
            </TooltipContent>
          </Tooltip>
        </TooltipProvider>
      ))}
      {unique.length > initialVisibleCount && (
        <button
          type="button"
          className="inline-flex h-6 items-center gap-1 rounded-full border border-border bg-background px-2 text-[11px] text-muted-foreground hover:border-primary/45 hover:text-foreground"
          onClick={() => setExpanded((current) => !current)}
          aria-expanded={expanded}
        >
          {expanded ? <ChevronUp className="h-3 w-3" /> : <ChevronDown className="h-3 w-3" />}
          {expanded ? 'Show less' : `${hiddenCount} more`}
        </button>
      )}
    </div>
  );
}
