import { useEffect, type RefObject } from 'react';
import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';
import { useNavigationStore } from '@/stores/navigationStore';

/** The shared sign-in, from a model picker. It is a dialog because a menu
 *  keeps Tab to itself, so its buttons and links could not be reached by
 *  keyboard. Closing it leaves a sign-in waiting, which the picker shows. It
 *  stands aside while its privacy link has Settings open. */
export function ChatGptConnectDialog({ open, onClose, returnFocus }: {
  open: boolean;
  onClose: () => void;
  returnFocus: RefObject<HTMLElement | null>;
}) {
  // From the store, not only `onConnected`: another place may have started
  // the sign-in this dialog shows.
  const connected = useChatGptStore((state) => chatGptPlanReady(state.status) && state.models.length > 0);
  const inSettings = useNavigationStore((state) => state.showSettings);
  useEffect(() => {
    if (open && connected) onClose();
  }, [open, connected, onClose]);

  return (
    <Dialog open={open && !inSettings} onOpenChange={(next) => { if (!next) onClose(); }}>
      <DialogContent
        className="max-w-md"
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          if (!useNavigationStore.getState().showSettings) returnFocus.current?.focus();
        }}
      >
        <DialogTitle>Connect ChatGPT</DialogTitle>
        <DialogDescription>Your plan&apos;s models then appear in the model picker.</DialogDescription>
        <ChatGptSignIn onConnected={onClose} />
      </DialogContent>
    </Dialog>
  );
}
