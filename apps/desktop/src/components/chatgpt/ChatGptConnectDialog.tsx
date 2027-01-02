import { useEffect, type RefObject } from 'react';
import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { ConnectDialog } from '@/components/onboarding/ConnectDialog';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';

/** The ChatGPT sign-in, from a model picker. */
export function ChatGptConnectDialog({ open, onClose, returnFocus }: {
  open: boolean;
  onClose: () => void;
  returnFocus: RefObject<HTMLElement | null>;
}) {
  // From the store, not only `onConnected`: another place may have started
  // the sign-in this dialog shows.
  const connected = useChatGptStore((state) => chatGptPlanReady(state.status) && state.models.length > 0);
  useEffect(() => {
    if (open && connected) onClose();
  }, [open, connected, onClose]);

  return (
    <ConnectDialog
      open={open}
      onClose={onClose}
      returnFocus={returnFocus}
      title="Connect ChatGPT"
      description="Your plan's models then appear in the model picker."
    >
      <ChatGptSignIn onConnected={onClose} />
    </ConnectDialog>
  );
}
