import type { ComponentType, ReactNode } from 'react';
import { ChevronRight, Cpu, KeyRound, type LucideIcon } from 'lucide-react';
import glassWorkLogo from '@/assets/logo.png';
import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { WindowControls } from '@/components/layout/WindowControls';
import { Button } from '@/components/ui/button';
import { recordFirstRunOutcome } from '@/lib/firstRun';

/**
 * The accounts a person can sign in with, in the order shown. To add one,
 * write its component and list it here. The component owns its button, its
 * waiting and failed states, and calls `onConnected` once it has a model to
 * run.
 */
const SIGN_INS: { id: string; SignIn: ComponentType<{ onConnected: () => void }> }[] = [
  { id: 'chatgpt', SignIn: ChatGptSignIn },
];

/** Where the app opens once the screen is answered: Workroom, or Settings >
 *  Models at the top or at its local models. */
export type FirstRunNext = 'workroom' | 'models' | 'local-models';

/**
 * First-run "Connect a model" screen: sign in with an account whose plan runs
 * models, or go to Settings > Models to add provider keys or pick a local
 * Ollama model. Skip for now lands in Workroom with nothing set. A sign-in
 * still waiting for the browser goes on in all three, and Settings > Models
 * and the model picker show it. No GlassWork account, credits, folders or
 * projects. When it shows: lib/firstRun.ts.
 * The privacy policy it links names github.com, which the update check
 * (lib/appUpdates.ts) reaches once the screen is answered (PRIV-05).
 */
export function FirstRunScreen({ onDone }: { onDone: (next: FirstRunNext) => void }) {
  const connected = () => {
    recordFirstRunOutcome('connected');
    onDone('workroom');
  };
  // Settings > Models takes over from here, so this screen is answered even
  // if nothing is set there: a send with no model says what to do.
  const leaveWithoutModel = (next: FirstRunNext) => {
    recordFirstRunOutcome('skipped');
    onDone(next);
  };

  return (
    <div className="flex h-screen flex-col bg-background text-foreground" data-testid="first-run">
      <div data-tauri-drag-region className="flex h-12 shrink-0 items-center justify-end">
        <WindowControls />
      </div>
      <main className="flex min-h-0 flex-1 justify-center overflow-y-auto px-6 pb-10">
        <div className="w-full max-w-[440px] pt-[6vh]">
          <div className="mb-5 flex items-center gap-3">
            <img src={glassWorkLogo} alt="" className="h-10 w-10 rounded-lg object-contain" />
            <div className="min-w-0">
              <h1 className="text-xl font-semibold">Connect a model</h1>
              <p className="text-sm text-foreground-secondary">GlassWork runs on a model you choose.</p>
            </div>
          </div>

          <div className="rounded-lg border border-border bg-card p-5">
            <div className="space-y-4">
              {SIGN_INS.map(({ id, SignIn }) => (
                <SignIn key={id} onConnected={connected} />
              ))}
            </div>
            <div className="my-4 flex items-center gap-3 text-xs text-foreground-muted">
              <span className="h-px flex-1 bg-border" />
              or
              <span className="h-px flex-1 bg-border" />
            </div>
            <div className="space-y-2">
              <Choice icon={KeyRound} hint={<>Opens Settings &gt; Models</>} onClick={() => leaveWithoutModel('models')}>
                Use my own API keys
              </Choice>
              <Choice
                icon={Cpu}
                hint={<>Runs with Ollama. Opens Settings &gt; Models</>}
                onClick={() => leaveWithoutModel('local-models')}
              >
                Use a model on this computer
              </Choice>
            </div>
          </div>

          <div className="mt-4 flex items-center justify-between gap-3">
            <p className="text-xs text-foreground-muted">You can change this later in Settings &gt; Models.</p>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="shrink-0 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
              onClick={() => leaveWithoutModel('workroom')}
            >
              Skip for now
            </Button>
          </div>
        </div>
      </main>
    </div>
  );
}

function Choice({ icon: Icon, hint, onClick, children }: {
  icon: LucideIcon;
  hint: ReactNode;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="flex w-full items-center gap-3 rounded-md border border-border px-3 py-2.5 text-left text-sm transition-colors hover:bg-background-hover focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      <Icon className="h-4 w-4 shrink-0 text-foreground-secondary" aria-hidden />
      <span className="min-w-0 flex-1">
        <span className="block font-medium">{children}</span>
        <span className="block text-xs text-foreground-muted">{hint}</span>
      </span>
      <ChevronRight className="h-4 w-4 shrink-0 text-foreground-muted" aria-hidden />
    </button>
  );
}
