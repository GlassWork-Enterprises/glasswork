import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { latencyMeasureName, recordToPaint } from './latency';

describe('recordToPaint', () => {
  beforeEach(() => {
    // A frame at once: the measure is then taken in the task the frame queues.
    vi.stubGlobal('requestAnimationFrame', (frame: FrameRequestCallback) => {
      frame(performance.now());
      return 0;
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    performance.clearMeasures();
  });

  it('measures from the named start to the task after the next frame, with its stages', async () => {
    const started = performance.now() - 40;
    recordToPaint('docx', { interaction: 'edit', started, stages: { applyMs: 12, renderMs: 20 } });

    const name = latencyMeasureName('docx', 'edit');
    expect(name).toBe('glasswork:docx:edit');
    // Nothing is recorded before the frame's own task: that frame is not painted yet.
    expect(performance.getEntriesByName(name)).toHaveLength(0);
    await vi.waitFor(() => expect(performance.getEntriesByName(name)).toHaveLength(1));
    const [measure] = performance.getEntriesByName(name) as PerformanceMeasure[];
    expect(measure.startTime).toBeCloseTo(started, 3);
    expect(measure.duration).toBeGreaterThanOrEqual(40);
    expect(measure.detail).toEqual({ applyMs: 12, renderMs: 20 });
  });

  it('keeps a bounded number of measures of one name in the browser', async () => {
    const measure = vi.spyOn(performance, 'measure');
    for (let index = 0; index < 120; index += 1) {
      recordToPaint('sheet', { interaction: 'edit', started: performance.now(), stages: {} });
    }
    await vi.waitFor(() => expect(measure).toHaveBeenCalledTimes(120));
    const kept = performance.getEntriesByName(latencyMeasureName('sheet', 'edit')).length;
    expect(kept).toBeGreaterThan(0);
    expect(kept).toBeLessThanOrEqual(50);
  });

  it('raises nothing when the engine refuses the measure', async () => {
    const uncaught = vi.fn();
    process.once('uncaughtException', uncaught);
    const measure = vi.spyOn(performance, 'measure').mockImplementation(() => {
      throw new SyntaxError('no such mark');
    });
    recordToPaint('slides', { interaction: 'open', started: performance.now(), stages: {} });
    await vi.waitFor(() => expect(measure).toHaveBeenCalledOnce());
    // An error thrown in the port's task surfaces a task later.
    await new Promise((resolve) => setTimeout(resolve, 20));
    process.off('uncaughtException', uncaught);
    expect(uncaught).not.toHaveBeenCalled();
  });

  it('records nothing where no frame can be painted', () => {
    vi.stubGlobal('requestAnimationFrame', undefined);
    const measure = vi.spyOn(performance, 'measure');
    recordToPaint('pdf', { interaction: 'open', started: performance.now(), stages: {} });
    // It returns before it schedules anything.
    expect(measure).not.toHaveBeenCalled();
    expect(performance.getEntriesByName(latencyMeasureName('pdf', 'open'))).toHaveLength(0);
  });
});
