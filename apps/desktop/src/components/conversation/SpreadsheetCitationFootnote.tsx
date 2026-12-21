/* Spreadsheet citation presentation shared by conversation surfaces. */
/* eslint-disable react-refresh/only-export-components */
import type { ConversationCitation } from '@/lib/ipc/research';
import { isSpreadsheetCitationRecord, tokenizeCitedAnswer } from '@/lib/citations';
import type { MarkdownBlock } from '@/components/common/markdownText';
import { CitationChip } from './CitationChip';

export interface SpreadsheetCitationReference {
  citation: ConversationCitation;
  label: string;
}

type SpreadsheetFootnoteBlock = Extract<MarkdownBlock, { kind: 'table' }>;

export function isSpreadsheetCitation(citation: ConversationCitation): boolean {
  return isSpreadsheetCitationRecord(citation);
}

/** Tables carry source markers in their cells in the model's raw Markdown,
 * but Workroom presents those markers once as a compact footnote below the
 * table. Chart artifacts already render their source row beneath the chart. */
export function isSpreadsheetFootnoteBlock(
  block: MarkdownBlock,
): block is SpreadsheetFootnoteBlock {
  return block.kind === 'table';
}

export function spreadsheetCitationReferencesForBlock(
  block: MarkdownBlock,
  citations: ConversationCitation[],
): SpreadsheetCitationReference[] {
  if (!isSpreadsheetFootnoteBlock(block)) return [];
  const byId = new Map(citations.map((citation) => [citation.id, citation]));
  const seen = new Set<string>();
  const references: SpreadsheetCitationReference[] = [];
  const blockText = [...block.header, ...block.rows.flat()].join('\n');
  const tokens = tokenizeCitedAnswer(blockText, byId.keys());

  for (const token of tokens) {
    if (token.kind !== 'citation' || !token.citationId || seen.has(token.citationId)) continue;
    const citation = byId.get(token.citationId);
    if (!citation || !isSpreadsheetCitation(citation)) continue;
    seen.add(citation.id);
    references.push({
      citation,
      label: token.label ?? String(citation.displayNumber ?? references.length + 1),
    });
  }
  return references;
}

export function spreadsheetCitationReferences(
  citations: ConversationCitation[],
): SpreadsheetCitationReference[] {
  const seen = new Set<string>();
  return citations.flatMap((citation, index) => {
    if (!isSpreadsheetCitation(citation) || seen.has(citation.id)) return [];
    seen.add(citation.id);
    return [{
      citation,
      label: String(citation.displayNumber ?? index + 1),
    }];
  });
}

export function SpreadsheetCitationFootnote({
  references,
  onOpenCitation,
}: {
  references: SpreadsheetCitationReference[];
  onOpenCitation?: (citation: ConversationCitation) => void;
}) {
  if (references.length === 0) return null;
  return (
    <div
      aria-label="Spreadsheet sources"
      className="mt-1 flex flex-wrap items-center gap-1 text-[11px] text-muted-foreground"
    >
      <span className="font-medium">
        {references.length === 1 ? 'Spreadsheet source' : 'Spreadsheet sources'}
      </span>
      {references.map(({ citation, label }) => (
        <CitationChip
          key={citation.id}
          label={label}
          citation={citation}
          onOpen={onOpenCitation ? () => onOpenCitation(citation) : undefined}
        />
      ))}
    </div>
  );
}
