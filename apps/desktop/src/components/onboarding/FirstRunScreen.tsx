import { useCallback, useEffect, useState, type FormEvent } from 'react';
import { AlertTriangle, Cpu, Download, Eye, EyeOff, KeyRound, Loader2, RefreshCw } from 'lucide-react';
import glassWorkLogo from '@/assets/logo.png';
import { CopyableBlock } from '@/components/common/CopyableBlock';
import { WindowControls } from '@/components/layout/WindowControls';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import {
  defaultLocalModelTag,
  keyCheckProblem,
  ollamaChatModels,
  recordFirstRunOutcome,
  type FirstRunProblem,
} from '@/lib/firstRun';
import type { ApiKeyCheck, LocalModelCatalog, LocalModelRuntimeStatus } from '@/lib/ipc/models';
import { LOCAL_MODEL_CATALOG_FALLBACK } from '@/lib/localModelCatalog';
import { openInBrowser } from '@/lib/shell';
import { api, apiKeyProviders, loadProviderInfo, PROVIDER_INFO } from '@/lib/tauri';
import { cn } from '@/lib/utils';
import { useSettingsStore } from '@/stores/settingsStore';

const OLLAMA_DOWNLOAD_URL = 'https://ollama.com/download';

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * First-run "Connect a model" screen for a BYOK launch: paste a provider key
 * (tested before it is saved) or pick a local Ollama model. Either path sets
 * the app default model; Skip for now lands in Workroom with nothing set.
 * No account, credits, folders or projects. When it shows: lib/firstRun.ts.
 * It names github.com, which the update check (lib/appUpdates.ts) reaches
 * once the screen is answered (PRIV-05).
 */
export function FirstRunScreen({ onDone }: { onDone: () => void }) {
  const finish = (outcome: 'connected' | 'skipped') => {
    recordFirstRunOutcome(outcome);
    onDone();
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
              <p className="text-sm text-foreground-secondary">
                GlassWork runs on your own provider key or a model on this computer.
              </p>
            </div>
          </div>

          <div className="rounded-lg border border-border bg-card p-5">
            <Tabs defaultValue="key">
              <TabsList className="grid w-full grid-cols-2">
                <TabsTrigger value="key" className="gap-2">
                  <KeyRound className="h-4 w-4" aria-hidden />
                  API key
                </TabsTrigger>
                <TabsTrigger value="local" className="gap-2">
                  <Cpu className="h-4 w-4" aria-hidden />
                  Local model
                </TabsTrigger>
              </TabsList>
              <TabsContent value="key" className="mt-5">
                <ApiKeyPanel onConnected={() => finish('connected')} />
              </TabsContent>
              <TabsContent value="local" className="mt-5">
                <LocalModelPanel onConnected={() => finish('connected')} />
              </TabsContent>
            </Tabs>
          </div>

          <div className="mt-4 flex items-center justify-between gap-3">
            <p className="text-xs text-foreground-muted">You can add a key later in Settings &gt; Models.</p>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="shrink-0 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
              onClick={() => finish('skipped')}
            >
              Skip for now
            </Button>
          </div>
          <p className="mt-3 text-xs text-foreground-muted">GlassWork checks github.com for updates and installs them.</p>
        </div>
      </main>
    </div>
  );
}

function ProblemNotice({ problem }: { problem: FirstRunProblem }) {
  return (
    <div
      role="alert"
      className={cn(
        'rounded-md border px-3 py-2 text-sm',
        problem.tone === 'error'
          ? 'border-status-red/40 bg-status-red/10 text-status-red'
          : 'border-status-yellow/40 bg-status-yellow/10 text-status-yellow'
      )}
    >
      <div className="flex items-start gap-2">
        <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden />
        <span>{problem.headline}</span>
      </div>
      {problem.detail && (
        <p className="mt-1 break-words pl-6 text-xs text-foreground-secondary">{problem.detail}</p>
      )}
    </div>
  );
}

