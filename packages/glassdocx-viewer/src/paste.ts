import type { DocxRunFormat, DocxTextRun } from '@glasswork/glassdocx/types';

/**
 * A paste's HTML read as lines of formatted runs, for `insert_formatted_text`.
 *
 * The HTML is parsed into an inert document (`DOMParser`: no script runs,
 * no image or style sheet loads) and only its text is taken, with the four
 * character properties a paste keeps: bold, italic, underline and strike,
 * from their tags (`b`/`strong`, `i`/`em`, `u`, `s`/`strike`/`del`) and
 * from inline `font-weight`, `font-style` and `text-decoration`. Nothing
 * else is guessed: fonts, sizes and colours from Word or a web page are
 * dropped, and the pasted text takes the face at the caret. Each block
 * (a paragraph, a list item, a heading) and each `br` ends a line, and
 * whitespace collapses as a browser draws it.
 */
export type DocxPastedHtml =
  /** At least one run carries a format. `dropped`: the HTML held pictures
   *  or other objects, which are left out. */
  | { kind: 'formatted'; lines: DocxTextRun[][]; dropped: boolean }
  /** Paste the plain text instead, and say `reason` when there is one. */
  | { kind: 'plain'; reason: string | null };

/** What one `insert_formatted_text` takes: the core refuses more. */
export const MAX_PASTED_RUNS = 200;
export const MAX_PASTED_CHARS = 20_000;

