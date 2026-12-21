import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { DocxDraftRecoveryCard } from './DocxDraftRecoveryCard';
vi.mock('@/lib/services/conversationService', () => ({ saveDocxDraftCopy: vi.fn() }));
vi.mock('@/lib/services/artifactHandoffService', () => ({ openArtifactInWorkbench: vi.fn() }));
describe('DOCX recovery copy', () => {
  it('distinguishes private recovery from completion and promises no replay', () => {
    const html = renderToStaticMarkup(<DocxDraftRecoveryCard tab={{ id: 'draft', kind: 'docx_draft', surfaceId: 'workroom', title: 'Recovery draft — memo.docx', threadId: 'thread', outputId: 'output', sha256: 'a'.repeat(64), draftPath: '/private/draft.docx', sourcePath: '/project/memo.docx', createdAt: 0, updatedAt: 0 }} />);
    expect(html).toContain('Open recovery copy');
    expect(html).toContain('Save copy…');
    expect(html).toContain('Existing files are never replaced');
    expect(html).toContain('not a finished output');
    expect(html).toContain('No interrupted operation will be replayed');
    expect(html).toContain('/project/memo.docx');
    expect(html).not.toContain('Resume run');
  });
});


describe('copy attempt recovery', () => {
  const tab = { id: 'draft', kind: 'docx_draft' as const, surfaceId: 'workroom' as const, title: 'New document recovery', threadId: 'thread', outputId: 'output', sha256: 'a'.repeat(64), draftPath: '/private/draft.docx', createdAt: 0, updatedAt: 0 };
  it('keeps unconfirmed saves visibly distinct from saved copies after restart', () => {
    const html = renderToStaticMarkup(<DocxDraftRecoveryCard tab={{ ...tab, copyAttempt: { path: '/chosen/pending.docx', status: 'pending', sha256: tab.sha256 } }} />);
    expect(html).toContain('interrupted or unconfirmed');
    expect(html).toContain('/chosen/pending.docx');
    expect(html).toContain('Open chosen file');
    expect(html).not.toContain('Copy saved:');
    expect(html).not.toContain('Original:');
  });
  it('does not imply an earlier saved copy contains the newer working revision', () => {
    const html = renderToStaticMarkup(<DocxDraftRecoveryCard tab={{ ...tab, copyAttempt: { path: '/chosen/earlier.docx', status: 'saved', sha256: 'b'.repeat(64) } }} />);
    expect(html).toContain('Copy saved:');
    expect(html).toContain('earlier draft revision');
    expect(html).toContain('newer recovery copy is still retained');
  });
  it('keeps a failed copy destination discoverable after reopening', () => {
    const html = renderToStaticMarkup(<DocxDraftRecoveryCard tab={{ ...tab, copyAttempt: { path: '/chosen/occupied.docx', status: 'failed', sha256: tab.sha256 } }} />);
    expect(html).toContain('last copy attempt did not finish');
    expect(html).toContain('/chosen/occupied.docx');
    expect(html).toContain('recovery copy is still retained');
    expect(html).not.toContain('Copy saved:');
  });

});
