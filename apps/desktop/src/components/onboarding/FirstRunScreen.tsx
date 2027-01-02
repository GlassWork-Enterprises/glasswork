import { useCallback, useEffect, useRef, useState, type ComponentType, type ReactNode } from 'react';
import { ArrowLeft, ChevronRight, Cpu, Download, KeyRound, Loader2, type LucideIcon } from 'lucide-react';
import glassWorkLogo from '@/assets/logo.png';
import { ChatGptSignIn } from '@/components/chatgpt/ChatGptSignIn';
import { CopyableBlock } from '@/components/common/CopyableBlock';
import { ProblemNotice } from '@/components/common/ProblemNotice';
import { WindowControls } from '@/components/layout/WindowControls';
import { Button } from '@/components/ui/button';
import { defaultLocalModelTag, ollamaChatModels, recordFirstRunOutcome, type FirstRunProblem } from '@/lib/firstRun';
import type { LocalModelCatalog, LocalModelRuntimeStatus } from '@/lib/ipc/models';
import { LOCAL_MODEL_CATALOG_FALLBACK } from '@/lib/localModelCatalog';
import { openInBrowser } from '@/lib/shell';
import { api } from '@/lib/tauri';
import { cn } from '@/lib/utils';
import { useSettingsStore } from '@/stores/settingsStore';

const OLLAMA_DOWNLOAD_URL = 'https://ollama.com/download';
/** How often the local view looks again while it has no model to offer. */
const OLLAMA_LOOK_MS = 3000;

/**
 * The accounts a person can sign in with, in the order shown. To add one,
 * write its component and list it here. The component owns its button, its
 * waiting and failed states, and calls `onConnected` once one of its models
 * is the app default.
 */
const SIGN_INS: { id: string; SignIn: ComponentType<{ onConnected: () => void }> }[] = [
  { id: 'chatgpt', SignIn: ChatGptSignIn },
];

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * First-run "Connect a model" screen: sign in with an account whose plan runs
 * models, go to Settings > Models to add provider keys, or pick a local
 * Ollama model. Skip for now lands in Workroom with nothing set. No GlassWork
 * account, credits, folders or projects. When it shows: lib/firstRun.ts.
 * The privacy policy it links names github.com, which the update check
 * (lib/appUpdates.ts) reaches once the screen is answered (PRIV-05).
 */
