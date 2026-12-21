export interface ComposerListEdit {
  value: string;
  caret: number;
}

/** Continue a Markdown numbered item in the plain-text composer. Empty
 * items exit the list; fenced code and ordinary prose retain normal Enter. */
export function continueComposerNumberedList(
  value: string,
  selectionStart: number,
  selectionEnd: number,
): ComposerListEdit | null {
  const lineStart = value.lastIndexOf('\n', selectionStart - 1) + 1;
  const nextNewline = value.indexOf('\n', selectionStart);
  const lineEnd = nextNewline < 0 ? value.length : nextNewline;
  const line = value.slice(lineStart, lineEnd);
  const match = /^([ \t]*)(\d{1,9})([.)])([ \t]+)(.*)$/.exec(line);
  if (!match) return null;
  const prefixLength = match[1].length + match[2].length + match[3].length + match[4].length;
  if (selectionStart < lineStart + prefixLength) return null;

  let fence: { marker: string; length: number } | null = null;
  for (const previousLine of value.slice(0, lineStart).split('\n')) {
    const marker = /^\s{0,3}(`{3,}|~{3,})(.*)$/.exec(previousLine);
    if (!marker) continue;
    if (!fence) fence = { marker: marker[1][0], length: marker[1].length };
    else if (marker[1][0] === fence.marker && marker[1].length >= fence.length && !marker[2].trim()) {
      fence = null;
    }
  }
  if (fence) return null;

  if (!match[5].trim() && selectionEnd <= lineEnd) {
    return { value: value.slice(0, lineStart) + value.slice(lineEnd), caret: lineStart };
  }
  const insertion = `\n${match[1]}${Number(match[2]) + 1}${match[3]} `;
  return {
    value: value.slice(0, selectionStart) + insertion + value.slice(selectionEnd),
    caret: selectionStart + insertion.length,
  };
}
