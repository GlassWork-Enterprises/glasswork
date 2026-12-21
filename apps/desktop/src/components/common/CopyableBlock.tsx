import { useEffect, useRef, useState } from 'react';
import { Check, Copy } from 'lucide-react';
import { cn } from '@/lib/utils';

export interface CopyableBlockProps {
  value: string;
  label?: string | null;
  className?: string;
}

async function copyText(value: string): Promise<void> {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(value);
      return;
    } catch {
      // A denied async clipboard write can still fall back to the legacy
      // selection path during this direct button click.
    }
  }

  const textarea = document.createElement('textarea');
  textarea.value = value;
  textarea.setAttribute('readonly', '');
  textarea.style.position = 'fixed';
  textarea.style.left = '-9999px';
  textarea.style.top = '0';
  document.body.appendChild(textarea);
  textarea.select();
  const copied = document.execCommand('copy');
  textarea.remove();
  if (!copied) throw new Error('Clipboard copy failed.');
}

/**
 * Generic copy surface for model-authored snippets. Markdown, Workroom,
 * Workbench, artifacts, and future surfaces can render any pasteable text
 * through this one small interface: value plus an optional label.
 */
export function CopyableBlock({ value, label, className }: CopyableBlockProps) {
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const resetTimer = useRef<number | null>(null);
  const visibleLabel = label?.trim() || 'text';

  useEffect(() => () => {
    if (resetTimer.current != null) {
      window.clearTimeout(resetTimer.current);
    }
  }, []);

  const handleCopy = async () => {
    if (resetTimer.current != null) {
      window.clearTimeout(resetTimer.current);
      resetTimer.current = null;
    }
    try {
      await copyText(value);
      setState('copied');
    } catch {
      setState('failed');
    } finally {
      resetTimer.current = window.setTimeout(() => {
        setState('idle');
        resetTimer.current = null;
      }, 1_600);
    }
  };

  return (
    <div
      className={cn(
        'my-3 max-w-full overflow-hidden rounded-lg border border-border bg-background-secondary',
        className
      )}
      data-testid="copyable-block"
    >
      <div className="flex h-9 items-center justify-between gap-3 border-b border-border bg-background-tertiary/75 px-3">
        <div className="min-w-0 truncate font-mono text-xs text-muted-foreground">
          {visibleLabel}
        </div>
        <button
          type="button"
          className={cn(
            'inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-primary/10 hover:text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-primary/60',
            state === 'copied' && 'text-status-green',
            state === 'failed' && 'text-status-red'
          )}
          onClick={() => void handleCopy()}
          aria-label={state === 'copied' ? 'Copied' : state === 'failed' ? 'Copy failed' : 'Copy text'}
          title={state === 'copied' ? 'Copied' : state === 'failed' ? 'Copy failed' : 'Copy text'}
        >
          {state === 'copied' ? (
            <Check className="h-4 w-4" aria-hidden />
          ) : (
            <Copy className="h-4 w-4" aria-hidden />
          )}
        </button>
      </div>
      <pre className="max-h-[min(28rem,60vh)] overflow-auto bg-black/20 px-4 py-3 text-[13px] leading-6 text-foreground">
        <code className="font-mono">{value}</code>
      </pre>
    </div>
  );
}
