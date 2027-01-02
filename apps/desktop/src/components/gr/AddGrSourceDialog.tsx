import type { LocalPathSelection } from '@/lib/ipc/core';
import {
  forwardRef,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type ReactNode,
} from 'react';
import {
  Clipboard,
  FileSpreadsheet,
  FileText,
  Globe,
  Presentation,
  UploadCloud,
} from 'lucide-react';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { TrustedSourcesPopover } from './TrustedSourcesPopover';import { api } from '@/lib/tauri';
import { isMacShell } from '@/lib/platform';
import { useGrStore } from '@/stores/grStore';
import { formatImportSize, isLargePastedText } from '@/lib/grImport';
import { normalizeSourceUrl, sourceUrlInputError } from '@/lib/sourceUrlInput';
import { categorizeError, describeErrorSafely, showInfo } from '@/lib/toast';
import { describeKnownArtifactImportError } from '@/lib/artifactImportError';
import { requestWorkbookRecovery } from '@/lib/workbookRecovery';
import {
  importLocalSourceSelections,
  type FolderImportDestination,
  type LocalFileImportControl,
} from '@/lib/grSourceImport';
import {
  DEFAULT_GR_SOURCE_DIALOG_OPTIONS,
  type GrFileFilter,
  type GrSourceDialogOptions,
} from './addGrSourceOptions';

async function browseFiles(filter: GrFileFilter): Promise<string[]> {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const result = await open({
    multiple: true,
    title: 'Add Source',
    filters: [filter, { name: 'All files', extensions: ['*'] }],
  });
  if (!result) return [];
  return Array.isArray(result) ? result : [result];
}

async function browseFolder(): Promise<string | null> {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const result = await open({
    directory: true,
    multiple: false,
    title: 'Add Source Folder',
  });
  return result as string | null;
}

interface AddGrSourceDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  projectId: string | null;
  initialMode?: GrSourceMode;
  sourceOptions?: Partial<GrSourceDialogOptions>;
  onImportFiles?: (
    paths: string[],
    control?: LocalFileImportControl
  ) => Promise<void> | void;
  onCreateBlankSpreadsheet?: () => Promise<boolean> | boolean;
  onCreateBlankWord?: (format: 'pdf' | 'docx') => Promise<boolean>;
  onCreateBlankPresentation?: () => Promise<boolean> | boolean;
  onAddProjectFolder?: (folderPath: string) => Promise<void> | void;
  folderImportDestination?: FolderImportDestination;
}

class MissingProjectError extends Error {
  constructor() {
    super('Select or create a Workroom project before adding Workroom sources.');
  }
}

export type GrSourceMode = 'text' | 'url' | 'file' | 'folder';

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

function sourceModeAllowed(
  nextMode: GrSourceMode,
  sourceOptions: GrSourceDialogOptions
) {
  if (nextMode === 'file') return sourceOptions.localFiles;
  if (nextMode === 'folder') return sourceOptions.localFolders;
  if (nextMode === 'url') return sourceOptions.urls;
  if (nextMode === 'text') return sourceOptions.copiedText;
  return false;
}

