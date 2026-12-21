import { useLayoutEffect, useRef, type RefObject } from 'react';
import { ChevronDown, ExternalLink, FileText, FolderSearch, Presentation, Table2 } from 'lucide-react';
import { citationWindowForClaim } from '@/lib/citationHighlight';
import { distinctCitationAnchorLabel } from '@/lib/citations';
import { openInBrowser } from '@/lib/shell';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { decodeHtmlText } from '@/lib/htmlEntities';
import { canonicalCitationSourceUri } from '@/lib/citations';
import type { OutputTab } from '@/stores/outputTabsStore';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { isAbsolutePath, openFileViaOs, revealFileInFolder } from '@/lib/fileOpen';
import {
  openArtifactInWorkbench,
  openSpreadsheetInWorkbench,
  workbenchHandoffModeForPath,
} from '@/lib/services/artifactHandoffService';

type SourceTab = Extract<OutputTab, { kind: 'source' }>;

export function SourceCitationView({ tab, embedded = false }: { tab: SourceTab; embedded?: boolean }) {
  const passageScrollRef = useRef<HTMLDivElement>(null);
  const highlightRef = useRef<HTMLElement>(null);
  const sourceTitle = decodeHtmlText(tab.sourceTitle);
  const sourceUri = canonicalCitationSourceUri(tab.sourceUri);
  const anchor = [...new Set([
    distinctCitationAnchorLabel(tab.anchorLabel, sourceUri),
    tab.pageNumber ? `Page ${tab.pageNumber}` : null,
    tab.slideNumber ? `Slide ${tab.slideNumber}` : null,
    tab.timecodeStartSeconds != null ? formatTimecodeRange(tab.timecodeStartSeconds, tab.timecodeEndSeconds) : null,
    tab.bbox ? 'highlighted region' : null,
  ].filter((value): value is string => Boolean(value)))].join(' · ');
  const canOpenUri = /^https?:\/\//i.test(sourceUri);
  const localPath = localSourcePath(sourceUri);
  const workbenchMode = localPath ? workbenchHandoffModeForPath(localPath) : null;
  const openSource = () => {
    const opening = localPath
      ? openFileViaOs(localPath, { projectId: tab.projectId })
      : openInBrowser(sourceUri);
    void opening.catch((cause) => {
      showError(
        cause instanceof Error ? cause : new Error(String(cause)),
        'Could not open source',
        { force: true },
      );
    });
  };
  const openInWorkbench = () => {
    if (!localPath || !workbenchMode) return;
    const opening = workbenchMode === 'spreadsheet'
      ? openSpreadsheetInWorkbench({
          path: localPath,
          projectId: tab.projectId ?? null,
          modelId: tab.modelId,
          anchor: tab.sheetName && tab.cellRef
            ? { sheetName: tab.sheetName, cellRef: tab.cellRef }
            : null,
        })
      : openArtifactInWorkbench({
          path: localPath,
          projectId: tab.projectId ?? null,
          modelId: tab.modelId,
        });
    void opening
      .catch((cause) => {
        showError(
          cause instanceof Error ? cause : new Error(String(cause)),
          'Could not open source in Workbench',
          { force: true },
        );
      });
  };
  const revealSource = () => {
    if (!localPath) return;
    void revealFileInFolder(localPath, { projectId: tab.projectId });
  };

  useLayoutEffect(() => {
    const container = passageScrollRef.current;
    const highlight = highlightRef.current;
    if (!container || !highlight) return;
    const containerTop = container.getBoundingClientRect().top;
    const highlightTop = highlight.getBoundingClientRect().top;
    container.scrollTop = Math.max(
      0,
      container.scrollTop + highlightTop - containerTop - container.clientHeight / 3,
    );
  }, [
    tab.citationId,
    tab.claimText,
    tab.excerpt,
    tab.passageText,
    tab.sourceOffsetStart,
    tab.sourceOffsetEnd,
  ]);

  return (
    <div
      className={cn(
        'flex h-full min-h-[24rem] flex-col overflow-hidden bg-background-secondary',
        !embedded && 'rounded-md border border-border',
      )}
    >
      <div className="border-b border-border px-3 py-3">
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="truncate text-sm font-semibold text-foreground" title={sourceTitle}>
              {sourceTitle}
            </div>
            <div className="mt-1 truncate text-xs text-muted-foreground" title={sourceUri}>
              {sourceUri}
            </div>
            {anchor && (
              <div className="mt-1 text-xs text-primary">
                {anchor}
              </div>
            )}
          </div>
          {localPath ? (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button
                  type="button"
                  className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2 text-xs hover:bg-background-hover"
                  title="Source actions"
                  aria-label="Source actions"
                >
                  <ExternalLink className="h-3.5 w-3.5" />
                  Open source
                  <ChevronDown className="h-3 w-3" />
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-44">
                {workbenchMode && (
                  <DropdownMenuItem onSelect={openInWorkbench}>
                    {workbenchMode === 'spreadsheet' ? (
                      <Table2 className="mr-2 h-3.5 w-3.5" />
                    ) : workbenchMode === 'slides' ? (
                      <Presentation className="mr-2 h-3.5 w-3.5" />
                    ) : (
                      <FileText className="mr-2 h-3.5 w-3.5" />
                    )}
                    Open in Workbench
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem onSelect={openSource}>
                  <ExternalLink className="mr-2 h-3.5 w-3.5" />
                  Open Source
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={revealSource}>
                  <FolderSearch className="mr-2 h-3.5 w-3.5" />
                  Reveal in Finder
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          ) : canOpenUri ? (
            <button
              type="button"
              onClick={openSource}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2 text-xs hover:bg-background-hover"
              title="Open source URL"
              aria-label="Open source URL"
            >
              <ExternalLink className="h-3.5 w-3.5" />
              Open Source
            </button>
          ) : null}
        </div>
      </div>
      <div ref={passageScrollRef} className="min-h-0 flex-1 overflow-auto p-3">
        <div className="whitespace-pre-wrap rounded-md border border-border bg-background px-3 py-3 text-sm leading-6 text-foreground-secondary">
          <HighlightedPassage
            passage={tab.passageText || tab.excerpt || sourceUri}
            excerpt={tab.excerpt}
            claim={tab.claimText ?? null}
            sourceOffsetStart={tab.sourceOffsetStart}
            sourceOffsetEnd={tab.sourceOffsetEnd}
            highlightRef={highlightRef}
          />
        </div>
      </div>
    </div>
  );
}

function localSourcePath(uri: string): string | null {
  if (isAbsolutePath(uri)) return uri;
  if (!uri.toLowerCase().startsWith('file://')) return null;
  try {
    return decodeURIComponent(new URL(uri).pathname);
  } catch {
    return null;
  }
}

function HighlightedPassage({
  passage,
  excerpt,
  claim,
  sourceOffsetStart,
  sourceOffsetEnd,
  highlightRef,
}: {
  passage: string;
  excerpt: string;
  claim?: string | null;
  sourceOffsetStart?: number | null;
  sourceOffsetEnd?: number | null;
  highlightRef: RefObject<HTMLElement | null>;
}) {
  const exactRange = citationStringRange(
    passage,
    sourceOffsetStart,
    sourceOffsetEnd,
  );
  const window = citationWindowForClaim(
    passage,
    claim,
    exactRange ? { index: exactRange.start, length: exactRange.end - exactRange.start } : null,
  );
  if (window) {
    return (
      <>
        {passage.slice(0, window.index)}
        <mark
          ref={highlightRef}
          data-testid="citation-passage-highlight"
          className="rounded-sm bg-primary/20 px-0.5 text-foreground"
        >
          {passage.slice(window.index, window.index + window.length)}
        </mark>
        {passage.slice(window.index + window.length)}
      </>
    );
  }
  const trimmedExcerpt = excerpt.trim();
  if (!trimmedExcerpt) return <>{passage}</>;
  const candidates = [
    trimmedExcerpt,
    trimmedExcerpt.replace(/[.!?,;:]+$/, '').trim(),
  ].filter(Boolean);
  const lower = passage.toLowerCase();
  const match = candidates
    .map((candidate) => ({ text: candidate, index: lower.indexOf(candidate.toLowerCase()) }))
    .find((candidate) => candidate.index >= 0);
  if (!match) {
    return (
      <>
        <mark
          ref={highlightRef}
          data-testid="citation-passage-highlight"
          className="mb-3 block rounded-sm bg-primary/20 px-2 py-1 text-foreground"
        >
          {trimmedExcerpt}
        </mark>
        {passage}
      </>
    );
  }
  return (
    <>
      {passage.slice(0, match.index)}
      <mark
        ref={highlightRef}
        data-testid="citation-passage-highlight"
        className="rounded-sm bg-primary/20 px-0.5 text-foreground"
      >
        {passage.slice(match.index, match.index + match.text.length)}
      </mark>
      {passage.slice(match.index + match.text.length)}
    </>
  );
}

function citationStringRange(
  passage: string,
  start: number | null | undefined,
  end: number | null | undefined,
): { start: number; end: number } | null {
  if (start == null || end == null || start < 0 || end <= start) return null;
  const stringStart = stringIndexAtCharacterOffset(passage, start);
  const stringEnd = stringIndexAtCharacterOffset(passage, end);
  if (stringStart == null || stringEnd == null || stringEnd <= stringStart) return null;
  return { start: stringStart, end: stringEnd };
}

function stringIndexAtCharacterOffset(value: string, target: number): number | null {
  let characterOffset = 0;
  let stringIndex = 0;
  for (const character of value) {
    if (characterOffset === target) return stringIndex;
    characterOffset += 1;
    stringIndex += character.length;
  }
  return characterOffset === target ? stringIndex : null;
}

function formatTimecodeRange(start: number, end?: number | null) {
  const left = formatTimecode(start);
  return end != null ? `${left}-${formatTimecode(end)}` : left;
}

function formatTimecode(seconds: number) {
  const wholeSeconds = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(wholeSeconds / 3600);
  const minutes = Math.floor((wholeSeconds % 3600) / 60);
  const remainingSeconds = wholeSeconds % 60;
  if (hours > 0) return `${hours}:${String(minutes).padStart(2, '0')}:${String(remainingSeconds).padStart(2, '0')}`;
  return `${minutes}:${String(remainingSeconds).padStart(2, '0')}`;
}
