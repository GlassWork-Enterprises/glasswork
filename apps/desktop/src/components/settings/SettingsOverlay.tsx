import { useEffect } from 'react';
import { mod } from '@/lib/keyboard';
import { useNavigationStore } from '@/stores/navigationStore';
import { SettingsPanel } from './SettingsPanel';

/**
 * Settings over whatever is open: the main layout, or the first-run screen,
 * whose sign-in links its Privacy tab.
 *
 * The dialog role is load-bearing beyond a11y: the Workbench surface stays
 * mounted beneath this overlay, its window-level select-all fallback
 * (SpreadsheetGrid) leaves targets inside [role="dialog"] alone, and the
 * modal guard below owns mod+A while aria-modal is up.
 */
export function SettingsOverlay() {
  const { showSettings, settingsTab, setShowSettings } = useNavigationStore();

  // While the Settings modal is open, mod+A outside a text field is a
  // deliberate no-op. Surface handlers below the overlay stand down when a
  // modal dialog is present (SpreadsheetGrid's window-level select-all
  // fallback bails on [aria-modal="true"]), so without this guard the
  // webview's NATIVE select-all runs and highlights the entire app behind
  // the dialog. Suppression is a property of the modal, not of any one
  // surface — Settings opens over Workroom too — so it lives here with the
  // modal markup. It must be a window listener, not onKeyDown on the dialog
  // container: the common repro parks focus on document.body (the opener
  // unmounted or blurred), and body keydowns never bubble through the
  // dialog subtree. Text fields (the API-key inputs) keep the native
  // per-field select-all; range-selecting the dialog contents is
  // deliberately not attempted.
  useEffect(() => {
    if (!showSettings) return;
    const suppressSelectAll = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (!mod(event) || event.shiftKey || event.key.toLowerCase() !== 'a') return;
      const target = event.target instanceof Element ? event.target : null;
      if (target?.closest('textarea,input,[contenteditable="true"]')) return;
      event.preventDefault();
    };
    window.addEventListener('keydown', suppressSelectAll);
    return () => window.removeEventListener('keydown', suppressSelectAll);
  }, [showSettings]);

  if (!showSettings) return null;
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center"
      role="dialog"
      aria-modal="true"
      aria-label="Settings"
    >
      <div
        className="absolute inset-0 bg-solid-base/80"
        onClick={() => setShowSettings(false)}
      />
      <div className="relative z-10 h-[85vh] w-[90vw] max-w-6xl overflow-hidden rounded-lg border border-border bg-popover shadow-2xl">
        <SettingsPanel
          onClose={() => setShowSettings(false)}
          defaultTab={settingsTab ?? undefined}
          onTabChange={(tab) => setShowSettings(true, tab)}
        />
      </div>
    </div>
  );
}
