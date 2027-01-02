import { useEffect, useRef } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import {
  isChatGptSetupMessage,
  needsChatGptSignIn,
  NO_MODEL_CONNECTED_MESSAGE,
  useModelSetupPrompt,
} from '@/lib/modelReadiness';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { ConnectModelOptions } from './ConnectModelOptions';

/** What a send that cannot run opens: the first-run screen's ways to connect
 *  a model, or, for a model on the ChatGPT plan, that plan's own fix. It
 *  stands aside while its privacy link has Settings open. */
export function ModelSetupDialog() {
  const { message, dismiss } = useModelSetupPrompt();
  const inSettings = useNavigationStore((state) => state.showSettings);
  const plan = useChatGptStore((state) =>
    !state.status ? 'unknown' : chatGptPlanReady(state.status) && state.models.length > 0 ? 'ready' : 'not_ready'
  );
  const planWasNotReady = useRef(false);
  const previousFocus = useRef<HTMLElement | null>(null);
  const signInAgain = needsChatGptSignIn(message);

  // A sign-in this shows may have been started elsewhere, so this watches the
  // plan itself. A plan connected all along closes nothing.
  useEffect(() => {
    if (message === null) planWasNotReady.current = false;
    else if (plan === 'not_ready') planWasNotReady.current = true;
    else if (plan === 'ready' && planWasNotReady.current) dismiss();
  }, [message, plan, dismiss]);

  const openSettings = (tab: string) => {
    dismiss();
    useNavigationStore.getState().setShowSettings(true, tab);
  };

  return (
    <Dialog open={message !== null && !inSettings} onOpenChange={(open) => { if (!open) dismiss(); }}>
      <DialogContent
        className="max-w-md"
        onOpenAutoFocus={() => {
          // Back from Settings, the composer is still where focus returns.
          previousFocus.current ??= document.activeElement instanceof HTMLElement ? document.activeElement : null;
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          const settingsOpen = useNavigationStore.getState().showSettings;
          if (!settingsOpen) previousFocus.current?.focus();
          if (useModelSetupPrompt.getState().message === null) previousFocus.current = null;
        }}
      >
        <DialogTitle>{signInAgain ? 'Reconnect ChatGPT' : 'Connect a model to use AI'}</DialogTitle>
        <DialogDescription>
          {/* The ways in that this message names are right below it. */}
          {message === NO_MODEL_CONNECTED_MESSAGE ? 'No model provider is connected yet.' : message}
        </DialogDescription>
        {!isChatGptSetupMessage(message) && (
          <ConnectModelOptions onConnected={dismiss} onOpenSettings={openSettings} />
        )}
        <p className="text-sm text-muted-foreground">
          {signInAgain
            ? 'Your draft is still here. Send it once you’re signed in.'
            : 'Your draft is still here. After setup, choose the model in the composer and send when you’re ready.'}
        </p>
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={dismiss}>Not now</Button>
          {isChatGptSetupMessage(message) && (
            <Button onClick={() => {
              // The Settings row shows the wait for the browser, and Cancel.
              openSettings('models');
              if (signInAgain) void useChatGptStore.getState().signIn();
            }}>
              {signInAgain ? 'Continue with ChatGPT' : 'Open model settings'}
            </Button>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
