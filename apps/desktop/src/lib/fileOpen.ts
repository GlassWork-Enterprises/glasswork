import { api } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { useProjectStore } from '@/stores/projectStore';
import { WORKBENCH_IMAGE_EXTENSIONS } from '@/lib/workbench';

/**
 * General-purpose file opening for every GlassWork surface.
 *
 * One routing rule, app-wide: binary/office files open via the OS (default
 * app, file-manager-reveal fallback), text files open in whatever in-app
 * preview the calling surface provides. Every failure surfaces a
 * forced-visible toast — a file-open click is a DIRECT user action with no
 * ledger entry, so the toast is its only feedback channel (the documented
 * force exception in lib/toast).
 */

/** Files with these extensions open via the OS instead of an in-app text
 * preview, which reads UTF-8 only — an .xlsx could never render there. The
 * rule: binary/office => OS opener, text => in-app preview — csv/tsv are
 * TEXT, so they stay on the in-app preview like every other text format.
 * Subset of the backend's openable-export allowlist (artifact_modes.rs
 * OPENABLE_EXPORT_EXTENSIONS); the reveal fallback has no allowlist and
 * covers the long tail. */
const OS_OPEN_EXTENSIONS = new Set(['xlsx', 'xlsm', 'xls', 'docx', 'pptx', 'pdf', ...WORKBENCH_IMAGE_EXTENSIONS]);

export type FileOpenRoute = 'os' | 'text';

export function fileBasename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

export function fileExtension(path: string): string {
  const base = fileBasename(path);
  const dot = base.lastIndexOf('.');
  return dot > 0 ? base.slice(dot + 1).toLowerCase() : '';
}

/** Uppercase extension for the UI's file-type label ('XLSX', 'PDF');
 * 'FILE' when the path has no extension. */
export function fileTypeLabel(path: string): string {
  const extension = fileExtension(path);
  return extension ? extension.toUpperCase() : 'FILE';
}

export function fileOpenRoute(path: string): FileOpenRoute {
  return OS_OPEN_EXTENSIONS.has(fileExtension(path)) ? 'os' : 'text';
}

export function isAbsolutePath(path: string): boolean {
  return path.startsWith('/') || path.startsWith('\\\\') || /^[A-Za-z]:[\\/]/.test(path);
}

/** Anchor a relative path to the project's working directory — the run cwd
 * for project runs, so `outputs/model.xlsx` in an answer resolves to the
 * file the run wrote. Absolute paths (and paths with no resolvable
 * project) pass through: the backend guard canonicalizes cwd-relative. */
export function resolveProjectFilePath(path: string, projectId: string | null | undefined): string {
  if (!projectId || isAbsolutePath(path)) return path;
  const project = useProjectStore.getState().projects.find((entry) => entry.id === projectId);
  if (!project?.workingDirectory) return path;
  return `${project.workingDirectory.replace(/[\\/]+$/, '')}/${path.replace(/^\.\//, '')}`;
}

export interface FileOpenOptions {
  /** Resolves relative paths against this project's working directory. */
  projectId?: string | null;
  /** In-app preview for TEXT files. When absent, text files also route to
   * the OS opener (whose reveal fallback covers non-office extensions). */
  openTextPreview?: (path: string) => void | Promise<void>;
}

/** Open a file from anywhere in the app: text => the surface's in-app
 * preview when provided, binary/office => the hardened OS route. */
export async function openFile(path: string, options: FileOpenOptions = {}): Promise<void> {
  if (fileOpenRoute(path) === 'text' && options.openTextPreview) {
    await options.openTextPreview(path);
    return;
  }
  await openFileViaOs(path, options);
}

/** Open a file in its OS default app, falling back to a file-manager
 * reveal, with a forced-visible error toast when both fail. */
export async function openFileViaOs(
  path: string,
  options: Pick<FileOpenOptions, 'projectId'> = {}
): Promise<void> {
  // Neither resolveProjectFilePath nor the backend expands '~', so the
  // join below would produce a nonsense path and the click would die on a
  // confusing backend error — refuse with a clear message up front.
  if (path.trim().startsWith('~/')) {
    showError(
      new Error(`Cannot resolve ${path}: '~' paths are not supported — use an absolute path.`),
      `Could not open ${path}`,
      { force: true }
    );
    return;
  }
  const resolved = resolveProjectFilePath(path, options.projectId);
  try {
    await api.artifactExportOpen(resolved);
  } catch (openError) {
    try {
      await api.artifactExportReveal(resolved);
    } catch {
      showError(
        openError instanceof Error ? openError : new Error(String(openError)),
        `Could not open ${path}`,
        { force: true }
      );
    }
  }
}

/** Reveal a file's containing folder in the OS file manager, with a
 * forced-visible error toast on failure. */
export async function revealFileInFolder(
  path: string,
  options: Pick<FileOpenOptions, 'projectId'> = {}
): Promise<void> {
  if (path.trim().startsWith('~/')) {
    showError(
      new Error(`Cannot resolve ${path}: '~' paths are not supported — use an absolute path.`),
      `Could not reveal ${path}`,
      { force: true }
    );
    return;
  }
  try {
    await api.artifactExportReveal(resolveProjectFilePath(path, options.projectId));
  } catch (error) {
    showError(
      error instanceof Error ? error : new Error(String(error)),
      `Could not reveal ${path}`,
      { force: true }
    );
  }
}
