import { beforeEach, expect, it, vi } from 'vitest';
import { open } from '@tauri-apps/plugin-shell';
import { openInBrowser } from './shell';

vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn() }));
beforeEach(() => { vi.clearAllMocks(); });

it.each(['file:///tmp/x', 'javascript:void(0)', 'data:text/plain,test', 'relative'])(
  'refuses %s before invoking the shell',
  async (target) => {
    await expect(openInBrowser(target)).rejects.toThrow();
    expect(open).not.toHaveBeenCalled();
  },
);

it.each(['https://example.org/', 'http://localhost:8000/'])('opens %s', async (target) => {
  await openInBrowser(target);
  expect(open).toHaveBeenCalledWith(target);
});
