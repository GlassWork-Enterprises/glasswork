/**
 * Platform-aware keyboard helpers. Components must never test `event.ctrlKey`
 * or `event.metaKey` directly for command shortcuts — use `mod(event)` so
 * macOS gets Cmd and everything else gets Ctrl.
 */

/** Minimal shape shared by DOM and React keyboard/mouse events. */
export interface ModifierEventLike {
  metaKey: boolean;
  ctrlKey: boolean;
}

/**
 * Detect macOS (including iPadOS reporting as Mac). `platformString` is
 * injectable for tests; callers use the zero-argument form.
 */
export function isMacPlatform(platformString?: string): boolean {
  const value =
    platformString ??
    (typeof navigator === 'undefined' ? '' : `${navigator.platform ?? ''} ${navigator.userAgent ?? ''}`);
  return /Mac|iPhone|iPad|iPod/i.test(value);
}

export const isMac = isMacPlatform();

/**
 * True when the platform command modifier is held: metaKey (Cmd) on macOS,
 * ctrlKey elsewhere. `mac` is injectable for tests.
 */
export function mod(event: ModifierEventLike, mac: boolean = isMac): boolean {
  return mac ? event.metaKey : event.ctrlKey;
}

/** Keydown shape shared by DOM and React keyboard events. */
export interface ChordEventLike extends ModifierEventLike {
  key: string;
  shiftKey: boolean;
  altKey: boolean;
}

/**
 * Direct Paste Special chord. macOS follows Excel's Control+Command+V;
 * Windows/Linux keep Ctrl+Alt+V as a convenient direct alias alongside
 * Excel's legacy Alt+E, S sequence, which is completed by the grid.
 */
export function isPasteSpecialDirectChord(
  event: ChordEventLike,
  mac: boolean = isMac
): boolean {
  if (event.key.toLowerCase() !== 'v' || event.shiftKey) return false;
  return mac
    ? event.metaKey && event.ctrlKey && !event.altKey
    : event.ctrlKey && event.altKey && !event.metaKey;
}

/** User-facing Paste Special shortcut for the current platform. */
export function pasteSpecialShortcutLabel(mac: boolean = isMac): string {
  return mac ? 'Control+Command+V' : 'Alt, E, S or Ctrl+Alt+V';
}

/**
 * Alternate composer submit: queue the draft for after the run instead of
 * steering the run that is already in flight.
 *
 * macOS has no key printed "Alt" — the physical key is Option (⌥) — but it is
 * the same modifier, and the DOM reports it as `altKey` on every platform.
 * One chord therefore covers Mac, Windows and Linux; only the printed label
 * changes. Cmd/Ctrl+Enter is deliberately excluded: dialogs elsewhere in the
 * app already bind that to plain submit.
 */
export function isQueueSubmitChord(event: ChordEventLike, mac: boolean = isMac): boolean {
  if (event.key !== 'Enter' || event.shiftKey) return false;
  return event.altKey && !mod(event, mac);
}

/** User-facing label for the queue-instead-of-steer chord. */
export function queueSubmitShortcutLabel(mac: boolean = isMac): string {
  return mac ? '⌥⏎' : 'Alt+Enter';
}

/**
 * User-facing label for the explicit steer chord. The composer submits
 * Cmd/Ctrl+Enter without continuing a numbered list, so this is the chord
 * to print when plain Enter would add the next list item instead.
 */
export function steerSubmitShortcutLabel(mac: boolean = isMac): string {
  return mac ? '⌘⏎' : 'Ctrl+Enter';
}

/**
 * True for plain mod+D / mod+R (no shift/alt) — Excel's fill chords, which
 * the embedded webview natively binds to bookmark and PAGE RELOAD. Every
 * handler on the Workbench surface that sees these keydowns must
 * preventDefault them: reloading the app while a model is open is never
 * desirable. In particular, any element that stops keydown propagation
 * (the code panel, grid popovers) starves the ArtifactModeHost root
 * forwarder — the grid's own swallow never sees the chord — and therefore
 * must swallow it itself. `mac` is injectable for tests.
 */
export function mustSwallowWebviewChord(event: ChordEventLike, mac: boolean = isMac): boolean {
  if (!mod(event, mac) || event.shiftKey || event.altKey) return false;
  const key = event.key.toLowerCase();
  return key === 'd' || key === 'r';
}
