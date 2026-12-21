import { writeFileSync } from 'node:fs';
import type { Page, TestInfo } from '@playwright/test';

/**
 * A meter inside the page. Between `probeStart` and `probeReport` it records:
 *
 * - for every real input event, its *dispatch* (a capture listener on
 *   `window` to a bubble listener on `window`, which brackets the event's
 *   handlers and React's synchronous commit) and its *work* (to the next
 *   macrotask, which adds the microtasks the event queued);
 * - every frame gap, from a `requestAnimationFrame` loop;
 * - long tasks, where the engine reports them (Chromium);
 * - the app's own `glasswork:*` measures (`src/lib/latency.ts`).
 *
 * *Blocked* time is the main thread's block: the sum of frame gaps over
 * 50 ms. *Dropped* time is what a gate compares: for each gap of two frames
 * or more, the part beyond one frame. It moves smoothly where blocked time
 * jumps from zero at 50 ms.
 *
 * WebKit rounds `performance.now()` to 1 ms; read medians over many samples.
 *
 * A short burst of work after an idle gap, which is what a key press is,
 * runs up to twice as slowly on a quiet machine as on a busy one, where the
 * cores are already at full speed. `calibrationMs` times a fixed loop as the
 * window opens, so two reports can be told apart by machine state, and a
 * gate measures its two sides in alternating rounds.
 */
export interface Spread {
  n: number;
  p50: number;
  p95: number;
  max: number;
  /** The mean of the middle 80% of the samples. Unlike a median it resolves
   *  under a millisecond where the clock ticks in whole ones, and unlike a
   *  mean one stray pause does not move it. A gate compares these. */
  mid: number;
}

export interface ProbeReport {
  /** The median gap of the frames sampled before the window: one frame. */
  frameMs: number;
  /** A fixed loop of arithmetic, timed as the window opened. */
  calibrationMs: number;
  events: Record<string, { dispatch: Spread | null; work: Spread }>;
  frames: Spread | null;
  framesOver33: number;
  framesOver50: number;
  worstFrameGapMs: number;
  blockedMs: number;
  droppedMs: number;
  longTasks: Spread | null;
  /** The app's measures since the window opened, or since the page loaded
   *  when none was, newest last. */
  measures: Array<{ name: string; duration: number; stages: Record<string, number> }>;
}

interface PageProbe {
  start(): Promise<void>;
  stop(): void;
  report(): ProbeReport;
  measured(name: string): number;
  quietFor(): number;
}

type ProbeWindow = Window & { __latencyProbe: PageProbe };

/** Input events the meter brackets. */
const METERED = ['keydown', 'mousedown', 'mouseup', 'click', 'dblclick', 'input', 'beforeinput', 'wheel', 'scroll'];

