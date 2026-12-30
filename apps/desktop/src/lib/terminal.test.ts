import { describe, expect, it } from 'vitest';
import type { Terminal } from '@xterm/xterm';
import { altArrowSequence, createTerminal } from './terminal';

const write = (terminal: Terminal, data: string): Promise<void> =>
  new Promise((resolve) => terminal.write(data, resolve));

describe('createTerminal', () => {
  it('enables the accessible terminal buffer and live announcements', () => {
    const terminal = createTerminal();
    expect(terminal.options.screenReaderMode).toBe(true);
    terminal.dispose();
  });

  it('counts emoji as two columns each', async () => {
    const terminal = createTerminal();
    await write(terminal, '\u2705\u{1F680}');
    expect(terminal.unicode.activeVersion).toBe('11');
    expect(terminal.buffer.active.cursorX).toBe(4);
    terminal.dispose();
  });

  it('turns synchronized output (mode 2026) on and off', async () => {
    const terminal = createTerminal();
    expect(terminal.modes.synchronizedOutputMode).toBe(false);
    await write(terminal, '\x1b[?2026h');
    expect(terminal.modes.synchronizedOutputMode).toBe(true);
    await write(terminal, '\x1b[?2026l');
    expect(terminal.modes.synchronizedOutputMode).toBe(false);
    terminal.dispose();
  });
});

describe('altArrowSequence', () => {
  const key = (key: string, extra: Partial<KeyboardEvent> = {}) => ({
    type: 'keydown', key, altKey: true, ctrlKey: false, shiftKey: false, metaKey: false, ...extra,
  });

  it('keeps the word-movement bytes xterm.js 5 sent', () => {
    expect(altArrowSequence(key('ArrowLeft'), true)).toBe('\x1bb');
    expect(altArrowSequence(key('ArrowRight'), true)).toBe('\x1bf');
    expect(altArrowSequence(key('ArrowLeft'), false)).toBe('\x1b[1;5D');
    expect(altArrowSequence(key('ArrowRight'), false)).toBe('\x1b[1;5C');
  });

  it('leaves every other key to xterm.js', () => {
    expect(altArrowSequence(key('ArrowLeft', { altKey: false }), true)).toBeNull();
    expect(altArrowSequence(key('ArrowLeft', { shiftKey: true }), true)).toBeNull();
    expect(altArrowSequence(key('ArrowLeft', { type: 'keyup' }), true)).toBeNull();
    expect(altArrowSequence(key('ArrowUp'), true)).toBeNull();
  });
});
