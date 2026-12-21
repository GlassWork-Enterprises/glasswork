import { decode } from 'html-entities';

/** Decode text copied out of HTML without interpreting it as markup.
 * Backend ingestion performs the same normalization for new evidence; this
 * frontend boundary keeps already-persisted citations readable. */
export function decodeHtmlText(value: string): string {
  return value.includes('&') ? decode(value, { level: 'html5', scope: 'strict' }) : value;
}
