import { describe, expect, it } from 'vitest';
import { exactDocxTextRange } from './docxTextSelection';

describe('exactDocxTextRange', () => {
  it('uses positional selection and Unicode scalars, including emoji and combining marks', () => {
    const text = 'A🦀 café café A🦀';
    expect(exactDocxTextRange(text, text, 'A🦀 café café ', 'A🦀')).toEqual({ start: 14, end: 16, expectedText: 'A🦀' });
  });
  it('preserves whitespace and exact repeated substring positions', () => {
    const text = 'same  same';
    expect(exactDocxTextRange(text, text, 'same  ', 'same')).toEqual({ start: 6, end: 10, expectedText: 'same' });
    expect(exactDocxTextRange(text, text, 'same', '  ')).toEqual({ start: 4, end: 6, expectedText: '  ' });
  });
  it('refuses normalization, omitted renderer content and surrogate half-boundaries', () => {
    expect(exactDocxTextRange('a\tb', 'a b', '', 'a')).toBeNull();
    expect(exactDocxTextRange('text hidden', 'text', '', 'text')).toBeNull();
    expect(exactDocxTextRange('A🦀B', 'A🦀B', 'A\uD83E', '\uDD80')).toBeNull();
    expect(exactDocxTextRange('A🦀B', 'A🦀B', 'A', '\uD83E')).toBeNull();
  });
});
