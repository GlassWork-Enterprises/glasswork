import type { PdfAnchor } from '@/lib/ipc/glassPdf';

/** Stable anchors cross GlassWork surfaces without merging format semantics. */
export type { DocxAnchor } from '@glasswork/glassdocx/types';
import type { DocxAnchor } from '@glasswork/glassdocx/types';

export interface SlidesAnchor {
  kind: 'slides';
  part: string;
  shapeId: string;
}

export type StableArtifactAnchor = PdfAnchor | DocxAnchor | SlidesAnchor;
