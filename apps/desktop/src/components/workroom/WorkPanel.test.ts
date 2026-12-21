import { describe, expect, it } from 'vitest';
import { isDeliverableDocumentOutputPath } from '@/lib/workroom/outputClassification';

describe('WorkPanel document output classification', () => {
  it.each([
    '/repo/pdf_tools.rs',
    '/repo/app.ts',
    '/repo/view.tsx',
    '/repo/Cargo.toml',
    '/repo/package.json',
    '/repo/run.log',
    '/repo/intermediate.json',
  ])('does not restore %s as a document output tab', (path) => {
    expect(isDeliverableDocumentOutputPath(path)).toBe(false);
  });

  it.each([
    '/repo/deliverable.md',
    '/repo/README.MARKDOWN',
    '/repo/notes.txt',
    '/repo/brief.rst',
  ])('keeps authored text deliverable %s eligible', (path) => {
    expect(isDeliverableDocumentOutputPath(path)).toBe(true);
  });

  it('keeps an explicitly authored pathless document eligible', () => {
    expect(isDeliverableDocumentOutputPath(null)).toBe(true);
  });
});
