import { useEffect, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { openChatGptUsage, openPrivacyPolicy } from '@/lib/chatgptPlan';
import { confirmAction } from '@/lib/confirmAction';
import type { ChatGptStatus } from '@/lib/ipc/chatgpt';
import { useChatGptStore } from '@/stores/chatgptStore';

function describe(status: ChatGptStatus | null): string {
  if (status?.state === 'signing_in') return 'Waiting for sign-in. Finish it in your browser.';
  if (status?.state === 'signed_in') {
    const who = status.email ?? 'Signed in';
    return status.planEnabled ? who : `${who}. Plan use is off, so GlassWork runs nothing on this plan.`;
  }
  return status?.ended
    ? 'Your ChatGPT sign-in has ended. Sign in again to use your plan in GlassWork.'
    : 'Use your ChatGPT Plus or Pro plan in GlassWork. No API key needed.';
}

/** Settings > Models, above the API keys: the person's own ChatGPT plan. */
export function ChatGptPlanSettings() {
  const { status, problem, refresh, signIn, cancelSignIn, signOut } = useChatGptStore();
  const [signingOut, setSigningOut] = useState(false);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const handleSignOut = async () => {
    if (!(await confirmAction('Sign out of ChatGPT? Runs that use your ChatGPT plan stop.', 'Sign out'))) return;
    setSigningOut(true);
    await signOut();
    setSigningOut(false);
  };

  return (
    <div className="space-y-3" data-testid="chatgpt-plan-settings">
      <h3 className="text-lg font-medium">ChatGPT plan</h3>
      <div className="flex min-h-[3.25rem] flex-wrap items-center justify-between gap-2 rounded-md border border-border px-3 py-2 text-sm">
        <span className="min-w-0 flex-1 break-words text-muted-foreground" role="status">
          {describe(status)}
        </span>
        <div className="flex shrink-0 gap-2">
          {status?.state === 'signing_in' ? (
            <Button size="sm" variant="outline" onClick={() => void cancelSignIn()}>
              <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />
              Cancel
            </Button>
          ) : status?.state === 'signed_in' ? (
            <>
              {!status.planEnabled && (
                <Button size="sm" onClick={() => void signIn()}>
                  Turn on plan use
                </Button>
              )}
              <Button size="sm" variant="outline" onClick={openChatGptUsage}>
                Manage usage
              </Button>
              <Button size="sm" variant="ghost" disabled={signingOut} onClick={() => void handleSignOut()}>
                {signingOut && <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />}
                Sign out
              </Button>
            </>
          ) : (
            <Button size="sm" onClick={() => void signIn()}>
              Continue with ChatGPT
            </Button>
          )}
        </div>
      </div>
      {(!status || status.state === 'signed_out') && (
        <p className="text-xs text-muted-foreground">
          What GlassWork and OpenAI receive is in the{' '}
          <button type="button" className="underline underline-offset-2 hover:text-foreground" onClick={openPrivacyPolicy}>
            privacy policy
          </button>
          .
        </p>
      )}
      {problem && (
        <p role="alert" className="text-sm text-status-yellow">
          {problem}
        </p>
      )}
    </div>
  );
}
