import { History, RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import type { EarlierVersionRecovery } from '@/hooks/useEarlierVersionRecovery';

/** The dead end a reader shows when its file is not on disk. A file that is
 *  gone is not a rendering failure, and the two have different ways out: this
 *  one is escaped by opening another version (once the host confirmed one is
 *  on disk) or by Retry after the file comes back — never by opening the
 *  missing file elsewhere. `testIdPrefix` names the reader, e.g. `glass-pdf`. */
export function MissingFileRecovery({ path, recovery, onRetry, testIdPrefix }: {
  path: string;
  recovery: EarlierVersionRecovery;
  onRetry: () => void;
  testIdPrefix: 'glass-docx' | 'glass-pdf' | 'glass-slides';
}) {
  return (
    <div
      className="max-w-lg rounded-lg border border-status-yellow/35 bg-card p-5 text-sm"
      data-testid={`${testIdPrefix}-missing-file`}
    >
      <div className="font-semibold text-foreground">{basename(path)} is missing</div>
      <div className="mt-2 text-foreground-secondary">
        This version&rsquo;s file is not on disk. Another program moved or deleted it, or its
        drive is not mounted.
      </div>
      <div className="mt-1 break-all font-mono text-[11px] text-muted-foreground">{path}</div>
      <div className="mt-3 text-foreground-secondary" data-testid={`${testIdPrefix}-missing-file-recovery`}>
        {recovery.status === 'offer'
          ? `${recovery.version.label} is on disk.`
          : recovery.status === 'none'
            ? 'No other version of this document is on disk either.'
            : recovery.status === 'failed'
              ? 'GlassWork could not check this document’s other versions.'
              : 'Checking whether an earlier version is still on disk…'}
      </div>
      <div className="mt-4 flex flex-wrap gap-2">
        {recovery.status === 'offer' && (
          <Button
            data-testid={`${testIdPrefix}-open-earlier-version`}
            onClick={() => void recovery.version.open()}
          >
            <History className="mr-2 h-4 w-4" />
            Open {recovery.version.label} &middot; {basename(recovery.version.path)}
          </Button>
        )}
        <Button variant="outline" onClick={onRetry}>
          <RefreshCw className="mr-2 h-4 w-4" /> Retry
        </Button>
      </div>
      <div className="mt-2 text-[11px] text-muted-foreground">
        Retry once the file is back &mdash; a remounted drive is enough.
      </div>
    </div>
  );
}

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}
