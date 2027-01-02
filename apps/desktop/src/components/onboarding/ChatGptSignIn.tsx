import { useEffect, useRef, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { ProblemNotice } from '@/components/common/ProblemNotice';
import { Button } from '@/components/ui/button';
import { CHATGPT_PROVIDER_ID, openPrivacyPolicy } from '@/lib/chatgptPlan';
import type { FirstRunProblem } from '@/lib/firstRun';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';
import { useSettingsStore } from '@/stores/settingsStore';

const caution = (headline: string, detail?: string): FirstRunProblem => ({ headline, detail, tone: 'caution' });
const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * The first-run screen's ChatGPT sign-in. It is connected only once one of
 * the plan's models is the app default: an account whose plan GlassWork can't
 * use signs in and lists none, and must not land in Workroom with nothing to
 * run. Leaving the screen another way ends a sign-in still waiting for the
 * browser.
 */
export function ChatGptSignIn({ onConnected }: { onConnected: () => void }) {
  const { status, problem, modelsError, refresh, signIn, cancelSignIn, loadModels } = useChatGptStore();
  const [busy, setBusy] = useState<'browser' | 'models' | null>(null);
  const [notice, setNotice] = useState<FirstRunProblem | null>(null);
  const shown = useRef(false);

  useEffect(() => {
    shown.current = true;
    void refresh();
    return () => {
      shown.current = false;
      if (useChatGptStore.getState().status?.state === 'signing_in') void cancelSignIn();
    };
  }, [refresh, cancelSignIn]);

  /** Put the plan to use, or say why it can't be. */
  const finish = async () => {
    const plan = useChatGptStore.getState();
    if (!shown.current || !chatGptPlanReady(plan.status)) return;
    const [first] = plan.models;
    if (!first) return;
    const { settings, setDefaultProvider } = useSettingsStore.getState();
    if (settings?.defaultProvider?.providerType !== CHATGPT_PROVIDER_ID) {
      try {
        await setDefaultProvider(CHATGPT_PROVIDER_ID, first.slug);
      } catch (error) {
        setNotice(caution(`You are signed in, but GlassWork could not make ${first.displayName} the default model.`, errorText(error)));
        return;
      }
    }
    if (shown.current) onConnected();
  };

  const run = async (kind: 'browser' | 'models', step: () => Promise<void>) => {
    setBusy(kind);
    setNotice(null);
    await step();
    await finish();
    if (shown.current) setBusy(null);
  };

  if (status?.state === 'signing_in' || (busy === 'browser' && status?.state !== 'signed_in')) {
    return (
      <div className="flex min-h-11 items-center gap-3 text-sm">
        <Loader2 className="h-4 w-4 shrink-0 animate-spin text-accent" aria-hidden />
        <p role="status" className="min-w-0 flex-1">Finish signing in to ChatGPT in your browser.</p>
        <Button type="button" size="sm" variant="outline" className="shrink-0" onClick={() => void cancelSignIn()}>
          Cancel
        </Button>
      </div>
    );
  }

  if (status?.state === 'signed_in') {
    const who = status.email ? `Signed in as ${status.email}.` : 'Signed in to ChatGPT.';
    const unusable =
      notice ??
      caution(
        'GlassWork could not get a model from your ChatGPT plan. Try again, or choose another option below.',
        problem ?? modelsError ?? undefined
      );
    return (
      <div className="space-y-3">
        {status.planEnabled && !busy && <ProblemNotice problem={unusable} />}
        <p role="status" className="break-words text-sm text-foreground-secondary">
          {status.planEnabled ? who : `${who} Plan use is off, so GlassWork can't use your ChatGPT plan yet.`}
        </p>
        {status.planEnabled ? (
          <Button
            type="button"
            variant="outline"
            className="w-full"
            disabled={busy !== null}
            onClick={() => void run('models', loadModels)}
          >
            {busy && <Loader2 className="mr-2 h-4 w-4 animate-spin" aria-hidden />}
            {busy ? 'Getting your models…' : 'Try again'}
          </Button>
        ) : (
          <Button type="button" className="w-full" onClick={() => void run('browser', signIn)}>
            Turn on plan use
          </Button>
        )}
      </div>
    );
  }

  const shownProblem = notice ?? (problem ? caution(problem) : null);
  return (
    <div className="space-y-3">
      {shownProblem && <ProblemNotice problem={shownProblem} />}
      {/* OpenAI's white button format, with one of its two approved labels. */}
      <button
        type="button"
        className="flex h-11 w-full items-center justify-center gap-3 rounded-lg bg-white px-4 text-[15px] font-medium text-black transition-colors hover:bg-[#ececec] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2"
        onClick={() => void run('browser', signIn)}
      >
        Continue with ChatGPT
      </button>
      <p className="text-xs text-foreground-muted">
        Use your ChatGPT Plus or Pro plan, with no API key. You sign in at OpenAI in your browser. GlassWork then
        sends OpenAI your requests and the files they use.{' '}
        <button type="button" className="text-primary hover:underline" onClick={openPrivacyPolicy}>
          Privacy policy
        </button>
      </p>
    </div>
  );
}
