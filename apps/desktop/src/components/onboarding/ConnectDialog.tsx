import type { ReactNode, RefObject } from 'react';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { useNavigationStore } from '@/stores/navigationStore';

/** A shared sign-in, from a model picker. It is a dialog because a menu keeps
 *  Tab to itself, so its buttons and links could not be reached by keyboard.
 *  Closing it leaves a sign-in waiting, which the picker shows. It stands
 *  aside while its privacy link has Settings open. */
export function ConnectDialog({ open, onClose, returnFocus, title, description, children }: {
  open: boolean;
  onClose: () => void;
  returnFocus: RefObject<HTMLElement | null>;
  title: string;
  description: string;
  children: ReactNode;
}) {
  const inSettings = useNavigationStore((state) => state.showSettings);
  return (
    <Dialog open={open && !inSettings} onOpenChange={(next) => { if (!next) onClose(); }}>
      <DialogContent
        className="max-w-md"
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          if (!useNavigationStore.getState().showSettings) returnFocus.current?.focus();
        }}
      >
        <DialogTitle>{title}</DialogTitle>
        <DialogDescription>{description}</DialogDescription>
        {children}
      </DialogContent>
    </Dialog>
  );
}
