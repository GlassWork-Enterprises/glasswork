import type { WordDocument } from 'docx-preview';

interface SectionProperties { type?: string }
interface SectionElement {
  type?: string;
  break?: string;
  text?: string;
  cssStyle?: Record<string, string>;
  sectionProps?: SectionProperties;
  children?: SectionElement[];
}

/** docx-preview splits on explicit page-break runs but ignores section start
 * types. Materialize a next-page boundary only in its disposable render model.
 * The retained OOXML is untouched. A section's start lives in its OWN sectPr,
 * so the boundary after one section must consult the following section's
 * properties; absent w:type means nextPage. */
export function normalizeSectionPageBreaks(document: WordDocument): void {
  const body = (document as unknown as {
    documentPart?: { body?: { props?: SectionProperties; children?: SectionElement[] } };
  }).documentPart?.body;
  const children = body?.children ?? [];
  let next = body?.props;
  for (let index = children.length - 1; index >= 0; index -= 1) {
    const paragraph = children[index];
    if (paragraph.type !== 'paragraph' || !paragraph.sectionProps) continue;
    const currentProperties = paragraph.sectionProps;
    if (index < children.length - 1 && (next?.type ?? 'nextPage') === 'nextPage') {
      const runChildren = (paragraph.children ?? []).flatMap((run) => run.children ?? []);
      const drawn = runChildren.filter((child) => !(child.type === 'text' && !child.text));
      const last = drawn[drawn.length - 1];
      if (!isPageBreak(last)) {
        const breakRun = { type: 'run', children: [{ type: 'break', break: 'page' }] };
        if (runChildren.some(isPageBreak)) {
          // The renderer consumes only the first break in a paragraph.
          // An earlier break followed by text cannot stand for the later
          // section boundary: keep that boundary in its own empty model
          // paragraph so both cuts happen, without changing source text.
          delete paragraph.sectionProps;
          children.splice(index + 1, 0, { type: 'paragraph', sectionProps: currentProperties,
            cssStyle: { minHeight: '0', lineHeight: '0' }, children: [breakRun] });
        } else {
          (paragraph.children ??= []).push(breakRun);
        }
      }
    }
    next = currentProperties;
  }
}

function isPageBreak(element?: SectionElement): boolean {
  return element?.type === 'break' && (element.break === 'page' || element.break === 'lastRenderedPageBreak');
}
