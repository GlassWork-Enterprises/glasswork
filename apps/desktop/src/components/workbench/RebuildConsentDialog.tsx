import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import type { RebuildConsent } from '@/lib/ipc/artifacts';
import { rebuildConsentSummary } from './rebuildConsent';

/**
 * Asks before an export rebuilds the workbook and loses parts of it.
 * Cancel comes first, so it holds focus and answers Enter and Escape.
 */
export function RebuildConsentDialog({
  consent,
  onAnswer,
}: {
  consent: RebuildConsent | null;
  onAnswer: (proceed: boolean) => void;
}) {
  return (
    <Dialog open={consent !== null} onOpenChange={(open) => !open && onAnswer(false)}>
      {consent && (
        <DialogContent
          className="border-border bg-[var(--gw-solid-base)] sm:max-w-md"
          data-testid="rebuild-consent-dialog"
        >
          <DialogHeader>
            <DialogTitle>
              {consent.overwritesOriginal ? 'Replace the original file?' : 'Export a reduced copy?'}
            </DialogTitle>
            <DialogDescription>{rebuildConsentSummary(consent)}</DialogDescription>
          </DialogHeader>
          <DialogFooter className="gap-2">
            <Button variant="ghost" size="sm" onClick={() => onAnswer(false)}>
              Cancel
            </Button>
            <Button size="sm" onClick={() => onAnswer(true)}>
              Export anyway
            </Button>
          </DialogFooter>
        </DialogContent>
      )}
    </Dialog>
  );
}
