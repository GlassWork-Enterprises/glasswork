import type { RefObject } from 'react';
import { ConnectDialog } from '@/components/onboarding/ConnectDialog';
import { OpenRouterSignIn } from '@/components/openrouter/OpenRouterSignIn';
import { useNavigationStore } from '@/stores/navigationStore';

/** Connect OpenRouter, from a model picker. */
export function OpenRouterConnectDialog({ open, onClose, returnFocus }: {
  open: boolean;
  onClose: () => void;
  returnFocus: RefObject<HTMLElement | null>;
}) {
  return (
    <ConnectDialog
      open={open}
      onClose={onClose}
      returnFocus={returnFocus}
      title="Connect OpenRouter"
      description="One account for models from many providers."
    >
      <OpenRouterSignIn onConnected={onClose} />
      <button
        type="button"
        className="justify-self-start text-xs text-primary hover:underline"
        onClick={() => {
          onClose();
          useNavigationStore.getState().setShowSettings(true, 'models');
        }}
      >
        Paste an API key instead
      </button>
    </ConnectDialog>
  );
}
