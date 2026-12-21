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

  it('does not reinterpret formula roles outside a steps block', () => {
    const anchors = [anchor('Sheet1!D8', 'output', '=D2-D3')];
    expect(gridLensAnchorsForAnswer('Net: [[val:Sheet1!D8]]', anchors)).toBe(anchors);
  });
});
