/** Contract tests for the shared run-queue strip. */
import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

import { RunQueueStrip } from './RunQueueStrip';
import type { WorkroomQueuedMessage } from '@/stores/workroomRuntimeStore';

vi.mock('@/lib/keyboard', () => ({
  queueSubmitShortcutLabel: () => '⌥⏎',
  steerSubmitShortcutLabel: () => '⌘⏎',
}));

const chip = (
  overrides: Partial<WorkroomQueuedMessage> = {}
): WorkroomQueuedMessage => ({
  id: 'chip-1',
  text: 'also check the tax line',
  mode: 'follow_up',
  ...overrides,
});

describe('RunQueueStrip', () => {
  it('renders nothing when there is neither a queue nor a chord hint', () => {
    expect(
      renderToStaticMarkup(
        <RunQueueStrip chips={[]} onSteer={vi.fn()} onSteerNow={vi.fn()} onDelete={vi.fn()} />
      )
    ).toBe('');
  });

  it('offers Steer for a queued follow-up and Send now for a waiting steer', () => {
    const followUp = renderToStaticMarkup(
      <RunQueueStrip chips={[chip()]} onSteer={vi.fn()} onSteerNow={vi.fn()} onDelete={vi.fn()} />
    );
    expect(followUp).toContain('>Queued</span>');
    expect(followUp).toContain('Deliver at the next tool-call boundary');
    expect(followUp).not.toContain('Send now');

    // A steer chip is already bound for the next tool-call boundary, so
    // promoting it again would be a no-op control; Send now interrupts the
    // model turn instead of waiting for that boundary.
    const steering = renderToStaticMarkup(
      <RunQueueStrip
        chips={[chip({ mode: 'steer' })]}
        onSteer={vi.fn()}
        onSteerNow={vi.fn()}
        onDelete={vi.fn()}
      />
    );
    expect(steering).toContain('>Steer</span>');
    expect(steering).not.toContain('Deliver at the next tool-call boundary');
    expect(steering).toContain('>Send now</span>');
    expect(steering).toContain('Remove queued message');
  });

  it('prints both submit chords while the hint is on', () => {
    const markup = renderToStaticMarkup(
      <RunQueueStrip chips={[]} onSteer={vi.fn()} onSteerNow={vi.fn()} onDelete={vi.fn()} showChords />
    );
    expect(markup).toContain('Enter steers this run');
    expect(markup).toContain('⌥⏎ queues for after');
  });

  it('names the explicit steer chord when Enter would continue a numbered list', () => {
    const markup = renderToStaticMarkup(
      <RunQueueStrip chips={[]} onSteer={vi.fn()} onSteerNow={vi.fn()} onDelete={vi.fn()} showChords enterContinuesList />
    );
    expect(markup).toContain('>⌘⏎ steers this run');
    expect(markup).not.toContain('Enter steers this run');
    expect(markup).toContain('⌥⏎ queues for after');
  });
});
