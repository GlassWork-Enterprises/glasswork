import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ArtifactDisplay } from './ArtifactDisplay';

describe('file-backed output previews', () => {
  it('shows Rust source verbatim without document export controls', () => {
    const html = renderToStaticMarkup(createElement(ArtifactDisplay, { content: {
      kind: 'document', title: 'import.rs', target: '/repo/import.rs', body: 'fn main() {\n    // **not bold**\n}',
    } }));
    expect(html).toContain('RS file');
    expect(html).toContain('<pre');
    expect(html).toContain('    // **not bold**');
    expect(html).not.toContain('Export');
    expect(html).not.toContain('Word');
    expect(html).not.toContain('<strong');
  });
  it.each(['md', 'markdown', 'TXT'])('opens long .%s files expanded', (extension) => {
    const html = renderToStaticMarkup(createElement(ArtifactDisplay, { content: {
      kind: 'document', title: 'Notes', target: '/repo/notes.' + extension,
      body: 'Paragraph. '.repeat(40) + 'Final sentence.',
    } }));
    expect(html).toContain('Final sentence.');
    expect(html).toContain('Collapse');
    expect(html).not.toContain('Show full body');
  });
  it('retains the authored-document renderer for Markdown', () => {
    const html = renderToStaticMarkup(createElement(ArtifactDisplay, { content: {
      kind: 'document', title: 'Notes', target: '/repo/notes.md', body: '**important**',
    } }));
    expect(html).toContain('Document');
    expect(html).toContain('<strong');
    expect(html).toContain('Save text as DOCX; Markdown formatting is not retained.');
  });
});
