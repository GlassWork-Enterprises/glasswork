import { useState } from 'react';
import { FileSpreadsheet, FolderOpen, Loader2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { api } from '@/lib/tauri';
import { outputProjectKey, useOutputTabsStore, type OutputTab } from '@/stores/outputTabsStore';
import { openArtifactInWorkbench } from '@/lib/services/artifactHandoffService';
import { exportWorkbookOutput } from '@/lib/services/conversationService';

type WorkbookTab = Extract<OutputTab, { kind: 'workbook' }>;

/**
 * A workbook a failed run built but never wrote out. The model is live in
 * storage — this card is the one click that turns it into a file, so a run
 * that died after the modelling work does not take the work with it.
 */
export function WorkbookRecoveryCard({ tab }: { tab: WorkbookTab }) {
  const [exporting, setExporting] = useState(false);
  const recordedPath = tab.recoveryOutput?.content.exportedPath;
  const exportedPath = tab.recoveryOutput?.status === 'ready' && typeof recordedPath === 'string' ? recordedPath : null;
  const attempt = tab.recoveryOutput?.content.exportAttempt;
  const pendingPath = attempt && typeof attempt === 'object' && 'status' in attempt && attempt.status === 'pending' && 'path' in attempt && typeof attempt.path === 'string' ? attempt.path : null;
  const [error, setError] = useState<string | null>(null);

  const exportWorkbook = async () => {
    setExporting(true);
    setError(null);
    try {
      if (!tab.recoveryOutput) {
        throw new Error('Reopen this workbook from its conversation before exporting it.');
      }
      const saved = await exportWorkbookOutput(tab.recoveryOutput);
      if (saved) {
        useOutputTabsStore.getState().updateTab(outputProjectKey(tab.surfaceId, tab.projectId), tab.id, {
          recoveryOutput: saved.output,
        });
        if (saved.warning) setError(saved.warning);
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setExporting(false);
    }
  };

  return (
    <div className="flex h-full min-h-[18rem] flex-col gap-4 rounded-md border border-border bg-background-secondary p-4">
      <div className="flex items-start gap-3">
        <FileSpreadsheet className="mt-0.5 h-4 w-4 shrink-0 text-primary" />
        <div className="min-w-0">
          <div className="truncate text-sm font-medium text-foreground">{tab.title}</div>
          <div className="mt-1 text-xs text-muted-foreground">
            {exportedPath ? 'The workbook was exported; the stopped task remains incomplete.' : (
              <>The run stopped before exporting this working revision. It survives with{' '}
                {tab.appliedBatches} edit batch{tab.appliedBatches === 1 ? '' : 'es'} applied.</>
            )}
          </div>
          {tab.boundPath && (
            <div className="mt-1 truncate font-mono text-xs text-muted-foreground" title={tab.boundPath}>
              {tab.boundPath}
            </div>
          )}
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={exportWorkbook} disabled={exporting}>
          {exporting && <Loader2 className="mr-1.5 h-3.5 w-3.5 animate-spin" />}
          {exporting ? 'Exporting' : exportedPath ? 'Export another copy' : 'Export workbook'}
        </Button>
        {exportedPath && (
          <Button
            size="sm"
            variant="secondary"
            onClick={() => {
              void api.artifactExportReveal(exportedPath).catch((cause) => {
                setError(cause instanceof Error ? cause.message : String(cause));
              });
            }}
          >
            <FolderOpen className="mr-1.5 h-3.5 w-3.5" />
            Show in folder
          </Button>
        )}
      </div>

      {exportedPath && (
        <div className="truncate font-mono text-xs text-status-green" title={exportedPath}>
          Exported to {exportedPath}
        </div>
      )}
      {pendingPath && <div className="space-y-2 text-xs" role="status">
        <p>An export attempt is unconfirmed. A file may already exist at the chosen path. Inspect it before exporting another copy.</p>
        <p className="break-all font-mono">{pendingPath}</p>
        <Button size="sm" variant="secondary" onClick={() => {
          void openArtifactInWorkbench({ path: pendingPath, projectId: tab.projectId ?? null })
            .catch((cause) => setError(cause instanceof Error ? cause.message : String(cause)));
        }}>Inspect chosen file</Button>
      </div>}
      {error && <div className="text-xs text-destructive">{error}</div>}
    </div>
  );
}
