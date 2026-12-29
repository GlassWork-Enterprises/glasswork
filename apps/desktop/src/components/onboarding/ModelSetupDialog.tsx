import { useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { isChatGptSetupMessage, useModelSetupPrompt } from '@/lib/modelReadiness';
import { useNavigationStore } from '@/stores/navigationStore';

export function ModelSetupDialog() {
  const { message, dismiss } = useModelSetupPrompt();
  const [localHelp, setLocalHelp] = useState(false);
  const previousFocus = useRef<HTMLElement | null>(null);
  const openingSettings = useRef(false);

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
        <DialogTitle>Connect a model to use AI</DialogTitle>
        <DialogDescription>
          {localHelp
            ? 'Start Ollama, then use the composer’s model picker to download and select a model under Local on this device.'
            : message}
        </DialogDescription>
        <p className="text-sm text-muted-foreground">
          Your draft is still here. After setup, choose the model in the composer and send when you’re ready.
        </p>
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={close}>Not now</Button>
          <Button variant="outline" onClick={() => setLocalHelp(true)}>Set up Ollama</Button>
          <Button onClick={() => {
            openingSettings.current = true;
            close();
            useNavigationStore.getState().setShowSettings(true, 'models');
          }}>{isChatGptSetupMessage(message) ? 'Open model settings' : 'Add an API key'}</Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
