import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { RebuildConsentDialog } from './RebuildConsentDialog';
import { useWorkbookSaveStore } from './workbookSave';

/**
 * The questions a save can raise. They live with the tab strip and not with
 * the open document, because a tab can be closed while another one shows.
 */
export function WorkbookSaveDialogs() {
  const consentQuestion = useWorkbookSaveStore((state) => state.consentQuestion);
  const closeQuestion = useWorkbookSaveStore((state) => state.closeQuestion);
  return (
    <>
      <RebuildConsentDialog
        consent={consentQuestion?.consent ?? null}
        onAnswer={(proceed) => consentQuestion?.answer(proceed)}
      />
      <Dialog
        open={closeQuestion !== null}
        onOpenChange={(open) => !open && closeQuestion?.answer('cancel')}
      >
        {closeQuestion && (
          <DialogContent
            className="border-border bg-[var(--gw-solid-base)] sm:max-w-md"
            data-testid="unsaved-close-dialog"
          >
            <DialogHeader>
              <DialogTitle>Save changes to “{closeQuestion.title}”?</DialogTitle>
              <DialogDescription>
                The file does not have your latest edits. If you don’t save, GlassWork keeps them
                under Recent Workbench sessions, but the file stays as it was.
              </DialogDescription>
            </DialogHeader>
            <DialogFooter className="gap-2">
              <Button variant="ghost" size="sm" onClick={() => closeQuestion.answer('cancel')}>
                Cancel
              </Button>
              <Button variant="ghost" size="sm" onClick={() => closeQuestion.answer('discard')}>
                Don’t save
              </Button>
              <Button size="sm" autoFocus onClick={() => closeQuestion.answer('save')}>
                Save
              </Button>
            </DialogFooter>
          </DialogContent>
        )}
      </Dialog>
    </>
  );
}
