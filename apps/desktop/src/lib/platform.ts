// The macOS shell renders titleBarStyle Overlay + under-window vibrancy;
// other platforms keep native decorations. Detected via the webview UA
// inside the Tauri shell.
export const isMacShell =
  typeof navigator !== 'undefined' &&
  navigator.userAgent.includes('Mac') &&
  typeof window !== 'undefined' &&
  '__TAURI_INTERNALS__' in window;

// The Windows shell runs with decorations:false (tauri.windows.conf.json),
// so the top bar hosts our own WindowControls (minimize/maximize/close).
export const isWindowsShell =
  typeof navigator !== 'undefined' &&
  navigator.userAgent.includes('Win') &&
  typeof window !== 'undefined' &&
  '__TAURI_INTERNALS__' in window;

/** Human-readable OS label, derived from the webview UA (no tauri IPC). */
export function osLabel(): 'macOS' | 'Windows' | 'Linux' {
  const ua = typeof navigator !== 'undefined' ? navigator.userAgent : '';
  if (ua.includes('Mac')) return 'macOS';
  if (ua.includes('Win')) return 'Windows';
  return 'Linux';
}
