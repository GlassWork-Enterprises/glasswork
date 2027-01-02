import { beforeEach, describe, expect, it, vi } from 'vitest';

const file = vi.hoisted(() => ({ content: null as string | null }));
vi.mock('@/lib/tauri', () => ({
  api: {
    unsentSave: async (content: string) => {
      file.content = content;
    },
    unsentTake: async () => {
      const { content } = file;
      file.content = null;
      return content;
    },
  },
}));

import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useWorkroomRuntimeStore } from '@/stores/workroomRuntimeStore';
import { restoreUnsent, saveUnsent } from './unsentAfterUpdate';

const drafts = () => useSurfaceSessionStore.getState().composerDrafts;
const saved = (key: string) =>
  (useWorkroomRuntimeStore.getState().savedMessages[key] ?? []).map(({ text }) => text);

/** What a restart leaves of the page's own memory: nothing. */
function restart() {
  useSurfaceSessionStore.setState({ composerDrafts: {} });
  useWorkroomRuntimeStore.getState().reset();
}

describe('unsent text across an update', () => {
  beforeEach(() => {
    file.content = null;
    restart();
  });

  it('writes nothing when there is nothing to keep', async () => {
    useSurfaceSessionStore.getState().setComposerDraft('workroom:a', '  ');
    await saveUnsent();
    expect(file.content).toBeNull();
    restart();
    await restoreUnsent();
    expect(drafts()).toEqual({});
  });

  it('brings drafts back to their boxes and queued messages back unqueued', async () => {
    useSurfaceSessionStore.getState().setComposerDraft('workroom:a', 'half a thou');
    const runtime = useWorkroomRuntimeStore.getState();
    runtime.addQueuedMessage('a', { text: 'then chart it', mode: 'follow_up', runtimeId: 'run' });
    runtime.addQueuedMessage('a', { text: 'use FY25', mode: 'steer', runtimeId: 'run' });
    await saveUnsent();
    restart();
    await restoreUnsent();

    expect(drafts()).toEqual({ 'workroom:a': 'half a thou' });
    expect(saved('a')).toEqual(['then chart it', 'use FY25']);
    expect(useWorkroomRuntimeStore.getState().queuedMessages).toEqual({});
  });

  it('comes back once', async () => {
    useWorkroomRuntimeStore.getState().addQueuedMessage('a', { text: 'once', mode: 'steer' });
    await saveUnsent();
    restart();
    await restoreUnsent();
    await restoreUnsent();
    expect(saved('a')).toEqual(['once']);
  });

  it('keeps messages still waiting from an earlier update, ahead of new ones', async () => {
    const runtime = useWorkroomRuntimeStore.getState();
    runtime.addSavedMessages('a', ['older']);
    runtime.addQueuedMessage('a', { text: 'newer', mode: 'steer' });
    await saveUnsent();
    restart();
    await restoreUnsent();
    expect(saved('a')).toEqual(['older', 'newer']);
  });

  it('keeps what the user typed since the start', async () => {
    useSurfaceSessionStore.getState().setComposerDraft('workroom:a', 'before');
    await saveUnsent();
    restart();
    useSurfaceSessionStore.getState().setComposerDraft('workroom:a', 'after');
    await restoreUnsent();
    expect(drafts()['workroom:a']).toBe('before\nafter');
  });
});
