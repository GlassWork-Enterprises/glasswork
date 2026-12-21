import { useState } from 'react';
import { FileSpreadsheet, FileText, FolderOpen, Loader2, Presentation } from 'lucide-react';
import {
  fileBasename,
  fileExtension,
  fileTypeLabel,
  openFile,
  revealFileInFolder,
  type FileOpenOptions,
} from '@/lib/fileOpen';
import { cn } from '@/lib/utils';

const SPREADSHEET_EXTENSIONS = new Set(['xlsx', 'xlsm', 'xls', 'csv', 'tsv', 'ods']);
const SLIDES_EXTENSIONS = new Set(['pptx', 'ppt', 'key', 'odp']);

function chipIconForPath(path: string) {
  const extension = fileExtension(path);
  if (SPREADSHEET_EXTENSIONS.has(extension)) return FileSpreadsheet;
  if (SLIDES_EXTENSIONS.has(extension)) return Presentation;
  return FileText;
}

export interface FileChipProps {
  path: string;
  /** Display name; defaults to the path's basename. */
  label?: string;
  /** Resolves relative paths against this project's working directory. */
  projectId?: string | null;
  /** Overrides the main chip action, for example to open a saved artifact
   * version in Workbench instead of the OS default application. */
  onOpen?: (path: string) => void | Promise<void>;
  /** Accessible name for an overridden primary action. */
  openLabel?: string;
  openTitle?: string;
  /** In-app preview for TEXT files; binary/office files otherwise open via
   * the OS (lib/fileOpen routing). */
  onOpenTextPreview?: FileOpenOptions['openTextPreview'];
  className?: string;
}

/**
 * The one chip for opening a file from anywhere in GlassWork: file-type
 * icon + extension label + name, click opens via an explicit surface action
 * or lib/fileOpen (OS default with reveal fallback for binary/office, the
 * surface's text preview otherwise), plus a secondary affordance revealing
 * the containing folder. Same chip family as the Workmate transcript/export
 * affordances.
 */
export function FileChip({
  path,
  label,
  projectId,
  onOpen,
  openLabel,
  openTitle,
  onOpenTextPreview,
  className,
}: FileChipProps) {
  const [pending, setPending] = useState(false);
  const Icon = chipIconForPath(path);
  return (
    <span
      className={cn('inline-flex min-w-0 max-w-full items-center gap-1', className)}
      data-testid="file-chip"
    >
      <button
        type="button"
        disabled={pending}
        aria-label={openLabel}
        title={openTitle ?? `Open ${path}`}
        className="inline-flex min-w-0 items-center gap-1.5 rounded-md border border-border bg-background-tertiary px-2 py-1 text-xs text-foreground transition-colors hover:bg-primary/10 hover:text-primary disabled:pointer-events-none disabled:opacity-60"
        onClick={() => {
          if (pending) return;
          setPending(true);
          const action = onOpen
            ? Promise.resolve().then(() => onOpen(path))
            : openFile(path, { projectId, openTextPreview: onOpenTextPreview });
          void action.finally(() => setPending(false));
        }}
      >
        {pending ? (
          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden />
        ) : (
          <Icon className="h-3.5 w-3.5 shrink-0 text-primary" aria-hidden />
        )}
        <span className="shrink-0 rounded-sm border border-border bg-background px-1 py-px text-[10px] font-medium text-muted-foreground">
          {fileTypeLabel(path)}
        </span>
        <span className="min-w-0 truncate">{label?.trim() || fileBasename(path)}</span>
      </button>
      <button
        type="button"
        title={`Reveal ${path} in folder`}
        aria-label={`Reveal ${path} in folder`}
        data-testid="file-chip-reveal"
        className="inline-flex shrink-0 items-center rounded-md border border-border bg-background-tertiary p-1 text-muted-foreground transition-colors hover:bg-primary/10 hover:text-primary"
        onClick={() => void revealFileInFolder(path, { projectId })}
      >
        <FolderOpen className="h-3.5 w-3.5" aria-hidden />
      </button>
    </span>
  );
}
