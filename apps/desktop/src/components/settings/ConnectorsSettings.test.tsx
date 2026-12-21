import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

// A static render runs no effects, so no IPC is made; stub the edges the
// module imports.
vi.mock('@/lib/tauri', () => ({ api: {} }));
vi.mock('@/lib/toast', () => ({ showError: vi.fn() }));

import { ConnectorsSettings } from './ConnectorsSettings';

describe('ConnectorsSettings', () => {
  // Owner decision (2026-10-04): connectors are global, and Settings turns
  // each one on or off. The page says so and offers no per-project choice.
  it('describes connectors as global, with Disconnect turning one off', () => {
    const markup = renderToStaticMarkup(<ConnectorsSettings />);
    expect(markup).toContain('works in every project');
    expect(markup).toContain('stays off until you connect it again');
    expect(markup).not.toContain('Use in this project');
  });
});
