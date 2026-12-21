import type { DocxEditReceipt } from '@glasswork/glassdocx/types';
import { showWarning, type ToastDurationOption } from '@/lib/toast';

/**
 * Say what a save did beyond the edit — a signature it broke, a link it
 * removed — from its receipt's step warnings. Ribbon edits and typing both
 * call this, so neither path can go quiet on its own.
 *
 * Each warning shows once per `shown` set: a ribbon edit passes none, so
 * only its own repeats fold together; a typing session passes one set for
 * its whole life, so a save every two seconds does not repeat itself.
 */
export function showReceiptWarnings(
  receipt: Pick<DocxEditReceipt, 'steps'>,
  shown = new Set<string>(),
  /** The id and lifetime of the toast, asked for only when there is one. */
  toastOptions?: () => { id: string } & ToastDurationOption,
): void {
  const fresh: string[] = [];
  for (const warning of receipt.steps.flatMap((step) => step.warnings)) {
    if (shown.has(warning)) continue;
    shown.add(warning);
    fresh.push(warning);
  }
  if (fresh.length) showWarning('Saved with document changes', fresh.join(' · '), toastOptions?.());
}
