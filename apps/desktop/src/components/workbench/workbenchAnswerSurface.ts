import {
  splitMarkdownBlocks,
  type MarkdownBlock,
} from '@/components/common/markdownText';
import { answerAnchorPattern } from '@/lib/citations';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';

function stepReferences(blocks: MarkdownBlock[]): Set<string> {
  const references = new Set<string>();
  for (const block of blocks) {
    if (block.kind !== 'steps') continue;
    for (const line of block.lines) {
      for (const [, , reference] of line.matchAll(answerAnchorPattern())) {
        references.add(reference.trim().toUpperCase());
      }
    }
  }
  return references;
}

/**
 * Formula cells inside a host-evaluated steps block are explanatory
 * intermediates. Keep that presentation decision at the answer-surface
 * boundary so the backend resolver only owns workbook truth. An answer can
 * also cite other workbooks; their cells must not light up in this grid.
 */
export function gridLensAnchorsForAnswer(
  answer: string,
  answerAnchors: ResolvedAnchor[],
  openWorkbook?: { modelId?: string | null; sourcePath?: string | null },
): ResolvedAnchor[] {
  // A re-imported file keeps its path and gets a new model id.
  const elsewhere = (anchor: ResolvedAnchor): boolean =>
    Boolean(openWorkbook?.modelId && anchor.modelId)
    && anchor.modelId !== openWorkbook?.modelId
    && anchor.sourcePath !== openWorkbook?.sourcePath;
  const anchors = answerAnchors.some(elsewhere)
    ? answerAnchors.filter((anchor) => !elsewhere(anchor))
    : answerAnchors;
  const intermediateRefs = stepReferences(splitMarkdownBlocks(answer));
  if (intermediateRefs.size === 0) return anchors;
  return anchors.map((anchor) =>
    anchor.formula && intermediateRefs.has(anchor.reference.toUpperCase())
      ? { ...anchor, role: 'intermediate' }
      : anchor
  );
}
