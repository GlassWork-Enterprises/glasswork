import { describe, expect, it } from 'vitest';
import type { ResolvedAnchor } from '@/stores/surfaceSessionStore';
import { gridLensAnchorsForAnswer } from './workbenchAnswerSurface';

function anchor(
  reference: string,
  role: string,
  formula: string | null = null,
): ResolvedAnchor {
  return {
    kind: 'val',
    reference,
    sheetName: 'Sheet1',
    cellRef: reference.split('!').pop(),
    alive: true,
    role,
    formula,
  };
}

describe('gridLensAnchorsForAnswer', () => {
  it('promotes formula cells in a live steps block to intermediate roles', () => {
    const anchors = [
      anchor('Sheet1!B2', 'input'),
      anchor('Sheet1!D2', 'output', '=B2*C2'),
      anchor('Sheet1!D8', 'output', '=D2-D3'),
    ];

    expect(gridLensAnchorsForAnswer([
      'Net result: [[val:Sheet1!D8]]',
      '```steps',
      'Revenue = [[val:Sheet1!D2]]',
      'Net = [[val:Sheet1!D8]]',
      '```',
    ].join('\n'), anchors)).toEqual([
      anchors[0],
      { ...anchors[1], role: 'intermediate' },
      { ...anchors[2], role: 'intermediate' },
    ]);
  });

  it('matches steps anchors that name their workbook', () => {
    const anchors = [anchor('[Budget.xlsx]Sheet1!D8', 'output', '=D2-D3')];
    expect(gridLensAnchorsForAnswer(
      '```steps\nNet = [[val:[Budget.xlsx]Sheet1!D8]]\n```',
      anchors,
    )).toEqual([{ ...anchors[0], role: 'intermediate' }]);
  });

  it('keeps the cells of another workbook out of the open grid', () => {
    const open = { ...anchor('[a.xlsx]Sheet1!B2', 'input'), modelId: 'model-a', sourcePath: '/a.xlsx' };
    const other = { ...anchor('[b.xlsx]Sheet1!B2', 'input'), modelId: 'model-b', sourcePath: '/b.xlsx' };
    const reimported = { ...open, modelId: 'model-a-before' };
    expect(gridLensAnchorsForAnswer(
      '', [open, other, reimported], { modelId: 'model-a', sourcePath: '/a.xlsx' },
    )).toEqual([open, reimported]);
    expect(gridLensAnchorsForAnswer('', [open, other])).toEqual([open, other]);
  });

  it('does not reinterpret formula roles outside a steps block', () => {
    const anchors = [anchor('Sheet1!D8', 'output', '=D2-D3')];
    expect(gridLensAnchorsForAnswer('Net: [[val:Sheet1!D8]]', anchors)).toBe(anchors);
  });
});
