import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  api: { programsLeftOver: vi.fn(), programStop: vi.fn() },
  showWithAction: vi.fn(),
  showError: vi.fn(),
}));
vi.mock('@/lib/tauri', () => ({ api: mocks.api }));
vi.mock('@/lib/toast', () => ({ showWithAction: mocks.showWithAction, showError: mocks.showError }));

import { resetLeftOverProgramsForTests, showLeftOverProgramsNotice } from './leftOverPrograms';

describe('showLeftOverProgramsNotice', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    resetLeftOverProgramsForTests();
    mocks.api.programStop.mockResolvedValue({});
  });

  it('says nothing when a crash left nothing running', async () => {
    mocks.api.programsLeftOver.mockResolvedValue([]);
    await expect(showLeftOverProgramsNotice()).resolves.toBe(false);
    expect(mocks.showWithAction).not.toHaveBeenCalled();
  });

  it('names what is alive and stops it only when asked', async () => {
    mocks.api.programsLeftOver.mockResolvedValue([
      { id: 'ab12', threadId: 'thread', label: 'Preview' },
    ]);
    await expect(showLeftOverProgramsNotice()).resolves.toBe(true);
    await expect(showLeftOverProgramsNotice()).resolves.toBe(false);
    const [title, description, action, onAction, secondary] = mocks.showWithAction.mock.calls[0];
    expect(title).toBe('Preview is still running');
    expect(description).toBe('GlassWork closed last time without stopping it.');
    expect(action).toBe('Stop it');
    secondary.onClick();
    expect(mocks.api.programStop).not.toHaveBeenCalled();
    onAction();
    expect(mocks.api.programStop).toHaveBeenCalledWith({ threadId: 'thread', id: 'ab12' });
  });
});