/** Never text: their content is code, metadata or a control's value. */
const SKIPPED = new Set(['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'HEAD', 'TITLE', 'META', 'LINK', 'SELECT', 'TEXTAREA', 'BUTTON', 'INPUT']);
/** Objects a paste leaves out, saying so. */
const OBJECTS = new Set(['IMG', 'PICTURE', 'SVG', 'VIDEO', 'AUDIO', 'CANVAS', 'OBJECT', 'EMBED', 'IFRAME', 'MATH']);
/** Elements that end a line before and after them. */
const BLOCKS = new Set([
  'ADDRESS', 'ARTICLE', 'ASIDE', 'BLOCKQUOTE', 'DD', 'DIV', 'DL', 'DT', 'FIELDSET', 'FIGCAPTION', 'FIGURE',
  'FOOTER', 'FORM', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'HEADER', 'HR', 'LI', 'MAIN', 'NAV', 'OL', 'P', 'PRE',
  'SECTION', 'UL',
]);
const BOLD_TAGS = new Set(['B', 'STRONG']);
const ITALIC_TAGS = new Set(['I', 'EM']);
const STRIKE_TAGS = new Set(['S', 'STRIKE', 'DEL']);

/** Bold as an element declares it, or null when it says nothing. */
function declaredBold(element: HTMLElement): boolean | null {
  const weight = element.style.fontWeight;
  if (weight) return weight === 'bold' || weight === 'bolder' || Number(weight) >= 600;
  return BOLD_TAGS.has(element.tagName) ? true : null;
}

function declaredItalic(element: HTMLElement): boolean | null {
  const style = element.style.fontStyle;
  if (style) return style === 'italic' || style.startsWith('oblique');
  return ITALIC_TAGS.has(element.tagName) ? true : null;
}

/** A line a text-decoration draws; a descendant cannot take it off. */
function decorated(element: HTMLElement, line: 'underline' | 'line-through'): boolean {
  return (element.style.textDecorationLine || element.style.textDecoration).split(/\s+/).includes(line);
}

/** The four properties at a text node: bold and italic from the nearest
 *  element that declares them, underline and strike from any ancestor.
 *  Only what is on is named, so the rest keeps the caret's face. */
function formatAt(node: Node, root: Element): DocxRunFormat {
  let bold: boolean | null = null;
  let italic: boolean | null = null;
  let underline = false;
  let strike = false;
  for (let element = node.parentElement; element && element !== root; element = element.parentElement) {
    bold ??= declaredBold(element);
    italic ??= declaredItalic(element);
    underline ||= element.tagName === 'U' || decorated(element, 'underline');
    strike ||= STRIKE_TAGS.has(element.tagName) || decorated(element, 'line-through');
  }
  const format: DocxRunFormat = {};
  if (bold) format.bold = true;
  if (italic) format.italic = true;
  if (underline) format.underline = true;
  if (strike) format.strike = true;
  return format;
}

function sameFormat(a: DocxRunFormat, b: DocxRunFormat): boolean {
  return a.bold === b.bold && a.italic === b.italic && a.underline === b.underline && a.strike === b.strike;
}

function preformatted(node: Node, root: Element): boolean {
  for (let element = node.parentElement; element && element !== root; element = element.parentElement) {
    if (element.tagName === 'PRE' || element.style.whiteSpace.startsWith('pre') || element.style.whiteSpace === 'break-spaces') return true;
  }
  return false;
}

/** Read `html` (a paste's `text/html`) with `parser`, the page's own
 *  `DOMParser`. */
export function pastedHtml(html: string, parser: DOMParser): DocxPastedHtml {
  const body = parser.parseFromString(html, 'text/html').body;
  if (!body) return { kind: 'plain', reason: null };
  if (body.querySelector('table')) {
    return { kind: 'plain', reason: 'A table is pasted as plain text; its formatting was not kept.' };
  }
  const lines: DocxTextRun[][] = [[]];
  let dropped = false;
  const line = () => lines[lines.length - 1];
  const lineText = () => line().map((run) => run.text).join('');
  // A block boundary ends a line only when it holds text; `br` always does.
  const endLine = (always: boolean) => {
    const current = line();
    // Collapsible spaces at the end go; a non-breaking one is kept.
    while (current.length) {
      const last = current[current.length - 1];
      last.text = last.text.replace(/ +$/, '');
      if (last.text) break;
      current.pop();
    }
    if (always || current.length) lines.push([]);
  };
  const add = (text: string, format: DocxRunFormat) => {
    const current = line();
    const last = current[current.length - 1];
    if (last && sameFormat(last.format ?? {}, format)) last.text += text;
    else current.push({ text, format });
  };
  const visit = (node: Node) => {
    if (node.nodeType === Node.TEXT_NODE) {
      let text = node.textContent ?? '';
      if (!preformatted(node, body)) {
        text = text.replace(/[ \t\n\r\f]+/g, ' ');
        if (text.startsWith(' ') && (lineText() === '' || lineText().endsWith(' '))) text = text.slice(1);
        if (!text) return;
        add(text, formatAt(node, body));
        return;
      }
      text.replace(/\r\n?/g, '\n').split('\n').forEach((piece, index) => {
        if (index > 0) endLine(true);
        if (piece) add(piece, formatAt(node, body));
      });
      return;
    }
    if (!(node instanceof Element)) return;
    const tag = node.tagName.toUpperCase();
    if (SKIPPED.has(tag)) return;
    if (OBJECTS.has(tag)) {
      dropped = true;
      return;
    }
    if (!(node instanceof HTMLElement)) return;
    if (node.tagName === 'BR') {
      endLine(true);
      return;
    }
    const block = BLOCKS.has(node.tagName);
    if (block) endLine(false);
    node.childNodes.forEach(visit);
    if (block) endLine(false);
  };
  body.childNodes.forEach(visit);
  endLine(false);
  // Non-breaking spaces read as spaces, as the plain text has them. A
  // control character (C0, DEL and C1: what the core refuses, all but tab
  // and line feed) never reaches a document. A line of spaces alone, as
  // Word copies a blank paragraph (`<o:p>&nbsp;</o:p>`), is an empty line.
  for (const current of lines) {
    for (const run of current) {
      // eslint-disable-next-line no-control-regex
      run.text = run.text.replace(/\u00A0/g, ' ').replace(/[\u0000-\u0008\u000B-\u001F\u007F-\u009F]/g, '');
    }
    const blank = current.every((run) => /^ *$/.test(run.text));
    current.splice(0, current.length, ...(blank ? [] : current.filter((run) => run.text)));
  }
  while (lines.length && !lines[lines.length - 1].length) lines.pop();
  while (lines.length && !lines[0].length) lines.shift();
  const runs = lines.flat();
  if (!runs.some((run) => Object.keys(run.format ?? {}).length)) return { kind: 'plain', reason: null };
  const tooLong = lines.some((current) => current.length > MAX_PASTED_RUNS
    || current.reduce((total, run) => total + Array.from(run.text).length, 0) > MAX_PASTED_CHARS);
  if (tooLong) return { kind: 'plain', reason: 'This paste is too long to keep its formatting in one step; it was pasted as plain text.' };
  return { kind: 'formatted', lines, dropped };
}
