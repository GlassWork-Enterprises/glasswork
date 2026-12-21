import { describe, expect, it } from 'vitest';
import { continueComposerNumberedList } from './composerNumberedList';

const atEnd = (value: string) => continueComposerNumberedList(value, value.length, value.length);

describe('numbered list composing', () => {
  it('continues numbering and exits on the empty next item', () => {
    const first = atEnd('1. Update the flyer');
    expect(first).toEqual({ value: '1. Update the flyer\n2. ', caret: 23 });
    expect(atEnd(first!.value)).toEqual({ value: '1. Update the flyer\n', caret: 20 });
    expect(atEnd('1. ')).toEqual({ value: '', caret: 0 });
  });

  it('keeps indentation and parenthesized markers, including multi-digit numbers', () => {
    expect(atEnd('  9) First')).toEqual({ value: '  9) First\n  10) ', caret: 17 });
  });

  it('splits at the caret and replaces selected text without losing the suffix', () => {
    expect(continueComposerNumberedList('1. first second', 8, 9)).toEqual({
      value: '1. first\n2. second', caret: 12,
    });
  });

  it('leaves prose, incomplete markers, and fenced code alone', () => {
    for (const text of ['plain text', '1.', 'Version 1. text', '```text\n1. literal', '~~~\n1. literal']) {
      expect(atEnd(text)).toBeNull();
    }
    expect(continueComposerNumberedList('1. first', 1, 1)).toBeNull();
    expect(atEnd('```\n1. literal\n```\n1. next')?.value).toBe('```\n1. literal\n```\n1. next\n2. ');
  });
});
