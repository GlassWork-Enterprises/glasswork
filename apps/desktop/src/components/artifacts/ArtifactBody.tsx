import { useState } from 'react';
import { isFullTextDocument } from '@/lib/workroom/outputClassification';
import { api } from '@/lib/tauri';
import { ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Download, MapPin, Users } from 'lucide-react';
import { MarkdownText } from '@/components/common/markdownText';
import { buildMindMapTree, type MindMapTreeNode } from '@/lib/studyArtifacts';
import type {
  ArtifactContent,
  CalendarArtifactContent,
  ChartArtifactContent,
  DocumentArtifactContent,
  EmailArtifactContent,
  FlashcardsArtifactContent,
  MessageArtifactContent,
  MindMapArtifactContent,
  SlidesArtifactContent,
  SpreadsheetArtifactContent,
  StudyArtifactSource,
  WordArtifactContent,
} from './types';

/** A labelled key/value row inside an artifact body. */
function FieldRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex gap-2 border-b border-border/40 py-1 last:border-b-0">
      <span className="w-16 shrink-0 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
        {label}
      </span>
      <span className="min-w-0 flex-1 break-words">{children}</span>
    </div>
  );
}

/** Renders the body of an artifact from surface-agnostic content. */
export function ArtifactBody({ content }: { content: ArtifactContent }) {
  switch (content.kind) {
    case 'email':
      return <EmailBody content={content} />;
    case 'calendar':
      return <CalendarBody content={content} />;
    case 'document':
      return <DocumentBody content={content} />;
    case 'spreadsheet':
      return <SpreadsheetBody content={content} />;
    case 'word':
      return <WordBody content={content} />;
    case 'slides':
      return <SlidesBody content={content} />;
    case 'message':
      return <MessageBody content={content} />;
    case 'chart':
      return <ChartBody content={content} />;
    case 'flashcards':
      return <FlashcardsBody content={content} />;
    case 'mind_map':
      return <MindMapBody content={content} />;
  }
}

function studySourceTooltip(marker: number, sources?: StudyArtifactSource[]): string {
  const source = sources?.find((entry) => entry.marker === marker);
  if (!source) return `Source [${marker}]`;
  return source.anchor ? `${source.title} · ${source.anchor}` : source.title;
}

/** Inline [n] citation chip; hover shows the matching sources-legend entry. */
function CitationChip({ marker, sources }: { marker: number; sources?: StudyArtifactSource[] }) {
  return (
    <span
      title={studySourceTooltip(marker, sources)}
      className="inline-flex cursor-default items-center rounded-sm border border-border bg-background px-1 py-0.5 text-[10px] font-medium text-primary"
    >
      [{marker}]
    </span>
  );
}

function FlashcardsBody({ content }: { content: FlashcardsArtifactContent }) {
  const [index, setIndex] = useState(0);
  const [revealed, setRevealed] = useState(false);
  const card = content.cards[Math.min(index, content.cards.length - 1)];
  if (!card) {
    return <div className="text-muted-foreground">(no cards)</div>;
  }
  const go = (next: number) => {
    setIndex(next);
    setRevealed(false);
  };
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      <button
        type="button"
        onClick={() => setRevealed((v) => !v)}
        className="block w-full rounded-sm bg-background/40 p-3 text-left hover:bg-background-hover"
      >
        <div className="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
          {revealed ? 'Back' : 'Front'}
        </div>
        <div className="mt-1 whitespace-pre-wrap text-foreground">
          {revealed ? card.back : card.front}
        </div>
        <div className="mt-2 text-[10px] text-muted-foreground">
          {revealed ? 'Click to show front' : 'Click to reveal'}
        </div>
      </button>
      {revealed && card.citations.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-1">
          {card.citations.map((marker) => (
            <CitationChip key={marker} marker={marker} sources={content.sources} />
          ))}
        </div>
      )}
      <div className="mt-2 flex items-center justify-between">
        <button
          type="button"
          disabled={index === 0}
          onClick={() => go(index - 1)}
          className="inline-flex items-center gap-1 rounded-sm border border-border bg-background px-2 py-1 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
        >
          <ChevronLeft className="h-3 w-3" />
          Prev
        </button>
        <span className="text-[10px] text-muted-foreground">
          {index + 1}/{content.cards.length}
        </span>
        <button
          type="button"
          disabled={index >= content.cards.length - 1}
          onClick={() => go(index + 1)}
          className="inline-flex items-center gap-1 rounded-sm border border-border bg-background px-2 py-1 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
        >
          Next
          <ChevronRight className="h-3 w-3" />
        </button>
      </div>
    </div>
  );
}

