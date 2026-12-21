/** Contract tests for send-time persistence into the attachment store. */
import { beforeEach, describe, expect, it, vi } from 'vitest';

// A plain swappable function rather than vi.fn(): tinyspy tracks a mocked
// promise and re-throws its rejection from its own handler, which vitest
// reports as an unhandled rejection even though the code under test
// catches the original. The failure case below needs a real rejection.
let putImpl: (request: unknown) => Promise<unknown> = async () => {
  throw new Error('putImpl not set');
};
const putCalls: unknown[] = [];
vi.mock('@/lib/tauri', () => ({
  api: {
    attachmentStorePut: (request: unknown) => {
      putCalls.push(request);
      return putImpl(request);
    },
    attachmentStoreRead: vi.fn(),
  },
}));

import { persistComposerAttachments } from './attachmentStore';
import type { Attachment } from './attachments';

const pasted: Attachment = {
  id: 'p1',
  kind: 'image',
  label: 'pasted-image-1.png',
  locator: '',
  mime: 'image/png',
  dataBase64: 'aGVsbG8=',
};

describe('persistComposerAttachments', () => {
  beforeEach(() => {
    putCalls.length = 0;
  });

  it('gives a pasted image a store path and id while keeping its bytes', async () => {
    putImpl = async () => ({
      attachmentId: 'abc.png',
      path: '/data/attachment_blobs/abc.png',
      mime: 'image/png',
      sizeBytes: 5,
    });
    const [result] = await persistComposerAttachments([pasted]);
    expect(putCalls).toEqual([{ dataBase64: 'aGVsbG8=', mime: 'image/png' }]);
    // Bytes stay: the model sees the image natively and the composer
    // thumbnail keeps working. The path is what makes it durable.
    expect(result).toMatchObject({
      dataBase64: 'aGVsbG8=',
      locator: '/data/attachment_blobs/abc.png',
      attachmentId: 'abc.png',
      sizeBytes: 5,
    });
  });

  it('leaves files, already-stored images and byte-less images alone', async () => {
    const file: Attachment = { id: 'f', kind: 'file', label: 'a.md', locator: '/repo/a.md' };
    const stored: Attachment = { ...pasted, id: 's', attachmentId: 'old.png', locator: '/x/old.png' };
    const pathOnly: Attachment = { id: 'q', kind: 'image', label: 'disk.png', locator: '/disk.png' };
    const results = await persistComposerAttachments([file, stored, pathOnly]);
    expect(putCalls).toEqual([]);
    expect(results).toEqual([file, stored, pathOnly]);
  });

  it('still sends when the store is unavailable', async () => {
    putImpl = async () => {
      throw new Error('disk full');
    };
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const [result] = await persistComposerAttachments([pasted]);
    expect(result).toEqual(pasted);
    expect(warn).toHaveBeenCalledTimes(1);
    warn.mockRestore();
  });
});
