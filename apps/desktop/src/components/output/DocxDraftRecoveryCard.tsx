import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { openArtifactInWorkbench } from '@/lib/services/artifactHandoffService';
import { saveDocxDraftCopy } from '@/lib/services/conversationService';
import type { OutputTab } from '@/stores/outputTabsStore';

type DraftTab = Extract<OutputTab, { kind: 'docx_draft' }>;

/** Reads or copies retained bytes; never resumes a model or replays edits. */
export function DocxDraftRecoveryCard({ tab }: { tab: DraftTab }) {
  const [error, setError] = useState<string | null>(null);
  const [opening, setOpening] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState<{ path: string; warning: string | null } | null>(null);
  const [cancelled, setCancelled] = useState(false);
  const savedPath = saved?.path ?? (tab.copyAttempt?.status === 'saved' ? tab.copyAttempt.path : null);
  const open = (path: string) => {
    setOpening(true); setError(null);
    void openArtifactInWorkbench({ path, projectId: tab.projectId ?? null })
      .catch((cause) => setError(cause instanceof Error ? cause.message : String(cause)))
      .finally(() => setOpening(false));
  };
  return <div className="space-y-3 p-4" data-testid="docx-draft-recovery">
    <h3 className="break-words text-sm font-medium">{tab.title}</h3>
    <p className="text-xs text-foreground">Your document is retained as a private recovery copy. It is not a finished output or confirmation that the task completed.</p>
    {tab.sourcePath && <p className="break-all text-xs text-foreground-secondary">Original: {tab.sourcePath}. Recovery has not replaced it.</p>}
    <div className="flex flex-wrap gap-2">
      <Button size="sm" disabled={opening || saving} onClick={() => open(tab.draftPath)}>{opening ? 'Opening…' : 'Open recovery copy'}</Button>
      <Button size="sm" variant="secondary" disabled={opening || saving} onClick={() => {
        setSaving(true); setError(null); setCancelled(false);
        void saveDocxDraftCopy(tab.threadId, tab.outputId, tab.sha256)
          .then((result) => { if (result) setSaved(result); else setCancelled(true); })
          .catch((cause) => setError(cause instanceof Error ? cause.message : String(cause)))
          .finally(() => setSaving(false));
      }}>{saving ? 'Saving copy…' : 'Save copy…'}</Button>
    </div>
    <p className="text-xs text-foreground-secondary">Choose where to save a copy. Existing files are never replaced. No interrupted operation will be replayed.</p>
    {tab.copyAttempt && tab.copyAttempt.status !== 'saved' && <div className="space-y-2 text-xs" role="status">
      <p>{tab.copyAttempt.status === 'pending' ? 'A previous save was interrupted or unconfirmed. Check the selected location before saving again:' : 'The last copy attempt did not finish. Your recovery copy is still retained. Check the selected location before trying again:'}</p>
      <p className="break-all">{tab.copyAttempt.path}</p>
      <Button size="sm" variant="secondary" disabled={opening || saving} onClick={() => open(tab.copyAttempt!.path)}>Open chosen file</Button>
    </div>}
    {savedPath && <div className="space-y-2 text-xs" role="status">
      <p>Copy saved: <span className="break-all">{savedPath}</span></p>
      {tab.copyAttempt?.status === 'saved' && tab.copyAttempt.sha256 !== tab.sha256 && <p>This saved copy belongs to an earlier draft revision. The newer recovery copy is still retained.</p>}
      <Button size="sm" variant="secondary" disabled={opening || saving} onClick={() => open(savedPath)}>Open saved copy</Button>
    </div>}
    {saved?.warning && <p className="text-xs text-status-yellow" role="status">{saved.warning}</p>}
    {cancelled && <p className="text-xs text-foreground-secondary" role="status">Save cancelled. Your recovery copy is unchanged.</p>}
    {error && <p role="alert" className="text-xs text-destructive">{error}</p>}
  </div>;
}
