import type { DocumentRecovery } from '@/lib/documentRecovery';
import { Button } from '@/components/ui/button';

export function DocumentRecoveryNotice({ copy, durable, paused = false, onReload, onDiscard }: {
  copy: DocumentRecovery;
  durable: boolean;
  paused?: boolean;
  onReload?: () => void;
  onDiscard: () => void;
}) {
  return (
    <div className="shrink-0 border-b border-status-yellow/35 bg-background-tertiary px-4 py-2 text-xs text-foreground" data-testid="document-recovery">
      <p className="font-medium">{paused ? 'Edit not saved. Typing is paused; your text is retained.' : 'Recovered unsaved text from an earlier editing session.'}</p>
      <p>{durable ? 'A local recovery copy is retained across restarts.' : 'The recovery copy could not be stored or removed. Copy this text before leaving.'} This is plain text, not a restored document. Review it against the saved file; no edits are replayed.</p>
      <details><summary className="cursor-pointer py-1">Show recovery text</summary>
        <textarea readOnly aria-label="Recovered unsaved text" value={copy.text} className="max-h-40 w-full rounded border border-border bg-control p-2 text-foreground" />
      </details>
      <div className="mt-1 flex flex-wrap gap-2">
        {onReload && <Button size="sm" variant="outline" className="h-7" onClick={onReload}>Reload saved document; keep recovery copy</Button>}
        {!paused && <Button size="sm" variant="ghost" className="h-7" onClick={onDiscard}>Dismiss recovery copy</Button>}
      </div>
    </div>
  );
}
