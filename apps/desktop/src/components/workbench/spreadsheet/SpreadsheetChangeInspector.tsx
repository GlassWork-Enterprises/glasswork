import type { SpreadsheetChangeBatch } from '@/lib/ipc/spreadsheet';
import { useCallback, useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { confirmAction } from '@/lib/confirmAction';
import { api } from '@/lib/tauri';
import {
  presentSpreadsheetOperation,
  spreadsheetActorLabel,
  spreadsheetBatchChangeCount,
} from '@/lib/spreadsheetChangeInspection';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';

export function SpreadsheetChangeInspector({ modelId }: { modelId: string }) {
  const [batches, setBatches] = useState<SpreadsheetChangeBatch[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reverting, setReverting] = useState<number | null>(null);

  const refresh = useCallback(async () => {
    setLoadError(null);
    try {
      setBatches(await api.spreadsheetChangeBatchesList(modelId));
    } catch (error) {
      setLoadError(error instanceof Error ? error.message : String(error));
    } finally {
      setLoading(false);
    }
  }, [modelId]);

  useEffect(() => {
    setLoading(true);
    void refresh();
  }, [refresh]);

  const revert = async (batch: SpreadsheetChangeBatch) => {
    if (!batch.canRevert || reverting !== null) return;
    const changeCount = spreadsheetBatchChangeCount(batch.operations);
    const label = changeCount === 1 ? 'operation' : 'batch operation';
    if (!(await confirmAction(`Reverse this ${label}? The spreadsheet will recalculate immediately.`, 'Reverse'))) {
      return;
    }
    setReverting(batch.sequence);
    try {
      await api.spreadsheetRevertBatch({ modelId, sequence: batch.sequence });
      await refresh();
    } catch (error) {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not revert changes'
      );
    } finally {
      setReverting(null);
    }
  };

  if (loading) {
    return <div className="text-sm text-muted-foreground">Loading spreadsheet changes…</div>;
  }
  if (loadError) {
    return (
      <div className="rounded-md border border-status-red/30 bg-status-red/10 p-4 text-sm text-status-red">
        Could not load spreadsheet changes: {loadError}
      </div>
    );
  }
  if (batches.length === 0) {
    return (
      <div className="rounded-md border border-border bg-background-secondary p-4 text-sm text-muted-foreground">
        No spreadsheet changes have been recorded since import.
      </div>
    );
  }

  return (
    <div className="space-y-3" data-testid="spreadsheet-change-inspector">
      {[...batches].reverse().map((batch) => (
        <div
          key={batch.sequence}
          data-spreadsheet-change-sequence={batch.sequence}
          className={cn(
            'rounded-md border border-border bg-background-secondary p-3',
            !batch.active && 'opacity-60'
          )}
        >
          <div className="flex items-start justify-between gap-3">
            <div>
              <div className="text-sm font-medium text-foreground">
                {spreadsheetActorLabel(batch.actor)} · {batch.operations.length} operation
                {batch.operations.length === 1 ? '' : 's'}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground">
                {new Date(batch.createdAt).toLocaleString()} · batch {batch.sequence}
              </div>
            </div>
            <span
              className={cn(
                'rounded border px-2 py-0.5 text-xs font-semibold',
                batch.active
                  ? 'border-status-green/40 bg-status-green/10 text-status-green'
                  : 'border-border bg-background-tertiary text-muted-foreground'
              )}
            >
              {batch.active ? 'Applied' : 'Reverted'}
            </span>
          </div>
          <div className="mt-3 space-y-2">
            {batch.operations.map((operation, index) => {
              const presentation = presentSpreadsheetOperation(operation, batch.previousCellValues?.[index]);
              return (
                <div
                  key={`${batch.sequence}:${index}`}
                  className="rounded border border-border bg-background-tertiary px-3 py-2"
                >
                  <div className="text-xs font-medium text-foreground">
                    {presentation.label}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-xs text-muted-foreground">
                    {presentation.detail}
                  </div>
                  {presentation.changes && presentation.changes.length > 0 && (
                    <div className="mt-2 border-t border-border/70 pt-2">
                      <div className="grid grid-cols-[4.5rem_minmax(0,1fr)_minmax(0,1fr)] gap-2 px-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
                        <span>Cell</span>
                        <span>Previous value / formula</span>
                        <span>New value / formula</span>
                      </div>
                      {presentation.changes.map((change, cellIndex) => (
                        <div
                          key={`${change.target}:${cellIndex}`}
                          className="grid grid-cols-[4.5rem_minmax(0,1fr)_minmax(0,1fr)] gap-2 border-t border-border/40 px-1 py-1.5 font-mono text-xs"
                        >
                          <span className="font-semibold text-primary">{change.target}</span>
                          <span className="truncate text-muted-foreground" title={change.previous}>
                            {change.previous ?? 'Unavailable'}
                          </span>
                          <span className="truncate text-foreground" title={change.next}>
                            {change.next}
                          </span>
                        </div>
                      ))}
                      {Boolean(presentation.hiddenChangeCount) && (
                        <div className="border-t border-border/40 px-1 pt-1.5 text-xs text-muted-foreground">
                          +{presentation.hiddenChangeCount} more cell changes
                        </div>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
          {batch.canRevert && (
            <div className="mt-3 flex justify-end">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={reverting !== null}
                onClick={() => void revert(batch)}
              >
                {reverting === batch.sequence
                  ? 'Reversing…'
                  : spreadsheetBatchChangeCount(batch.operations) === 1
                    ? 'Reverse Operation'
                    : 'Reverse Batch Operation'}
              </Button>
            </div>
          )}
        </div>
      ))}
    </div>
  );
}
