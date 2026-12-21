// The desktop webview's native context menu offers Reload / Inspect Element —
// developer chrome the user must never see. Workspace roots suppress it with
// this handler. Custom in-app menus keep working: they open from their own
// onContextMenu handlers before the event bubbles up here.

import type { MouseEvent } from 'react';

export function suppressNativeContextMenu(event: MouseEvent<HTMLElement>): void {
  // Editable text fields keep the native menu — spellcheck suggestions and
  // clipboard paste there are genuinely useful and expose no dev chrome
  // beyond what the field itself offers.
  const target = event.target;
  if (target instanceof Element && target.closest('input, textarea, [contenteditable="true"]')) {
    return;
  }
  event.preventDefault();
}
