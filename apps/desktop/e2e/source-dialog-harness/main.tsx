import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import { AddGrSourceDialog } from 'virtual:source-dialog-fixture';
import { fixtures, importFiles, record } from './services';
import '../../src/design/globals.css';
export type RenderOptions = { open?: boolean; projectId?: string | null; withImportFiles?: boolean; initialMode?: 'url' | 'file' };
const root = createRoot(document.getElementById('fixture-root')!);
let options: Required<RenderOptions> = { open: true, projectId: 'synthetic-project', withImportFiles: true, initialMode: 'url' };
async function render(next: RenderOptions = {}) {
  options = { ...options, ...next };
  flushSync(() => root.render(<AddGrSourceDialog open={options.open} projectId={options.projectId} initialMode={options.initialMode}
    onOpenChange={(open: boolean) => record('close', [open])} onImportFiles={options.withImportFiles ? importFiles : undefined} />));
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
}
window.sourceDialogHarness = {
  ...fixtures, render,
  async flush() { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); },
  unmount() { flushSync(() => root.render(null)); },
};
await render();
