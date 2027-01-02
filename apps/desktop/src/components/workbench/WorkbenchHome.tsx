import { useEffect, useState } from 'react';
import { FileText, MoreHorizontal, Presentation, Table2, Trash2 } from 'lucide-react';
import { AddGrSourceDialog } from '@/components/gr/AddGrSourceDialog';
import { AddSourcesButton } from '@/components/gr/AddSourcesButton';
import { WORKBENCH_SOURCE_DIALOG_OPTIONS } from './workbenchSourceDialogOptions';
import { suppressNativeContextMenu } from '@/lib/nativeContextMenu';
import type { LocalFileImportControl } from '@/lib/grSourceImport';
import {
  deleteWorkbenchSession,
  listWorkbenchSessions,
  peekWorkbenchSessions,
} from '@/lib/services/workbenchService';
import { confirmAction } from '@/lib/confirmAction';
import { timeAgo } from '@/lib/time';
import type { WorkbenchSession, WorkbenchMode } from '@/lib/workbench';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { useProjectStore } from '@/stores/projectStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';
import { focusDetachedTab } from '@/lib/services/workbenchWindow';

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

function iconForMode(mode: WorkbenchMode) {
  if (mode === 'spreadsheet') return Table2;
  if (mode === 'word') return FileText;
  return Presentation;
}

/**
 * Workbench's no-session view: the import affordance plus a list of recent
 * Workbench sessions across every project. Clicking a row rebinds the
 * workspace to that session through the same upsert + kind + activate path
 * the host's mount effect uses.
 *
 * The list is deliberately NOT scoped to the active project: the active
 * project follows Workroom's selection, and scoping made switching projects
 * in Workroom look like Workbench history was wiped. Rows carry the project
 * name instead.
 *
 * The fetched list lives in LOCAL state on purpose: store-upserting the
 * items would auto-activate one per project:kind key
 * (surfaceSessionStore.upsertWorkbenchSession) and dismiss this view.
 */
