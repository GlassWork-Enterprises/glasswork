import { OpenRouterSignIn } from '@/components/openrouter/OpenRouterSignIn';
import { openOpenRouterKeys } from '@/lib/openrouter';

/** Under the OpenRouter key field in Settings > Models: get a key through the
 *  browser, and where OpenRouter itself keeps it. Removing a key here deletes
 *  only this computer's copy. */
export function OpenRouterKeyOptions({ stored, removed }: { stored: boolean; removed: boolean }) {
  const keysPage = (
    <button type="button" className="text-primary hover:underline" onClick={openOpenRouterKeys}>
      OpenRouter&apos;s keys page
    </button>
  );
  return (
    <div className="max-w-[400px] space-y-3" data-testid="openrouter-connect">
      {stored && <p className="text-xs text-foreground-muted">Set a limit or delete this key on {keysPage}.</p>}
      {removed && !stored && (
        <p role="status" className="text-sm text-foreground-secondary">
          The key is gone from this computer only. It keeps working until you delete it on {keysPage}.
        </p>
      )}
      <OpenRouterSignIn />
    </div>
  );
}
