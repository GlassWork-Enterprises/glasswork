import { Image as ImageIcon } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { api } from '@/lib/tauri';
import { attachmentObjectUrl } from '@/lib/workroom/attachmentStore';
import { cn } from '@/lib/utils';

/** Where an image's pixels come from: bytes the composer still holds, the
 *  durable store by id, or a PNG/JPEG file on disk (a run's output). A sent
 *  message rehydrated after a restart only has the id; a freshly pasted
 *  chip only has the bytes. */
export type AttachmentImageSource =
  | { kind: 'data'; dataBase64: string; mime: string }
  | { kind: 'store'; attachmentId: string; mime: string }
  | { kind: 'file'; path: string; mime: string };

function useAttachmentImageUrl(source: AttachmentImageSource | null): string | null {
  const [url, setUrl] = useState<string | null>(null);
  // Callers build `source` inline on every render; depend on its values so
  // a re-render does not re-read a file.
  const kind = source?.kind ?? null;
  const key =
    source?.kind === 'data'
      ? source.dataBase64
      : source?.kind === 'store'
        ? source.attachmentId
        : (source?.path ?? null);
  const mime = source?.mime ?? null;
  useEffect(() => {
    if (!kind || !key || !mime) {
      setUrl(null);
      return;
    }
    if (kind === 'data') {
      setUrl(`data:${mime};base64,${key}`);
      return;
    }
    let disposed = false;
    let fileUrl: string | null = null;
    setUrl(null);
    const pending =
      kind === 'store'
        ? attachmentObjectUrl(key, mime)
        : // A file can change on disk, so its URL lives only as long as
          // this thumbnail; store contents are immutable and cached.
          api.workbenchImageRead({ path: key }).then((bytes) => {
            fileUrl = URL.createObjectURL(new Blob([bytes], { type: mime }));
            if (disposed) URL.revokeObjectURL(fileUrl);
            return fileUrl;
          });
    pending
      .then((resolved) => {
        if (!disposed) setUrl(resolved);
      })
      .catch(() => {
        // The thumbnail stays as an icon; nothing else to do.
      });
    return () => {
      disposed = true;
      if (fileUrl) URL.revokeObjectURL(fileUrl);
    };
  }, [kind, key, mime]);
  return url;
}

export interface AttachmentImageThumbProps {
  onView?: () => void;
  source: AttachmentImageSource;
  label: string;
  className?: string;
  /** Rendered beside the picture — the composer puts its remove button here. */
  trailing?: ReactNode;
  /** `sm`: a cropped square chip (attachments). `lg`: the whole picture,
   *  10rem tall across the width the caller's container gives it — large
   *  enough to judge a run's output image without opening it. */
  size?: 'sm' | 'lg';
  testId?: string;
}

/**
 * An image — pasted or produced by a run — shown as itself. Click opens it
 * full size. The label is kept as the tooltip and the viewer title rather
 * than printed beside the thumbnail: a generated `pasted-image-3.png` says
 * nothing a thumbnail does not say better.
 */
export function AttachmentImageThumb({
  onView,
  source,
  label,
  className,
  trailing,
  size = 'sm',
  testId,
}: AttachmentImageThumbProps) {
  const url = useAttachmentImageUrl(source);
  const [open, setOpen] = useState(false);
  return (
    <>
      <span
        className={cn(
          'inline-flex items-center gap-1 rounded-md border border-border bg-background/60 p-0.5',
          className
        )}
        data-testid={testId}
      >
        <button
          type="button"
          onClick={onView ?? (() => setOpen(true))}
          title={label}
          aria-label={`View ${label}`}
          className={cn(
            'inline-flex items-center justify-center overflow-hidden rounded transition hover:ring-2 hover:ring-accent focus-visible:ring-2 focus-visible:ring-accent',
            size === 'lg' ? 'h-40 w-full' : 'h-14 w-14'
          )}
        >
          {url ? (
            <img
              src={url}
              alt={label}
              className={cn('h-full w-full', size === 'lg' ? 'object-contain' : 'object-cover')}
            />
          ) : (
            <ImageIcon className="h-5 w-5 text-muted-foreground" />
          )}
        </button>
        {trailing}
      </span>
      <AttachmentImageViewer open={open} onOpenChange={setOpen} url={url} label={label} />
    </>
  );
}

export interface AttachmentImageViewerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  url: string | null;
  label: string;
}

export function AttachmentImageViewer({
  open,
  onOpenChange,
  url,
  label,
}: AttachmentImageViewerProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="max-w-[min(90vw,72rem)] border-border bg-[var(--gw-solid-base)]"
        data-testid="attachment-image-viewer"
      >
        <DialogHeader>
          <DialogTitle className="truncate text-sm">{label}</DialogTitle>
          <DialogDescription className="sr-only">Full-size view of the image.</DialogDescription>
        </DialogHeader>
        {url ? (
          <img
            src={url}
            alt={label}
            className="max-h-[75vh] w-auto max-w-full justify-self-center rounded object-contain"
          />
        ) : (
          <div className="flex h-40 items-center justify-center text-sm text-muted-foreground">
            This image is no longer available.
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
