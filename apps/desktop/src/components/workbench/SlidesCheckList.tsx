import { Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import type { Slide, SlideMeasuringFace, SlidesAssertion, SlidesAssertionResult, SlidesAssertionStatus } from '@/lib/ipc/glassSlides';
import { cn } from '@/lib/utils';
import { CHECK_STATUS_LABELS, checkLabel } from './slidesRibbonUtils';

const STATUS_TONE: Record<SlidesAssertionStatus, string> = {
  pass: 'text-status-green',
  fail: 'text-destructive',
  stale: 'text-status-yellow',
};

/** "Carlito for Calibri", as the core names the faces a fit was measured in. */
function faceLabel(face: SlideMeasuringFace): string {
  return face.metrics === 'same' ? face.face
    : face.metrics === 'metric_compatible' ? `${face.face} for ${face.source_family}`
    : `Inter substitute metrics for ${face.source_family}`;
}

/**
 * The deck's checks (its stored assertions) with their results against the
 * revision shown: each one's verdict, why, and the slides or objects that
 * fail or could not be checked, which a click shows. "Not checked" is the
 * core's `stale`: nothing was computed, so it is never a pass. Remove stages
 * dropping the check from the file.
 */
export function SlidesCheckList({ assertions, results, error, slides, busy, removeBlocker, onShow, onRemove }: {
  assertions: SlidesAssertion[];
  /** Null while the host is checking. */
  results: SlidesAssertionResult[] | null;
  error: string | null;
  slides: Slide[];
  busy: boolean;
  removeBlocker: string | null;
  onShow: (part: string, shapeId: string | null) => void;
  onRemove: (id: string) => void;
}) {
  const heading = error ? `The checks could not be run: ${error}`
    : !assertions.length ? 'No checks yet. Add check keeps one in the file, and every later edit re-runs it.'
    : results === null ? 'Checking…'
    : `${assertions.length === 1 ? '1 check' : `${assertions.length} checks`}, kept in the file · re-run after each edit`;
  return (
    <section className="mt-3 text-xs" aria-label="Deck checks" data-testid="glass-slides-checks">
      <h3 className="mb-2 text-muted-foreground">{heading}</h3>
      <ol className="space-y-2">
        {assertions.map((assertion) => {
          const result = results?.find((item) => item.assertion.id === assertion.id);
          return (
            <li key={assertion.id} className="rounded border border-border p-2" data-testid="glass-slides-check">
              <div className="flex items-start justify-between gap-2">
                <span className="font-medium">{checkLabel(assertion, slides)}</span>
                <span className="flex shrink-0 items-center gap-1">
                  {result && <span className={cn('font-medium', STATUS_TONE[result.status])} data-testid="glass-slides-check-status">{CHECK_STATUS_LABELS[result.status]}</span>}
                  <Button size="icon" variant="ghost" className="h-6 w-6" aria-label={`Remove check ${assertion.id}`}
                    title={removeBlocker ?? 'Stage removing this check from the file'} disabled={busy || Boolean(removeBlocker)}
                    onClick={() => onRemove(assertion.id)}><Trash2 className="h-3.5 w-3.5" /></Button>
                </span>
              </div>
              {result && <p className="mt-1 text-muted-foreground">{result.detail}</p>}
              {result && result.measured_with.length > 0 && <p className="mt-1 text-muted-foreground">
                Measured in {result.measured_with.map(faceLabel).join(', ')}{result.browser_agreement === 'stale' ? '; not checked in a browser engine' : ''}.
              </p>}
              {result && result.subjects.length > 0 && <ul className="mt-1 space-y-0.5">
                {result.subjects.map((subject, index) => {
                  const slide = slides.findIndex((item) => item.part === subject.part);
                  const where = slide < 0 ? 'A removed slide' : `Slide ${slide + 1}${subject.name ? ` · ${subject.name}` : ''}`;
                  return (
                    <li key={`${subject.part}:${subject.anchor?.shape_id ?? ''}:${index}`} data-testid="glass-slides-check-subject">
                      <button type="button" disabled={busy || slide < 0} className="text-left hover:underline disabled:no-underline disabled:opacity-70"
                        onClick={() => onShow(subject.part, subject.anchor?.shape_id ?? null)}>
                        <span className={STATUS_TONE[subject.status]}>{CHECK_STATUS_LABELS[subject.status]}</span> · {where}: {subject.detail}
                      </button>
                    </li>
                  );
                })}
              </ul>}
            </li>
          );
        })}
      </ol>
    </section>
  );
}
