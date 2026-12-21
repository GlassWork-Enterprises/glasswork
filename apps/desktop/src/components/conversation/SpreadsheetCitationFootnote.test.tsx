import type { ConversationCitation } from '@/lib/ipc/research';
/** Contract tests for shared spreadsheet citation footnotes. */
import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

vi.mock('@/lib/shell', () => ({ openInBrowser: vi.fn() }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn() }));
import { splitMarkdownBlocks } from '@/components/common/markdownText';
import {
  spreadsheetCitationReferencesForBlock,
  SpreadsheetCitationFootnote,
} from './SpreadsheetCitationFootnote';

function citation(
  id: string,
  sourceType: string,
  displayNumber: number,
): ConversationCitation {
  return {
    id,
    displayNumber,
    sourceTitle: `${sourceType} source`,
    metadata: { sourceType },
  };
}

describe('spreadsheet table citation footnotes', () => {
  it('moves only backed spreadsheet markers into a deduplicated table footnote', () => {
    const [block] = splitMarkdownBlocks([
      '| Metric | Total |',
      '|---|---:|',
      '| Bananas | 1,270 [2] |',
      '| Revenue | $1,270 [2] [3] |',
    ].join('\n'));
    const references = spreadsheetCitationReferencesForBlock(block, [
      citation('web-1', 'web', 1),
      citation('sheet-2', 'spreadsheet', 2),
      citation('web-3', 'web', 3),
    ]);

    expect(references).toEqual([
      expect.objectContaining({ label: '2', citation: expect.objectContaining({ id: 'sheet-2' }) }),
    ]);
  });

  it('does not create a table footnote for an unbacked marker', () => {
    const [block] = splitMarkdownBlocks('| Metric | Total |\n|---|---:|\n| Bananas | 1,270 [2] |');

    expect(spreadsheetCitationReferencesForBlock(
      block,
      [citation('sheet-1', 'spreadsheet', 1)],
    )).toEqual([]);
  });

  it('renders the source indicator directly after the table block', () => {
    const reference = {
      citation: citation('sheet-1', 'spreadsheet', 1),
      label: '1',
    };
    const markup = renderToStaticMarkup(
      <SpreadsheetCitationFootnote references={[reference]} />,
    );

    expect(markup).toContain('aria-label="Spreadsheet sources"');
    expect(markup).toContain('Spreadsheet source');
    expect(markup).toContain('>1</button>');
  });
});
