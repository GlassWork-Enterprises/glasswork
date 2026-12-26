import { readFileSync } from 'node:fs';
import path from 'node:path';
import { expect, it } from 'vitest';
import type { IBuffer, Terminal } from '@xterm/xterm';
import { createTerminal } from './terminal';

// Written by src-tauri/src/pty/history.rs, one character per byte: a stream,
// and the snapshots Rust sends a view that attaches part-way through it.
const fixture = JSON.parse(
  readFileSync(path.resolve(__dirname, '../../src-tauri/fixtures/terminal/snapshots.json'), 'utf8'),
) as {
  cols: number;
  rows: number;
  scrollback: number;
  stream: string;
  snapshots: Array<{ at: number; bytes: string }>;
};

const bytes = (text: string) => Uint8Array.from(text, (character) => character.charCodeAt(0));

async function show(...parts: string[]): Promise<Terminal> {
  const terminal = createTerminal({ scrollback: fixture.scrollback });
  terminal.resize(fixture.cols, fixture.rows);
  for (const part of parts) {
    await new Promise<void>((resolve) => terminal.write(bytes(part), resolve));
  }
  return terminal;
}

function rows(buffer: IBuffer): string[] {
  return Array.from({ length: buffer.length }, (_, y) => {
    const line = buffer.getLine(y)!;
    return Array.from({ length: line.length }, (_, x) => {
      const cell = line.getCell(x)!;
      const look = [
        cell.getFgColorMode(), cell.getFgColor(), cell.getBgColorMode(), cell.getBgColor(),
        cell.isBold(), cell.isInverse(), cell.isUnderline(),
      ];
      return `${cell.getChars() || ' '}${cell.getWidth()}${look.map(Number).join()}`;
    }).join(' ');
  });
}

/** What the terminal holds, read and then disposed. */
function contents(terminal: Terminal) {
  const { active, normal } = terminal.buffer;
  const state = {
    screen: active.type,
    cursor: [active.cursorX, active.cursorY],
    modes: { ...terminal.modes },
    normal: rows(normal),
    active: rows(active),
  };
  terminal.dispose();
  return state;
}

it('xterm.js shows a snapshot as if it had read every byte', async () => {
  const end = contents(await show(fixture.stream));
  expect(fixture.snapshots.length).toBeGreaterThan(50);
  for (const { at, bytes: snapshot } of fixture.snapshots) {
    const seen = contents(await show(fixture.stream.slice(0, at)));
    expect(contents(await show(snapshot)), `attached at byte ${at}`).toEqual(seen);
    const later = contents(await show(snapshot, fixture.stream.slice(at)));
    expect(later, `attached at byte ${at}, then the rest`).toEqual(end);
  }
});
