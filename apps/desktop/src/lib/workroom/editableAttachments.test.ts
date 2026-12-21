/** Contract tests for restoring a sent message's attachments on edit. */
import { describe, expect, it, vi } from 'vitest';

vi.mock('@/lib/tauri', () => ({ api: { llmKnownSupportsVision: vi.fn() } }));

import {
  parseMessageAttachments,
  recordComposerAttachments,
  recordMessageAttachments,
  restorableAttachments,
  restoreAttachments,
  toMessageAttachmentDisplay,
  type Attachment,
} from './attachments';

const image = (id: string, label: string): Attachment => ({
  id,
  kind: 'image',
  label,
  locator: '',
  mime: 'image/png',
  dataBase64: 'aGVsbG8=',
});

describe('restorableAttachments', () => {
  it('gives back the pasted image bytes the ledger never stored', () => {
    const attachments = [image('a', 'chart.png'), image('b', 'table.png')];
    recordMessageAttachments('msg-1', toMessageAttachmentDisplay(attachments));
    recordComposerAttachments('msg-1', attachments);

    const restored = restorableAttachments('msg-1');
    expect(restored.lost).toBe(0);
    expect(restored.attachments.map((a) => a.label)).toEqual(['chart.png', 'table.png']);
    // The whole point: the ledger copy drops dataBase64, so a restore that
    // read from it would re-send two empty images.
    expect(restored.attachments.every((a) => a.dataBase64 === 'aGVsbG8=')).toBe(true);
  });

  it('drops project folders, which every run re-derives', () => {
    const attachments: Attachment[] = [
      { id: 'd', kind: 'directory_secondary', label: 'docs', locator: '/repo/docs' },
      image('c', 'shot.png'),
    ];
    recordMessageAttachments('msg-2', toMessageAttachmentDisplay(attachments));
    recordComposerAttachments('msg-2', attachments);

    const restored = restorableAttachments('msg-2');
    expect(restored.attachments.map((a) => a.label)).toEqual(['shot.png']);
    expect(restored.lost).toBe(0);
  });

  it('reports attachments whose bytes are gone instead of shortening the list', async () => {
    // What a restart leaves behind for an image sent BEFORE the durable
    // store existed: display metadata only, no id to read back.
    recordMessageAttachments(
      'msg-3',
      toMessageAttachmentDisplay([image('e', 'one.png'), image('f', 'two.png')])
    );

    expect(restorableAttachments('msg-3')).toEqual({ attachments: [], lost: 2 });
    const restored = await restoreAttachments('msg-3', async () => {
      throw new Error('must not be called without an attachmentId');
    });
    expect(restored.attachments).toEqual([]);
    expect(restored.lost).toBe(2);
  });

  it('rebuilds store-backed images from the durable store after a restart', async () => {
    const stored: Attachment = {
      ...image('g', 'chart.png'),
      locator: '/data/attachment_blobs/abc.png',
      attachmentId: 'abc.png',
      sizeBytes: 11,
    };
    // Ledger round-trip: the display record carries the reference, and
    // nothing in memory does.
    recordMessageAttachments(
      'msg-4',
      parseMessageAttachments({ attachments: toMessageAttachmentDisplay([stored]) })
    );
    const reads: string[] = [];

    const restored = await restoreAttachments('msg-4', async (id) => {
      reads.push(id);
      return 'cmVzdG9yZWQ=';
    });
    expect(reads).toEqual(['abc.png']);
    expect(restored.lost).toBe(0);
    expect(restored.attachments).toHaveLength(1);
    expect(restored.attachments[0]).toMatchObject({
      kind: 'image',
      label: 'chart.png',
      locator: '/data/attachment_blobs/abc.png',
      attachmentId: 'abc.png',
      mime: 'image/png',
      sizeBytes: 11,
      dataBase64: 'cmVzdG9yZWQ=',
    });
  });

  it('counts a store-backed image whose file is gone as lost, not as an empty chip', async () => {
    const stored: Attachment = { ...image('h', 'gone.png'), attachmentId: 'gone.png', locator: '/x/gone.png' };
    recordMessageAttachments('msg-5', toMessageAttachmentDisplay([stored]));

    const restored = await restoreAttachments('msg-5', async () => {
      throw new Error('not in the store');
    });
    expect(restored).toEqual({ attachments: [], lost: 1 });
  });

  it('persists the durable reference in the ledger display record and drops the bytes', () => {
    const stored: Attachment = {
      ...image('i', 'shot.png'),
      locator: '/data/attachment_blobs/def.png',
      attachmentId: 'def.png',
      sizeBytes: 11,
    };
    const display = toMessageAttachmentDisplay([stored, image('j', 'plain.png')]);
    expect(display[0]).toEqual({
      kind: 'image',
      label: 'shot.png',
      mime: 'image/png',
      attachmentId: 'def.png',
      locator: '/data/attachment_blobs/def.png',
      sizeBytes: 11,
    });
    expect(display[1]).toEqual({ kind: 'image', label: 'plain.png', mime: 'image/png' });
    expect(JSON.stringify(display)).not.toContain('aGVsbG8=');
    expect(parseMessageAttachments({ attachments: display })).toEqual(display);
  });

  it('reports nothing lost for a message that had no attachments', () => {
    expect(restorableAttachments('msg-never-seen')).toEqual({ attachments: [], lost: 0 });
  });
});
