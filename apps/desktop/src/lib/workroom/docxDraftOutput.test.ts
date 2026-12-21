import { describe, expect, it } from 'vitest';
import { docxDraftTab, docxDraftNeedsRecovery } from './docxDraftOutput';
import type { ConversationOutput } from '@/lib/services/conversationService';
const hash = 'a'.repeat(64);
const output: ConversationOutput = { threadId: 'thread', status: 'unexported', createdAt: '2026-11-05T02:00:00Z', updatedAt: '2026-11-05T02:00:00Z', id: 'owned', kind: 'docx_draft', title: 'Recovery draft', path: '/private/recovery.docx', content: { source: 'agent_docx_draft', revision: { byte_size: 36660, content_hash: hash }, sha256: hash, sourcePath: '/project/memo.docx' } };
describe('durable DOCX recovery receipt', () => {
  it('restores the actual SDK structured revision after restart', () => {
    expect(docxDraftTab(output, 'project')).toMatchObject({ kind: 'docx_draft', draftPath: output.path, sourcePath: '/project/memo.docx', projectId: 'project' });
  });
  it('does not promote malformed, conflicting or non-host records', () => {
    expect(docxDraftTab({ ...output, content: { ...output.content, revision: hash } }, null)).toBeNull();
    expect(docxDraftTab({ ...output, content: { ...output.content, sha256: 'b'.repeat(64) } }, null)).toBeNull();
    expect(docxDraftTab({ ...output, kind: 'document' }, null)).toBeNull();
    expect(docxDraftTab({ ...output, content: { source: 'model' } }, null)).toBeNull();
  });
});


describe('recovery attention', () => {
  it('does not warn for a published matching draft, but retains incomplete copy notices', () => {
    expect(docxDraftNeedsRecovery(output)).toBe(true);
    expect(docxDraftNeedsRecovery({ ...output, status: 'published' })).toBe(false);
    for (const status of ['pending', 'failed']) {
      expect(docxDraftNeedsRecovery({ ...output, status: 'published', content: { ...output.content, copyAttempt: { status } } })).toBe(true);
    }
  });
});

describe('durable slide recovery receipt', () => {
  for (const extension of ['pptx', 'pptm', 'potx']) {
    it(`restores ${extension} and keeps publication separate`, () => {
      const slide = { ...output, kind: 'pptx_draft', path: `/private/recovery.${extension}`, content: { ...output.content, source: 'agent_pptx_draft' } };
      expect(docxDraftTab(slide, null)).toMatchObject({ draftPath: slide.path, sha256: hash });
      expect(docxDraftNeedsRecovery(slide)).toBe(true);
      expect(docxDraftNeedsRecovery({ ...slide, status: 'published' })).toBe(false);
      expect(docxDraftTab({ ...slide, path: '/private/recovery.docx' }, null)).toBeNull();
      expect(docxDraftTab({ ...slide, content: { ...slide.content, source: 'agent_docx_draft' } }, null)).toBeNull();
    });
  }
});
