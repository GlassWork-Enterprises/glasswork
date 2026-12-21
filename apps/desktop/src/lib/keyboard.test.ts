import { describe, expect, it } from 'vitest';
import {
  isMacPlatform,
  isPasteSpecialDirectChord,
  isQueueSubmitChord,
  mod,
  mustSwallowWebviewChord,
  pasteSpecialShortcutLabel,
  queueSubmitShortcutLabel,
  steerSubmitShortcutLabel,
  type ChordEventLike,
} from './keyboard';

const chord = (overrides: Partial<ChordEventLike>): ChordEventLike => ({
  key: 'Enter',
  shiftKey: false,
  altKey: false,
  metaKey: false,
  ctrlKey: false,
  ...overrides,
});

describe('isMacPlatform', () => {
  it('detects macOS and iOS platform strings', () => {
    expect(isMacPlatform('MacIntel')).toBe(true);
    expect(isMacPlatform('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)')).toBe(true);
    expect(isMacPlatform('iPhone')).toBe(true);
    expect(isMacPlatform('iPad')).toBe(true);
  });

  it('rejects Windows and Linux platform strings', () => {
    expect(isMacPlatform('Win32')).toBe(false);
    expect(isMacPlatform('Mozilla/5.0 (Windows NT 10.0; Win64; x64)')).toBe(false);
    expect(isMacPlatform('Linux x86_64')).toBe(false);
    expect(isMacPlatform('')).toBe(false);
  });
});

describe('mod', () => {
  it('maps to metaKey on macOS', () => {
    expect(mod({ metaKey: true, ctrlKey: false }, true)).toBe(true);
    expect(mod({ metaKey: false, ctrlKey: true }, true)).toBe(false);
    expect(mod({ metaKey: false, ctrlKey: false }, true)).toBe(false);
  });

  it('maps to ctrlKey elsewhere', () => {
    expect(mod({ metaKey: false, ctrlKey: true }, false)).toBe(true);
    expect(mod({ metaKey: true, ctrlKey: false }, false)).toBe(false);
    expect(mod({ metaKey: false, ctrlKey: false }, false)).toBe(false);
  });
});

describe('mustSwallowWebviewChord', () => {
  const chord = (overrides: Partial<ChordEventLike>): ChordEventLike => ({
    key: 'r',
    metaKey: false,
    ctrlKey: true,
    shiftKey: false,
    altKey: false,
    ...overrides,
  });

  it('matches plain mod+D and mod+R on both platforms', () => {
    expect(mustSwallowWebviewChord(chord({}), false)).toBe(true);
    expect(mustSwallowWebviewChord(chord({ key: 'd' }), false)).toBe(true);
    expect(mustSwallowWebviewChord(chord({ key: 'R' }), false)).toBe(true);
    expect(mustSwallowWebviewChord(chord({ ctrlKey: false, metaKey: true }), true)).toBe(true);
  });

  it('rejects the chord without the platform command modifier', () => {
    expect(mustSwallowWebviewChord(chord({ ctrlKey: false }), false)).toBe(false);
    // Cmd held on a non-mac platform is not the command modifier.
    expect(mustSwallowWebviewChord(chord({ ctrlKey: false, metaKey: true }), false)).toBe(false);
  });

  it('rejects shift/alt variants and other keys', () => {
    expect(mustSwallowWebviewChord(chord({ shiftKey: true }), false)).toBe(false);
    expect(mustSwallowWebviewChord(chord({ altKey: true }), false)).toBe(false);
    expect(mustSwallowWebviewChord(chord({ key: 'c' }), false)).toBe(false);
  });
});

describe('Paste Special shortcuts', () => {
  const chord = (overrides: Partial<ChordEventLike>): ChordEventLike => ({
    key: 'v',
    metaKey: false,
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    ...overrides,
  });

  it('uses Control+Command+V on macOS, not Command+Option+V', () => {
    expect(isPasteSpecialDirectChord(chord({ metaKey: true, ctrlKey: true }), true)).toBe(true);
    expect(isPasteSpecialDirectChord(chord({ metaKey: true, altKey: true }), true)).toBe(false);
  });

  it('keeps Ctrl+Alt+V as a direct Windows/Linux alias', () => {
    expect(isPasteSpecialDirectChord(chord({ ctrlKey: true, altKey: true }), false)).toBe(true);
    expect(isPasteSpecialDirectChord(chord({ metaKey: true, ctrlKey: true }), false)).toBe(false);
  });

  it('exposes the platform-native label', () => {
    expect(pasteSpecialShortcutLabel(true)).toBe('Control+Command+V');
    expect(pasteSpecialShortcutLabel(false)).toBe('Alt, E, S or Ctrl+Alt+V');
  });
});

describe('isQueueSubmitChord', () => {
  it('treats macOS Option+Enter and Windows Alt+Enter as the same chord', () => {
    // The DOM reports Option (⌥) as altKey, so one predicate covers both.
    expect(isQueueSubmitChord(chord({ altKey: true }), true)).toBe(true);
    expect(isQueueSubmitChord(chord({ altKey: true }), false)).toBe(true);
  });

  it('leaves plain Enter to steer the run', () => {
    expect(isQueueSubmitChord(chord({}), true)).toBe(false);
  });

  it('ignores Shift+Enter, which inserts a newline', () => {
    expect(isQueueSubmitChord(chord({ altKey: true, shiftKey: true }), true)).toBe(false);
  });

  it('ignores the command modifier, which dialogs already bind to submit', () => {
    expect(isQueueSubmitChord(chord({ altKey: true, metaKey: true }), true)).toBe(false);
    expect(isQueueSubmitChord(chord({ altKey: true, ctrlKey: true }), false)).toBe(false);
  });

  it('ignores keys other than Enter', () => {
    expect(isQueueSubmitChord(chord({ key: 'a', altKey: true }), true)).toBe(false);
  });
});

describe('queueSubmitShortcutLabel', () => {
  it('prints the Option glyph on macOS and Alt elsewhere', () => {
    expect(queueSubmitShortcutLabel(true)).toBe('⌥⏎');
    expect(queueSubmitShortcutLabel(false)).toBe('Alt+Enter');
  });
});

describe('steerSubmitShortcutLabel', () => {
  it('prints the Command glyph on macOS and Ctrl elsewhere', () => {
    expect(steerSubmitShortcutLabel(true)).toBe('⌘⏎');
    expect(steerSubmitShortcutLabel(false)).toBe('Ctrl+Enter');
  });
});
