import { fileExtension } from '@/lib/fileOpen';

const FULL_TEXT_EXTENSIONS = new Set(['md', 'markdown', 'txt']);

export function isFullTextDocument(path: string): boolean {
  return FULL_TEXT_EXTENSIONS.has(fileExtension(path));
}

/**
 * Automatic/restored document outputs are limited to authored prose formats.
 * Pathless documents are explicit artifact content and remain eligible.
 */
export function isDeliverableDocumentOutputPath(path: string | null | undefined): boolean {
  return !path || isFullTextDocument(path) || fileExtension(path) === 'rst';
}
