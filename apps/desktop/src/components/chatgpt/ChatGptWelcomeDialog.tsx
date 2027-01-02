import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogTitle } from '@/components/ui/dialog';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';

/** Set once the person has read what using their plan means. */
const CHATGPT_WELCOME_KEY = 'glasswork:chatgpt-plan-welcome';

function welcomeSeen(): boolean {
  try {
    return localStorage.getItem(CHATGPT_WELCOME_KEY) === 'seen';
  } catch {
    return false;
  }
}

function recordWelcomeSeen(): void {
  try {
    localStorage.setItem(CHATGPT_WELCOME_KEY, 'seen');
  } catch {
    // Unrecorded, the dialog shows again; it never blocks anything.
  }
}

/** Says once what using a ChatGPT plan means, wherever the sign-in was
 *  started: the first-run screen, Settings > Models or a model picker. */
export function ChatGptWelcomeDialog() {
  const ready = useChatGptStore((state) => chatGptPlanReady(state.status));
  const [done, setDone] = useState(welcomeSeen);

  const close = () => {
    recordWelcomeSeen();
    setDone(true);
  };

  return (
    <Dialog open={ready && !done} onOpenChange={(open) => { if (!open) close(); }}>
      <DialogContent className="max-w-md">
        <DialogTitle>You&apos;re using your ChatGPT plan</DialogTitle>
        <DialogDescription>
          When you choose one of its models, your requests go to OpenAI and count against your plan&apos;s limits.
        </DialogDescription>
        <DialogFooter>
          <Button onClick={close}>Got it</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
