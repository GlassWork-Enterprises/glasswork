import { useEffect, useRef } from 'react';
import { Loader2 } from 'lucide-react';
import { ProblemNotice } from '@/components/common/ProblemNotice';
import { Button } from '@/components/ui/button';
import { OPENROUTER_PROVIDER_ID } from '@/lib/openrouter';
import { useOpenRouterStore } from '@/stores/openrouterStore';
import { useSettingsStore } from '@/stores/settingsStore';

/**
 * Connect OpenRouter by approving GlassWork in the browser, in the one
 * wording the first-run screen, Settings > Models, the model picker and a
 * send with no model share. Leaving it does not end an attempt that waits for
 * the browser: wherever it shows next, it shows that wait.
 *
 * All but Settings give `onConnected`, called once OpenRouter is connected.
 * They show nothing when a key is saved already; Settings offers another.
 */
export function OpenRouterSignIn({ onConnected }: { onConnected?: () => void }) {
  const { waiting, problem, connections, connect, cancel } = useOpenRouterStore();
  const stored = useSettingsStore((state) => state._apiKeyStored.get(OPENROUTER_PROVIDER_ID) === true);
  const hasApiKey = useSettingsStore((state) => state.hasApiKey);
  const seen = useRef(connections);

  useEffect(() => {
    void hasApiKey(OPENROUTER_PROVIDER_ID);
  }, [hasApiKey]);

  // From the store: another place may have started the attempt this shows.
  useEffect(() => {
    if (connections === seen.current) return;
    seen.current = connections;
    onConnected?.();
  }, [connections, onConnected]);

  if (waiting) {
    return (
      <div>
        <div className="flex min-h-11 items-center gap-3 text-sm">
          <Loader2 className="h-4 w-4 shrink-0 animate-spin text-accent" aria-hidden />
          <p role="status" className="min-w-0 flex-1">Waiting for OpenRouter. Finish it in your browser.</p>
          <Button type="button" size="sm" variant="outline" className="shrink-0" onClick={() => void cancel()}>
            Cancel
          </Button>
        </div>
        <p className="mt-2 text-xs text-foreground-muted">
          OpenRouter shows GlassWork as an address on this computer, which starts with 127.0.0.1.
        </p>
      </div>
    );
  }

  if (stored && onConnected) return null;

  return (
    <div className="space-y-3">
      {problem && <ProblemNotice problem={{ headline: problem, tone: 'caution' }} />}
      <Button type="button" variant="outline" className="h-11 w-full text-[15px]" onClick={() => void connect()}>
        {stored ? 'Reconnect OpenRouter' : 'Connect OpenRouter'}
      </Button>
      <p className="text-xs text-foreground-muted">
        You approve GlassWork in your browser, with no key to copy. GlassWork then sends OpenRouter your requests and
        the files they use. Runs spend your OpenRouter credits; you can set a limit on OpenRouter&apos;s page.
      </p>
    </div>
  );
}
