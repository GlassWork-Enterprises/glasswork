import { useCallback, useEffect, useRef, useState } from 'react';
import { Download, Loader2 } from 'lucide-react';
import { CopyableBlock } from '@/components/common/CopyableBlock';
import { ProblemNotice } from '@/components/common/ProblemNotice';
import { Button } from '@/components/ui/button';
import { defaultLocalModelTag, ollamaChatModels, type FirstRunProblem } from '@/lib/firstRun';
import type { LocalModelCatalog, LocalModelRuntimeStatus } from '@/lib/ipc/models';
import { LOCAL_MODEL_CATALOG_FALLBACK } from '@/lib/localModelCatalog';
import { openInBrowser } from '@/lib/shell';
import { api } from '@/lib/tauri';
import { showSuccess } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { useSettingsStore } from '@/stores/settingsStore';

const OLLAMA_DOWNLOAD_URL = 'https://ollama.com/download';
/** How often this looks again while it has no model to offer. */
const OLLAMA_LOOK_MS = 3000;

/** Settings > Models, below the API keys: the Ollama models on this computer,
 *  and how to get one. `reveal` scrolls here, for someone who just chose a
 *  local model on the first-run screen. */
export function LocalModelSettings({ reveal = false }: { reveal?: boolean }) {
  const section = useRef<HTMLDivElement>(null);
  const setDefaultProvider = useSettingsStore((state) => state.setDefaultProvider);
  const current = useSettingsStore((state) => state.settings?.defaultProvider);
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

  // Again once the first check has an answer, which makes the section taller.
  const checked = runtime !== undefined;
  useEffect(() => {
    if (reveal) section.current?.scrollIntoView({ block: 'start' });
  }, [reveal, checked]);

  const inUse = current?.providerType === 'ollama' && models.includes(current.model) ? current.model : null;
  const chosen = selected && models.includes(selected) ? selected : (inUse ?? models[0] ?? null);
  const displayName = (tag: string) =>
    catalog.models.find((entry) => entry.model === tag || `${entry.model}:latest` === tag)?.displayName;

  const chooseModel = async (tag: string) => {
    setProblem(null);
    try {
      await setDefaultProvider('ollama', tag);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      setProblem({ headline: 'Could not save the model choice.', detail, tone: 'error' });
      return;
    }
    showSuccess(`${displayName(tag) ?? tag} is now your default model`, undefined, { force: true });
  };

  const installUrl = runtime?.installUrl ?? OLLAMA_DOWNLOAD_URL;
  const pullTag = defaultLocalModelTag(catalog);

  return (
    <div ref={section} className="space-y-3" data-testid="local-model-settings">
      <div>
        <h3 className="text-lg font-medium">Local models</h3>
        <p className="mt-1 text-sm text-foreground-secondary">
          Ollama runs these on this computer, with no API key.
        </p>
      </div>
      <div className="max-w-[400px] space-y-4 text-sm">
        {!checked && (
          <div className="flex items-center gap-2 text-foreground-secondary">
            <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
            Looking for Ollama…
          </div>
        )}

        {checked && !runtime?.reachable && (
          <>
            <div>
              <p className="font-medium">Ollama is not running on this computer.</p>
              <p className="mt-1 text-foreground-secondary">Install it and open it, and your models appear here.</p>
            </div>
            <Button
              type="button"
              title={installUrl}
              onClick={() => {
                openInBrowser(installUrl).catch((error) =>
                  setProblem({
                    headline: 'Could not open the download page.',
                    detail: error instanceof Error ? error.message : String(error),
                    tone: 'error',
                  })
                );
              }}
            >
              <Download className="mr-2 h-4 w-4" aria-hidden />
              Download Ollama
            </Button>
          </>
        )}

        {runtime?.reachable && !found && (
          <>
            <div>
              <p className="font-medium">Ollama is running but has no models yet.</p>
              <p className="mt-1 text-foreground-secondary">
                Download {pullTag ? 'the default model' : 'a model'} in Terminal, and it appears here.
              </p>
            </div>
            {pullTag && <CopyableBlock value={`ollama pull ${pullTag}`} label="Terminal" className="my-0" />}
          </>
        )}

        {found && (
          <div role="radiogroup" aria-label="Installed Ollama models" className="max-h-56 space-y-1.5 overflow-y-auto p-px">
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
                    'flex w-full items-center justify-between gap-3 rounded-md border px-3 py-2 text-left transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-ring',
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
        )}

        {problem && <ProblemNotice problem={problem} />}
        {chosen &&
          (chosen === inUse ? (
            <p role="status" className="text-foreground-secondary">This is your default model.</p>
          ) : (
            <Button type="button" className="w-full min-w-0" onClick={() => void chooseModel(chosen)}>
              <span className="truncate">Use {displayName(chosen) ?? chosen}</span>
            </Button>
          ))}
      </div>
    </div>
  );
}
