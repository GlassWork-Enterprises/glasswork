import { api } from '@/lib/tauri';
import type { Attachment } from '@/lib/workroom/attachments';

/**
 * Client for the durable attachment store.
 *
 * Bytes are written at SEND time, not when an image lands in the composer:
 * they cross IPC for `agent_start` anyway, one more invoke per send is
 * cheap, and a chip the user removes before sending never leaves a file
 * behind. After `persistComposerAttachments` an image carries both its
 * bytes (so the model sees it natively and the composer thumbnail keeps
 * working) and its store path as `locator` (so the prompt, the agent
 * payload, the ledger and a later run all point at a real file).
 */
export async function persistComposerAttachments(
  attachments: Attachment[]
): Promise<Attachment[]> {
  return Promise.all(
    attachments.map(async (attachment) => {
      if (attachment.kind !== 'image' || !attachment.dataBase64 || attachment.attachmentId) {
        return attachment;
      }
      try {
        const stored = await api.attachmentStorePut({
          dataBase64: attachment.dataBase64,
          mime: attachment.mime ?? 'image/png',
        });
        return {
          ...attachment,
          locator: stored.path,
          mime: stored.mime,
          sizeBytes: stored.sizeBytes,
          attachmentId: stored.attachmentId,
        };
      } catch (error) {
        // The send still works — the bytes are in the payload — it just is
        // not durable. Say so where a developer will see it.
        console.warn(`attachment ${attachment.label} could not be stored durably`, error);
        return attachment;
      }
    })
  );
}

// Store contents are immutable (the id is the content hash), so both caches
// are safe for the life of the window.
const bytesBase64ById = new Map<string, Promise<string>>();
const objectUrlById = new Map<string, Promise<string>>();

export function readAttachmentBytesBase64(attachmentId: string): Promise<string> {
  let pending = bytesBase64ById.get(attachmentId);
  if (!pending) {
    pending = api
      .attachmentStoreRead({ attachmentId })
      .then((buffer) => bytesToBase64(new Uint8Array(buffer)));
    pending.catch(() => bytesBase64ById.delete(attachmentId));
    bytesBase64ById.set(attachmentId, pending);
  }
  return pending;
}

/** Object URL for an `<img src>`; created once per attachment. */
export function attachmentObjectUrl(attachmentId: string, mime: string): Promise<string> {
  let pending = objectUrlById.get(attachmentId);
  if (!pending) {
    pending = api
      .attachmentStoreRead({ attachmentId })
      .then((buffer) => URL.createObjectURL(new Blob([buffer], { type: mime })));
    pending.catch(() => objectUrlById.delete(attachmentId));
    objectUrlById.set(attachmentId, pending);
  }
  return pending;
}

/** Chunked so a 5MB image does not blow the argument list of `fromCharCode`. */
function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}
