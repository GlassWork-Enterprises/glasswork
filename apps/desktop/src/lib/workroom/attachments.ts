import type { AgentAttachment } from '@/lib/ipc/agent';
import { api } from '@/lib/tauri';

export type AttachmentKind =
  | 'directory'
  | 'directory_secondary'
  | 'file'
  | 'image'
  | 'url'
  | 'youtube'
  | 'text'
  | 'cloud_file';

export interface Attachment {
  id: string;
  kind: AttachmentKind;
  label: string;
  /** Local filesystem path or remote URL, depending on kind. */
  locator: string;
  mime?: string;
  /** Raw base64 bytes (no data: prefix) for pasted/dropped images with no path. */
  dataBase64?: string;
  sizeBytes?: number;
  /** Id in the durable attachment store, once the bytes have been written
   *  there (at send time). `locator` is then the store path. */
  attachmentId?: string;
}

/** Attachment descriptor persisted on user messages. Raw bytes
 *  (`dataBase64`) stay out of the conversation ledger — the agent gets them
 *  natively via AgentConfig — but a store-backed image carries its
 *  `attachmentId` and store path, which is what lets the transcript show
 *  the image and an edit restore it after a restart. */
export interface MessageAttachmentDisplay {
  kind: AttachmentKind;
  label: string;
  mime?: string;
  attachmentId?: string;
  locator?: string;
  sizeBytes?: number;
}

export function toMessageAttachmentDisplay(attachments: Attachment[]): MessageAttachmentDisplay[] {
  return attachments.map((a) => ({
    kind: a.kind,
    label: a.label,
    ...(a.mime ? { mime: a.mime } : {}),
    ...(a.attachmentId ? { attachmentId: a.attachmentId } : {}),
    ...(a.locator ? { locator: a.locator } : {}),
    ...(typeof a.sizeBytes === 'number' ? { sizeBytes: a.sizeBytes } : {}),
  }));
}

/** Parse `metadata.attachments` from a persisted conversation message.
 *  Tolerates older rows that stored full composer attachments. */
export function parseMessageAttachments(
  metadata: Record<string, unknown> | undefined
): MessageAttachmentDisplay[] {
  const raw = metadata?.attachments;
  if (!Array.isArray(raw)) return [];
  const parsed: MessageAttachmentDisplay[] = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== 'object') continue;
    const { kind, label, mime, attachmentId, locator, sizeBytes } = entry as {
      kind?: unknown;
      label?: unknown;
      mime?: unknown;
      attachmentId?: unknown;
      locator?: unknown;
      sizeBytes?: unknown;
    };
    if (typeof kind !== 'string' || typeof label !== 'string') continue;
    parsed.push({
      kind: kind as AttachmentKind,
      label,
      ...(typeof mime === 'string' ? { mime } : {}),
      ...(typeof attachmentId === 'string' && attachmentId ? { attachmentId } : {}),
      ...(typeof locator === 'string' && locator ? { locator } : {}),
      ...(typeof sizeBytes === 'number' ? { sizeBytes } : {}),
    });
  }
  return parsed;
}

// WorkroomTurn does not carry attachments, so the transcript looks the
// display metadata up here by persisted message id. Populated when a
// user message is appended (conversationService.appendUserMessage) and
// when a transcript is projected (messagesToWorkroomTurns).
const messageAttachmentsById = new Map<string, MessageAttachmentDisplay[]>();

export function recordMessageAttachments(
  messageId: string,
  attachments: MessageAttachmentDisplay[]
): void {
  if (attachments.length > 0) messageAttachmentsById.set(messageId, attachments);
}

export function messageAttachments(messageId: string): MessageAttachmentDisplay[] {
  return messageAttachmentsById.get(messageId) ?? [];
}

// Editing a sent message has to give its attachments back. The live
// composer attachments are kept here, in memory, from the moment the
// message is persisted — the fast path, bytes and all. After a restart the
// map is empty and `restoreAttachments` rebuilds them from the durable
// store instead; only an attachment with neither is reported lost.
const composerAttachmentsById = new Map<string, Attachment[]>();

export function recordComposerAttachments(
  messageId: string,
  attachments: Attachment[]
): void {
  if (attachments.length > 0) composerAttachmentsById.set(messageId, attachments);
}

/** Attachments a run derives from the project itself, re-added on every
 *  send. Restoring them into the composer would show the user chips they
 *  never attached and could delete. */
function isProjectContext(attachment: Attachment): boolean {
  return attachment.kind === 'directory' || attachment.kind === 'directory_secondary';
}

export interface RestorableAttachments {
  /** Full composer attachments, bytes intact, ready to re-send. */
  attachments: Attachment[];
  /** How many of the message's own attachments could not be restored. */
  lost: number;
}

