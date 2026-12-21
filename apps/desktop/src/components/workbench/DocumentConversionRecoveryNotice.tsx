import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { conversionIsActive, conversionReceiptEvent, conversionReceipts, dismissConversion, type ConversionReceipt } from '@/lib/documentConversionRecovery';
import { openArtifactInWorkbench } from '@/lib/services/artifactHandoffService';
import { api } from '@/lib/tauri';

/** Visible outside the ribbon/popover; reopening a source exposes its receipts. */
export function DocumentConversionRecoveryNotice({ path, projectId }: { path: string; projectId: string | null }) {
  const [records, setRecords] = useState<ConversionReceipt[]>([]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    const refresh = () => {
      try { setRecords(conversionReceipts(path).filter((r) => !conversionIsActive(r.id))); setError(null); }
      catch (failure) { setError(String(failure)); }
    };
    refresh(); window.addEventListener(conversionReceiptEvent, refresh); window.addEventListener('storage', refresh);
    return () => { window.removeEventListener(conversionReceiptEvent, refresh); window.removeEventListener('storage', refresh); };
  }, [path]);
  const act = async (action: () => void | Promise<unknown>) => {
    try { await action(); } catch (failure) { setError(String(failure)); }
  };
  const current = records.filter((receipt) => receipt.sourcePath === path);
  const interrupted = current.filter((receipt) => !receipt.result);
  const saved = current.filter((receipt) => receipt.result).reverse();
  const renderReceipt = (receipt: ConversionReceipt) => <div key={receipt.id} role={receipt.result ? undefined : 'status'} className="flex flex-wrap items-center gap-2 border-b border-border bg-background-secondary p-3">
      <div className="min-w-0 flex-1">
        {receipt.result ? <><p className="font-medium">Conversion saved</p><p className="break-all">{receipt.result.path}</p>{receipt.result.fidelity === 'page_images' && <p>Page images; text is not editable.</p>}{receipt.result.fidelity === 'editable_text' && <p>Extracted text; original layout is not retained.</p>}{receipt.result.warnings.length > 0 && <details><summary>Conversion limits</summary><ul className="list-disc pl-4">{receipt.result.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul></details>}</>
          : <><p className="font-medium text-status-yellow">Previous conversion was not confirmed</p><p>It may have saved a new file. Inspect the source folder before retrying. Nothing will replay automatically.</p></>}
      </div>
      {receipt.result && <Button size="sm" variant="outline" onClick={() => void act(() => openArtifactInWorkbench({ path: receipt.result!.path, projectId }))}>Open saved {receipt.target.toUpperCase()}</Button>}
      <Button size="sm" variant="outline" onClick={() => void act(() => api.artifactExportReveal(receipt.result?.path ?? path))}>Show files</Button>
      <Button size="sm" variant="ghost" onClick={() => void act(() => dismissConversion(receipt))}>Dismiss notice</Button>
    </div>;
  return <div className="shrink-0 text-xs" data-testid="document-conversion-recovery">
    {error && <p role="alert" className="p-3 text-status-red break-words">{error}</p>}
    {interrupted.map(renderReceipt)}
    {saved.length > 0 && <details key={path} className="border-b border-border bg-background-secondary" data-testid="conversion-history">
      <summary className="cursor-pointer px-3 py-2 text-foreground-secondary">Saved conversions ({saved.length})</summary>
      <div className="max-h-48 overflow-y-auto" data-testid="conversion-history-rows">{saved.map(renderReceipt)}</div>
    </details>}
  </div>;
}
