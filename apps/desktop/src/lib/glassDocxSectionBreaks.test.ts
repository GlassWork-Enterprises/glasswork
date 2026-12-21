import { describe, expect, it } from 'vitest';
import { normalizeSectionPageBreaks } from '../../../../packages/glassdocx-viewer/src/sectionBreaks';
type WordDocument = Parameters<typeof normalizeSectionPageBreaks>[0];

function model(type?: string, explicit = false) {
  const boundary = { type: 'paragraph', sectionProps: { type: 'continuous' }, children: explicit
    ? [{ type: 'run', children: [{ type: 'break', break: 'page' }] }]
    : [{ type: 'run', children: [{ type: 'text', text: 'First page' }] }] };
  const following = { type: 'paragraph', children: [{ type: 'run', children: [{ type: 'text', text: 'Next section' }] }] };
  const value = { documentPart: { body: { props: type ? { type } : {}, children: [boundary, following] } } };
  return { document: value as unknown as WordDocument, boundary, following };
}

describe('DOCX section starts in the disposable browser model', () => {
  it.each([undefined, 'nextPage'])('puts the next section on its own page for %s', (type) => {
    const { document, boundary, following } = model(type);
    normalizeSectionPageBreaks(document);
    expect(boundary.children[boundary.children.length - 1]).toEqual({ type: 'run', children: [{ type: 'break', break: 'page' }] });
    expect(following.children).toEqual([{ type: 'run', children: [{ type: 'text', text: 'Next section' }] }]);
  });

  it.each(['continuous', 'nextColumn'])('does not turn %s into a page break', (type) => {
    const { document, boundary } = model(type);
    normalizeSectionPageBreaks(document);
    expect(boundary.children).toHaveLength(1);
    expect(boundary.children[0].children[0].type).toBe('text');
  });

  it('reuses an explicit break and is idempotent', () => {
    const { document, boundary } = model(undefined, true);
    normalizeSectionPageBreaks(document);
    normalizeSectionPageBreaks(document);
    expect(boundary.children).toHaveLength(1);
  });

  it('does not append an empty trailing page', () => {
    const boundary = { type: 'paragraph', sectionProps: {}, children: [] };
    const document = { documentPart: { body: { props: {}, children: [boundary] } } } as unknown as WordDocument;
    normalizeSectionPageBreaks(document);
    expect(boundary.children).toEqual([]);
  });

  it('keeps an earlier page break distinct from a later section boundary', () => {
    const paragraph = { type: 'paragraph', sectionProps: {}, children: [{ type: 'run', children: [
      { type: 'text', text: 'First page' }, { type: 'break', break: 'page' }, { type: 'text', text: 'Second page' },
    ] }] };
    const body = { props: {}, children: [paragraph, { type: 'paragraph', children: [{ type: 'run', children: [{ type: 'text', text: 'Third page' }] }] }] };
    const document = { documentPart: { body } } as unknown as WordDocument;
    normalizeSectionPageBreaks(document);
    expect(body.children).toHaveLength(3);
    expect(paragraph.sectionProps).toBeUndefined();
    expect(body.children[1]).toEqual({ type: 'paragraph', sectionProps: {}, cssStyle: { minHeight: '0', lineHeight: '0' }, children: [{ type: 'run', children: [{ type: 'break', break: 'page' }] }] });
    expect(paragraph.children[0].children[2].text).toBe('Second page');
    normalizeSectionPageBreaks(document);
    expect(body.children).toHaveLength(3);
  });
});
