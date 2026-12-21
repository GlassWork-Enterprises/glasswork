import type { DocxTextRange } from '@glasswork/glassdocx/types';

/** A DOM selection is editable only when the complete rendered paragraph
 * maps verbatim to the retained run text. Never find a repeated substring
 * heuristically or turn a partial selection into a whole-paragraph edit. */
export function exactDocxTextRange(modelText: string, renderedText: string, prefix: string, selected: string): DocxTextRange | null {
  if (modelText !== renderedText || !selected || !renderedText.startsWith(prefix)) return null;
  const start = Array.from(prefix).length;
  const end = start + Array.from(selected).length;
  const scalars = Array.from(modelText);
  if (scalars.slice(0, start).join('') !== prefix || scalars.slice(start, end).join('') !== selected) return null;
  return { start, end, expectedText: selected };
}

/** docx-preview renders ordinary tabs as an em-space span and line breaks
 * as BR. Treat those explicit renderer tokens as their retained characters;
 * never normalize ordinary whitespace or read comment popovers as body text.
 * A `data-docx-placeholder` break gives an empty paragraph, or the empty
 * line after a trailing break, a line box for the caret: it is never text.
 * Nor is an inline object (`glassdocx-object`, a note mark or a picture):
 * the core reads its run as holding no text, and a note mark's number is
 * the renderer's own. */
export function renderedDocxText(node: Node): string {
  if (node.nodeType === Node.TEXT_NODE) return node.textContent ?? '';
  if (node instanceof Element) {
    if (node.matches('.glassdocx-comment-ref, .glassdocx-comment-popover, .glassdocx-object, [data-docx-placeholder]')) return '';
    if (node.matches('.glassdocx-tab-stop')) return '\t';
    if (node.tagName === 'BR') return '\n';
  }
  return Array.from(node.childNodes).map(renderedDocxText).join('');
}

/** The font the page shows at a caret, including paragraph and document
 * styles inherited by the run. An element boundary uses the preceding
 * text's format, or the following text at the paragraph's start. */
export function docxCaretFont(container: HTMLElement, selection: Selection | null): {
  fontFamily: string; fontSizeHalfPoints: number;
} | null {
  if (!selection?.isCollapsed || !selection.rangeCount) return null;
  const range = selection.getRangeAt(0);
  const at = range.startContainer;
  if (!container.contains(at)) return null;
  const element = at instanceof Element ? at : at.parentElement;
  const paragraph = element?.closest<HTMLElement>('p[data-docx-ordinal]');
  const ignored = '.glassdocx-object, .glassdocx-comment-ref, .glassdocx-comment-popover';
  if (!paragraph || element?.closest(ignored)) return null;
  let run = at.nodeType === Node.TEXT_NODE ? element : null;
  if (!run) {
    const walker = container.ownerDocument.createTreeWalker(paragraph, NodeFilter.SHOW_TEXT);
    let previous: Element | null = null;
    let following: Element | null = null;
    for (let text = walker.nextNode(); text; text = walker.nextNode()) {
      const parent = text.parentElement;
      if (!text.textContent || !parent || parent.closest('p') !== paragraph || parent.closest(ignored)) continue;
      if (range.comparePoint(text, text.textContent.length) <= 0) previous = parent;
      else { following = parent; break; }
    }
    run = previous ?? following ?? element ?? paragraph;
  }
  const style = container.ownerDocument.defaultView?.getComputedStyle(run);
  const family = style?.fontFamily.match(/^\s*(?:"([^"]+)"|'([^']+)'|([^,]+))/);
  const fontFamily = (family?.[1] ?? family?.[2] ?? family?.[3] ?? '').trim();
  const fontSizeHalfPoints = Math.round(Number.parseFloat(style?.fontSize ?? '') * 1.5);
  return fontFamily && fontSizeHalfPoints > 0 ? { fontFamily, fontSizeHalfPoints } : null;
}
