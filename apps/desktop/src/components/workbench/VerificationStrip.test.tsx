/** Contract tests for the always-on checks pill + panel. */
import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { VerificationStrip, type SpreadsheetCheckRow } from './VerificationStrip';

const check = (overrides: Partial<SpreadsheetCheckRow> = {}): SpreadsheetCheckRow => ({
  assertionId: 'assertion_1',
  label: 'Balance sheet balances',
  formula: '=ABS(BS!B40-BS!B75)',
  status: 'pass',
  message: 'Assertion passed',
  sheetName: 'BS',
  cellRef: 'B40',
  ...overrides,
});

const noop = () => {};

const markup = (props: Parameters<typeof VerificationStrip>[0]) =>
  renderToStaticMarkup(<VerificationStrip {...props} />);

describe('VerificationStrip', () => {
  it('states the passing count rather than showing nothing', () => {
    // Silence would be indistinguishable from "no checks ran" — the same
    // ambiguity assertion_stale exists to prevent.
    const html = markup({
      checks: [check(), check({ assertionId: 'a2' }), check({ assertionId: 'a3' })],
      onRevealCell: noop,
      onRemove: noop,
      onAdd: noop,
      onEdit: noop,
    });
    expect(html).toContain('3 checks');
  });

  it('renders nothing when no checks are declared', () => {
    // No declared checks: no pill — an empty green pill would fake
    // verification that never ran.
    const html = markup({ checks: [], onRevealCell: noop, onRemove: noop, onAdd: noop, onEdit: noop });
    expect(html).toBe('');
  });

  it('separates failed and stale from passed in the summary', () => {
    const html = markup({
      checks: [
        check(),
        check({ assertionId: 'a2', status: 'fail', label: 'Cash ties' }),
        check({ assertionId: 'a3', status: 'stale', label: 'Sources = uses' }),
      ],
      onRevealCell: noop,
      onRemove: noop,
      onAdd: noop,
      onEdit: noop,
    });
    // Compact pill shows passed/total; the full breakdown rides the title.
    expect(html).toContain('1/3 checks');
    expect(html).toContain('1 passed · 1 failed · 1 unchecked');
  });

  it('collapses to a pill: the panel with per-check rows is opt-in', () => {
    const html = markup({
      checks: [check({ label: 'Growth ties to base' })],
      onRevealCell: noop,
      onRemove: noop,
      onAdd: noop,
      onEdit: noop,
    });
    // The pill summary renders; the expanded panel (which lists labels,
    // jump anchors, remove buttons, and the add form) does not until
    // opened.
    expect(html).toContain('verification-summary');
    expect(html).not.toContain('verification-panel');
    expect(html).not.toContain('Growth ties to base');
    expect(html).not.toContain('Add check');
  });
});
