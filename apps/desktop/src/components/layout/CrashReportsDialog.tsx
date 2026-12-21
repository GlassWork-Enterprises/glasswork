import { useCallback, useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { api } from '@/lib/tauri';
import type { CrashReportKind, CrashReportListing } from '@/lib/ipc/crashReports';
import { openFeedbackIssue } from '@/lib/feedback';
import { CRASH_NOTICE_TOAST_ID, revealCrashReport } from '@/lib/crashReports';
import { dismissToast } from '@/lib/toast';
import { osLabel } from '@/lib/platform';
import { cn } from '@/lib/utils';

const KIND_LABELS: Record<CrashReportKind, string> = {
  panic: 'App crash',
  uncleanExit: 'Unexpected quit',
  frontend: 'Interface error',
};

function revealLabel(): string {
  const os = osLabel();
  if (os === 'macOS') return 'Show in Finder';
  if (os === 'Windows') return 'Show in Explorer';
  return 'Show in folder';
}

/**
 * Review, find and delete the local crash reports before attaching one to a
 * GitHub issue. Reports never leave the computer on their own.
 */
export function CrashReportsDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [listing, setListing] = useState<CrashReportListing | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);

  /** List the reports and select the newest. */
  const load = useCallback(async () => {
    try {
      const next = await api.crashReportList();
      setListing(next);
      setError(null);
      setSelected(next.reports[0]?.name ?? null);
    } catch (cause) {
      setError(String(cause));
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    // The dialog does everything the launch notice offers, and the notice
    // would sit over its buttons.
    dismissToast(CRASH_NOTICE_TOAST_ID);
    void load();
  }, [open, load]);

  useEffect(() => {
    setText('');
    if (!selected) return;
    let current = true;
    api
      .crashReportRead({ name: selected })
      .then((body) => current && setText(body))
      .catch((cause) => current && setError(String(cause)));
    return () => {
      current = false;
    };
  }, [selected]);

  const remove = async () => {
    if (!selected) return;
    try {
      await api.crashReportDelete({ name: selected });
      await load();
    } catch (cause) {
      setError(String(cause));
    }
  };

  const reports = listing?.reports ?? [];
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="border-border bg-[var(--gw-solid-base)] sm:max-w-3xl"
        data-testid="crash-reports-dialog"
      >
        <DialogHeader>
          <DialogTitle>Crash reports</DialogTitle>
          <DialogDescription>
            Saved on this computer and never sent automatically. Do not attach full reports to public issues.
            If needed, share only a short excerpt with private details removed.
            {listing ? ` Folder: ${listing.directory}` : ''}
          </DialogDescription>
        </DialogHeader>
        {error && <p className="text-xs text-destructive">{error}</p>}
        {reports.length === 0 ? (
          <p className="text-sm text-foreground-secondary" data-testid="crash-reports-empty">
            No crash reports.
          </p>
        ) : (
          <div className="flex h-80 min-w-0 gap-3">
            <ul className="w-48 shrink-0 space-y-1 overflow-y-auto" aria-label="Crash reports">
              {reports.map((report) => (
                <li key={report.name}>
                  <button
                    type="button"
                    onClick={() => setSelected(report.name)}
                    aria-current={report.name === selected}
                    className={cn(
                      'w-full rounded-md px-2 py-1.5 text-left text-xs hover:bg-background-hover',
                      report.name === selected && 'ring-1 ring-accent'
                    )}
                  >
                    <span className="block text-foreground">{KIND_LABELS[report.kind]}</span>
                    <span className="block text-foreground-secondary">
                      {new Date(report.modifiedAtMs).toLocaleString()}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
            <pre
              className="min-w-0 flex-1 overflow-auto whitespace-pre-wrap break-words rounded-md border border-border p-2 font-mono text-[11px] text-foreground-secondary"
              data-testid="crash-report-text"
            >
              {text}
            </pre>
          </div>
        )}
        <DialogFooter className="gap-2">
          <Button variant="ghost" size="sm" disabled={!selected} onClick={() => void remove()}>
            Delete
          </Button>
          <Button variant="ghost" size="sm" onClick={() => void revealCrashReport(selected)}>
            {revealLabel()}
          </Button>
          <Button size="sm" onClick={() => void openFeedbackIssue('bug')}>
            Report on GitHub
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
