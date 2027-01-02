import glassWorkLogo from '@/assets/logo.png';
import { WindowControls } from '@/components/layout/WindowControls';
import { Button } from '@/components/ui/button';
import { recordFirstRunOutcome } from '@/lib/firstRun';
import { ConnectModelOptions, type ModelSettingsTab } from './ConnectModelOptions';

/** Where the app opens once the screen is answered. */
export type FirstRunNext = 'workroom' | ModelSettingsTab;

/**
 * First-run "Connect a model" screen: sign in with an account whose plan or
 * credits run models, or go to Settings > Models to add provider keys or pick a local
 * Ollama model. Skip for now lands in Workroom with nothing set. A sign-in
 * still waiting for the browser goes on in all three, and Settings > Models
 * and the model picker show it. No GlassWork account, GlassWork credits, folders
 * or projects. When it shows: lib/firstRun.ts.
 * Its privacy link opens Settings > Privacy over it (App.tsx), which leaves
 * the screen unanswered. That policy names github.com, which the update check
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
            <ConnectModelOptions onConnected={connected} onOpenSettings={leaveWithoutModel} />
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
