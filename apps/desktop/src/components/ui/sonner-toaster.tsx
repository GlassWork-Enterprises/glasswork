import { Toaster as SonnerToaster } from 'sonner';
import type { CSSProperties, ReactElement } from 'react';
import { glass, ink, surface } from '@glasswork/design-system/tokens';

/** Sonner paints a plain toast from these variables, and its own theme
 *  rules outrank the classNames below. Without `theme="dark"` and these
 *  Midnight Glass values, every plain toast is a white card. */
const MIDNIGHT_TOAST_COLORS = {
  '--normal-bg': surface.popover,
  '--normal-border': glass.border,
  '--normal-text': ink.primary,
} as CSSProperties;

export function Toaster(): ReactElement {
  return (
    <SonnerToaster
      position="bottom-right"
      theme="dark"
      style={MIDNIGHT_TOAST_COLORS}
      toastOptions={{
        classNames: {
          toast:
            'bg-slate-900 border-slate-800 text-slate-100 shadow-lg rounded-lg',
          title: 'text-slate-100 font-medium',
          description: 'text-slate-400 text-sm',
          actionButton: 'bg-blue-600 text-white',
          cancelButton: 'bg-slate-800 text-slate-300',
          closeButton: 'bg-slate-800 text-slate-400 hover:text-slate-200',
          error: 'border-red-500/50 bg-red-950',
          success: 'border-green-500/50 bg-green-950',
          warning: 'border-amber-500/50 bg-amber-950',
          info: 'border-blue-500/50 bg-blue-950',
        },
        duration: 4000,
      }}
      closeButton
      richColors
    />
  );
}
