import { describe, expect, it } from 'vitest';
import {
  answerMapAnchorBelongsToSheet,
  answerMapTargetSheet,
} from './spreadsheetAnswerMap';

describe('spreadsheet Answer Map sheet targeting', () => {
  const anchors = [
    { sheetName: 'Inputs', cellRef: 'B4' },
    { sheetName: 'Output', cellRef: 'D8' },
  ];

  it('stays on the current sheet when that sheet owns an anchor', () => {
    expect(answerMapTargetSheet(anchors, 'Output', ['Inputs', 'Output'])).toBe('Output');
  });

  it('moves from an unrelated sheet to the first live anchored sheet', () => {
    expect(answerMapTargetSheet(anchors, 'Notes', ['Inputs', 'Output', 'Notes'])).toBe('Inputs');
  });

  it('matches sheet names case-insensitively and ignores deleted targets', () => {
    expect(answerMapAnchorBelongsToSheet(anchors[0], 'INPUTS')).toBe(true);
    expect(answerMapTargetSheet(anchors, 'Notes', ['Output', 'Notes'])).toBe('Output');
  });
});
