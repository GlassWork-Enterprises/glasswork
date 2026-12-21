import type { ConversationOutput } from '@/lib/services/conversationService';
import { outputTabId, type OutputTabInput } from '@/stores/outputTabsStore';

type DraftTab = Extract<OutputTabInput, { kind: 'docx_draft' }>;
const isRecord = (value: unknown): value is Record<string, unknown> => Boolean(value) && typeof value === 'object' && !Array.isArray(value);
/** Parse the durable host receipt, including the SDK's structured revision.
 * No model prose or guessed path is promoted into recovery authority. */
export function docxDraftTab(output: ConversationOutput, projectId: string | null): DraftTab | null {
  const format = output.kind === 'docx_draft' ? 'docx' : output.kind === 'pptx_draft' ? 'pptx' : null;
  if (!format || !output.path || !(format === 'pptx' ? /\.(pptx|pptm|potx)$/i : /\.(docx|docm)$/i).test(output.path)) return null;
  const content = output.content;
  if (!content || typeof content !== 'object' || Array.isArray(content) || content.source !== `agent_${format}_draft`) return null;
  const revision = content.revision;
  if (!isRecord(revision)
    || typeof content.sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(content.sha256)
    || revision.content_hash !== content.sha256 || typeof revision.byte_size !== 'number' || revision.byte_size <= 0) return null;
  const rawAttempt = content.copyAttempt;
  const copyAttempt: DraftTab['copyAttempt'] = isRecord(rawAttempt) && typeof rawAttempt.path === 'string' && typeof rawAttempt.sha256 === 'string'
    && (rawAttempt.status === 'pending' || rawAttempt.status === 'saved' || rawAttempt.status === 'failed')
    ? { path: rawAttempt.path, status: rawAttempt.status, sha256: rawAttempt.sha256 } : null;
  return { id: outputTabId('docx_draft', output.id), surfaceId: 'workroom', projectId, kind: 'docx_draft', threadId: output.threadId, outputId: output.id, sha256: content.sha256, copyAttempt, title: output.title, draftPath: output.path, sourcePath: typeof content.sourcePath === 'string' ? content.sourcePath : null };
}

/** A published matching revision needs no unfinished-draft alert, but a
 * separate interrupted user copy must remain discoverable. */
export function docxDraftNeedsRecovery(output: ConversationOutput): boolean {
  const attempt = output.content.copyAttempt;
  return (output.kind === 'docx_draft' || output.kind === 'pptx_draft') && (output.status !== 'published'
    || (isRecord(attempt) && (attempt.status === 'pending' || attempt.status === 'failed')));
}