function MindMapBody({ content }: { content: MindMapArtifactContent }) {
  const tree = buildMindMapTree(content);
  if (!tree) {
    return <div className="text-muted-foreground">(empty mind map)</div>;
  }
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      <MindMapTreeItem node={tree} depth={0} sources={content.sources} />
    </div>
  );
}

function MindMapTreeItem({
  node,
  depth,
  sources,
}: {
  node: MindMapTreeNode;
  depth: number;
  sources?: StudyArtifactSource[];
}) {
  const [open, setOpen] = useState(true);
  return (
    <div className={depth > 0 ? 'ml-3 border-l border-border/40 pl-2' : undefined}>
      <div className="flex items-start gap-1 py-0.5">
        {node.children.length > 0 ? (
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen((v) => !v)}
            className="mt-0.5 shrink-0 text-muted-foreground hover:text-foreground"
          >
            {open ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
          </button>
        ) : (
          <span aria-hidden className="mt-1.5 h-1 w-1 shrink-0 rounded-full bg-muted-foreground/60" />
        )}
        <span className={depth === 0 ? 'font-medium text-foreground' : 'text-foreground'}>
          {node.label}
        </span>
        {node.citations.map((marker) => (
          <CitationChip key={marker} marker={marker} sources={sources} />
        ))}
      </div>
      {open &&
        node.children.map((child) => (
          <MindMapTreeItem key={child.id} node={child} depth={depth + 1} sources={sources} />
        ))}
    </div>
  );
}

function WordBody({ content }: { content: WordArtifactContent }) {
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      {content.path && (
        <FieldRow label="File">
          <span className="font-mono text-foreground">{content.path}</span>
        </FieldRow>
      )}
      <FieldRow label="Review">{content.trackChanges ? 'Track Changes enabled' : 'Track Changes not attached'}</FieldRow>
      {content.description && (
        <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
          {content.description}
        </div>
      )}
      {content.body && (
        <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
          {content.body}
        </div>
      )}
    </div>
  );
}

function SlidesBody({ content }: { content: SlidesArtifactContent }) {
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      {content.path && (
        <FieldRow label="File">
          <span className="font-mono text-foreground">{content.path}</span>
        </FieldRow>
      )}
      {content.slideCount && <FieldRow label="Slides">{content.slideCount}</FieldRow>}
      {content.description && (
        <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
          {content.description}
        </div>
      )}
    </div>
  );
}

function ChartBody({ content }: { content: ChartArtifactContent }) {
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      <div className="text-sm font-medium">{content.title}</div>
      <FieldRow label="File">
        <span className="font-mono text-foreground">{content.path}</span>
      </FieldRow>
      {content.sourceHint && <FieldRow label="Source">{content.sourceHint}</FieldRow>}
      {content.description && (
        <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
          {content.description}
        </div>
      )}
    </div>
  );
}

function EmailBody({ content }: { content: EmailArtifactContent }) {
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      {content.from && <FieldRow label="From">{content.from}</FieldRow>}
      <FieldRow label="To">{content.to.length > 0 ? content.to.join(', ') : '—'}</FieldRow>
      {content.cc.length > 0 && <FieldRow label="Cc">{content.cc.join(', ')}</FieldRow>}
      {content.bcc.length > 0 && <FieldRow label="Bcc">{content.bcc.join(', ')}</FieldRow>}
      <FieldRow label="Subject">
        <span className="font-medium">{content.subject}</span>
      </FieldRow>
      <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
        {content.body || <span className="text-muted-foreground">(no body)</span>}
      </div>
    </div>
  );
}

function CalendarBody({ content }: { content: CalendarArtifactContent }) {
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      <FieldRow label="Title">
        <span className="font-medium">{content.title}</span>
      </FieldRow>
      {(content.start || content.end) && (
        <FieldRow label="When">
          {content.start ?? '—'}
          {content.end && content.start ? ` → ${content.end}` : ''}
        </FieldRow>
      )}
      {content.location && (
        <FieldRow label="Where">
          <span className="inline-flex items-center gap-1">
            <MapPin className="h-3 w-3 text-muted-foreground" />
            {content.location}
          </span>
        </FieldRow>
      )}
      {content.attendees.length > 0 && (
        <FieldRow label="Guests">
          <span className="inline-flex items-center gap-1">
            <Users className="h-3 w-3 text-muted-foreground" />
            {content.attendees.join(', ')}
          </span>
        </FieldRow>
      )}
      {content.description && (
        <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
          {content.description}
        </div>
      )}
    </div>
  );
}

