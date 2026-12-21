import type { ReactNode } from 'react';
import type { ConversationCitation } from '@/lib/ipc/research';
import { renderInlineMarkdown, type MarkdownRenderContext } from '@/components/common/markdownText';
import { tokenizeAnchoredAnswer } from '@/lib/citations';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';
import { CitationChip } from './CitationChip';
import { RefChip } from './RefChip';
import { isSpreadsheetCitation, isSpreadsheetFootnoteBlock } from './SpreadsheetCitationFootnote';

export function renderInlineMessageText(
  text: string,
  citations: ConversationCitation[] = [],
  onOpenCitation?: (citation: ConversationCitation, claim?: string | null) => void,
  onOpenFile?: (path: string) => void,
  context?: MarkdownRenderContext,
  anchors: ResolvedAnchor[] = [],
  onOpenAnchor?: (anchor: ResolvedAnchor) => void,
  anchorLiveValue?: (anchor: ResolvedAnchor) => string | null,
  anchorsPending = false,
): ReactNode[] {
  const tokens = tokenizeAnchoredAnswer(
    text,
    citations.map((citation) => citation.id),
    anchors,
  );
  return tokens.flatMap((token, index) => {
    if (token.kind === 'anchor') {
      const resolvedAnchor = anchors.find(
        (candidate) =>
          candidate.kind === token.anchorKind &&
          candidate.reference.toUpperCase() === token.anchorRef?.toUpperCase()
      );
      // An explicit marker is itself a typed contract. If persistence or
      // resolution failed, keep the contract visible as a dead chip rather
      // than degrading back to plausible-looking prose. While the turn is
      // still awaiting its anchor resolution (anchorsPending) the verdict
      // is out — that ghost is pending ("…"), not dead ("#REF!"); once
      // resolution settled, an unmatched marker is genuinely dead.
      const anchor: ResolvedAnchor = resolvedAnchor ?? {
        kind: token.anchorKind ?? 'cell',
        reference: token.anchorRef ?? token.value,
        alive: false,
        role: 'ghost',
      };
      const pending = !resolvedAnchor && anchorsPending;
      const displayedAnchor = context?.block.kind === 'steps' && anchor.formula
        ? { ...anchor, role: 'intermediate' as const }
        : anchor;
      return [
        <RefChip
          key={`anchor-${index}-${token.value}`}
          anchor={displayedAnchor}
          pending={pending}
          liveValue={anchorLiveValue?.(displayedAnchor)}
          onOpen={onOpenAnchor ? () => onOpenAnchor(displayedAnchor) : undefined}
        />,
      ];
    }
    if (token.kind !== 'citation') {
      return renderInlineMarkdown(token.value, onOpenFile).map((node, nodeIndex) => (
        <span key={`text-${index}-${nodeIndex}`}>{node}</span>
      ));
    }
    const citation = citations.find((entry) => entry.id === token.citationId);
    if (!citation) return [];
    if (
      context &&
      isSpreadsheetFootnoteBlock(context.block) &&
      isSpreadsheetCitation(citation)
    ) {
      return [];
    }
    return [
      <CitationChip
        key={`citation-${index}-${token.value}`}
        label={token.label ?? token.value}
        citation={citation}
        onOpen={onOpenCitation ? () => onOpenCitation(citation) : undefined}
      />,
    ];
  });
}