export function AddGrSourceDialog({
  open,
  onOpenChange,
  projectId,
  initialMode = 'text',
  sourceOptions: sourceOptionsProp,
  onImportFiles,
  onCreateBlankSpreadsheet,
  onCreateBlankPresentation,
  onCreateBlankWord,
  onAddProjectFolder,
  folderImportDestination = 'research',
}: AddGrSourceDialogProps) {
  const sourceOptions = useMemo(
    () => ({
      ...DEFAULT_GR_SOURCE_DIALOG_OPTIONS,
      ...(sourceOptionsProp ?? {}),
    }),
    [sourceOptionsProp]
  );
  const [mode, setMode] = useState<GrSourceMode>(initialMode);
  const [title, setTitle] = useState('');
  const [text, setText] = useState('');
  const [url, setUrl] = useState('');
  const [urlError, setUrlError] = useState('');
  const urlErrorId = useId();
  const [folderPath, setFolderPath] = useState('');
  const [loading, setLoading] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [loadingLabel, setLoadingLabel] = useState('');
  const [message, setMessage] = useState('');
  const [recoveryBusy, setRecoveryBusy] = useState(false);
  const [recoveryNotice, setRecoveryNotice] = useState('');
  const [recoveredPath, setRecoveredPath] = useState<string | null>(null);
  const recoveryPendingRef = useRef(false);
  const [missingProject, setMissingProject] = useState(false);
  const [messageOperation, setMessageOperation] = useState<GrSourceMode | 'source'>('source');
  const [retrySelections, setRetrySelections] = useState<LocalPathSelection[]>([]);
  const importAbortRef = useRef<AbortController | null>(null);
  const actionVersionRef = useRef(0);
  const dropScopeRef = useRef({ open, projectId, busy: loading || recoveryBusy });
  dropScopeRef.current = { open, projectId, busy: loading || recoveryBusy };
  const dropVersionRef = useRef(0);
  const titleRef = useRef<HTMLInputElement>(null);
  const textRef = useRef<HTMLTextAreaElement>(null);
  const urlRef = useRef<HTMLInputElement>(null);
  const folderRef = useRef<HTMLInputElement>(null);
  const {
    startTextSourceJob,
    startUrlSourceJob,
    startLocalSourceJob,
    startFolderIndexJob,
  } = useGrStore();

  const reset = () => {
    actionVersionRef.current += 1;
    setTitle('');
    setText('');
    setUrl('');
    setUrlError('');
    setFolderPath('');
    setLoadingLabel('');
    setMessage('');
    setRecoveryBusy(false);
    setRecoveryNotice('');
    setRecoveredPath(null);
    setMissingProject(false);
    setRetrySelections([]);
    setCancelling(false);
  };

  const reportError = (error: unknown, operation: GrSourceMode | 'source' = 'source') => {
    setMessageOperation(operation);
    setMissingProject(error instanceof MissingProjectError);
    setMessage(error instanceof Error ? error.message : String(error));
  };

  const largeText = mode === 'text' && isLargePastedText(text);

  const requireProjectId = () => {
    if (!projectId) {
      throw new MissingProjectError();
    }
    return projectId;
  };

  const finishImport = () => {
    setLoading(false);
    reset();
    onOpenChange(false);
  };

  const importSelections = async (selections: LocalPathSelection[]) => {
    if (recoveryPendingRef.current) return;
    actionVersionRef.current += 1;
    const selected = selections.filter((selection) => selection.path);
    if (selected.length === 0) return;
    setRetrySelections(selected);
    const only = selected.length === 1 ? selected[0] : null;
    setLoadingLabel(
      only
        ? `${only.isDirectory ? 'Adding' : 'Importing'} ${basename(only.path)}…`
        : `Importing ${selected.length} selected sources…`
    );
    setLoading(true);
    setCancelling(false);
    setMessage('');
    setMissingProject(false);
    const controller = new AbortController();
    importAbortRef.current?.abort();
    importAbortRef.current = controller;
    try {
      await importLocalSourceSelections(selected, {
        folderDestination: folderImportDestination,
        startLocalSourceJob: (path) => startLocalSourceJob(requireProjectId(), path),
        startFolderIndexJob: (folder) => startFolderIndexJob(requireProjectId(), folder),
        onImportFiles,
        onAddProjectFolder,
        fileImportControl: {
          signal: controller.signal,
          onProgress: (progress) => {
            if (importAbortRef.current === controller) setLoadingLabel(progress.message);
          },
        },
      });
      if (importAbortRef.current === controller) {
        if (controller.signal.aborted) {
          setMessageOperation('source');
          setMessage('Cancellation requested. Some sources may already have been added; check your sources before retrying.');
        } else {
          finishImport();
        }
      }
    } catch (error) {
      if (importAbortRef.current !== controller) return;
      setMissingProject(!controller.signal.aborted && error instanceof MissingProjectError);
      setMessageOperation('source');
      setMessage(
        controller.signal.aborted
          ? 'Cancellation requested. Some sources may already have been added; check your sources before retrying.'
          : error instanceof Error
            ? error.message
            : String(error)
      );
    } finally {
      if (importAbortRef.current === controller) {
        importAbortRef.current = null;
        setLoading(false);
        setCancelling(false);
        setLoadingLabel('');
      }
    }
  };
  const importSelectionsRef = useRef(importSelections);
  importSelectionsRef.current = importSelections;

  const importFiles = (paths: string[]) =>
    importSelections(paths.map((path) => ({ path, isDirectory: false })));

  const cancelImport = () => {
    if (!importAbortRef.current || cancelling) return;
    setCancelling(true);
    setLoadingLabel('Cancelling import…');
    importAbortRef.current.abort();
  };

  const importFolder = (selected: string) =>
    importSelections([{ path: selected, isDirectory: true }]);

  const chooseFiles = async () => {
    if (recoveryPendingRef.current) return;
    const version = ++actionVersionRef.current;
    try {
      const selected = await browseFiles(sourceOptions.fileFilter);
      if (version !== actionVersionRef.current) return;
      await importFiles(selected);
    } catch (error) {
      if (version === actionVersionRef.current) reportError(error);
    }
  };

  const chooseFolder = async () => {
    if (recoveryPendingRef.current) return;
    const version = ++actionVersionRef.current;
    try {
      const selected = await browseFolder();
      if (version !== actionVersionRef.current) return;
      if (selected) await importFolder(selected);
    } catch (error) {
      if (version === actionVersionRef.current) reportError(error);
    }
  };

  // `create` resolves false when the user dismisses the save dialog; the
  // source dialog then stays open.
  const createBlank = async (
    create: () => Promise<boolean> | boolean,
    label: string
  ) => {
    setLoading(true);
    setLoadingLabel(label);
    const version = ++actionVersionRef.current;
    setMessage('');
    setMissingProject(false);
    try {
      const created = await create();
      if (created && version === actionVersionRef.current) finishImport();
    } catch (error) {
      if (version === actionVersionRef.current) reportError(error);
    } finally {
      if (version === actionVersionRef.current) {
        setLoading(false);
        setLoadingLabel('');
      }
    }
  };

  const chooseLocalSources = async () => {
    const version = ++actionVersionRef.current;
    let selections: LocalPathSelection[];
    try {
      // One native NSOpenPanel that accepts both files and folders (macOS).
      selections = await api.nativeOpenFileOrFolderDialog();
    } catch (error) {
      if (version === actionVersionRef.current) reportError(error);
      return;
    }
    if (version !== actionVersionRef.current) return;
    await importSelections(selections);
  };

  useEffect(() => {
    setLoading(false);
    setCancelling(false);
    setLoadingLabel('');
    setMessage('');
    setMissingProject(false);
    setRetrySelections([]);
    setRecoveryNotice('');
    setRecoveredPath(null);
    return () => {
      actionVersionRef.current += 1;
      const controller = importAbortRef.current;
      importAbortRef.current = null;
      controller?.abort();
    };
  }, [open, projectId]);

  useEffect(() => {
    if (open) setMode(sourceModeAllowed(initialMode, sourceOptions) ? initialMode : 'file');
  }, [initialMode, open, sourceOptions]);

  useEffect(() => {
    if (!open) return;
    const target =
      mode === 'text'
        ? textRef.current
        : mode === 'url'
          ? urlRef.current
          : mode === 'folder'
            ? folderRef.current
            : null;
    requestAnimationFrame(() => (target ?? titleRef.current)?.focus());
  }, [mode, open]);

  // OS file drags are intercepted by the Tauri webview, so DOM drop events
  // never carry paths; listen for the webview drag-drop event instead.
  useEffect(() => {
    if (!open) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        const { getCurrentWebview } = await import('@tauri-apps/api/webview');
        const stop = await getCurrentWebview().onDragDropEvent((event) => {
          if (disposed || recoveryPendingRef.current || !dropScopeRef.current.open || dropScopeRef.current.busy || dropScopeRef.current.projectId !== projectId) return;
          if (event.payload.type !== 'drop' || event.payload.paths.length === 0) return;
          const version = actionVersionRef.current;
          const dropVersion = ++dropVersionRef.current;
          const stillCurrent = () => !disposed
            && dropScopeRef.current.open
            && !dropScopeRef.current.busy
            && !recoveryPendingRef.current
            && dropVersionRef.current === dropVersion
            && dropScopeRef.current.projectId === projectId
            && actionVersionRef.current === version;
          void api
            .pathKinds(event.payload.paths)
            .then((selections) => {
              if (stillCurrent()) return importSelectionsRef.current(selections);
            })
            .catch((error) => {
              if (stillCurrent()) reportError(error);
            });
        });
        if (disposed) {
          stop();
        } else {
          unlisten = stop;
        }
      } catch {
        // Not running in the Tauri shell (browser harness): drops are unsupported.
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [open, projectId]);

  const handleAdd = async () => {
    const version = ++actionVersionRef.current;
    setMessage('');
    setMissingProject(false);
    if (mode === 'url') {
      const error = sourceUrlInputError(url);
      setUrlError(error ?? '');
      if (error) {
        urlRef.current?.focus();
        return;
      }
    }
    setLoading(true);
    try {
      if (mode === 'text') {
        await startTextSourceJob(requireProjectId(), title.trim() || 'Untitled note', text);
      } else if (mode === 'url') {
        await startUrlSourceJob(requireProjectId(), normalizeSourceUrl(url), title.trim() || undefined);
      } else if (mode === 'folder') {
        await importLocalSourceSelections(
          [{ path: folderPath, isDirectory: true }],
          {
            folderDestination: folderImportDestination,
            startLocalSourceJob: (path) => startLocalSourceJob(requireProjectId(), path),
            startFolderIndexJob: (folder) => startFolderIndexJob(requireProjectId(), folder),
            onImportFiles,
            onAddProjectFolder,
          },
        );
      }
      if (version === actionVersionRef.current) finishImport();
    } catch (error) {
      if (version === actionVersionRef.current) reportError(error, mode);
    } finally {
      if (version === actionVersionRef.current) setLoading(false);
    }
  };

  const disabled =
    loading || recoveryBusy ||
    (mode === 'text' && !text.trim()) ||
    (mode === 'url' && !normalizeSourceUrl(url)) ||
    (mode === 'folder' && !folderPath.trim());
  const showsManualAdd = mode === 'text' || mode === 'folder';
  const knownImportError = describeKnownArtifactImportError(message);
  const recoverableSelection = !loading && message && knownImportError?.recoveryEligible !== false
    && categorizeError(message) !== 'not_found' && retrySelections.length === 1
    && !retrySelections[0].isDirectory && /\.(xlsx|xlsm)$/i.test(retrySelections[0].path)
    ? retrySelections[0] : null;
  const recoverCopy = async () => {
    if (!recoverableSelection || recoveryPendingRef.current
      || !dropScopeRef.current.open || dropScopeRef.current.projectId !== projectId) return;
    recoveryPendingRef.current = true;
    const version = ++actionVersionRef.current;
    const recoveryStillCurrent = () => version === actionVersionRef.current
      && dropScopeRef.current.open && dropScopeRef.current.projectId === projectId;
    setRecoveryBusy(true);
    setRecoveryNotice('Validating a recovery copy. Cancel the save dialog to leave without saving.');
    setRecoveredPath(null);
    try {
      const feedback = await requestWorkbookRecovery(
        recoverableSelection.path,
        api.workbookRecoverCopy,
        recoveryStillCurrent,
      );
      if (feedback.kind === 'stale') {
        showInfo('Check the recovery destination', feedback.notice, { force: true });
        return;
      }
      setRecoveredPath(feedback.importPath);
      setRecoveryNotice(feedback.notice);
    } finally {
      recoveryPendingRef.current = false;
      setRecoveryBusy(false);
    }
  };
  const sourceFailureGuidance = messageOperation === 'url'
    ? 'Could not add this URL. Check the address and try again.'
    : messageOperation === 'text'
      ? 'Could not add this text. Your text has been kept; try again.'
      : 'Could not add this source. Try selecting it again, or check that it opens in its original app.';
  const displayedMessage = missingProject
    ? 'Select or create a Workroom project before adding Workroom sources.'
    : message === 'Cancellation requested. Some sources may already have been added; check your sources before retrying.'
    ? message
    : describeErrorSafely(message, sourceFailureGuidance);

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (recoveryBusy) return;
        if (!nextOpen && loading) {
          cancelImport();
          return;
        }
        onOpenChange(nextOpen);
      }}
    >
      <DialogContent
        className="max-h-[calc(100vh-2rem)] max-w-[min(920px,calc(100vw-2rem))] overflow-hidden border-border bg-popover p-0 shadow-2xl"
        onOpenAutoFocus={(event) => event.preventDefault()}
        aria-busy={loading}
      >
        <DialogHeader className="px-6 pt-6">
          <DialogTitle>Add Source</DialogTitle>
          <DialogDescription className="sr-only">
            Add text, URLs, files, or folders as sources for this project.
          </DialogDescription>
        </DialogHeader>

        <div className="min-h-0 overflow-y-auto px-6 py-4">
          <div className="space-y-4">
            <div
              className="flex min-h-[240px] flex-col items-center justify-center gap-5 rounded-md border border-dashed border-border bg-background-tertiary px-4 py-8 text-center"
              onDragOver={(event) => {
                event.preventDefault();
                event.dataTransfer.dropEffect = 'copy';
              }}
              onDrop={(event) => event.preventDefault()}
            >
              <div className="space-y-1">
                <div className="text-lg font-medium text-foreground">
                  {sourceOptions.localFolders ? 'Upload or drop files/folders' : 'Upload or drop files'}
                </div>
                <div className="text-xs text-muted-foreground">
                  {sourceOptions.localFolders
                    ? 'PDF, images, docs, spreadsheets, folders, and text'
                    : sourceOptions.blankSpreadsheets
                      ? 'Spreadsheets, documents, and slide decks'
                      : 'Documents, spreadsheets, slides, PDFs, and text files'}
                </div>
              </div>
              <div className="flex flex-wrap items-center justify-center gap-2">
                {sourceOptions.localFiles &&
                  (sourceOptions.localFolders && !isMacShell ? (
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <SourceChoiceButton
                          icon={loading ? <ImportSpinner /> : <UploadCloud className="h-4 w-4" />}
                          label={loading ? 'Importing…' : 'Local files or folders'}
                          disabled={loading}
                        />
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="center">
                        <DropdownMenuItem onSelect={() => void chooseFiles()}>
                          Choose files…
                        </DropdownMenuItem>
                        <DropdownMenuItem onSelect={() => void chooseFolder()}>
                          Choose folder…
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  ) : (
                    <SourceChoiceButton
                      icon={loading ? <ImportSpinner /> : <UploadCloud className="h-4 w-4" />}
                      label={
                        loading
                          ? 'Importing…'
                          : sourceOptions.localFolders
                            ? 'Local files or folders'
                            : 'Upload files'
                      }
                      onClick={() =>
                        void (sourceOptions.localFolders ? chooseLocalSources() : chooseFiles())
                      }
                      disabled={loading}
                    />
                  ))}
                {sourceOptions.urls && (
                  <SourceChoiceButton
                    icon={<Globe className="h-4 w-4" />}
                    label="Websites / YouTube"
                    onClick={() => setMode('url')}
                  />
                )}
                {sourceOptions.copiedText && (
                  <SourceChoiceButton
                    icon={<Clipboard className="h-4 w-4" />}
                    label="Copied text"
                    onClick={() => setMode('text')}
                  />
                )}
                {sourceOptions.blankSpreadsheets && onCreateBlankSpreadsheet && (
                  <SourceChoiceButton
                    icon={<FileSpreadsheet className="h-4 w-4" />}
                    label="Blank spreadsheet"
                    onClick={() =>
                      void createBlank(onCreateBlankSpreadsheet, 'Creating blank spreadsheet…')
                    }
                    disabled={loading}
                  />
                )}
                {onCreateBlankWord && (['docx', 'pdf'] as const).map((format) => (
                  <SourceChoiceButton key={format} icon={<FileText className="h-4 w-4" />} disabled={loading}
                    label={format === 'pdf' ? 'Blank PDF' : 'Blank Docx'}
                    onClick={() => void createBlank(() => onCreateBlankWord(format), 'Creating blank document…')} />
                ))}
                {sourceOptions.blankPresentations && onCreateBlankPresentation && (
                  <SourceChoiceButton
                    icon={<Presentation className="h-4 w-4" />}
                    label="Blank presentation"
                    onClick={() =>
                      void createBlank(onCreateBlankPresentation, 'Creating blank presentation…')
                    }
                    disabled={loading}
                  />
                )}
              </div>
              {loadingLabel && (
                <div
                  role="status"
                  aria-live="polite"
                  className="text-xs text-foreground-secondary"
                >
                  {loadingLabel}
                </div>
              )}
            </div>

            {mode === 'text' && (
              <Input
                ref={titleRef}
                placeholder="Source title"
                value={title}
                onChange={(e) => setTitle(e.target.value)}
              />
            )}

            {mode === 'text' && (
              <div className="space-y-2">
                <Textarea
                  ref={textRef}
                  className="min-h-[180px]"
                  placeholder="Paste notes, transcripts, research, or source text..."
                  value={text}
                  onChange={(e) => setText(e.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
                      event.preventDefault();
                      if (!disabled) void handleAdd();
                    }
                  }}
                />
                <div className="flex items-center justify-between gap-3 text-xs text-muted-foreground">
                  <span>{formatImportSize(text.length)}</span>
                  <div className="flex items-center gap-3">
                    {largeText && (
                      <span className="rounded-sm border border-amber-400/40 bg-amber-400/10 px-2 py-1 text-amber-200">
                        Large note: import will run in the background.
                      </span>
                    )}
                    <Button
                      type="button"
                      className="shrink-0"
                      onClick={() => void handleAdd()}
                      disabled={disabled}
                    >
                      {loading ? 'Adding...' : 'Add Source'}
                    </Button>
                  </div>
                </div>
              </div>
            )}

            {mode === 'url' && (
              <div className="rounded-md border border-primary/35 bg-background-tertiary p-3">
                <div className="flex flex-col gap-2 sm:flex-row">
                  <Input
                    ref={urlRef}
                    className="min-h-11 flex-1 text-base"
                    placeholder="Paste a website or YouTube URL"
                    value={url}
                    aria-invalid={urlError ? true : undefined}
                    aria-describedby={urlError ? urlErrorId : undefined}
                    onChange={(e) => {
                      setUrl(e.target.value);
                      setUrlError('');
                    }}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter') {
                        event.preventDefault();
                        if (!disabled) void handleAdd();
                      }
                    }}
                  />
                  <Button
                    type="button"
                    className="h-11 shrink-0"
                    onClick={() => void handleAdd()}
                    disabled={disabled}
                  >
                    {loading ? 'Adding...' : 'Add URL'}
                  </Button>
                </div>
                {urlError && (
                  <p id={urlErrorId} role="alert" className="mt-2 text-sm text-destructive">
                    {urlError}
                  </p>
                )}
                <Input
                  ref={titleRef}
                  className="mt-2"
                  placeholder="Optional source title"
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                />
                <div className="mt-2 text-xs text-muted-foreground">
                  {url.trim()
                    ? `Will import ${normalizeSourceUrl(url)}`
                    : 'Web pages and YouTube links import in the background.'}
                </div>
              </div>
            )}

            {mode === 'folder' && (
              <div className="space-y-2">
                <div className="flex gap-2">
                  <Input
                    ref={folderRef}
                    className="flex-1"
                    placeholder="/path/to/research-folder"
                    value={folderPath}
                    onChange={(e) => setFolderPath(e.target.value)}
                  />
                  <Button
                    type="button"
                    variant="outline"
                    onClick={() => void chooseFolder()}
                  >
                    Browse
                  </Button>
                </div>
                <div className="text-xs text-muted-foreground">
                  {folderPath
                    ? `${basename(folderPath)} is ready as a ${folderImportDestination === 'research' ? 'research' : 'project'} source folder.`
                    : `Choose a folder to make it available as a ${folderImportDestination === 'research' ? 'research' : 'project'} source.`}
                </div>
              </div>
            )}

            {sourceOptions.trustedDomains && projectId && (
              <div className="border-t border-border pt-4">
                <div className="mb-2 text-[11px] font-semibold uppercase tracking-wide text-foreground-secondary">
                  Trusted domains
                </div>
                <TrustedSourcesPopover projectId={projectId} />
              </div>
            )}

            {message && (
              <div className="whitespace-pre-line rounded-md border border-border bg-background-tertiary p-3 text-sm text-foreground">
                {knownImportError?.message ?? displayedMessage}
                {knownImportError && (
                  <details className="mt-2 text-xs text-foreground-secondary">
                    <summary>Import details</summary>
                    <p>Diagnostic reference: {knownImportError.diagnosticCode}</p>
                  </details>
                )}
              </div>
            )}
            {recoverableSelection && !recoveredPath && (
              <p className="text-sm text-foreground-secondary">
                Recover a copy can repair missing relationship namespace declarations in some older workbooks. It refuses signed or ambiguous packages and saves a new file without replacing the original. The file's structure does not prove who created it.
              </p>
            )}
            {recoveryNotice && <p role="status" aria-live="polite" className="text-sm text-foreground">{recoveryNotice}</p>}
          </div>
        </div>

        <DialogFooter className="border-t border-border px-6 py-4">
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              if (loading) {
                cancelImport();
              } else {
                onOpenChange(false);
              }
            }}
            disabled={cancelling || recoveryBusy}
          >
            {loading ? (cancelling ? 'Cancelling…' : 'Cancel import') : 'Cancel'}
          </Button>
          {!loading && !recoveryBusy && retrySelections.length > 0 && message && (
            <Button
              type="button"
              onClick={() => void (knownImportError ? chooseFiles() : importSelections(retrySelections))}
            >
              {knownImportError ? 'Choose another file' : 'Retry import'}
            </Button>
          )}
          {recoverableSelection && !recoveredPath && (
            <Button type="button" variant="outline" disabled={recoveryBusy} onClick={() => void recoverCopy()}>
              {recoveryBusy ? 'Recovering copy…' : 'Recover a copy'}
            </Button>
          )}
          {recoveredPath && !recoveryBusy && (
            <Button type="button" onClick={() => void importFiles([recoveredPath])}>Import recovered copy</Button>
          )}
          {showsManualAdd && (
            <Button type="button" onClick={handleAdd} disabled={disabled}>
              {loading ? 'Queueing...' : 'Add Source'}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

const SourceChoiceButton = forwardRef<
  HTMLButtonElement,
  { icon: ReactNode; label: string } & ButtonHTMLAttributes<HTMLButtonElement>
>(({ icon, label, ...props }, ref) => (
  <button
    ref={ref}
    type="button"
    className="inline-flex h-10 items-center gap-2 rounded-full border border-border bg-background px-4 text-sm font-medium text-foreground hover:border-accent hover:text-accent disabled:cursor-not-allowed disabled:opacity-60"
    {...props}
  >
    {icon}
    {label}
  </button>
));
SourceChoiceButton.displayName = 'SourceChoiceButton';

function ImportSpinner() {
  return (
    <span
      aria-hidden="true"
      className="h-4 w-4 animate-spin rounded-full border-2 border-b-status-green border-l-status-yellow border-r-cyan-300 border-t-primary motion-reduce:animate-none"
      data-testid="source-import-spinner"
    />
  );
}
