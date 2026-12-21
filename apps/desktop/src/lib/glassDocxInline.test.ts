import { describe, expect, it } from 'vitest';
import {
  applyInlineTextEdit,
  inlineTextOperation,
  joinParagraphOperation,
  liveEditTransaction,
  planInlineTextEdit,
  scalarOffset,
  splitParagraphOperation,
} from '@/lib/glassDocxTransactions';
import type { DocxAnchor } from '@/lib/artifactAnchors';

const anchor: DocxAnchor = { kind: 'docx', part: 'word/document.xml', paragraphId: 'gw-1' };

describe('planInlineTextEdit', () => {
  it('reports nothing when the paragraph reads as the model does', () => {
    expect(planInlineTextEdit('same', 'same')).toBeNull();
  });

  it('addresses only the characters that changed', () => {
    expect(planInlineTextEdit('Hello world', 'Hello big world')).toEqual({ kind: 'insert', offset: 6, text: 'big ' });
    expect(planInlineTextEdit('Hello big world', 'Hello world')).toEqual({
      kind: 'replace', start: 6, end: 10, expectedText: 'big ', text: '',
    });
    expect(planInlineTextEdit('The cat sat', 'The dog sat')).toEqual({
      kind: 'replace', start: 4, end: 7, expectedText: 'cat', text: 'dog',
    });
  });

  it('types at both ends and into an empty paragraph', () => {
    expect(planInlineTextEdit('', 'first')).toEqual({ kind: 'insert', offset: 0, text: 'first' });
    expect(planInlineTextEdit('end', 'end!')).toEqual({ kind: 'insert', offset: 3, text: '!' });
    expect(planInlineTextEdit('start', '>start')).toEqual({ kind: 'insert', offset: 0, text: '>' });
  });

  it('counts Unicode scalars, not UTF-16 units', () => {
    // '🦀' is two UTF-16 units and one scalar; the core counts scalars.
    expect(planInlineTextEdit('A🦀Z', 'A🦀xZ')).toEqual({ kind: 'insert', offset: 2, text: 'x' });
    expect(planInlineTextEdit('A🦀Z', 'AZ')).toEqual({ kind: 'replace', start: 1, end: 2, expectedText: '🦀', text: '' });
    expect(scalarOffset('A🦀Z', 3)).toBe(2);
  });

  it('never lets the prefix and suffix overlap on repeated characters', () => {
    const edit = planInlineTextEdit('aaa', 'aaaa');
    expect(edit).toEqual({ kind: 'insert', offset: 3, text: 'a' });
    expect(applyInlineTextEdit('aaa', edit!)).toBe('aaaa');
    expect(planInlineTextEdit('abab', 'ab')).toEqual({ kind: 'replace', start: 2, end: 4, expectedText: 'ab', text: '' });
  });

  it('reproduces the typed text for every edit it plans', () => {
    const cases: [string, string][] = [
      ['', 'x'], ['x', ''], ['abc', 'abXc'], ['abc', 'Xabc'], ['abc', 'abcX'],
      ['a\tb', 'a\tbc'], ['line\nbreak', 'line\nbroke'], ['é🦀é', 'é🦀🦀é'], ['same same', 'same'],
    ];
    for (const [from, to] of cases) {
      const edit = planInlineTextEdit(from, to);
      expect(edit).not.toBeNull();
      expect(applyInlineTextEdit(from, edit!)).toBe(to);
    }
  });
});

describe('live edit operations', () => {
  it('compiles to the retained operations an agent sends', () => {
    expect(inlineTextOperation(anchor, { kind: 'insert', offset: 2, text: 'x' }))
      .toEqual({ op: 'insert_text', anchor, offset: 2, text: 'x' });
    expect(inlineTextOperation(anchor, { kind: 'replace', start: 1, end: 3, expectedText: 'bc', text: '' }))
      .toEqual({ op: 'replace_text_range', anchor, start: 1, end: 3, expectedText: 'bc', text: '' });
    expect(splitParagraphOperation(anchor, 4)).toEqual({ op: 'split_paragraph', anchor, offset: 4 });
    expect(joinParagraphOperation(anchor)).toEqual({ op: 'join_paragraph', anchor });
  });

  it('refuses a paragraph it cannot name and an empty save', () => {
    const unnamed: DocxAnchor = { kind: 'docx', part: 'word/document.xml' };
    expect(() => inlineTextOperation(unnamed, { kind: 'insert', offset: 0, text: 'x' })).toThrow(/identified paragraph/);
    expect(() => splitParagraphOperation({ ...anchor, runStart: 0, runEnd: 1 }, 0)).toThrow(/identified paragraph/);
    const revision = { byteSize: 10, contentHash: 'abc' };
    expect(() => liveEditTransaction({ revision, edits: [], trackChanges: false })).toThrow(/nothing to save/);
    expect(liveEditTransaction({ revision, edits: [joinParagraphOperation(anchor)], trackChanges: true })).toEqual({
      baseRevision: revision, trackChanges: true, author: null, edits: [{ op: 'join_paragraph', anchor }],
    });
  });
});
