/** IPC types for the content-addressed attachment store
 *  (`commands::attachments`, backed by `storage::attachment_blobs`). */

export interface AttachmentStorePutRequest {
  /** Raw base64 bytes, no `data:` prefix. */
  dataBase64: string;
  mime: string;
}

export interface AttachmentStorePutResponse {
  /** `<sha256>.<ext>` — the file name in the store, stable across restarts. */
  attachmentId: string;
  /** Absolute path of the stored file, handed to the agent as the image's path. */
  path: string;
  mime: string;
  sizeBytes: number;
}

export interface AttachmentStoreReadRequest {
  attachmentId: string;
}
