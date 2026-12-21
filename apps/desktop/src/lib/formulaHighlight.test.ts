import { describe, expect, it } from 'vitest';
import { formulaReferenceHighlights, REF_HIGHLIGHT_COLORS } from './formulaHighlight';

describe('formulaReferenceHighlights', () => {
  it('returns nothing for non-formula text', () => {
    expect(formulaReferenceHighlights('A1+B2')).toEqual([]);
    expect(formulaReferenceHighlights('')).toEqual([]);
  });

  it('colors refs in first-seen order with correct spans', () => {
    const highlights = formulaReferenceHighlights('=A1+B2*A1');
    expect(highlights.map((h) => h.text)).toEqual(['A1', 'B2', 'A1']);
    expect(highlights[0].color).toBe(REF_HIGHLIGHT_COLORS[0]);
    expect(highlights[1].color).toBe(REF_HIGHLIGHT_COLORS[1]);
    // Identical refs share a color (Excel range finder).
    expect(highlights[2].color).toBe(REF_HIGHLIGHT_COLORS[0]);
    expect(highlights[0]).toMatchObject({ start: 1, end: 3 });
    expect(highlights[1]).toMatchObject({ start: 4, end: 6 });
    expect(highlights[2]).toMatchObject({ start: 7, end: 9 });
  });

  it('cycles the palette after four distinct refs', () => {
    const highlights = formulaReferenceHighlights('=A1+B2+C3+D4+E5');
    expect(highlights[4].color).toBe(REF_HIGHLIGHT_COLORS[0]);
  });

  it('maps a range to one normalized rect (rows 1-based, cols 0-based)', () => {
    const [highlight] = formulaReferenceHighlights('=SUM(B3:C10)');
    expect(highlight.text).toBe('B3:C10');
    expect(highlight.rect).toEqual({ minRow: 3, maxRow: 10, minCol: 1, maxCol: 2 });
  });

  it('honors $ anchors in spans without affecting the rect', () => {
    const [highlight] = formulaReferenceHighlights('=$A$1');
    expect(highlight.text).toBe('$A$1');
    expect(highlight.rect).toEqual({ minRow: 1, maxRow: 1, minCol: 0, maxCol: 0 });
  });

  it('maps sheet-qualified refs to their target sheet and rect', () => {
    const [highlight] = formulaReferenceHighlights("='My Sheet'!A1");
    expect(highlight.text).toBe("'My Sheet'!A1");
    expect(highlight.color).toBe(REF_HIGHLIGHT_COLORS[0]);
    expect(highlight.rect).toEqual({ minRow: 1, maxRow: 1, minCol: 0, maxCol: 0 });
    expect(highlight.sheetName).toBe('My Sheet');
  });

  it('keeps cross-sheet references independently colored on their target tabs', () => {
    const highlights = formulaReferenceHighlights('=Sheet1!B24+Sheet4!C20');
    expect(highlights).toMatchObject([
      {
        text: 'Sheet1!B24',
        color: REF_HIGHLIGHT_COLORS[0],
        sheetName: 'Sheet1',
        rect: { minRow: 24, maxRow: 24, minCol: 1, maxCol: 1 },
      },
      {
        text: 'Sheet4!C20',
        color: REF_HIGHLIGHT_COLORS[1],
        sheetName: 'Sheet4',
        rect: { minRow: 20, maxRow: 20, minCol: 2, maxCol: 2 },
      },
    ]);
  });

  it('ignores refs inside string literals and function names', () => {
    expect(formulaReferenceHighlights('="A1"&LOG10(5)')).toEqual([]);
  });
});
