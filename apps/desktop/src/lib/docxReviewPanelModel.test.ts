import { describe, expect, it } from 'vitest';
import {
  docxParagraphLabel,
  docxReviewPanelModel,
  filterDocxReviewParagraphs,
  paragraphReviewAnchor,
} from '@/lib/docxReviewPanelModel';
import type { DocxChange, DocxParagraph } from '@/lib/ipc/glassDocx';

const editorChange: DocxChange = { kind: 'inserted', author: 'Editor', date: '2026-09-18T12:00:00Z' };

function paragraph(ordinal: number, options: Partial<DocxParagraph> = {}): DocxParagraph {
  return {
    anchor: { kind: 'docx', part: 'word/document.xml', paragraphId: `paragraph-${ordinal}` },
    ordinal,
    partKind: 'main_document',
    text: `Paragraph ${ordinal}`,
    runs: [],
    markChange: null,
    bookmarks: [],
    commentIds: [],
    explicitPageBreaks: 0,
    inTable: false,
    ...options,
  };
}

function run(index: number, text: string, change: DocxChange | null) {
  return { index, text, change, bold: false, italic: false, underline: false, strike: false };
}

describe('docxReviewPanelModel', () => {
  it('maps a spanning comment to its paragraphs and retains unanchored comments', () => {
    const first = paragraph(0, { commentIds: ['comment-1', 'comment-1'] });
    const second = paragraph(1, { commentIds: ['comment-1'] });
    const comments = [{ id: 'comment-1', text: 'Check both paragraphs' }, { id: 'orphan', text: 'Retained comment' }];
    expect(docxReviewPanelModel([first, second], comments).comments).toEqual([
      { comment: comments[0], paragraphs: [first, second] },
      { comment: comments[1], paragraphs: [] },
    ]);
  });

  it('retains reply ownership and document anchors on conversation roots', () => {
    const anchor = paragraph(0, { commentIds: ['7'] });
    const root = { id: '7', text: 'Question' };
    const reply = { id: '12', text: 'Answer', parentId: '7' };
    const nested = { id: '13', text: 'Clarification', parentId: '12' };
    const model = docxReviewPanelModel([anchor], [reply, root, nested]);
    expect(model.commentThreadWarning).toBeNull();
    expect(model.commentThreads).toEqual([{ entry: { comment: root, paragraphs: [anchor] }, replies: [
      { entry: { comment: reply, paragraphs: [] }, replies: [{ entry: { comment: nested, paragraphs: [] }, replies: [] }] },
    ] }]);
  });

  it.each([
    [{ id: '1', text: 'Orphan', parentId: 'missing' }],
    [{ id: '1', text: 'Cycle', parentId: '2' }, { id: '2', text: 'Cycle', parentId: '1' }],
    [{ id: '1', text: 'First' }, { id: '1', text: 'Duplicate' }],
  ])('keeps malformed thread records visible while refusing a false conversation tree', (...comments) => {
    const model = docxReviewPanelModel([], comments);
    expect(model.commentThreadWarning).toBeTruthy();
    expect(model.commentThreads).toEqual([]);
    expect(model.comments.map(({ comment }) => comment)).toEqual(comments);
  });

  it('retains run entries and paragraph marks without pretending they are unique revisions', () => {
    const changed = paragraph(1, {
      markChange: { ...editorChange, kind: 'deleted' },
      runs: [run(0, 'Before ', null), run(1, 'first', editorChange), run(2, ' second', editorChange)],
    });
    const model = docxReviewPanelModel([paragraph(0), changed], []);
    expect(model.textEntryCount).toBe(3);
    expect(model.paragraphs).toHaveLength(1);
    expect(model.paragraphs[0].paragraph).toBe(changed);
    expect(model.paragraphs[0].entries.map(({ source, text }) => ({ source, text }))).toEqual([
      { source: 'paragraph_mark', text: changed.text },
      { source: 'run', text: 'first' },
      { source: 'run', text: ' second' },
    ]);
  });

  it('keeps author filters exact, including whitespace, and does not treat anonymous changes as all authors', () => {
    const model = docxReviewPanelModel([
      paragraph(0, { runs: [
        run(0, 'Named', editorChange),
        run(1, 'Space', { ...editorChange, author: ' Editor ' }),
        run(2, 'Anonymous', { ...editorChange, author: null }),
        run(3, 'Empty name', { ...editorChange, author: '' }),
      ] }),
      paragraph(1, { markChange: { ...editorChange, author: 'Reviewer' } }),
    ], []);
    expect(new Set(model.authors)).toEqual(new Set(['Editor', ' Editor ', '', 'Reviewer']));
    expect(filterDocxReviewParagraphs(model.paragraphs, null)).toBe(model.paragraphs);
    expect(filterDocxReviewParagraphs(model.paragraphs, ' Editor ')[0].entries.map(({ text }) => text)).toEqual(['Space']);
    expect(filterDocxReviewParagraphs(model.paragraphs, '')[0].entries.map(({ text }) => text)).toEqual(['Empty name']);
    expect(filterDocxReviewParagraphs(model.paragraphs, 'editor')).toEqual([]);
  });

  it('clears run ranges for paragraph review without mutating the reveal anchor', () => {
    const anchor = { kind: 'docx' as const, part: 'word/document.xml', paragraphId: 'p1', text: 'source', runStart: 1, runEnd: 2 };
    expect(paragraphReviewAnchor(anchor)).toEqual({ ...anchor, runStart: null, runEnd: null });
    expect(anchor.runStart).toBe(1);
  });

  it('labels auxiliary document parts and uses one-based paragraph numbers', () => {
    expect(docxParagraphLabel(paragraph(0))).toBe('Paragraph 1');
    expect(docxParagraphLabel(paragraph(3, { partKind: 'footer' }))).toBe('Footer · Paragraph 4');
  });
});
