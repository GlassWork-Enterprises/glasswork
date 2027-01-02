import { useState } from 'react';
import { Loader2 } from 'lucide-react';
import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { Button } from '@/components/ui/button';
import { openChatGptUsage } from '@/lib/chatgptPlan';
import { confirmAction } from '@/lib/confirmAction';
import { useChatGptStore } from '@/stores/chatgptStore';

/** Settings > Models, above the API keys: the person's own ChatGPT plan. The
 *  sign-in is the first-run screen's; an account row joins it once signed in. */
export function ChatGptPlanSettings() {
  const { status, models, problem, signOut } = useChatGptStore();
  const [signingOut, setSigningOut] = useState(false);
  const signedIn = status?.state === 'signed_in';

  const handleSignOut = async () => {
    if (!(await confirmAction('Sign out of ChatGPT? Runs that use your ChatGPT plan stop.', 'Sign out'))) return;
    setSigningOut(true);
    await signOut();
    setSigningOut(false);
  };

  return (
    <div className="space-y-3" data-testid="chatgpt-plan-settings">
      <h3 className="text-lg font-medium">ChatGPT plan</h3>
      {signedIn && (
        <div className="flex min-h-[3.25rem] flex-wrap items-center justify-between gap-2 rounded-md border border-border px-3 py-2 text-sm">
          <span className="min-w-0 flex-1 break-words text-muted-foreground">{status.email ?? 'Signed in'}</span>
          <div className="flex shrink-0 gap-2">
            {/* ChatGPT's usage page for the plan: nothing to manage until it can be used. */}
            {status.planEnabled && models.length > 0 && (
              <Button size="sm" variant="outline" onClick={openChatGptUsage}>
                Manage usage
              </Button>
            )}
            <Button size="sm" variant="ghost" disabled={signingOut} onClick={() => void handleSignOut()}>
              {signingOut && <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />}
              Sign out
            </Button>
          </div>
        </div>
      )}
      <div className="max-w-[400px]">
        <ChatGptSignIn />
      </div>
      {signedIn && status.planEnabled && problem && (
        <p role="alert" className="text-sm text-status-yellow">
          {problem}
        </p>
      )}
    </div>
  );
}