function DocumentBody({ content }: { content: DocumentArtifactContent }) {
  const [open, setOpen] = useState(() => isFullTextDocument(content.target || content.title));
  const [exporting, setExporting] = useState(false);
  const [exportMessage, setExportMessage] = useState('');
  const [exportFailed, setExportFailed] = useState(false);
  const exportDocument = async (format: 'md' | 'txt' | 'docx') => {
    if (exporting) return;
    setExporting(true);
    setExportFailed(false);
    setExportMessage('Choose where to save the document.');
    try {
      const result = await api.artifactModeExport({
        kind: 'word', title: content.title, format, bodyText: content.body,
      });
      if (result.status === 'cancelled') setExportMessage('Export cancelled.');
      else if (result.status === 'exported' && result.path) setExportMessage(`Saved ${result.path}`);
      else throw new Error(result.message || 'The document was not exported.');
    } catch (error) {
      setExportFailed(true);
      setExportMessage(`Export failed: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setExporting(false);
    }
  };
  const preview = content.body.slice(0, 280);
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      <div className="text-sm font-medium">{content.title}</div>
      {content.target && (
        <div className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">{content.target}</div>
      )}
      {content.body && (
        <>
          <div className="mt-2 rounded-sm bg-background/40 p-2 text-foreground">
            <MarkdownText
              content={
                open || content.body.length <= preview.length ? content.body : `${preview}...`
              }
            />
          </div>
          {content.body.length > preview.length && (
            <button
              onClick={() => setOpen((v) => !v)}
              className="mt-1 inline-flex items-center gap-1 text-[10px] text-muted-foreground hover:text-foreground"
            >
              {open ? (
                <>
                  Collapse <ChevronUp className="h-3 w-3" />
                </>
              ) : (
                <>
                  Show full body <ChevronDown className="h-3 w-3" />
                </>
              )}
            </button>
          )}
          <div className="mt-2 flex flex-wrap gap-2">
            <button
              type="button"
              className="inline-flex items-center gap-1 rounded-sm border border-border bg-background px-2 py-1 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground"
              disabled={exporting}
              onClick={() => void exportDocument('md')}
            >
              <Download className="h-3 w-3" />
              Markdown
            </button>
            <button
              type="button"
              className="inline-flex items-center gap-1 rounded-sm border border-border bg-background px-2 py-1 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground"
              disabled={exporting}
              onClick={() => void exportDocument('txt')}
            >
              <Download className="h-3 w-3" />
              Text
            </button>
            <button
              type="button"
              className="inline-flex items-center gap-1 rounded-sm border border-border bg-background px-2 py-1 text-[10px] font-medium text-foreground-secondary hover:bg-background-hover hover:text-foreground"
              disabled={exporting}
              onClick={() => void exportDocument('docx')}
              title="Save text as DOCX; Markdown formatting is not retained."
            >
              <Download className="h-3 w-3" />
              Word
            </button>
          </div>
          {exportMessage && <p role={exportFailed ? 'alert' : 'status'} className="mt-2 break-words text-xs text-foreground-secondary">{exportMessage}</p>}
        </>
      )}
    </div>
  );
}

function SpreadsheetBody({ content }: { content: SpreadsheetArtifactContent }) {
  return (
    <div className="rounded-sm border border-border/60 bg-background-tertiary p-2">
      {content.path && (
        <FieldRow label="File">
          <span className="font-mono text-foreground">{content.path}</span>
        </FieldRow>
      )}
      {content.sheets && <FieldRow label="Sheets">{content.sheets}</FieldRow>}
      {content.rows && <FieldRow label="Rows">{content.rows}</FieldRow>}
      {content.description && (
        <div className="mt-2 whitespace-pre-wrap rounded-sm bg-background/40 p-2 text-foreground">
          {content.description}
        </div>
      )}
      {content.hint && <div className="mt-2 text-[10px] text-muted-foreground">{content.hint}</div>}
    </div>
  );
}

function MessageBody({ content }: { content: MessageArtifactContent }) {
  return (
    <>
      {content.channel && (
        <div className="mb-2 inline-flex items-center gap-1 rounded-full border border-border bg-background-tertiary px-2 py-0.5 text-[10px] uppercase tracking-wide text-muted-foreground">
          {content.channel}
        </div>
      )}
      <div className="max-w-md rounded-2xl border border-border/60 bg-primary/10 px-3 py-2 text-foreground">
        <span className="whitespace-pre-wrap">
          {content.body || <span className="text-muted-foreground">(empty message)</span>}
        </span>
      </div>
    </>
  );
}
