import type { DocxRevision } from '@glasswork/glassdocx/types';

export interface DocxRenderedPageEvidence {
  pageNumber: number;
  width: number;
  height: number;
  anchors: { part: string; paragraphId: string }[];
}

/** Measured browser output, never an assertion of Word's layout or pagination. */
export interface DocxRenderEvidence {
  renderer: 'docx-preview';
  descriptorRevision: DocxRevision;
  renderedSourceRevision: DocxRevision | null;
  revisionMatches: boolean;
  renderedPagesVerified: boolean;
  wordVisualFidelity: 'unverified';
  pages: DocxRenderedPageEvidence[];
  unmappedParagraphs: number;
  /** Paragraphs redrawn from the descriptor because docx-preview dropped
   *  their tracked-move text; read-only, run formatting approximate. */
  reconstructedParagraphs: number;
  /** Paragraphs, in any part, with tracked-move text the page does not
   *  show: docx-preview draws no move, and these were not redrawn. */
  undrawnMoveParagraphs: number;
  renderMillis: number;
  warnings: string[];
}

export async function sourceRevision(source: Uint8Array): Promise<DocxRevision | null> {
  if (!globalThis.crypto?.subtle) return null;
  // Copy a view into an owned ArrayBuffer so callers cannot mutate the bytes
  // while WebCrypto reads them, and SharedArrayBuffer never crosses the API.
  const bytes = new Uint8Array(source);
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return {
    byteSize: bytes.byteLength,
    contentHash: Array.from(new Uint8Array(digest), (value) => value.toString(16).padStart(2, '0')).join(''),
  };
}