export async function installLatencyProbe(page: Page): Promise<void> {
  // A test's second page shares the first one's storage, from which the app
  // would restore the surface it left: start each page as a first launch.
  await page.addInitScript(() => {
    if (sessionStorage.getItem('latency-probe')) return;
    localStorage.clear();
    sessionStorage.setItem('latency-probe', 'started');
  });
  await page.addInitScript((metered) => {
    type Sample = { type: string; at: number; dispatchMs: number | null; workMs: number };
    const state = {
      recording: false,
      frameMs: 0,
      calibrationMs: 0,
      // Read back by the loop that makes it, so no engine can drop the loop.
      calibrationSum: 0,
      events: [] as Sample[],
      open: new Map<Event, Sample>(),
      gaps: [] as number[],
      longTasks: [] as number[],
      measures: [] as Array<{ name: string; duration: number; stages: Record<string, number> }>,
      lastLongGapAt: 0,
    };
    const spread = (values: number[]) => {
      if (values.length === 0) return null;
      const sorted = [...values].sort((a, b) => a - b);
      const at = (quantile: number) => sorted[Math.min(sorted.length - 1, Math.floor(quantile * sorted.length))];
      const trim = Math.floor(sorted.length / 10);
      const middle = sorted.slice(trim, sorted.length - trim);
      return {
        n: sorted.length,
        p50: at(0.5),
        p95: at(0.95),
        max: sorted[sorted.length - 1],
        mid: middle.reduce((total, value) => total + value, 0) / middle.length,
      };
    };
    const probe: PageProbe = {
      async start() {
        // One frame, measured now: 60 Hz and 120 Hz pages differ.
        const idle: number[] = [];
        let previous = await new Promise<number>((resolve) => requestAnimationFrame(resolve));
        for (let index = 0; index < 20; index += 1) {
          const now = await new Promise<number>((resolve) => requestAnimationFrame(resolve));
          idle.push(now - previous);
          previous = now;
        }
        state.frameMs = spread(idle)!.p50;
        const calibrationStarted = performance.now();
        for (let index = 0; index < 1_000_000; index += 1) state.calibrationSum = (state.calibrationSum + index * index) % 1_000_003;
        state.calibrationMs = performance.now() - calibrationStarted;
        state.events = [];
        state.gaps = [];
        state.longTasks = [];
        state.measures = [];
        state.lastLongGapAt = performance.now();
        state.recording = true;
      },
      stop() {
        state.recording = false;
      },
      report() {
        const events: ProbeReport['events'] = {};
        for (const type of new Set(state.events.map((event) => event.type))) {
          const of = state.events.filter((event) => event.type === type);
          events[type] = {
            dispatch: spread(of.flatMap((event) => (event.dispatchMs === null ? [] : [event.dispatchMs]))),
            work: spread(of.map((event) => event.workMs))!,
          };
        }
        const sum = (values: number[]) => values.reduce((total, value) => total + value, 0);
        return {
          frameMs: state.frameMs,
          calibrationMs: state.calibrationMs,
          events,
          frames: spread(state.gaps),
          framesOver33: state.gaps.filter((gap) => gap > 33.4).length,
          framesOver50: state.gaps.filter((gap) => gap > 50).length,
          worstFrameGapMs: state.gaps.length ? Math.max(...state.gaps) : 0,
          blockedMs: sum(state.gaps.filter((gap) => gap > 50)),
          droppedMs: sum(state.gaps.filter((gap) => gap >= 2 * state.frameMs).map((gap) => gap - state.frameMs)),
          longTasks: spread(state.longTasks),
          measures: state.measures,
        };
      },
      measured: (name) => state.measures.filter((measure) => measure.name === name).length,
      quietFor: () => performance.now() - state.lastLongGapAt,
    };
    (window as unknown as ProbeWindow).__latencyProbe = probe;

    const open = (event: Event) => {
      if (!state.recording) return;
      const sample: Sample = { type: event.type, at: performance.now(), dispatchMs: null, workMs: 0 };
      state.events.push(sample);
      state.open.set(event, sample);
      setTimeout(() => { sample.workMs = performance.now() - sample.at; }, 0);
    };
    // The window's bubble listener runs last, after React's root listener
    // has rendered and committed a discrete event's update.
    const close = (event: Event) => {
      const sample = state.open.get(event);
      if (!sample) return;
      sample.dispatchMs = performance.now() - sample.at;
      state.open.delete(event);
    };
    for (const type of metered) {
      window.addEventListener(type, open, { capture: true, passive: true });
      window.addEventListener(type, close, { capture: false, passive: true });
    }

    let lastFrame = performance.now();
    const frame = (now: number) => {
      const gap = now - lastFrame;
      if (state.recording) state.gaps.push(gap);
      if (state.frameMs && gap >= 2 * state.frameMs) state.lastLongGapAt = now;
      lastFrame = now;
      requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);

    // Kept whether or not a window is open: a surface can finish opening
    // before a test is able to open one.
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries() as PerformanceMeasure[]) {
        if (!entry.name.startsWith('glasswork:')) continue;
        state.measures.push({
          name: entry.name,
          duration: entry.duration,
          stages: (entry.detail ?? {}) as Record<string, number>,
        });
      }
    }).observe({ type: 'measure' });
    try {
      new PerformanceObserver((list) => {
        if (!state.recording) return;
        for (const entry of list.getEntries()) state.longTasks.push(entry.duration);
      }).observe({ type: 'longtask' });
    } catch {
      // WebKit reports no long tasks; frame gaps stand in for them.
    }
  }, METERED);
}

/** Open a measurement window: sample one frame's length, then record. */
export async function probeStart(page: Page): Promise<void> {
  await page.evaluate(() => (window as unknown as ProbeWindow).__latencyProbe.start());
}

/** Wait for the app's own measure `name` to be recorded. */
export async function probeMeasure(page: Page, name: string, timeout: number): Promise<void> {
  await page.waitForFunction(
    (measure) => (window as unknown as ProbeWindow).__latencyProbe.measured(measure) > 0,
    name,
    { timeout },
  );
}

/** Wait until no frame has run long for `quietMs`: the work an interaction
 *  set off, deferred passes included, is over. */
export async function probeQuiet(page: Page, quietMs: number, timeout: number): Promise<void> {
  await page.waitForFunction(
    (quiet) => (window as unknown as ProbeWindow).__latencyProbe.quietFor() >= quiet,
    quietMs,
    { timeout },
  );
}

/** Close the window and read it. */
export async function probeReport(page: Page): Promise<ProbeReport> {
  // A last event's "work" timer and a last frame land first.
  await page.waitForTimeout(100);
  return page.evaluate(() => {
    const probe = (window as unknown as ProbeWindow).__latencyProbe;
    probe.stop();
    return probe.report();
  });
}

/** `12.3`, or from 100 up `1,234`, for a table cell. */
export function ms(value: number | null | undefined): string {
  if (value === null || value === undefined) return 'n/a';
  return value >= 100 ? Math.round(value).toLocaleString('en-US') : value.toFixed(1);
}

/** Keep a run's raw samples beside Playwright's other output. */
export function keep(testInfo: TestInfo, result: unknown): void {
  writeFileSync(testInfo.outputPath('latency.json'), JSON.stringify(result, null, 2));
}
