import type { fixtures } from './services';
import type { RenderOptions } from './main';
declare global {
 interface Window {
  fixtureEnterPrevented?: boolean;
  sourceDialogHarness: typeof fixtures & { render: (options?: RenderOptions) => Promise<void>; unmount: () => void; flush: () => Promise<void> };
 }
}
