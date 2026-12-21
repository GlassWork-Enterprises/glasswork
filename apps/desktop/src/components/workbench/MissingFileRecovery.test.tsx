import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { EarlierVersionRecovery } from '@/hooks/useEarlierVersionRecovery';
import { MissingFileRecovery } from './MissingFileRecovery';

function markup(recovery: EarlierVersionRecovery) {
  return renderToStaticMarkup(
    <MissingFileRecovery
      path="/tmp/deck/board_v02.pptx"
      recovery={recovery}
      onRetry={() => undefined}
      testIdPrefix="glass-slides"
    />,
  );
}

describe('MissingFileRecovery', () => {
  it('names the missing file and offers only a version the host confirmed', () => {
    const offer = markup({
      status: 'offer',
      version: { label: 'v1', path: '/tmp/deck/board.pptx', open: () => undefined },
    });
    expect(offer).toContain('board_v02.pptx is missing');
    expect(offer).toContain('data-testid="glass-slides-open-earlier-version"');
    expect(offer).toContain('Open v1 · board.pptx');
    expect(offer).toContain('Retry');

    for (const status of ['searching', 'none', 'failed'] as const) {
      expect(markup({ status })).not.toContain('open-earlier-version');
    }
  });

  // A failed check and an empty one are different answers.
  it('never shows a failed check as "no other version"', () => {
    expect(markup({ status: 'none' })).toContain('No other version of this document is on disk either.');
    expect(markup({ status: 'failed' })).toContain('could not check');
    expect(markup({ status: 'failed' })).not.toContain('No other version');
  });
});
