import { beforeEach, describe, expect, it, vi } from 'vitest';

const { showWarning } = vi.hoisted(() => ({ showWarning: vi.fn() }));
vi.mock('@/lib/toast', () => ({ showWarning }));

import { showReceiptWarnings } from '@/lib/docxReceiptWarnings';

const SIGNED = 'This document is digitally signed, and editing breaks the signature.';
const receipt = (...steps: string[][]) => ({ steps: steps.map((warnings) => ({ warnings })) }) as Parameters<typeof showReceiptWarnings>[0];

describe('showReceiptWarnings', () => {
  beforeEach(() => showWarning.mockClear());

  it('shows every step warning once, in order, and nothing for a clean receipt', () => {
    showReceiptWarnings(receipt([SIGNED, 'A link was removed.'], ['A link was removed.']));
    expect(showWarning).toHaveBeenCalledTimes(1);
    expect(showWarning).toHaveBeenCalledWith('Saved with document changes', `${SIGNED} · A link was removed.`, undefined);

    showWarning.mockClear();
    showReceiptWarnings(receipt([], []));
    expect(showWarning).not.toHaveBeenCalled();
  });

  it('says a warning once across the saves that share a set, and still says a new one', () => {
    const shown = new Set<string>();
    showReceiptWarnings(receipt([SIGNED]), shown);
    showReceiptWarnings(receipt([SIGNED]), shown);
    expect(showWarning).toHaveBeenCalledTimes(1);
    expect(showWarning).toHaveBeenCalledWith('Saved with document changes', SIGNED, undefined);

    showReceiptWarnings(receipt([SIGNED, 'A footnote reference now follows the new text.']), shown);
    expect(showWarning).toHaveBeenLastCalledWith('Saved with document changes', 'A footnote reference now follows the new text.', undefined);
    expect(showWarning).toHaveBeenCalledTimes(2);
  });

  it('asks for the toast\'s id and lifetime only when it says something, and passes them on', () => {
    const held = vi.fn(() => ({ id: 'typing-notice-1', duration: Infinity }));
    const shown = new Set<string>();
    showReceiptWarnings(receipt([]), shown, held);
    expect(held).not.toHaveBeenCalled();
    showReceiptWarnings(receipt([SIGNED]), shown, held);
    showReceiptWarnings(receipt([SIGNED]), shown, held);
    expect(held).toHaveBeenCalledTimes(1);
    expect(showWarning).toHaveBeenCalledWith('Saved with document changes', SIGNED, { id: 'typing-notice-1', duration: Infinity });
  });
});
