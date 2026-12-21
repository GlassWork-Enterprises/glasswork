import { FileDown, Loader2 } from 'lucide-react';
import { useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import type { DocumentConversionResult, PdfDocxMode } from '@/lib/ipc/documentConversion';
import { openArtifactInWorkbench } from '@/lib/services/artifactHandoffService';
import { showError, showSuccess } from '@/lib/toast';

/** Both conversions save siblings. Keep the result and its limitations in
 * the popover until the user chooses to open it in a separate session. */
export function DocumentConversionControl({ target, projectId, blocker, convert, sourceEncrypted = false, modeBlockers, ribbon = false }: {
  target: 'pdf' | 'docx';
  projectId: string | null;
  blocker: string | null;
  convert: (mode: PdfDocxMode) => Promise<DocumentConversionResult>;
  /** A plain DOCX copy does not inherit its PDF's password protection. */
  sourceEncrypted?: boolean;
  modeBlockers?: Partial<Record<PdfDocxMode, string | null>>;
  ribbon?: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [opening, setOpening] = useState(false);
  const [result, setResult] = useState<DocumentConversionResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const pending = useRef(false);
  const label = target === 'pdf' ? 'Export PDF' : 'Convert to DOCX';

  const run = async (mode: PdfDocxMode) => {
    if (pending.current || blocker || modeBlockers?.[mode]) return;
    pending.current = true;
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      const saved = await convert(mode);
      setResult(saved);
      showSuccess(`${target.toUpperCase()} saved`, saved.path, { force: true });
    } catch (failure) {
      const message = failure instanceof Error ? failure.message
        : typeof failure === 'object' && failure && 'message' in failure ? String(failure.message)
          : String(failure);
      setError(message);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  const openResult = async () => {
    if (!result || opening) return;
    setOpening(true);
    try {
      await openArtifactInWorkbench({ path: result.path, projectId });
    } catch (failure) {
      showError(failure, 'File saved, but could not open it in Workbench', { force: true });
    } finally {
      setOpening(false);
    }
  };

  return <Popover>
    <PopoverTrigger asChild>
      <Button variant="ghost" size="sm"
        className={ribbon ? 'h-11 flex-col gap-0.5 px-2 text-[10px] text-foreground-secondary' : 'h-8 gap-1.5 px-2 text-xs'}
        disabled={Boolean(blocker) && !result && !error && !busy}
        title={blocker ?? label} aria-label={label} data-testid={`document-convert-${target}`}>
        {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <FileDown className="h-4 w-4" />}
        <span>{label}</span>
      </Button>
    </PopoverTrigger>
    <PopoverContent align="end" className="max-h-[var(--radix-popover-content-available-height)] w-80 space-y-3 overflow-y-auto p-3 text-xs" aria-label={label}>
      <p className="font-medium">{label}</p>
      {target === 'docx' ? <>
        {sourceEncrypted && <p className="text-status-yellow">The Word copy will not be password-protected. The original PDF is unchanged.</p>}
        {[...new Set(Object.values(modeBlockers ?? {}).filter((reason): reason is string => Boolean(reason)))].map((reason) => <p key={reason} className="text-status-yellow">{reason}</p>)}
        <div className="space-y-1">
          <Button variant="outline" size="sm" className="h-8 w-full justify-start" disabled={busy || Boolean(blocker) || Boolean(modeBlockers?.editable_text)} title={modeBlockers?.editable_text ?? undefined}
            onClick={() => void run('editable_text')}>Editable text</Button>
          <p className="text-foreground-secondary">Copies selectable text. Layout, images, tables and scanned text are not preserved.</p>
        </div>
        <div className="space-y-1">
          <Button variant="outline" size="sm" className="h-8 w-full justify-start" disabled={busy || Boolean(blocker) || Boolean(modeBlockers?.page_images)} title={modeBlockers?.page_images ?? undefined}
            onClick={() => void run('page_images')}>Preserve appearance</Button>
          <p className="text-foreground-secondary">Places each page in Word as an image. Text is not editable.</p>
        </div>
      </> : <>
        <p className="text-foreground-secondary">Exports final text using GlassDocx layout. Word pagination may differ. Comments and tracked-change markup are omitted.</p>
        <Button variant="outline" size="sm" className="h-8" disabled={busy || Boolean(blocker)}
          onClick={() => void run('editable_text')}>Save PDF</Button>
      </>}
      <p className="text-foreground-secondary">Saves a new file beside the source.</p>
      <div aria-live="polite" className="space-y-2">
        {busy && <p role="status">Converting…</p>}
        {blocker && <p className="text-status-yellow">{blocker}</p>}
        {error && <p role="alert" className="text-status-red break-words">{error}</p>}
        {result && <>
          <p className="break-all" data-testid="document-conversion-saved">Saved {result.path}</p>
          <p className="text-foreground-secondary">{result.fidelity === 'glassdocx_browser_layout' ? 'GlassDocx final-text layout'
            : result.fidelity === 'editable_text' ? 'Editable text; original layout is not retained'
              : result.fidelity === 'page_images' ? 'Page images; text is not editable' : result.fidelity}</p>
          {result.warnings.length > 0 && <ul className="list-disc space-y-1 pl-4 text-status-yellow">
            {result.warnings.map((warning, index) => <li key={index}>{warning}</li>)}
          </ul>}
          <Button size="sm" className="h-8" disabled={opening} onClick={() => void openResult()}>
            {opening ? 'Opening…' : `Open ${target.toUpperCase()} in Workbench`}
          </Button>
        </>}
      </div>
    </PopoverContent>
  </Popover>;
}
