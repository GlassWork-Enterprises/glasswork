import { useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { isChatGptSetupMessage, needsChatGptSignIn, useModelSetupPrompt } from '@/lib/modelReadiness';
import { useChatGptStore } from '@/stores/chatgptStore';
import { useNavigationStore } from '@/stores/navigationStore';

export function ModelSetupDialog() {
  const { message, dismiss } = useModelSetupPrompt();
  const [localHelp, setLocalHelp] = useState(false);
  const previousFocus = useRef<HTMLElement | null>(null);
  const openingSettings = useRef(false);
  const signInAgain = needsChatGptSignIn(message);

  function close() {
    setLocalHelp(false);
    dismiss();
  }

  return (
    <Dialog open={message !== null} onOpenChange={(open) => { if (!open) close(); }}>
      <DialogContent
        onOpenAutoFocus={() => {
          previousFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
          openingSettings.current = false;
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          if (!openingSettings.current) previousFocus.current?.focus();
        }}
      >
        <DialogTitle>{signInAgain ? 'Reconnect ChatGPT' : 'Connect a model to use AI'}</DialogTitle>
        <DialogDescription>
          {localHelp
            ? 'Start Ollama, then use the composer’s model picker to download and select a model under Local on this device.'
            : message}
        </DialogDescription>
        <p className="text-sm text-muted-foreground">
          {signInAgain
            ? 'Your draft is still here. Send it once you’re signed in.'
            : 'Your draft is still here. After setup, choose the model in the composer and send when you’re ready.'}
        </p>
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={close}>Not now</Button>
          {!signInAgain && <Button variant="outline" onClick={() => setLocalHelp(true)}>Set up Ollama</Button>}
          <Button onClick={() => {
            openingSettings.current = true;
            close();
            // The Settings row shows the wait for the browser, and Cancel.
            useNavigationStore.getState().setShowSettings(true, 'models');
            if (signInAgain) void useChatGptStore.getState().signIn();
          }}>
            {signInAgain ? 'Continue with ChatGPT' : isChatGptSetupMessage(message) ? 'Open model settings' : 'Add an API key'}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
