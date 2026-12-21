import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

/**
 * TAURI EVENT INTERNALS LOCK — the Playwright Tauri mock re-implements the
 * listener-removal hook that @tauri-apps/api calls on `unlisten`. The
 * dependency range is `^2.0.0`, so a minor release may rename or reshape
 * that hook; both sides are read from their owners here so the mock breaks
 * loudly in unit tests instead of silently double-delivering events in e2e.
 */
describe('e2e Tauri mock', () => {
  const read = (relative: string) => readFileSync(new URL(relative, import.meta.url), 'utf8');

  it('implements the listener-removal hook the installed @tauri-apps/api calls', () => {
    const library = read('../../node_modules/@tauri-apps/api/event.js');
    const mock = read('../../e2e/support/tauri-mock.ts');

    // The library passes (event name, listener id); the mock takes the same.
    const call = library.match(/window\.__TAURI_EVENT_PLUGIN_INTERNALS__\.(\w+)\(event, eventId\)/);
    expect(call, 'the installed event module no longer calls the plugin-internals hook').not.toBeNull();
    const hook = call![1];
    expect(mock).toMatch(
      new RegExp(`__TAURI_EVENT_PLUGIN_INTERNALS__ = \\{\\s*${hook}: \\(event: string, eventId: number\\)`),
    );
  });
});
