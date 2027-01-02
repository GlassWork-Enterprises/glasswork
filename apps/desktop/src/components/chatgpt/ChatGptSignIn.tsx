import { useEffect, useRef, useState } from 'react';
import { Loader2 } from 'lucide-react';
import { ProblemNotice } from '@/components/common/ProblemNotice';
import { Button } from '@/components/ui/button';
import { CHATGPT_CONNECTION_ENDED, CHATGPT_PLAN_STOPPED_BY_OPENAI } from '@/lib/chatgptPlan';
import type { FirstRunProblem } from '@/lib/firstRun';
import { openPrivacyPolicy } from '@/lib/privacyPolicy';
import { chatGptPlanReady, useChatGptStore } from '@/stores/chatgptStore';

const PLANS = 'Only ChatGPT Plus and Pro plans supported.';
const NO_USABLE_PLAN =
  "GlassWork can't use this ChatGPT plan. It could be because ChatGPT only accepts Plus and Pro subscriptions in third party apps like GlassWork.";

// ChatGPT lists an app under the name the person gave it at sign-in.
const CHECK_ACCESS =
  'If you have Plus or Pro, check GlassWork in ChatGPT, under Settings > Security and login > Sign in with ChatGPT. It has the name you gave it when you signed in.';

const caution = (headline: string, detail?: string | null): FirstRunProblem => ({ headline, detail, tone: 'caution' });
const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * Sign in with ChatGPT, from the offer to a plan GlassWork can use, in the one
 * wording the first-run screen, Settings > Models, the model picker and a send
 * with no model share.
 * Once the plan is in use it shows nothing. Leaving it does not end a sign-in
 * that waits for the browser: wherever it shows next, it shows that wait.
 *
 * All but Settings give `onConnected`, called once the plan has a model to
 * run. They have no account row beside this, so it names the account itself.
 */
export function ChatGptSignIn({ onConnected }: { onConnected?: () => void }) {
  const {
    status, models, problem, modelsError, planStillOff, refresh, signIn, cancelSignIn, loadModels, adoptDefault,
  } = useChatGptStore();
  const [busy, setBusy] = useState<'browser' | 'models' | null>(null);
  const [notice, setNotice] = useState<FirstRunProblem | null>(null);
  const shown = useRef(false);
  const alone = Boolean(onConnected);

  useEffect(() => {
    shown.current = true;
    void refresh();
    return () => {
      shown.current = false;
    };
  }, [refresh]);

  /** A sign-in sets the default itself; this covers a model list read later. */
  const finish = async () => {
    const plan = useChatGptStore.getState();
    const [first] = plan.models;
    if (!chatGptPlanReady(plan.status) || !first) return;
    try {
      await adoptDefault();
    } catch (error) {
      setNotice(
        caution(`You are signed in, but GlassWork could not make ${first.displayName} the default model.`, errorText(error))
      );
      return;
    }
    if (shown.current) onConnected?.();
  };

  const run = async (kind: 'browser' | 'models', step: () => Promise<void>) => {
    setBusy(kind);
    setNotice(null);
    await step();
    if (alone || kind === 'models') await finish();
    if (shown.current) setBusy(null);
  };

  if (status?.state === 'signing_in' || (busy === 'browser' && status?.state !== 'signed_in')) {
    return (
      <div>
        <div className="flex min-h-11 items-center gap-3 text-sm">
          <Loader2 className="h-4 w-4 shrink-0 animate-spin text-accent" aria-hidden />
          <p role="status" className="min-w-0 flex-1">Finish signing in to ChatGPT in your browser.</p>
          <Button type="button" size="sm" variant="outline" className="shrink-0" onClick={() => void cancelSignIn()}>
            Cancel
          </Button>
        </div>
        <p className="mt-2 text-xs text-foreground-muted">
          GlassWork should come to the front when you&apos;re done. If it doesn&apos;t, switch back to it.
        </p>
      </div>
    );
  }

  // Settings names the account in its own row above this.
  const who = status?.email ? `Signed in as ${status.email}.` : 'Signed in to ChatGPT.';

  if (status?.state === 'signed_in' && !status.planEnabled) {
    // Asked again and still off: an account without Plus or Pro can sign in
    // and never get plan use, so the same button alone would go in circles.
    const unusable = status.planStopped ? CHATGPT_PLAN_STOPPED_BY_OPENAI : planStillOff ? NO_USABLE_PLAN : null;
    return (
      <div className="space-y-3">
        {unusable && <ProblemNotice problem={caution(unusable, problem)} />}
        {(alone || !unusable) && (
          <p role="status" className="break-words text-sm text-foreground-secondary">
            {alone && who}
            {!unusable && " Plan use is off, so GlassWork can't use your ChatGPT plan yet."}
          </p>
        )}
        <Button
          type="button"
          variant={planStillOff ? 'outline' : 'default'}
          className="w-full"
          onClick={() => void run('browser', signIn)}
        >
          {planStillOff ? 'Try again' : 'Turn on plan use'}
        </Button>
        {/* Not before the first try: the button asks OpenAI for its permission page again. */}
        {planStillOff && <p className="text-xs text-foreground-muted">{CHECK_ACCESS}</p>}
        {unusable !== NO_USABLE_PLAN && <p className="text-xs text-foreground-muted">{PLANS}</p>}
      </div>
    );
  }

  if (status?.state === 'signed_in') {
    // Settings waits for OpenAI's reason: it can open before any list is read.
    const unusable =
      notice ?? (models.length === 0 && (alone || modelsError) ? caution(NO_USABLE_PLAN, modelsError ?? (alone ? problem : null)) : null);
    if (!unusable && !busy) return null;
    return (
      <div className="space-y-3">
        {unusable && !busy && <ProblemNotice problem={unusable} />}
        {alone && <p role="status" className="break-words text-sm text-foreground-secondary">{who}</p>}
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
      </div>
    );
  }

  return (
    <div className="space-y-3">
      {problem && <ProblemNotice problem={caution(problem)} />}
      {/* Signing in again is the whole fix, so this is no warning. */}
      {!problem && status?.ended && (
        <p role="status" className="text-sm text-foreground-secondary">{CHATGPT_CONNECTION_ENDED}</p>
      )}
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
        . {PLANS}
      </p>
    </div>
  );
}
