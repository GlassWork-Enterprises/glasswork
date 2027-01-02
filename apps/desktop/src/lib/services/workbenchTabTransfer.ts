import { emitTo } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { WorkbenchView } from '@/components/workbench/windowMove';

// The host owns the document. Only the in-memory view and draft cross
// webviews, never a second copy of the workbook or a persisted draft.
export interface WindowView {
  id: string;
  draft: string;
  view?: WorkbenchView;
}

export interface TabTransfer {
  source: string;
  destination: string;
  tab: WindowView;
  tabIndex?: number;
  expires: number;
}

interface Request extends TabTransfer {
  reply: string;
}

// Tauri's emitTo resolves even when there is no listener. Keep the source
// open until the receiving editor has loaded the session and accepted it.
export async function sendTabTransfer(label: string, transfer: TabTransfer) {
  const reply = 'workbench:transfer-' + crypto.randomUUID();
  let finish!: (error: string | null) => void;
  const answer = new Promise<string | null>((resolve) => { finish = resolve; });
  const unlisten = await getCurrentWindow().listen<string | null>(reply, ({ payload }) => finish(payload));
  const timer = window.setTimeout(() => finish('The destination window did not respond.'),
    transfer.expires - Date.now() + 1000);
  try {
    await emitTo(label, 'workbench:transfer', { ...transfer, reply });
    const error = await answer;
    if (error) throw new Error(error);
  } finally {
    window.clearTimeout(timer);
    unlisten();
  }
}

export function listenForTabTransfers(accept: (transfer: TabTransfer) => Promise<void>) {
  return getCurrentWindow().listen<Request>('workbench:transfer', ({ payload }) => {
    const { reply, source } = payload;
    if (!reply.startsWith('workbench:transfer-')) return;
    void accept(payload).then(
      () => emitTo(source, reply, null),
      (error) => emitTo(source, reply, error instanceof Error ? error.message : String(error))
    ).catch(console.warn);
  });
}
