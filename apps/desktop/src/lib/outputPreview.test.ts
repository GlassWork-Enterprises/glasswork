import { describe, expect, it } from 'vitest';

import { outputPreviewKind } from './outputPreview';

describe('outputPreviewKind', () => {
  it('previews images, PDFs, Word documents and workbooks', () => {
    expect(outputPreviewKind('/tmp/room.PNG')).toBe('image');
    expect(outputPreviewKind('/tmp/photo.jpeg')).toBe('image');
    expect(outputPreviewKind('/tmp/report.pdf')).toBe('pdf');
    expect(outputPreviewKind('/tmp/memo.docx')).toBe('docx');
    expect(outputPreviewKind('/tmp/model.xlsx')).toBe('spreadsheet');
    expect(outputPreviewKind('/tmp/model.xlsm')).toBe('spreadsheet');
  });

  it('leaves files without a preview source as plain chips', () => {
    // .docm has no extracted preview text; csv is not a versioned output.
    for (const path of ['/tmp/memo.docm', '/tmp/deck.pptx', '/tmp/data.csv', '/tmp/notes', '/tmp/a.mp3']) {
      expect(outputPreviewKind(path)).toBeNull();
    }
  });
});