/** In-memory restore only — what this process still holds. */
export function restorableAttachments(messageId: string): RestorableAttachments {
  const attachments = (composerAttachmentsById.get(messageId) ?? []).filter(
    (attachment) => !isProjectContext(attachment)
  );
  const recorded = messageAttachments(messageId).filter(
    (attachment) =>
      attachment.kind !== 'directory' && attachment.kind !== 'directory_secondary'
  );
  return { attachments, lost: Math.max(0, recorded.length - attachments.length) };
}

/**
 * Restore a sent message's attachments, falling back to the durable store
 * when this process never saw them (a restart). Store-backed images come
 * back with their bytes so the composer chip, the agent payload and the
 * ledger record are identical to a fresh paste. A file attachment comes
 * back by path. Anything with neither is counted as lost — the honest
 * number, not a shorter list.
 */
export async function restoreAttachments(
  messageId: string,
  readBytes: (attachmentId: string) => Promise<string> = readAttachmentBase64
): Promise<RestorableAttachments> {
  const live = restorableAttachments(messageId);
  if (live.lost === 0) return live;

  const recorded = messageAttachments(messageId).filter(
    (attachment) =>
      attachment.kind !== 'directory' && attachment.kind !== 'directory_secondary'
  );
  const attachments: Attachment[] = [];
  let lost = 0;
  for (const entry of recorded) {
    if (entry.attachmentId) {
      try {
        attachments.push({
          id: crypto.randomUUID(),
          kind: entry.kind,
          label: entry.label,
          locator: entry.locator ?? '',
          mime: entry.mime,
          dataBase64: await readBytes(entry.attachmentId),
          sizeBytes: entry.sizeBytes,
          attachmentId: entry.attachmentId,
        });
        continue;
      } catch (error) {
        console.warn(`attachment ${entry.attachmentId} could not be read from the store`, error);
      }
    } else if (entry.locator) {
      attachments.push({
        id: crypto.randomUUID(),
        kind: entry.kind,
        label: entry.label,
        locator: entry.locator,
        mime: entry.mime,
        sizeBytes: entry.sizeBytes,
      });
      continue;
    }
    lost += 1;
  }
  return { attachments, lost };
}

async function readAttachmentBase64(attachmentId: string): Promise<string> {
  const { readAttachmentBytesBase64 } = await import('./attachmentStore');
  return readAttachmentBytesBase64(attachmentId);
}

// One lookup per provider/model pair; the backend catalog is static, so
// the answer never changes within a session.
const knownVisionSupport = new Map<string, Promise<boolean | null>>();

/** True only for models the backend catalog explicitly marks text-only —
 *  the same `llm_known_supports_vision` lookup the LLM layer uses to strip
 *  images before sending. Unknown models (and failed lookups) resolve
 *  false: warn only on an explicit "no", never on absence. */
export async function modelLacksVision(providerType: string, model: string): Promise<boolean> {
  const key = `${providerType}/${model}`;
  let lookup = knownVisionSupport.get(key);
  if (!lookup) {
    lookup = api.llmKnownSupportsVision(providerType, model).catch(() => null);
    knownVisionSupport.set(key, lookup);
  }
  return (await lookup) === false;
}

const IMAGE_MIME_BY_EXTENSION: Record<string, string> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  gif: 'image/gif',
  webp: 'image/webp',
};

/** Mime type for image paths the agent can send natively; null for other files. */
export function imageMimeForPath(path: string): string | null {
  const name = path.split(/[\\/]/).pop() ?? '';
  const extension = name.includes('.') ? name.split('.').pop()!.toLowerCase() : '';
  return IMAGE_MIME_BY_EXTENSION[extension] ?? null;
}

/** Composer attachment for a filesystem path: image extensions attach as
 *  native images, everything else as a file. */
export function pathAttachment(path: string): Attachment {
  const label = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
  const mime = imageMimeForPath(path);
  return {
    id: crypto.randomUUID(),
    kind: mime ? 'image' : 'file',
    label,
    locator: path,
    mime: mime ?? undefined,
  };
}

export function summarizeAttachment(a: Attachment): string {
  switch (a.kind) {
    case 'directory':
      return `primary working directory: ${a.locator}`;
    case 'directory_secondary':
      return `additional working directory: ${a.locator}`;
    case 'file':
      return `file (${a.mime ?? 'unknown'}): ${a.label} — path: ${a.locator}`;
    case 'image':
      // Pasted images have no path; naming one here sent non-vision
      // models hunting the filesystem. The backend saves a copy under
      // {workspace}/attachments/ and appends the exact path itself.
      return a.locator
        ? `image (${a.mime ?? 'unknown'}): ${a.label} — path: ${a.locator}`
        : `pasted image (${a.mime ?? 'unknown'}): ${a.label} (attached to this message; a copy is saved to the workspace attachments folder)`;
    case 'url':
      return `url: ${a.locator}`;
    case 'youtube':
      return `youtube: ${a.locator}`;
    case 'text':
      return `pasted text: ${a.label}`;
    case 'cloud_file':
      return `connected file: ${a.label}`;
  }
}

