import { useCallback, useRef, type ClipboardEvent, type DragEvent } from 'react';

import { api } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import {
  imageAttachmentFromFile,
  pathAttachment,
  type Attachment,
} from '@/lib/workroom/attachments';

/**
 * Paste and drop handlers that turn image files into composer attachments.
 * Shared by every composer with a tray, so pasting a screenshot behaves the
 * same in the Workroom, the Workbench dock and Chat: pasted images get a
 * running `pasted-image-N.png` name, dropped files keep theirs.
 */
export function useImageAttachmentInput(add: (attachment: Attachment) => void) {
  const pastedCount = useRef(0);

  const addFile = useCallback(
    async (file: File, label: string) => {
      try {
        add(await imageAttachmentFromFile(file, label));
      } catch (error) {
        // force: a paste or drop is a direct action whose only feedback is
        // this toast; Workroom's default suppression would make it silent.
        showError(
          error instanceof Error ? error : new Error(String(error)),
          file.size > 0 ? 'Could not attach image' : 'Could not read image',
          { force: true }
        );
      }
    },
    [add]
  );

  const addPasted = useCallback(
    (file: File) => {
      pastedCount.current += 1;
      void addFile(file, `pasted-image-${pastedCount.current}.png`);
    },
    [addFile]
  );

  /** Attach the images a paste carries; true when it carried any. WebKit
   *  hands an HEIC clipboard image (Photos, iPhone) to the page as an empty
   *  file list, so that shape asks the host for the clipboard image. */
  const pasteFromClipboard = useCallback(
    (data: DataTransfer | null): boolean => {
      const images = Array.from(data?.items ?? [])
        .filter((item) => item.kind === 'file' && item.type.startsWith('image/'))
        .map((item) => item.getAsFile())
        .filter((file): file is File => file !== null);
      for (const file of images) addPasted(file);
      if (images.length > 0) return true;
      if (!data || !Array.from(data.types).includes('Files') || data.files.length > 0) return false;
      void api
        .attachmentClipboardImage()
        .then((base64) => {
          if (!base64) throw new Error('The clipboard image could not be read. Save it as PNG or JPEG and attach it.');
          const bytes = Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));
          addPasted(new File([bytes], 'image.png', { type: 'image/png' }));
        })
        .catch((error) =>
          showError(error instanceof Error ? error : new Error(String(error)), 'Could not attach image', {
            force: true,
          })
        );
      return true;
    },
    [addPasted]
  );

  const onPaste = useCallback(
    (event: ClipboardEvent<HTMLTextAreaElement>) => {
      pasteFromClipboard(event.clipboardData);
    },
    [pasteFromClipboard]
  );

  // Browser/e2e fallback: no filesystem paths, so only image bytes are usable.
  const onDrop = useCallback(
    (event: DragEvent<HTMLDivElement>) => {
      const images = Array.from(event.dataTransfer?.files ?? []).filter((file) =>
        file.type.startsWith('image/')
      );
      if (images.length === 0) return;
      event.preventDefault();
      for (const file of images) void addFile(file, file.name || 'dropped-image.png');
    },
    [addFile]
  );

  /** The "Attach files" menu item: a native picker, paths become chips. */
  const pickFiles = useCallback(async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog');
      const selected = await open({ multiple: true, title: 'Attach files' });
      if (!selected) return;
      for (const path of Array.isArray(selected) ? selected : [selected]) {
        add(pathAttachment(path));
      }
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)), 'Could not attach files');
    }
  }, [add]);

  return { onPaste, pasteFromClipboard, onDrop, addImageFile: addFile, pickFiles };
}
