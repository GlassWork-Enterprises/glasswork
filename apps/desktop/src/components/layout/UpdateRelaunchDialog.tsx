import { useSyncExternalStore } from 'react';

import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  answerRelaunchQuestion,
  getRelaunchQuestion,
  subscribeToAppUpdateState,
  whatUpdatingStops,
} from '@/lib/appUpdates';

/** Asks before the restart that finishes an update stops work. */
export function UpdateRelaunchDialog() {
  const work = useSyncExternalStore(subscribeToAppUpdateState, getRelaunchQuestion);
  return (
    <Dialog open={work !== null} onOpenChange={(open) => !open && answerRelaunchQuestion('cancel')}>
      {work && (
        <DialogContent
          className="border-border bg-[var(--gw-solid-base)] sm:max-w-md"
          data-testid="update-relaunch-dialog"
        >
          <DialogHeader>
            <DialogTitle>Update GlassWork?</DialogTitle>
            <DialogDescription>{whatUpdatingStops(work)}</DialogDescription>
          </DialogHeader>
          <DialogFooter className="gap-2">
            {/* First, so it holds focus and answers Enter: it stops nothing. */}
            <Button size="sm" onClick={() => answerRelaunchQuestion('when-finished')}>
              Update when finished
            </Button>
            <Button variant="outline" size="sm" onClick={() => answerRelaunchQuestion('now')}>
              Update now
            </Button>
            <Button variant="ghost" size="sm" onClick={() => answerRelaunchQuestion('cancel')}>
              Cancel
            </Button>
          </DialogFooter>
        </DialogContent>
      )}
    </Dialog>
  );
}