function ApiKeyPanel({ onConnected }: { onConnected: () => void }) {
  const setApiKey = useSettingsStore((state) => state.setApiKey);
  const setDefaultProvider = useSettingsStore((state) => state.setDefaultProvider);
  const [providers, setProviders] = useState(() => apiKeyProviders(PROVIDER_INFO));
  const [providerId, setProviderId] = useState('');
  const [keyText, setKeyText] = useState('');
  const [showKey, setShowKey] = useState(false);
  const [testing, setTesting] = useState(false);
  const [problem, setProblem] = useState<FirstRunProblem | null>(null);

  useEffect(() => {
    let cancelled = false;
    void loadProviderInfo().then((info) => {
      if (!cancelled) setProviders(apiKeyProviders(info));
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const provider = providers.find((entry) => entry.id === providerId);
  const apiKey = keyText.trim();
  const canSubmit = Boolean(provider?.defaultModel && apiKey) && !testing;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!provider || !canSubmit) return;
    setTesting(true);
    setProblem(null);
    try {
      let check: ApiKeyCheck;
      try {
        check = await api.llmCheckApiKey({ providerType: provider.id, model: provider.defaultModel, apiKey });
      } catch (error) {
        setProblem({ headline: 'Could not test the key.', detail: errorText(error), tone: 'error' });
        return;
      }
      if (check.outcome !== 'ok') {
        setProblem(keyCheckProblem(provider.name, provider.defaultModel, check));
        return;
      }
      try {
        await setApiKey(provider.id, apiKey);
      } catch (error) {
        setProblem({ headline: 'The key works, but GlassWork could not save it.', detail: errorText(error), tone: 'error' });
        return;
      }
      try {
        await setDefaultProvider(provider.id, provider.defaultModel);
      } catch (error) {
        setProblem({
          headline: `The key is saved, but GlassWork could not make ${provider.defaultModel} the default model.`,
          detail: errorText(error),
          tone: 'error',
        });
        return;
      }
      onConnected();
    } finally {
      setTesting(false);
    }
  };

  return (
    <form className="space-y-4" onSubmit={(event) => void submit(event)}>
      <div className="space-y-1.5">
        <label htmlFor="first-run-provider" className="text-xs font-medium text-foreground-secondary">
          Provider
        </label>
        <Select
          value={providerId}
          onValueChange={(value) => {
            setProviderId(value);
            setProblem(null);
          }}
        >
          <SelectTrigger id="first-run-provider" aria-label="Provider">
            <SelectValue placeholder="Choose a provider" />
          </SelectTrigger>
          <SelectContent>
            {providers.map((entry) => (
              <SelectItem key={entry.id} value={entry.id}>
                {entry.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      <div className="space-y-1.5">
        <label htmlFor="first-run-api-key" className="text-xs font-medium text-foreground-secondary">
          API key
        </label>
        <div className="flex gap-2">
          <Input
            id="first-run-api-key"
            type={showKey ? 'text' : 'password'}
            value={keyText}
            onChange={(event) => {
              setKeyText(event.target.value);
              setProblem(null);
            }}
            autoComplete="off"
            spellCheck={false}
            placeholder={provider ? `Paste your ${provider.name} key` : 'Paste your key'}
          />
          <Button
            type="button"
            variant="outline"
            size="icon"
            className="shrink-0"
            aria-label={showKey ? 'Hide key' : 'Show key'}
            title={showKey ? 'Hide key' : 'Show key'}
            onClick={() => setShowKey((shown) => !shown)}
          >
            {showKey ? <EyeOff className="h-4 w-4" aria-hidden /> : <Eye className="h-4 w-4" aria-hidden />}
          </Button>
        </div>
        {provider && (
          <p className="text-xs text-foreground-muted">
            Sends one short test message to <span className="font-mono">{provider.defaultModel}</span>; the key
            is saved only if it answers.
          </p>
        )}
      </div>

      {problem && <ProblemNotice problem={problem} />}

      <Button type="submit" className="w-full" disabled={!canSubmit}>
        {testing ? (
          <>
            <Loader2 className="mr-2 h-4 w-4 animate-spin" aria-hidden />
            Testing…
          </>
        ) : (
          'Test and save'
        )}
      </Button>
    </form>
  );
}

function LocalModelPanel({ onConnected }: { onConnected: () => void }) {
  const setDefaultProvider = useSettingsStore((state) => state.setDefaultProvider);
  // undefined while the first check runs; null when the check itself failed.
  const [runtime, setRuntime] = useState<LocalModelRuntimeStatus | null | undefined>(undefined);
  const [catalog, setCatalog] = useState<LocalModelCatalog>(LOCAL_MODEL_CATALOG_FALLBACK);
  const [checking, setChecking] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [problem, setProblem] = useState<FirstRunProblem | null>(null);

  const refresh = useCallback(async () => {
    setChecking(true);
    try {
      setRuntime(await api.localModelRuntimeStatus());
    } catch {
      setRuntime(null);
    } finally {
      setChecking(false);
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

  const checkAgain = (
    <Button type="button" variant="outline" onClick={() => void refresh()} disabled={checking}>
      <RefreshCw className={cn('mr-2 h-4 w-4', checking && 'animate-spin')} aria-hidden />
      Check again
    </Button>
  );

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
            Ollama runs models locally, with no API key. Install it, open it, then check again.
          </p>
        </div>
        <div className="flex flex-wrap gap-2">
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
          {checkAgain}
        </div>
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
            Download {tag ? 'the default model' : 'a model'} in Terminal, then check again.
          </p>
        </div>
        {tag && <CopyableBlock value={`ollama pull ${tag}`} label="Terminal" className="my-0" />}
        {checkAgain}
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
      <div className="flex gap-2">
        <Button type="button" className="min-w-0 flex-1" onClick={() => void chooseModel()}>
          <span className="truncate">Use {chosen ? (displayName(chosen) ?? chosen) : 'this model'}</span>
        </Button>
        {checkAgain}
      </div>
    </div>
  );
}
