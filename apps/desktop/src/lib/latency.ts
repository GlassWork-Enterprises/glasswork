/**
 * Interaction timings for the four Workbench surfaces: how long the user
 * waited between starting something and seeing its result.
 *
 * Each is a User Timing measure named `glasswork:<surface>:<interaction>`,
 * so the browser's own performance tools show them and the e2e latency
 * probe (`e2e-latency/`) reads them. Its duration runs from the start the
 * caller names to the first frame painted after the result reached the DOM;
 * its `detail` holds the stages inside, in milliseconds (a command's round
 * trip, a renderer's own time). Nothing is sent or stored: no IPC, no
 * network, no disk.
 */
export type LatencySurface = 'sheet' | 'docx' | 'pdf' | 'slides';
/** `open`: asked to show a document, to its first content. `edit`: an edit
 *  committed, to its result. */
export type LatencyInteraction = 'open' | 'edit';

/** An interaction that has started and not yet shown its result. */
export interface PendingLatency {
  interaction: LatencyInteraction;
  /** `performance.now()` when the user's wait began. */
  started: number;
  stages: Record<string, number>;
}

export function latencyMeasureName(surface: LatencySurface, interaction: LatencyInteraction): string {
  return `glasswork:${surface}:${interaction}`;
}

/** The browser keeps every measure until it is cleared. At most this many of
 *  each name stay readable through `performance.getEntriesByName`. */
const KEPT_PER_NAME = 50;
const kept = new Map<string, number>();

/**
 * Record `surface`'s `interaction`, begun at `pending.started`, as ending at
 * the next painted frame. Call it once the result is in the DOM. In a hidden
 * window no frame is painted and nothing is recorded.
 */
export function recordToPaint(surface: LatencySurface, pending: PendingLatency): void {
  if (typeof requestAnimationFrame !== 'function') return;
  const name = latencyMeasureName(surface, pending.interaction);
  requestAnimationFrame(() => {
    // A task queued from a frame callback runs once that frame is painted.
    const painted = new MessageChannel();
    painted.port1.onmessage = () => {
      painted.port1.close();
      const count = kept.get(name) ?? 0;
      if (count >= KEPT_PER_NAME) performance.clearMeasures(name);
      kept.set(name, count >= KEPT_PER_NAME ? 1 : count + 1);
      try {
        performance.measure(name, {
          start: pending.started,
          end: performance.now(),
          detail: pending.stages,
        });
      } catch {
        // An engine that cannot take the measure throws, and the app files
        // a crash report for every uncaught error (`crashReports.ts`). A
        // timing must never cost one.
      }
    };
    painted.port2.postMessage(null);
  });
}
