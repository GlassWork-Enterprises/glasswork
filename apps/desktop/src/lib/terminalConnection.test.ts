import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Channel } from '@tauri-apps/api/core';
import type { PtyReconnectRequest } from '@/lib/ipc/pty';

const calls = vi.hoisted(() => ({ log: [] as string[], attach: [] as Array<() => void> }));
const api = vi.hoisted(() => ({ ptyReconnect: vi.fn(), ptyAck: vi.fn(), ptyDetach: vi.fn() }));

vi.mock('@/lib/tauri', () => ({ api }));
vi.mock('@tauri-apps/api/core', () => ({
  Channel: class { constructor(public onmessage: (message: ArrayBuffer) => void) {} },
}));

import { connectTerminal } from './terminalConnection';

const settle = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));
const views: Array<{ id: string; output: Channel<ArrayBuffer> }> = [];

function connect(write = vi.fn<[Uint8Array, () => void], void>()) {
  const connection = connectTerminal({ sessionId: 's', workingDirectory: null, cols: 80, rows: 24, scrollbackLines: 100, write });
  return { ...connection, write };
}

beforeEach(() => {
  calls.log.length = 0;
  calls.attach.length = 0;
  views.length = 0;
  api.ptyReconnect.mockImplementation((request: PtyReconnectRequest, output: Channel<ArrayBuffer>) => {
    views.push({ id: request.viewId, output });
    calls.log.push(`attach ${views.length}`);
    return new Promise((resolve) => calls.attach.push(() => resolve('created')));
  });
  api.ptyAck.mockResolvedValue(undefined);
  api.ptyDetach.mockImplementation(async (_session: string, id: string) => {
    calls.log.push(`detach ${views.findIndex((view) => view.id === id) + 1}`);
  });
});

describe('connectTerminal', () => {
  it('acknowledges output only once the terminal has parsed it, even before the attach returns', async () => {
    const { write } = connect();
    await settle();
    views[0].output.onmessage(new Uint8Array([0xe7, 0xab]).buffer);

    expect(write.mock.calls[0][0]).toEqual(new Uint8Array([0xe7, 0xab]));
    expect(api.ptyAck).not.toHaveBeenCalled();
    write.mock.calls[0][1]();
    expect(api.ptyAck).toHaveBeenCalledWith('s', views[0].id, 2);
    calls.attach[0]();
    await settle();
  });

  it('leaves one view after StrictMode mounts, unmounts and mounts again', async () => {
    connect().detach();
    const second = connect();
    await settle();
    expect(calls.log).toEqual(['attach 1']);
    calls.attach[0]();
    await expect(second.ready).resolves.toBe('created');
  });

  it('a view that unmounts while attaching detaches before the next one attaches', async () => {
    const first = connect();
    await settle();
    first.detach();
    connect();
    await settle();
    expect(calls.log).toEqual(['attach 1']);

    calls.attach[0]();
    await settle();
    expect(calls.log).toEqual(['attach 1', 'detach 1', 'attach 2']);

    views[0].output.onmessage(new Uint8Array([1]).buffer);
    expect(first.write).not.toHaveBeenCalled();
    calls.attach[1]();
    await settle();
  });

  it('a failed attach does not hold up the next view', async () => {
    api.ptyReconnect.mockRejectedValueOnce(new Error('no shell'));
    const first = connect();
    await expect(first.ready).rejects.toThrow('no shell');
    first.detach();
    connect();
    await settle();
    expect(calls.log.at(-1)).toBe('attach 1');
    calls.attach[0]();
    await settle();
  });
});