export function FirstRunScreen({ onDone }: { onDone: (next: 'workroom' | 'model-settings') => void }) {
  const [view, setView] = useState<'choices' | 'local'>('choices');
  const connected = () => {
    recordFirstRunOutcome('connected');
    onDone('workroom');
  };
  // Settings > Models takes over from here, so this screen is answered even
  // if no key is saved there: a send with no model says what to do.
  const leaveWithoutModel = (next: 'workroom' | 'model-settings') => {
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
            {view === 'choices' ? (
              <>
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
                  <Choice icon={KeyRound} hint={<>Opens Settings &gt; Models</>} onClick={() => leaveWithoutModel('model-settings')}>
                    Use my own API keys
                  </Choice>
                  <Choice icon={Cpu} hint="Runs locally with Ollama" onClick={() => setView('local')}>
                    Use a model on this computer
                  </Choice>
                </div>
              </>
            ) : (
              <>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="-ml-3 -mt-2 mb-2 gap-2 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
                  onClick={() => setView('choices')}
                >
                  <ArrowLeft className="h-4 w-4" aria-hidden />
                  Back
                </Button>
                <LocalModelPanel onConnected={connected} />
              </>
            )}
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

function LocalModelPanel({ onConnected }: { onConnected: () => void }) {
  const setDefaultProvider = useSettingsStore((state) => state.setDefaultProvider);
  // undefined while the first check runs; null when the check itself failed.
  const [runtime, setRuntime] = useState<LocalModelRuntimeStatus | null | undefined>(undefined);
  const [catalog, setCatalog] = useState<LocalModelCatalog>(LOCAL_MODEL_CATALOG_FALLBACK);
  const looking = useRef(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [problem, setProblem] = useState<FirstRunProblem | null>(null);

  const refresh = useCallback(async () => {
    if (looking.current) return;
    looking.current = true;
    try {
      setRuntime(await api.localModelRuntimeStatus());
    } catch {
      setRuntime(null);
    } finally {
      looking.current = false;
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    void refresh();
    api
      .localModelCatalog()
      .then((loaded) => {
        if (!cancelled) setCatalog(loaded);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [refresh]);

  const models = ollamaChatModels(runtime ?? null);
  const found = models.length > 0;

  // Installing Ollama or pulling a model happens in another window: look again
  // on the way back, and while there is nothing to offer yet.
  useEffect(() => {
    const look = () => void refresh();
    window.addEventListener('focus', look);
    const timer = found ? undefined : window.setInterval(look, OLLAMA_LOOK_MS);
    return () => {
      window.removeEventListener('focus', look);
      window.clearInterval(timer);
    };
  }, [found, refresh]);

  const chosen = selected && models.includes(selected) ? selected : (models[0] ?? null);
  const displayName = (tag: string) =>
    catalog.models.find((entry) => entry.model === tag || `${entry.model}:latest` === tag)?.displayName;

  const chooseModel = async () => {
    if (!chosen) return;
    setProblem(null);
    try {
      await setDefaultProvider('ollama', chosen);
    } catch (error) {
      setProblem({ headline: 'Could not save the model choice.', detail: errorText(error), tone: 'error' });
      return;
    }
    onConnected();
  };

  if (runtime === undefined) {
    return (
      <div className="flex items-center gap-2 py-6 text-sm text-foreground-secondary">
        <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
        Looking for Ollama…
      </div>
    );
  }

  if (!runtime?.reachable) {
    const installUrl = runtime?.installUrl ?? OLLAMA_DOWNLOAD_URL;
    return (
      <div className="space-y-4">
        <div className="text-sm">
          <p className="font-medium">Ollama is not running on this computer.</p>
          <p className="mt-1 text-foreground-secondary">
            Ollama runs models locally, with no API key. Install it and open it, and your models appear here.
          </p>
        </div>
        <Button
          type="button"
          title={installUrl}
          onClick={() => {
            openInBrowser(installUrl).catch((error) =>
              setProblem({ headline: 'Could not open the download page.', detail: errorText(error), tone: 'error' })
            );
          }}
        >
          <Download className="mr-2 h-4 w-4" aria-hidden />
          Download Ollama
        </Button>
        {problem && <ProblemNotice problem={problem} />}
      </div>
    );
  }

  if (models.length === 0) {
    const tag = defaultLocalModelTag(catalog);
    return (
      <div className="space-y-4">
        <div className="text-sm">
          <p className="font-medium">Ollama is running but has no models yet.</p>
          <p className="mt-1 text-foreground-secondary">
            Download {tag ? 'the default model' : 'a model'} in Terminal, and it appears here.
          </p>
        </div>
        {tag && <CopyableBlock value={`ollama pull ${tag}`} label="Terminal" className="my-0" />}
      </div>
    );
  }

  return (
    <div className="space-y-4">
      <div role="radiogroup" aria-label="Installed Ollama models" className="max-h-56 space-y-1.5 overflow-y-auto">
        {models.map((tag) => {
          const name = displayName(tag);
          const active = tag === chosen;
          return (
            <button
              key={tag}
              type="button"
              role="radio"
              aria-checked={active}
              onClick={() => setSelected(tag)}
              className={cn(
                'flex w-full items-center justify-between gap-3 rounded-md border px-3 py-2 text-left text-sm transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                active
                  ? 'border-accent shadow-[0_0_0_1px_rgba(108,165,247,0.45),0_0_14px_rgba(108,165,247,0.18)]'
                  : 'border-border hover:bg-background-hover'
              )}
            >
              <span className="min-w-0 truncate">{name ?? tag}</span>
              {name && <span className="shrink-0 font-mono text-xs text-foreground-muted">{tag}</span>}
            </button>
          );
        })}
      </div>
      {problem && <ProblemNotice problem={problem} />}
      <Button type="button" className="w-full min-w-0" onClick={() => void chooseModel()}>
        <span className="truncate">Use {chosen ? (displayName(chosen) ?? chosen) : 'this model'}</span>
      </Button>
    </div>
  );
}
