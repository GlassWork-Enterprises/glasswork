import type { SpreadsheetCellBorderEdge } from '@/lib/ipc/spreadsheet';
import { describe, expect, it } from 'vitest';
import { borderEdgeCss, resolveCellBorders } from './cellBorders';

const thin: SpreadsheetCellBorderEdge = { s: 'thin', c: '#000000' };
const red: SpreadsheetCellBorderEdge = { s: 'medium', c: '#FF0000' };

describe('borderEdgeCss', () => {
  it('maps the banker style vocabulary to widths', () => {
    expect(borderEdgeCss({ s: 'thin', c: '#000000' })).toBe('1px solid #000000');
    expect(borderEdgeCss({ s: 'medium', c: '#FF0000' })).toBe('2px solid #FF0000');
    expect(borderEdgeCss({ s: 'thick', c: '#000000' })).toBe('3px solid #000000');
    // CSS `double` needs at least 3px to render both strokes.
    expect(borderEdgeCss({ s: 'double', c: '#000000' })).toBe('3px double #000000');
  });
});

describe('resolveCellBorders', () => {
  it('paints all own edges when no neighbor styles the shared lines', () => {
    expect(resolveCellBorders({ t: thin, b: thin, l: thin, r: thin }, {})).toEqual({
      top: '1px solid #000000',
      bottom: '1px solid #000000',
      left: '1px solid #000000',
      right: '1px solid #000000',
    });
  });

  it('leaves an unstyled cell with no styled neighbors alone (default hairlines)', () => {
    expect(resolveCellBorders(undefined, {})).toEqual({});
    expect(resolveCellBorders(undefined, { above: { t: thin }, left: { l: thin } })).toEqual({});
  });

  it("yields top/left to the neighbor's bottom/right — the shared edge paints once", () => {
    // 'All borders' interior: this cell and both b/r-side neighbors carry
    // every edge; without the yield the interior lines double to 2px.
    const all = { t: thin, b: thin, l: thin, r: thin };
    const resolved = resolveCellBorders(all, { above: all, left: all, below: all, right: all });
    expect(resolved.top).toBeUndefined();
    expect(resolved.left).toBeUndefined();
    expect(resolved.bottom).toBe('1px solid #000000');
    expect(resolved.right).toBe('1px solid #000000');
  });

  it("suppresses the hairline under a neighbor's explicit top/left edge", () => {
    // This cell is unstyled; the cell below draws its own top edge and the
    // cell to the right draws its own left edge. Without 'none' this
    // cell's bottom/right hairlines would stack beside the explicit lines.
    expect(resolveCellBorders(undefined, { below: { t: red }, right: { l: red } })).toEqual({
      bottom: 'none',
      right: 'none',
    });
  });

  it('own bottom/right beats hairline suppression from the far neighbor', () => {
    // A cell with its own explicit bottom edge keeps painting it even when
    // the cell below ALSO styles the shared edge (b/r owner wins).
    expect(resolveCellBorders({ b: red, r: red }, { below: { t: thin }, right: { l: thin } })).toEqual({
      bottom: '2px solid #FF0000',
      right: '2px solid #FF0000',
    });
  });

  it('paints own top/left when the neighbor styles other edges only', () => {
    // Neighbor above has a top edge (not bottom): no claim on OUR shared
    // edge, so this cell paints its own top.
    expect(resolveCellBorders({ t: thin, l: thin }, { above: { t: red }, left: { l: red } })).toEqual({
      top: '1px solid #000000',
      left: '1px solid #000000',
    });
  });

  it('every shared edge of a 2x1 all-borders pair paints exactly once', () => {
    const all = { t: thin, b: thin, l: thin, r: thin };
    const leftCell = resolveCellBorders(all, { right: all });
    const rightCell = resolveCellBorders(all, { left: all });
    // The shared vertical edge: the left cell owns it via `r`; the right
    // cell's `l` yields.
    expect(leftCell.right).toBe('1px solid #000000');
    expect(rightCell.left).toBeUndefined();
  });
});
