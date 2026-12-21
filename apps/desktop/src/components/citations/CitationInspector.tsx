import type { ConversationCitation } from '@/lib/ipc/research';
import { useEffect, useState } from 'react';
import { X } from 'lucide-react';
import { SourceCitationView } from '@/components/output/SourceCitationView';
import { Button } from '@/components/ui/button';
import { citationOutputTabForCitation } from '@/lib/citationPresentation';
import type { OutputTab } from '@/stores/outputTabsStore';

type SourceTab = Extract<OutputTab, { kind: 'source' }>;

export interface CitationInspectorSelection {
  citation: ConversationCitation;
  claim?: string | null;
}

export function CitationInspector({
  selection,
  onClose,
}: {
  selection: CitationInspectorSelection;
  onClose: () => void;
}) {
  const [tab, setTab] = useState<SourceTab | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    setTab(null);
    setError(null);
    void citationOutputTabForCitation({
      citation: selection.citation,
      claim: selection.claim,
    })
      .then((input) => {
        if (disposed || input.kind !== 'source') return;
        const now = Date.now();
        setTab({
          ...input,
          id: input.id ?? `citation:${selection.citation.id}`,
          createdAt: now,
          updatedAt: now,
        });
      })
      .catch((cause) => {
        if (!disposed) setError(cause instanceof Error ? cause.message : String(cause));
      });
    return () => {
      disposed = true;
    };
  }, [selection]);

  return (
    <aside
      className="flex min-h-0 w-[min(26rem,46%)] shrink-0 flex-col border-l border-border bg-background-secondary/45"
      aria-label="Citation source"
      data-testid="citation-inspector"
    >
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-border px-3">
        <span className="text-xs font-semibold text-foreground-secondary">Source evidence</span>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="h-7 w-7"
          onClick={onClose}
          title="Close source evidence"
          aria-label="Close source evidence"
        >
          <X className="h-4 w-4" />
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-hidden">
        {!tab && !error && (
          <div className="p-4 text-sm text-muted-foreground">Loading source evidence...</div>
        )}
        {error && <div className="p-4 text-sm text-destructive">{error}</div>}
        {tab && <SourceCitationView tab={tab} embedded />}
      </div>
    </aside>
  );
}
