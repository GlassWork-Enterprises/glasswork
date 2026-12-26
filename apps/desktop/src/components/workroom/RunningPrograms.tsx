import { useCallback, useEffect, useState } from 'react';
import { ChevronDown, ExternalLink, Square, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  PROGRAMS_CHANGED_EVENT,
  type ProgramsChangedEvent,
  type ProgramView,
} from '@/lib/ipc/programs';
import { openInBrowser } from '@/lib/shell';
import { api, tauriListen } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';

/** How often open details read the output again. */
const OUTPUT_REFRESH_MS = 1000;

/** The programs this thread's agent left running, one quiet line each. */
export function RunningPrograms({ threadId }: { threadId: string | null | undefined }) {
  const [programs, setPrograms] = useState<ProgramView[]>([]);

  useEffect(() => {
    setPrograms([]);
    if (!threadId) return;
    let disposed = false;
    let latest = 0;
    let unlisten: (() => void) | null = null;
    const refresh = async () => {
      const request = ++latest;
      try {
        const list = await api.programsList(threadId);
        // Answers can arrive out of order; only the newest may show.
        if (!disposed && request === latest) setPrograms(list);
      } catch (error) {
        console.warn('Could not list running programs', error);
      }
    };
    // Listening first: a change between the two calls is not missed.
    void tauriListen<ProgramsChangedEvent>(PROGRAMS_CHANGED_EVENT, (event) => {
      if (event.threadId === threadId) void refresh();
    }).then((stop) => {
      if (disposed) {
        stop();
        return;
      }
      unlisten = stop;
      void refresh();
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [threadId]);

  if (programs.length === 0) return null;
  return (
    <ul className="mx-auto max-w-6xl px-4 pt-1 min-[1152px]:px-12" aria-label="Running programs" data-testid="running-programs">
      {programs.map((program) => (
        <ProgramLine key={program.id} program={program} />
      ))}
    </ul>
  );
}

function ProgramLine({ program }: { program: ProgramView }) {
  const { id, threadId, label, running, reason, address, leftOver } = program;
  const [detailsShown, setDetailsShown] = useState(false);
  const [stopping, setStopping] = useState(false);
  const detailsId = `program-output-${id}`;

  const stop = async () => {
    setStopping(true);
    try {
      await api.programStop({ threadId, id });
    } catch (error) {
      showError(error, `Could not stop ${label}`, { force: true });
    } finally {
      setStopping(false);
    }
  };

  return (
    <li className="py-0.5 text-xs">
      <div className="flex min-h-7 items-center gap-2">
        <span
          aria-hidden
          className={cn(
            'h-1.5 w-1.5 shrink-0 rounded-full',
            running ? 'bg-[#7ee787]' : 'bg-muted-foreground/50'
          )}
        />
        <span className="min-w-0 truncate" role="status">
          <span className="text-foreground">{label}</span>{' '}
          <span className="text-muted-foreground" title={reason ?? undefined}>
            {running ? 'is running' : `stopped${reason ? `: ${reason}` : ''}`}
          </span>
        </span>
        <span className="ml-auto flex shrink-0 items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 px-2 text-xs text-muted-foreground"
            aria-expanded={detailsShown}
            aria-controls={detailsId}
            aria-label={`${detailsShown ? 'Hide' : 'Show'} details for ${label}`}
            onClick={() => setDetailsShown((shown) => !shown)}
          >
            {detailsShown ? 'Hide details' : 'Show details'}
            <ChevronDown
              aria-hidden
              className={cn('ml-1 h-3.5 w-3.5', detailsShown && 'rotate-180')}
            />
          </Button>
          {running && address && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-7 px-2 text-xs"
              aria-label={`Open ${label}`}
              title={`Open ${address} in your browser`}
              onClick={() => {
                openInBrowser(address).catch((error) =>
                  showError(error, `Could not open ${label}`, { force: true })
                );
              }}
            >
              <ExternalLink aria-hidden className="mr-1 h-3.5 w-3.5" />
              Open
            </Button>
          )}
          {running ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-7 px-2 text-xs"
              aria-label={`Stop ${label}`}
              disabled={stopping}
              onClick={() => void stop()}
            >
              <Square aria-hidden className="mr-1 h-3 w-3" />
              {stopping ? 'Stopping' : 'Stop'}
            </Button>
          ) : (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-7 w-7 p-0 text-muted-foreground"
              aria-label={`Dismiss ${label}`}
              title="Dismiss"
              onClick={() => {
                api
                  .programDismiss({ threadId, id })
                  .catch((error) => showError(error, `Could not dismiss ${label}`, { force: true }));
              }}
            >
              <X aria-hidden className="h-3.5 w-3.5" />
            </Button>
          )}
        </span>
      </div>
      {detailsShown && (
        <ProgramOutput
          elementId={detailsId}
          program={program}
          empty={
            leftOver
              ? 'GlassWork closed while this was running, so its output was lost.'
              : 'Nothing printed yet.'
          }
        />
      )}
    </li>
  );
}

function ProgramOutput({
  elementId,
  program: { id, threadId, label, running },
  empty,
}: {
  elementId: string;
  program: ProgramView;
  empty: string;
}) {
  const [output, setOutput] = useState('');

  const read = useCallback(
    () =>
      api
        .programOutput({ threadId, id })
        .then(setOutput)
        .catch((error) => console.warn('Could not read program output', error)),
    [threadId, id]
  );
  useEffect(() => {
    void read();
    if (!running) return;
    const timer = window.setInterval(() => void read(), OUTPUT_REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [read, running]);

  return (
    <pre
      id={elementId}
      tabIndex={0}
      aria-label={`Output of ${label}`}
      className="mb-1 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded border border-border/60 bg-background/60 px-2 py-1 font-mono text-xs text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
    >
      {output.trim() ? output : empty}
    </pre>
  );
}
