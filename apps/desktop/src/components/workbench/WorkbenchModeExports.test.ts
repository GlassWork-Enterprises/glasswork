import { describe, expect, it } from 'vitest';
import type { WorkbenchSession } from '@/lib/workbench';
import { wordExportBody } from './WordWorkspace';

function session(importModel: WorkbenchSession['importModel']): WorkbenchSession {
  return { importModel } as WorkbenchSession;
}

describe('Workbench mode export builders', () => {
  it('exports imported Word paragraphs verbatim', () => {
    expect(wordExportBody(session({
      format: 'docx',
      summary: 'Imported memo',
      textPreview: 'First paragraph',
      spreadsheet: null,
      slides: null,
      document: { paragraphs: ['First paragraph', 'Second paragraph'] },
    }))).toBe('First paragraph\nSecond paragraph');
  });
});
