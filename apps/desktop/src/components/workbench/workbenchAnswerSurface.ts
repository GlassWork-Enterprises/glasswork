import {
  splitMarkdownBlocks,
  type MarkdownBlock,
} from '@/components/common/markdownText';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';

function stepReferences(blocks: MarkdownBlock[]): Set<string> {
  const references = new Set<string>();
  for (const block of blocks) {
    if (block.kind !== 'steps') continue;
    for (const line of block.lines) {
      const pattern = /\[\[(?:cell|range|val):([^\]\n]+?)\]\]/gi;
      let match: RegExpExecArray | null;
      while ((match = pattern.exec(line)) !== null) {
        references.add(match[1].trim().toUpperCase());
      }
    }
  }
  return references;
}

/**
 * Formula cells inside a host-evaluated steps block are explanatory
 * intermediates. Keep that presentation decision at the answer-surface
 * boundary so the backend resolver only owns workbook truth.
 */
export function gridLensAnchorsForAnswer(
  answer: string,
  anchors: ResolvedAnchor[],
): ResolvedAnchor[] {
  const intermediateRefs = stepReferences(splitMarkdownBlocks(answer));
  if (intermediateRefs.size === 0) return anchors;
  return anchors.map((anchor) =>
    anchor.formula && intermediateRefs.has(anchor.reference.toUpperCase())
      ? { ...anchor, role: 'intermediate' }
      : anchor
  );
}
