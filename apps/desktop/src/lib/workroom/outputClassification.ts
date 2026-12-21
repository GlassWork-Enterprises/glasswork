import { fileExtension } from '@/lib/fileOpen';

const AUTHORED_TEXT_OUTPUT_EXTENSIONS = new Set(['md', 'markdown', 'txt', 'rst']);

/**
 * Automatic/restored document outputs are limited to authored prose formats.
 * Pathless documents are explicit artifact content and remain eligible.
 */
export function isDeliverableDocumentOutputPath(path: string | null | undefined): boolean {
  return !path || AUTHORED_TEXT_OUTPUT_EXTENSIONS.has(fileExtension(path));
}