export function WorkbenchHome({
  activeProjectId,
  onImportFiles,
  onCreateBlankSpreadsheet,
  onCreateBlankPresentation,
  onCreateBlankWord,
  onOpenSession,
}: {
  activeProjectId: string | null | undefined;
  onImportFiles: (
    paths: string[],
    control?: LocalFileImportControl
  ) => Promise<void> | void;
  onCreateBlankSpreadsheet: () => Promise<boolean> | boolean;
  onCreateBlankWord: (format: "pdf" | "docx") => Promise<boolean>;
  onCreateBlankPresentation: () => Promise<boolean> | boolean;
  onOpenSession: (session: WorkbenchSession) => void;
}) {
  const [sourceDialogOpen, setSourceDialogOpen] = useState(false);
  // null = not yet loaded; [] = loaded and empty.
  const [sessions, setSessions] = useState<WorkbenchSession[] | null>(() =>
    peekWorkbenchSessions({})
  );
  const projects = useProjectStore((state) => state.projects);
  const [loadFailed, setLoadFailed] = useState(false);
  const [deletingSessionId, setDeletingSessionId] = useState<string | null>(null);
  const detached = useWorkbenchTabsStore((state) => state.detached);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const removeWorkbenchSession = useSurfaceSessionStore(
    (state) => state.removeWorkbenchSession
  );

  const deleteSession = async (session: WorkbenchSession) => {
    if (
      !(await confirmAction(
        `Delete "${session.title}" from GlassWork?\n\nThis removes its Workbench history and GlassWork model data. The original file on disk will not be deleted.`,
        'Delete'
      ))
    ) {
      return;
    }
    setDeleteError(null);
    setDeletingSessionId(session.id);
    try {
      await deleteWorkbenchSession(session);
      setSessions((current) => current?.filter((item) => item.id !== session.id) ?? []);
      removeWorkbenchSession(session.id);
    } catch (error) {
      setDeleteError(error instanceof Error ? error.message : String(error));
    } finally {
      setDeletingSessionId(null);
    }
  };

  useEffect(() => {
    setLoadFailed(false);
    // Surface hydration usually populated this cache already. Paint it now,
    // then reconcile with SQLite without flashing "Loading sessions…".
    const cached = peekWorkbenchSessions({});
    setSessions(cached);
    let cancelled = false;
    void listWorkbenchSessions({})
      .then((items) => {
        if (cancelled) return;
        // Backend already orders updated_at DESC; sort defensively so the
        // newest-first contract never depends on the transport.
        setSessions([...items].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt)));
      })
      .catch(() => {
        if (cancelled) return;
        // A failed list is NOT an empty history: keep the empty-state copy
        // honest and name the failure instead.
        setSessions([]);
        setLoadFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <div
      className="flex h-full min-h-0 flex-col bg-transparent"
      onContextMenu={suppressNativeContextMenu}
      data-testid="workbench-home"
    >
      <div className="flex min-h-0 flex-1 items-start justify-center overflow-y-auto p-8">
        <div className="w-full max-w-3xl overflow-hidden">
          <div className="flex flex-col gap-2 px-6 py-5">
            <AddSourcesButton
              className="w-auto self-start px-3"
              onClick={() => setSourceDialogOpen(true)}
            />
            <div className="text-sm text-muted-foreground">
              Add a local or cloud file and Workbench will choose the right document workspace.
            </div>
            <div className="text-xs text-muted-foreground">
              Workbench supports spreadsheets, Word and text documents, PDFs, and slide decks.
            </div>
          </div>
          <div className="flex flex-col px-6 pb-5">
            <div className="mb-2 text-xs font-medium text-muted-foreground">
              Recent Workbench sessions
            </div>
            {deleteError && (
              <div className="mb-2 rounded-md border border-destructive/35 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                Could not delete the Workbench session: {deleteError}
              </div>
            )}
            {sessions === null ? (
              <div className="text-sm text-muted-foreground">Loading sessions...</div>
            ) : loadFailed ? (
              <div className="text-sm text-muted-foreground">Could not load sessions.</div>
            ) : sessions.length === 0 ? (
              <div className="text-sm text-muted-foreground">No Workbench sessions yet.</div>
            ) : (
              sessions.map((item) => {
                const Icon = iconForMode(item.kind);
                const projectName = item.projectId
                  ? projects.find((project) => project.id === item.projectId)?.name
                  : undefined;
                return (
                  <div
                    key={item.id}
                    className="group/workbench-session flex min-h-10 items-center rounded-md text-sm text-foreground-secondary hover:bg-background-hover hover:text-foreground"
                  >
                    <button
                      type="button"
                      className="flex min-w-0 flex-1 items-center gap-3 px-2 py-2 text-left"
                      onClick={() => {
                        if (!focusDetachedTab(item.id)) onOpenSession(item);
                      }}
                      data-testid="workbench-home-session"
                    >
                      <Icon className="h-4 w-4 shrink-0 text-primary" />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate">{item.title}</span>
                        <span className="block truncate text-xs text-muted-foreground">
                          {item.sourcePath ? basename(item.sourcePath) : 'New project document'}
                          {projectName && ` · ${projectName}`}
                        </span>
                      </span>
                      <span className="shrink-0 text-xs text-muted-foreground group-hover/workbench-session:hidden">
                        {detached.has(item.id) ? 'Open in window' : timeAgo(item.updatedAt)}
                      </span>
                    </button>
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <button
                          type="button"
                          className="mr-2 hidden shrink-0 rounded p-1.5 text-muted-foreground hover:bg-background-hover hover:text-foreground group-hover/workbench-session:block data-[state=open]:block"
                          title={`Actions for ${item.title}`}
                          aria-label={`Actions for ${item.title}`}
                          data-testid="workbench-home-session-actions"
                        >
                          <MoreHorizontal className="h-4 w-4" />
                        </button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" className="w-48">
                        <DropdownMenuItem
                          onSelect={() => window.setTimeout(() => void deleteSession(item), 0)}
                          disabled={deletingSessionId === item.id || detached.has(item.id)}
                          className="text-destructive focus:text-destructive"
                        >
                          <Trash2 className="mr-2 h-3.5 w-3.5" />
                          Delete document…
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </div>
                );
              })
            )}
          </div>
        </div>
      </div>
      <AddGrSourceDialog
        open={sourceDialogOpen}
        onOpenChange={setSourceDialogOpen}
        projectId={activeProjectId ?? null}
        initialMode="file"
        sourceOptions={WORKBENCH_SOURCE_DIALOG_OPTIONS}
        onImportFiles={onImportFiles}
        onCreateBlankSpreadsheet={onCreateBlankSpreadsheet}
        onCreateBlankPresentation={onCreateBlankPresentation}
        onCreateBlankWord={onCreateBlankWord}
      />
    </div>
  );
}