/** Images larger than this are shrunk at the composer, or refused when
 *  they still do not fit; the agent loop and the attachment store enforce
 *  the same limit. */
export const MAX_INLINE_IMAGE_BYTES = 5 * 1024 * 1024;

/** Raw base64 (no data: prefix) from browser File bytes. */
export function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? '');
      resolve(result.slice(result.indexOf(',') + 1));
    };
    reader.onerror = () => reject(reader.error ?? new Error('Could not read image data'));
    reader.readAsDataURL(file);
  });
}

/** Longest edge of an image the composer re-encodes: OpenAI's high-detail
 *  box. Anthropic scales anything past 1568 px itself. */
export const SHRUNK_IMAGE_MAX_EDGE = 2048;

/** Width and height with the longer side at most `maxEdge`, aspect kept. */
export function fitWithin(width: number, height: number, maxEdge: number): { width: number; height: number } {
  const scale = Math.min(1, maxEdge / Math.max(width, height));
  return { width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)) };
}

function canvasBlob(canvas: HTMLCanvasElement, type: string, quality?: number): Promise<Blob | null> {
  return new Promise((resolve) => canvas.toBlob(resolve, type, quality));
}

/** The image types the attachment store and every provider accept inline
 *  (`IMAGE_TYPES` in `attachment_blobs.rs`). */
const INLINE_IMAGE_TYPES: ReadonlySet<string> = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp']);

/** `file` when it is an inline type within the limit; otherwise the image
 *  decoded, scaled to {@link SHRUNK_IMAGE_MAX_EDGE} and re-encoded, as PNG
 *  when that fits (text stays sharp), else as JPEG on white. A full-screen
 *  Retina screenshot is about 10 MB as PNG, and an iPhone photo copied in
 *  Finder arrives as HEIC, so pasting either needs this. Throws when the
 *  image cannot be decoded or still does not fit. */
export async function inlineImageFile(file: File): Promise<File> {
  if (INLINE_IMAGE_TYPES.has(file.type) && file.size <= MAX_INLINE_IMAGE_BYTES) return file;
  const bitmap = await createImageBitmap(file).catch(() => {
    throw new Error('This image format cannot be attached. Save it as PNG or JPEG first.');
  });
  const { width, height } = fitWithin(bitmap.width, bitmap.height, SHRUNK_IMAGE_MAX_EDGE);
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d');
  if (!context) throw new Error('Could not convert the image to attach it.');
  context.drawImage(bitmap, 0, 0, width, height);
  bitmap.close();
  const png = await canvasBlob(canvas, 'image/png');
  if (png && png.size <= MAX_INLINE_IMAGE_BYTES) return new File([png], file.name, { type: 'image/png' });
  // JPEG has no alpha: paint transparent pixels white, not black.
  context.globalCompositeOperation = 'destination-over';
  context.fillStyle = '#ffffff';
  context.fillRect(0, 0, width, height);
  const jpeg = await canvasBlob(canvas, 'image/jpeg', 0.9);
  if (jpeg && jpeg.size <= MAX_INLINE_IMAGE_BYTES) return new File([jpeg], file.name, { type: 'image/jpeg' });
  throw new Error('The image is larger than 5MB even after shrinking. Attach it as a file instead.');
}

/** Composer attachment for a pasted or dropped image file, converted by
 *  {@link inlineImageFile} when it is too large or not an inline type (a
 *  JPEG result renames `.png` labels). Throws when the file cannot be read
 *  or converted. */
export async function imageAttachmentFromFile(file: File, label: string): Promise<Attachment> {
  const fitted = await inlineImageFile(file);
  return {
    id: crypto.randomUUID(),
    kind: 'image',
    label: fitted.type === 'image/jpeg' && file.type !== 'image/jpeg' ? label.replace(/\.png$/i, '.jpg') : label,
    locator: '',
    mime: fitted.type || 'image/png',
    dataBase64: await fileToBase64(fitted),
    sizeBytes: fitted.size,
  };
}

/** The attachments a run receives natively (Rust AgentConfig.attachments):
 *  images by bytes and/or path, files by path. Everything else is prompt
 *  text only. */
export function agentAttachmentsFromComposer(attachments: Attachment[]): AgentAttachment[] {
  const native: AgentAttachment[] = [];
  for (const a of attachments) {
    if (a.kind === 'image') {
      native.push({
        kind: 'image',
        label: a.label,
        mime: a.mime,
        path: a.locator || undefined,
        dataBase64: a.dataBase64,
      });
    } else if (a.kind === 'file') {
      native.push({ kind: 'file', label: a.label, mime: a.mime, path: a.locator });
    }
  }
  return native;
}
