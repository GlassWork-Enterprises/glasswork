const MARKDOWN_LINK = /\[([^\]]+)]\((?:https?:\/\/|mailto:)[^)]+\)/g;
const RAW_URL = /https?:\/\/\S+/g;
const CITATION = /\[(?:(?:[^\]]*kc[^\]]*)|(?:\d+(?:\s*[-,;]\s*\d+)*))]/gi;
const HTML_TAG = /<[^>]+>/g;

export function toSpeakableText(markdown: string): string {
  const prose: string[] = [];
  let inFence = false;
  for (const line of markdown.replace(/\r\n/g, '\n').split('\n')) {
    if (/^\s*```/.test(line)) {
      inFence = !inFence;
      continue;
    }
    if (!inFence) prose.push(line);
  }
  return prose
    .join('\n')
    .replace(MARKDOWN_LINK, '$1')
    .replace(RAW_URL, '')
    .replace(CITATION, '')
    .replace(HTML_TAG, '')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/^\s{0,3}(?:#{1,6}|[-*+] |\d+[.)] )/gm, '')
    .replace(/[>*_~]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

export function toSpeechChunks(text: string): string[] {
  return text
    .match(/[^.!?]+(?:[.!?]+["')\]]*|$)/g)
    ?.map((chunk) => chunk.trim())
    .filter(Boolean) ?? [];
}

export interface TextInsertion {
  value: string;
  caret: number;
}

export function insertTranscript(
  value: string,
  selectionStart: number,
  selectionEnd: number,
  transcript: string,
): TextInsertion {
  const clean = transcript.trim();
  if (!clean) return { value, caret: selectionEnd };
  const start = Math.max(0, Math.min(selectionStart, value.length));
  const end = Math.max(start, Math.min(selectionEnd, value.length));
  const before = value.slice(0, start);
  const after = value.slice(end);
  const leadingSpace = before && !/\s$/.test(before) && !/^[,.;:!?)]/.test(clean) ? ' ' : '';
  const trailingSpace = after && !/^\s/.test(after) && !/^[,.;:!?)]/.test(after) ? ' ' : '';
  const inserted = `${leadingSpace}${clean}${trailingSpace}`;
  return {
    value: `${before}${inserted}${after}`,
    caret: before.length + inserted.length,
  };
}
