import type { Project, ProjectFileDiscovery, Session } from '@/lib/ipc/core';
import type { GrSource } from '@/lib/ipc/research';
import { useState, useMemo, useEffect, useCallback, useRef } from 'react';
import {
  Plus,
  Pin,
  PinOff,
  ChevronDown,
  ChevronRight,
  MoreHorizontal,
  Edit3,
  Trash2,
  MessageSquare,
  MessageSquarePlus,
  Loader2,
  FileText,
  Folder,
  Link,
  Table2,
} from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import {
  AddGrSourceDialog,
  type GrSourceMode,
} from '@/components/gr/AddGrSourceDialog';
import { AddSourcesButton } from '@/components/gr/AddSourcesButton';
import { useNavigationStore } from '@/stores/navigationStore';
import { useGrStore } from '@/stores/grStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useSessionStore, workroomComposerKey } from '@/stores/sessionStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useAgentStore } from '@/stores/agentStore';
import { confirmAction } from '@/lib/confirmAction';
import { api } from '@/lib/tauri';
import {
  ensureThreadForSession,
  pinThread as pinConversationThread,
  renameThread as renameConversationThread,
  reorderThread as reorderConversationThread,
} from '@/lib/services/conversationService';
import { createWorkbenchSession, listWorkbenchSessions } from '@/lib/services/workbenchService';
import { focusDetachedTab } from '@/lib/services/workbenchWindow';
import type { WorkbenchSession } from '@/lib/workbench';
import {
  reconcileWorkroomSources,
  type WorkroomSpreadsheetModelSource,
} from '@/lib/workroomModelSources';
import { isRuntimeSessionId } from '@/lib/services/threadRuntime';
import { openFileViaOs, revealFileInFolder } from '@/lib/fileOpen';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';
import { compactTimeAgo, timeAgo } from '@/lib/time';

const PIN_LIMIT = 3;

type RenameTarget =
  | { kind: 'project'; id: string; currentName: string }
  | { kind: 'thread'; id: string; currentName: string };

type SidebarDrag =
  | {
      kind: 'project';
      sourceId: string;
      sourcePinned: boolean;
      startX: number;
      startY: number;
      active: boolean;
    }
  | {
      kind: 'thread';
      sourceId: string;
      projectId: string;
      sourceStarred: boolean;
      startX: number;
      startY: number;
      active: boolean;
    };

type SidebarDropIndicator =
  | { kind: 'project'; targetId: string; placement: 'before' | 'after' }
  | { kind: 'thread'; targetId: string; projectId: string; placement: 'before' | 'after' };

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

function uniqueProjectName(baseName: string, projects: Project[]): string {
  const cleanBase = baseName.trim() || 'Project';
  const existingNames = new Set(projects.map((project) => project.name));
  if (!existingNames.has(cleanBase)) return cleanBase;

  let suffix = 2;
  while (existingNames.has(`${cleanBase} ${suffix}`)) {
    suffix += 1;
  }
  return `${cleanBase} ${suffix}`;
}

function sourceDetailForDisplay(source: GrSource): string {
  const backend = source.metadata?.extractionBackend;
  const staticLabel = source.metadata?.staticSnapshot ? 'static copy' : null;
  const size = typeof source.metadata?.byteSize === 'number' ? compactBytes(source.metadata.byteSize) : null;
  return [source.status, source.sourceType, backend, staticLabel, size]
    .filter(Boolean)
    .join(' · ') || source.locator;
}

function compactBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function moveById<T>(
  items: T[],
  getId: (item: T) => string,
  draggedId: string,
  targetId: string,
  placement: 'before' | 'after' = 'before'
): T[] | null {
  if (draggedId === targetId) return null;
  const from = items.findIndex((item) => getId(item) === draggedId);
  const to = items.findIndex((item) => getId(item) === targetId);
  if (from < 0 || to < 0) return null;
  const next = [...items];
  const [moved] = next.splice(from, 1);
  const targetIndex = next.findIndex((item) => getId(item) === targetId);
  if (targetIndex < 0) return null;
  next.splice(placement === 'after' ? targetIndex + 1 : targetIndex, 0, moved);
  return next;
}

export function SourcesSidebar() {
  const { activeProjectId, sidebarCollapsed, setActiveProject, setActiveSession, setActiveTab } =
    useNavigationStore();
  const activeSessionId = useNavigationStore((state) => state.activeSessionId.workroom);
  const { projects, createProject, updateProject, deleteProject, toggleCollapsed, reorderProjects } = useProjectStore();
  const sessions = useSessionStore((state) => state.sessions);
  const createSession = useSessionStore((state) => state.createSession);
  const updateSession = useSessionStore((state) => state.updateSession);
  const renameSession = useSessionStore((state) => state.renameSession);
  const deleteSession = useSessionStore((state) => state.deleteSession);
  const toggleStarSession = useSessionStore((state) => state.toggleStarSession);
  const settings = useSettingsStore((state) => state.settings);
  const runMode = useSurfaceSessionStore((state) => state.runMode);
  const setRunMode = useSurfaceSessionStore((state) => state.setRunMode);
  const fetchGrSnapshot = useGrStore((state) => state.fetchSnapshot);
  const deleteGrSource = useGrStore((state) => state.deleteSource);
  const deleteGrSources = useGrStore((state) => state.deleteSources);
  const upsertWorkbenchSession = useSurfaceSessionStore(
    (state) => state.upsertWorkbenchSession
  );
  const grSnapshot = useGrStore((state) =>
    activeProjectId.workroom ? state.snapshots[activeProjectId.workroom] : undefined
  );

  const [creatingProject, setCreatingProject] = useState(false);
  const [sourceDialogOpen, setSourceDialogOpen] = useState(false);
  const [sourceDialogMode, setSourceDialogMode] = useState<GrSourceMode>('file');
  const [sourceDialogProjectId, setSourceDialogProjectId] = useState<string | null>(null);
  const [renameTarget, setRenameTarget] = useState<RenameTarget | null>(null);
  const dragRef = useRef<SidebarDrag | null>(null);
  const dropIndicatorRef = useRef<SidebarDropIndicator | null>(null);
  const suppressClickRef = useRef(false);
  const [dropIndicator, setDropIndicator] = useState<SidebarDropIndicator | null>(null);
  const [collapsedSourceLists, setCollapsedSourceLists] = useState<Record<string, boolean>>({});
  const [workbenchSessions, setWorkbenchSessions] = useState<WorkbenchSession[]>([]);
  const [discoveredFiles, setDiscoveredFiles] = useState<ProjectFileDiscovery[]>([]);

  const sessionsByProject = useMemo(() => {
    const grouped: Record<string, typeof sessions> = {};
    for (const session of sessions) {
      if (session.surface !== 'workroom' || !session.projectId || session.sessionType === 'terminal') {
        continue;
      }
      grouped[session.projectId] = [...(grouped[session.projectId] ?? []), session];
    }
    for (const projectId of Object.keys(grouped)) {
      grouped[projectId].sort((a, b) => {
        if (a.starred !== b.starred) return a.starred ? -1 : 1;
        if (a.sortOrder !== b.sortOrder) return a.sortOrder - b.sortOrder;
        return b.lastActivityAt.localeCompare(a.lastActivityAt);
      });
    }
    return grouped;
  }, [sessions]);

  const { pinned, recent } = useMemo(
    () => ({
      pinned: projects.filter((p) => p.pinned).slice(0, PIN_LIMIT),
      recent: projects.filter((p) => !p.pinned),
    }),
    [projects]
  );
  // Workroom chat threads with no project: scratch-composer threads plus
  // orphans whose project was deleted (sessions.project_id is ON DELETE SET
  // NULL). Rendered as their own section below the projects.
  const unassignedSessions = useMemo(
    () =>
      sessions
        .filter(
          (session) =>
            session.surface === 'workroom' &&
            session.sessionType === 'chat' &&
            !session.projectId &&
            // Agent-internal sessions (Workmate run threads, the global
            // Chat) are not Workroom threads.
            !isRuntimeSessionId(session.id)
        )
        .sort((a, b) => b.lastActivityAt.localeCompare(a.lastActivityAt)),
    [sessions]
  );
  const [unassignedCollapsed, setUnassignedCollapsed] = useState(true);
  // Purging a thread is a real round trip (ledger cascade) — the trash
  // swaps to a spinner so the click visibly took (product decision, 2026-08-12).
  const [unassignedDeleting, setUnassignedDeleting] = useState<Record<string, true>>({});
  const [deletingAllUnassigned, setDeletingAllUnassigned] = useState(false);
  const groundedActive = runMode === 'grounded_research';
  const grSources = grSnapshot?.sources;
  const {
    spreadsheetModels,
    discoveredSpreadsheets: availableSpreadsheets,
    availableFiles,
    indexedSources,
  } = useMemo(
    () => reconcileWorkroomSources(workbenchSessions, grSources ?? [], discoveredFiles),
    [workbenchSessions, discoveredFiles, grSources]
  );

  useEffect(() => {
    if (!activeProjectId.workroom) return;
    void fetchGrSnapshot(activeProjectId.workroom);
  }, [activeProjectId.workroom, fetchGrSnapshot]);

  useEffect(() => {
    const projectId = activeProjectId.workroom;
    setWorkbenchSessions([]);
    setDiscoveredFiles([]);
    if (!projectId) return;
    let cancelled = false;
    void listWorkbenchSessions({ projectId, kind: 'spreadsheet' })
      .then((items) => {
        if (!cancelled) setWorkbenchSessions(items);
      })
      .catch(() => {
        if (!cancelled) setWorkbenchSessions([]);
      });
    void api.projectDiscoverFiles(projectId)
      .then((items) => {
        if (!cancelled) setDiscoveredFiles(items);
      })
      .catch(() => {
        if (!cancelled) setDiscoveredFiles([]);
      });
    return () => {
      cancelled = true;
    };
  }, [activeProjectId.workroom]);

  // Project discovery is a metadata-only directory scan. Refresh when the
  // user returns from Finder/Explorer instead of running a permanent file
  // watcher or polling loop while GlassWork is idle.
  useEffect(() => {
    const projectId = activeProjectId.workroom;
    if (!projectId) return;
    let cancelled = false;
    let inFlight = false;
    let lastRefreshAt = 0;
    const refresh = () => {
      if (inFlight || Date.now() - lastRefreshAt < 750) return;
      inFlight = true;
      lastRefreshAt = Date.now();
      void api.projectDiscoverFiles(projectId)
        .then((items) => {
          if (!cancelled && activeProjectId.workroom === projectId) setDiscoveredFiles(items);
        })
        .catch(() => {})
        .finally(() => {
          inFlight = false;
        });
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === 'visible') refresh();
    };
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => {
      cancelled = true;
      window.removeEventListener('focus', refresh);
      document.removeEventListener('visibilitychange', onVisibilityChange);
    };
  }, [activeProjectId.workroom]);

  const openSpreadsheetModel = useCallback((session: WorkbenchSession) => {
    if (focusDetachedTab(session.id)) return;
    upsertWorkbenchSession(session);
    setActiveTab('workbench');
  }, [setActiveTab, upsertWorkbenchSession]);

  const openDiscoveredSpreadsheet = useCallback(async (
    projectId: string,
    discovery: ProjectFileDiscovery
  ) => {
    try {
      const imported = await api.artifactModeImport({ kind: 'spreadsheet', path: discovery.path });
      const session = await createWorkbenchSession({
        projectId,
        kind: 'spreadsheet',
        sourcePath: imported.path,
        title: imported.title || discovery.title,
        importModel: {
          format: imported.format,
          convertedFrom: imported.convertedFrom,
          summary: imported.summary,
          textPreview: imported.textPreview,
          spreadsheet: imported.spreadsheet ?? null,
          document: imported.document ?? null,
          slides: imported.slides ?? null,
        },
      });
      setWorkbenchSessions((current) => [session, ...current.filter((item) => item.id !== session.id)]);
      upsertWorkbenchSession(session);
      setActiveTab('workbench');
    } catch (error) {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not open spreadsheet in Workbench',
        {
          force: true,
          unknownMessage: 'Could not open this workbook. Try selecting it again, or check that it opens in another spreadsheet app.',
        }
      );
    }
  }, [setActiveTab, upsertWorkbenchSession]);

  const openDiscoveredFile = useCallback((
    projectId: string,
    discovery: ProjectFileDiscovery
  ) => {
    void openFileViaOs(discovery.path, { projectId });
  }, []);

  const moveProject = useCallback(async (
    sourceProjectId: string,
    targetProjectId: string,
    placement: 'before' | 'after'
  ) => {
    const next = moveById(projects, (project) => project.id, sourceProjectId, targetProjectId, placement);
    if (!next) return;
    try {
      await reorderProjects(next.map((project, index) => [project.id, index]));
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to reorder projects');
    }
  }, [projects, reorderProjects]);

  const moveThread = useCallback(async (
    projectId: string,
    sourceSessionId: string,
    targetSessionId: string,
    placement: 'before' | 'after'
  ) => {
    const allProjectSessions = sessionsByProject[projectId] ?? [];
    const next = moveById(
      allProjectSessions,
      (session) => session.id,
      sourceSessionId,
      targetSessionId,
      placement
    );
    if (!next) return;
    const ordered = next.map((session, index) => ({ ...session, sortOrder: index + 1 }));
    useSessionStore.setState((state) => ({
      sessions: state.sessions.map((session) =>
        ordered.find((entry) => entry.id === session.id) ?? session
      ),
    }));
    try {
      await Promise.all(ordered.map(async (session) => {
        await updateSession(session);
        await ensureThreadForSession(session, runMode, true);
        const ledgerSortOrder = ordered.length - (session.sortOrder - 1);
        await reorderConversationThread({ threadId: session.id, sortOrder: ledgerSortOrder });
      }));
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to reorder threads');
    }
  }, [runMode, sessionsByProject, updateSession]);

  const setDropTarget = useCallback((next: SidebarDropIndicator | null) => {
    dropIndicatorRef.current = next;
    setDropIndicator(next);
  }, []);

  const consumeSuppressedClick = useCallback(() => {
    if (!suppressClickRef.current) return false;
    suppressClickRef.current = false;
    return true;
  }, []);

  const suppressOnlyTheDragClick = useCallback(() => {
    suppressClickRef.current = true;
    window.setTimeout(() => {
      suppressClickRef.current = false;
    }, 0);
  }, []);

  const beginProjectDrag = useCallback((event: React.PointerEvent, project: Project) => {
    if (event.button !== 0 || (event.target as HTMLElement).closest('[data-no-sidebar-drag]')) return;
    dragRef.current = {
      kind: 'project',
      sourceId: project.id,
      sourcePinned: project.pinned,
      startX: event.clientX,
      startY: event.clientY,
      active: false,
    };
  }, []);

  const beginThreadDrag = useCallback((event: React.PointerEvent, sessionId: string, projectId: string, starred: boolean) => {
    if (event.button !== 0 || (event.target as HTMLElement).closest('[data-no-sidebar-drag]')) return;
    dragRef.current = {
      kind: 'thread',
      sourceId: sessionId,
      projectId,
      sourceStarred: starred,
      startX: event.clientX,
      startY: event.clientY,
      active: false,
    };
  }, []);

  useEffect(() => {
    const clearDragChrome = () => {
      document.body.style.cursor = '';
      document.body.style.userSelect = '';
    };

    const rowPlacement = (element: HTMLElement, clientY: number): 'before' | 'after' => {
      const rect = element.getBoundingClientRect();
      return clientY > rect.top + rect.height / 2 ? 'after' : 'before';
    };

    const handlePointerMove = (event: PointerEvent) => {
      const drag = dragRef.current;
      if (!drag) return;

      const distance = Math.hypot(event.clientX - drag.startX, event.clientY - drag.startY);
      if (!drag.active && distance < 5) return;
      if (!drag.active) {
        drag.active = true;
        document.body.style.cursor = 'grabbing';
        document.body.style.userSelect = 'none';
      }
      event.preventDefault();

      const target = document.elementFromPoint(event.clientX, event.clientY);
      if (!(target instanceof Element)) {
        setDropTarget(null);
        return;
      }

      if (drag.kind === 'project') {
        const row = target.closest<HTMLElement>('[data-sidebar-project-id]');
        const targetId = row?.dataset.sidebarProjectId;
        const targetPinned = row?.dataset.sidebarProjectPinned === 'true';
        if (!row || !targetId || targetId === drag.sourceId || targetPinned !== drag.sourcePinned) {
          setDropTarget(null);
          return;
        }
        setDropTarget({
          kind: 'project',
          targetId,
          placement: rowPlacement(row, event.clientY),
        });
        return;
      }

      const row = target.closest<HTMLElement>('[data-sidebar-thread-id]');
      const targetId = row?.dataset.sidebarThreadId;
      const targetProjectId = row?.dataset.sidebarThreadProjectId;
      const targetStarred = row?.dataset.sidebarThreadStarred === 'true';
      if (
        !row ||
        !targetId ||
        !targetProjectId ||
        targetId === drag.sourceId ||
        targetProjectId !== drag.projectId ||
        targetStarred !== drag.sourceStarred
      ) {
        setDropTarget(null);
        return;
      }
      setDropTarget({
        kind: 'thread',
        projectId: targetProjectId,
        targetId,
        placement: rowPlacement(row, event.clientY),
      });
    };

    const handlePointerUp = () => {
      const drag = dragRef.current;
      const target = dropIndicatorRef.current;
      dragRef.current = null;
      setDropTarget(null);
      clearDragChrome();
      if (drag?.active) {
        suppressOnlyTheDragClick();
      }
      if (!drag?.active || !target) return;

      if (drag.kind === 'project' && target.kind === 'project') {
        void moveProject(drag.sourceId, target.targetId, target.placement);
      }
      if (drag.kind === 'thread' && target.kind === 'thread') {
        void moveThread(drag.projectId, drag.sourceId, target.targetId, target.placement);
      }
    };

    const handlePointerCancel = () => {
      dragRef.current = null;
      setDropTarget(null);
      clearDragChrome();
    };

    document.addEventListener('pointermove', handlePointerMove);
    document.addEventListener('pointerup', handlePointerUp);
    document.addEventListener('pointercancel', handlePointerCancel);
    return () => {
      document.removeEventListener('pointermove', handlePointerMove);
      document.removeEventListener('pointerup', handlePointerUp);
      document.removeEventListener('pointercancel', handlePointerCancel);
      clearDragChrome();
    };
  }, [moveProject, moveThread, setDropTarget, suppressOnlyTheDragClick]);

  const togglePin = async (project: Project) => {
    if (!project.pinned) {
      const currentPinned = projects.filter((p) => p.pinned).length;
      if (currentPinned >= PIN_LIMIT) {
        showError(
          new Error(`You can pin up to ${PIN_LIMIT} projects. Unpin one first.`),
          'Pin limit reached',
          { force: true }
        );
        return;
      }
    }
    try {
      await updateProject({ ...project, pinned: !project.pinned });
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to update project');
    }
  };

  const openProject = async (project: Project) => {
    setActiveProject('workroom', project.id);
    if (project.collapsed) {
      await toggleCollapsed(project.id);
    }
  };

  const revealProjectFolder = async (project: Project) => {
    await revealFileInFolder(project.workingDirectory);
  };

  const createProjectFromFolder = async () => {
    if (creatingProject) return;
    setCreatingProject(true);
    try {
      const [{ open }, defaultPath] = await Promise.all([
        import('@tauri-apps/plugin-dialog'),
        api.defaultProjectRoot().catch(() => undefined),
      ]);
      const selected = await open({
        directory: true,
        title: 'Choose a project folder',
        defaultPath,
      });
      if (!selected || Array.isArray(selected)) return;

      const projectName = uniqueProjectName(basename(selected), projects);
      const project = await createProject(projectName, selected, 'workroom');
      setActiveProject('workroom', project.id);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not create project');
    } finally {
      setCreatingProject(false);
    }
  };

  /** Start a fresh sub-conversation under the project and jump to it. */
  const newThread = async (project: Project) => {
    const provider = settings?.defaultProvider;
    if (!provider?.providerType || !provider?.model) {
      showError(
        new Error('Configure a default model in Settings → Models first.'),
        'No model configured'
      );
      return;
    }
    try {
      const created = await createSession(
        'New thread',
        'chat',
        project.workingDirectory || null,
        { type: provider.providerType, model: provider.model, baseUrl: provider.baseUrl, apiKeyId: provider.providerType },
        'workroom',
        project.id
      );
      setActiveProject('workroom', project.id);
      setActiveSession('workroom', created.id);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not create thread');
    }
  };

  const submitRename = async (name: string) => {
    const target = renameTarget;
    if (!target) return;
    const nextName = name.trim();
    if (!nextName || nextName === target.currentName) {
      setRenameTarget(null);
      return;
    }
    try {
      if (target.kind === 'project') {
        const project = useProjectStore.getState().projects.find((entry) => entry.id === target.id);
        if (!project) throw new Error('Project was not found.');
        await updateProject({ ...project, name: nextName });
      } else {
        const session = useSessionStore.getState().sessions.find((entry) => entry.id === target.id);
        await renameSession(target.id, nextName);
        if (session) {
          await ensureThreadForSession({ ...session, name: nextName }, runMode, true);
        }
        await renameConversationThread({ threadId: target.id, title: nextName });
      }
      setRenameTarget(null);
    } catch (e) {
      showError(
        e instanceof Error ? e : new Error(String(e)),
        target.kind === 'project' ? 'Failed to rename project' : 'Failed to rename thread'
      );
    }
  };

  const removeProject = async (project: Project) => {
    // Spell out the consequences (product decision, 2026-08-12): threads survive —
    // sessions.project_id is ON DELETE SET NULL — and land in the "Other
    // threads" section; GR knowledge rows CASCADE away for good. Count with
    // the same predicate the Other-threads section uses, so N matches what
    // the user will actually find there.
    const movingThreads = useSessionStore
      .getState()
      .sessions.filter(
        (session) =>
          session.projectId === project.id &&
          session.surface === 'workroom' &&
          session.sessionType === 'chat' &&
          !isRuntimeSessionId(session.id)
      ).length;
    const threadLine =
      movingThreads === 0
        ? 'It has no threads.'
        : `Its ${movingThreads} thread${movingThreads === 1 ? '' : 's'} will move to "Other threads" at the bottom of this sidebar. ${movingThreads === 1 ? 'It stays' : 'They stay'} readable there, but cannot be moved back into a project.`;
    const confirmed = await confirmAction(
      `Delete "${project.name}"?\n\n${threadLine}\n\nIts sources are removed from GlassWork permanently and cannot be recovered; files inside the project folder stay on disk. Run history stays in Run history.`,
      'Delete'
    );
    if (!confirmed) return;
    const deletingActiveProject = activeProjectId.workroom === project.id;
    // Grounded Research provisions its default workspace whenever it is
    // engaged without an active project. Disengage before deleting the
    // selected project so the successful delete is not immediately undone by
    // provisioning effect.
    const composerKey = workroomComposerKey(project.id);
    if (deletingActiveProject && groundedActive) {
      setRunMode(composerKey, 'work');
    }
    try {
      await deleteProject(project.id);
      if (deletingActiveProject) {
        setActiveSession('workroom', null);
        setActiveProject('workroom', null);
      }
    } catch (e) {
      if (deletingActiveProject && groundedActive) {
        setRunMode(composerKey, runMode);
      }
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to delete project');
    }
  };

  const removeThread = async (sessionId: string, name: string) => {
    if (!(await confirmAction(`Delete the thread "${name}"?`, 'Delete'))) return;
    const session = useSessionStore.getState().sessions.find((entry) => entry.id === sessionId);
    try {
      if (session) {
        await ensureThreadForSession(session, runMode, true);
      }
      await deleteSession(sessionId, 'archive');
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to delete thread');
    }
  };

  const purgeUnassignedThread = async (sessionId: string) => {
    await deleteSession(sessionId, 'purge');
    if (activeSessionId === sessionId) setActiveSession('workroom', null);
  };

  const removeUnassignedThread = async (sessionId: string, name: string) => {
    if (unassignedDeleting[sessionId] || deletingAllUnassigned) return;
    const confirmed = await confirmAction(
      `Permanently delete the thread "${name}"? Its full history is erased and cannot be recovered.`,
      'Delete'
    );
    if (!confirmed) return;
    setUnassignedDeleting((current) => ({ ...current, [sessionId]: true as const }));
    try {
      await purgeUnassignedThread(sessionId);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to delete thread');
    } finally {
      setUnassignedDeleting((current) => {
        const next = { ...current };
        delete next[sessionId];
        return next;
      });
    }
  };

  const removeAllUnassignedThreads = async () => {
    const count = unassignedSessions.length;
    if (count === 0 || deletingAllUnassigned) return;
    const confirmed = await confirmAction(
      `Permanently delete all ${count} thread${count === 1 ? '' : 's'} under "Other threads"? Their full history is erased and cannot be recovered.`,
      'Delete all'
    );
    if (!confirmed) return;
    setDeletingAllUnassigned(true);
    try {
      for (const session of unassignedSessions) {
        setUnassignedDeleting((current) => ({ ...current, [session.id]: true as const }));
        await purgeUnassignedThread(session.id);
      }
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to delete threads');
    } finally {
      setDeletingAllUnassigned(false);
      setUnassignedDeleting({});
    }
  };

  const pinThread = async (sessionId: string) => {
    const session = useSessionStore.getState().sessions.find((entry) => entry.id === sessionId);
    const pinned = !(session?.starred ?? false);
    try {
      if (session) {
        await ensureThreadForSession(session, runMode, true);
      }
      await toggleStarSession(sessionId);
      await pinConversationThread({ threadId: sessionId, pinned });
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Failed to pin thread');
    }
  };

  const openGroundedSourceDialog = (project: Project, mode: GrSourceMode) => {
    setActiveProject('workroom', project.id);
    setSourceDialogProjectId(project.id);
    setSourceDialogMode(mode);
    setSourceDialogOpen(true);
  };

  const addProjectFolderPath = async (project: Project, result: string) => {
    const extraDirs = project.additionalDirectories ?? [];
    if (result === project.workingDirectory || extraDirs.includes(result)) return;
    try {
      await updateProject({
        ...project,
        additionalDirectories: [...extraDirs, result],
      });
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not add folder');
    }
  };

  const removeProjectFolder = async (project: Project, folder: string) => {
    const confirmed = await confirmAction(`Remove "${basename(folder)}" from this project?`, 'Remove');
    if (!confirmed) return;
    try {
      await updateProject({
        ...project,
        additionalDirectories: (project.additionalDirectories ?? []).filter((entry) => entry !== folder),
      });
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not remove source');
    }
  };

  const removeGrSource = async (projectId: string, sourceId: string, title: string) => {
    const confirmed = await confirmAction(`Remove "${title}" from this project?`, 'Remove');
    if (!confirmed) return;
    try {
      await deleteGrSource(projectId, sourceId);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not remove source');
    }
  };

  const openGrSource = async (projectId: string, sourceId: string) => {
    try {
      await api.grOpenSource(projectId, sourceId);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not open source');
    }
  };

  const removeGrFolder = async (projectId: string, folderPath: string, sourceIds: string[]) => {
    const confirmed = await confirmAction(
      `Remove "${basename(folderPath)}" and its ${sourceIds.length} sources from this project?`,
      'Remove'
    );
    if (!confirmed) return;
    try {
      await deleteGrSources(projectId, sourceIds);
    } catch (e) {
      showError(e instanceof Error ? e : new Error(String(e)), 'Could not remove folder sources');
    }
  };

  const toggleSourceList = (projectId: string) => {
    setCollapsedSourceLists((state) => ({
      ...state,
      [projectId]: !(state[projectId] ?? true),
    }));
  };

  if (sidebarCollapsed) {
    return null;
  }

  return (
    <>
      <aside
        data-testid="sources-sidebar"
        className="flex h-full w-[var(--gw-sources-sidebar-width)] flex-col bg-background-secondary"
      >
        <div className="p-2">
          <div className="mb-2 flex items-center px-1">
            <span className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
              Sources
            </span>
          </div>
          <Button
            variant="ghost"
            size="sm"
            className="w-full justify-start gap-2 px-2 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
            onClick={() => void createProjectFromFolder()}
            disabled={creatingProject}
          >
            <Plus className="h-4 w-4" />
            {creatingProject ? 'Choosing Folder...' : 'New Project'}
          </Button>
        </div>

        {/* Project list */}
        <div className="flex-1 overflow-y-auto px-1 py-2 text-sm">
          {pinned.length > 0 && (
            <div className="mb-2">
              <div className="mb-1 px-2 text-[10px] uppercase tracking-wide text-muted-foreground">
                Pinned
              </div>
              {pinned.map((p) => (
                <ProjectTreeItem
                  key={p.id}
                  project={p}
                  sessions={sessionsByProject[p.id] ?? []}
                  activeSessionId={activeSessionId}
                  active={activeProjectId.workroom === p.id}
                  expanded={!p.collapsed}
                  folders={p.additionalDirectories ?? []}
                  sources={activeProjectId.workroom === p.id ? indexedSources : []}
                  spreadsheetModels={activeProjectId.workroom === p.id ? spreadsheetModels : []}
                  discoveredSpreadsheets={activeProjectId.workroom === p.id ? availableSpreadsheets : []}
                  availableFiles={activeProjectId.workroom === p.id ? availableFiles : []}
                  sourcesCollapsed={collapsedSourceLists[p.id] ?? true}
                  onOpen={() => void openProject(p)}
                  onRevealFolder={() => void revealProjectFolder(p)}
                  onToggleCollapsed={() => void toggleCollapsed(p.id)}
                  onToggleSourcesCollapsed={() => toggleSourceList(p.id)}
                  onTogglePin={() => void togglePin(p)}
                  onProjectPointerDown={(event) => beginProjectDrag(event, p)}
                  onThreadPointerDown={(event, session) =>
                    beginThreadDrag(event, session.id, p.id, session.starred)
                  }
                  dropIndicator={dropIndicator}
                  consumeSuppressedClick={consumeSuppressedClick}
                  onOpenSession={(sessionId) => {
                    setActiveProject('workroom', p.id);
                    setActiveSession('workroom', sessionId);
                  }}
                  onNewThread={() => void newThread(p)}
                  onAddSource={() => openGroundedSourceDialog(p, 'file')}
                  onRename={() => setRenameTarget({ kind: 'project', id: p.id, currentName: p.name })}
                  onDelete={() => void removeProject(p)}
                  onRenameSession={(sessionId, name) =>
                    setRenameTarget({ kind: 'thread', id: sessionId, currentName: name })
                  }
                  onTogglePinSession={(sessionId) => void pinThread(sessionId)}
                  onDeleteSession={(sessionId, name) => void removeThread(sessionId, name)}
                  onRemoveFolder={(folder) => void removeProjectFolder(p, folder)}
                  onRemoveGrSource={(sourceId, title) => void removeGrSource(p.id, sourceId, title)}
                  onOpenGrSource={(sourceId) => void openGrSource(p.id, sourceId)}
                  onOpenSpreadsheetModel={(session) => openSpreadsheetModel(session)}
                  onOpenDiscoveredSpreadsheet={(discovery) =>
                    void openDiscoveredSpreadsheet(p.id, discovery)
                  }
                  onOpenDiscoveredFile={(discovery) => openDiscoveredFile(p.id, discovery)}
                  onRemoveGrFolder={(folderPath, sourceIds) =>
                    void removeGrFolder(p.id, folderPath, sourceIds)
                  }
                />
              ))}
            </div>
          )}

          {recent.length > 0 && (
            <div>
              {pinned.length > 0 && (
                <div className="mb-1 px-2 text-[10px] uppercase tracking-wide text-muted-foreground">
                  Recent
                </div>
              )}
              {recent.map((p) => (
                <ProjectTreeItem
                  key={p.id}
                  project={p}
                  sessions={sessionsByProject[p.id] ?? []}
                  activeSessionId={activeSessionId}
                  active={activeProjectId.workroom === p.id}
                  expanded={!p.collapsed}
                  folders={p.additionalDirectories ?? []}
                  sources={activeProjectId.workroom === p.id ? indexedSources : []}
                  spreadsheetModels={activeProjectId.workroom === p.id ? spreadsheetModels : []}
                  discoveredSpreadsheets={activeProjectId.workroom === p.id ? availableSpreadsheets : []}
                  availableFiles={activeProjectId.workroom === p.id ? availableFiles : []}
                  sourcesCollapsed={collapsedSourceLists[p.id] ?? true}
                  onOpen={() => void openProject(p)}
                  onRevealFolder={() => void revealProjectFolder(p)}
                  onToggleCollapsed={() => void toggleCollapsed(p.id)}
                  onToggleSourcesCollapsed={() => toggleSourceList(p.id)}
                  onTogglePin={() => void togglePin(p)}
                  onProjectPointerDown={(event) => beginProjectDrag(event, p)}
                  onThreadPointerDown={(event, session) =>
                    beginThreadDrag(event, session.id, p.id, session.starred)
                  }
                  dropIndicator={dropIndicator}
                  consumeSuppressedClick={consumeSuppressedClick}
                  onOpenSession={(sessionId) => {
                    setActiveProject('workroom', p.id);
                    setActiveSession('workroom', sessionId);
                  }}
                  onNewThread={() => void newThread(p)}
                  onAddSource={() => openGroundedSourceDialog(p, 'file')}
                  onRename={() => setRenameTarget({ kind: 'project', id: p.id, currentName: p.name })}
                  onDelete={() => void removeProject(p)}
                  onRenameSession={(sessionId, name) =>
                    setRenameTarget({ kind: 'thread', id: sessionId, currentName: name })
                  }
                  onTogglePinSession={(sessionId) => void pinThread(sessionId)}
                  onDeleteSession={(sessionId, name) => void removeThread(sessionId, name)}
                  onRemoveFolder={(folder) => void removeProjectFolder(p, folder)}
                  onRemoveGrSource={(sourceId, title) => void removeGrSource(p.id, sourceId, title)}
                  onOpenGrSource={(sourceId) => void openGrSource(p.id, sourceId)}
                  onOpenSpreadsheetModel={(session) => openSpreadsheetModel(session)}
                  onOpenDiscoveredSpreadsheet={(discovery) =>
                    void openDiscoveredSpreadsheet(p.id, discovery)
                  }
                  onOpenDiscoveredFile={(discovery) => openDiscoveredFile(p.id, discovery)}
                  onRemoveGrFolder={(folderPath, sourceIds) =>
                    void removeGrFolder(p.id, folderPath, sourceIds)
                  }
                />
              ))}
            </div>
          )}

          {unassignedSessions.length > 0 && (
            // Threads without a project were previously rendered NOWHERE —
            // grouping is per-project, so an unlinked thread (scratch
            // composer, or its project deleted → ON DELETE SET NULL) was
            // simply invisible. Nothing the user made may be unreachable.
            <div className="mt-2" data-testid="sidebar-unassigned-threads">
              <div className="mb-1 flex items-center">
                <button
                  type="button"
                  className="flex min-w-0 flex-1 items-center gap-1 px-2 text-[10px] uppercase tracking-wide text-muted-foreground hover:text-foreground"
                  onClick={() => setUnassignedCollapsed((current) => !current)}
                  aria-expanded={!unassignedCollapsed}
                >
                  {unassignedCollapsed ? (
                    <ChevronRight className="h-3 w-3" />
                  ) : (
                    <ChevronDown className="h-3 w-3" />
                  )}
                  Other threads · {unassignedSessions.length}
                </button>
                {!unassignedCollapsed && (
                  <button
                    type="button"
                    data-testid="sidebar-unassigned-delete-all"
                    title="Permanently delete all Other threads"
                    aria-label="Delete all Other threads"
                    disabled={deletingAllUnassigned}
                    onClick={() => void removeAllUnassignedThreads()}
                    className="mr-2 shrink-0 text-muted-foreground hover:text-destructive"
                  >
                    {deletingAllUnassigned ? (
                      <Loader2 className="h-3 w-3 animate-spin" aria-label="Deleting all" />
                    ) : (
                      <Trash2 className="h-3 w-3" />
                    )}
                  </button>
                )}
              </div>
              {!unassignedCollapsed &&
                unassignedSessions.map((session) => (
                  <button
                    key={session.id}
                    type="button"
                    data-testid="sidebar-unassigned-thread"
                    className={cn(
                      'group/unassigned-thread flex w-full min-w-0 items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm text-foreground-secondary hover:bg-background-hover hover:text-foreground',
                      activeSessionId === session.id && 'bg-background-hover text-foreground'
                    )}
                    title={session.workingDirectory ?? session.name}
                    onClick={() => {
                      setActiveProject('workroom', null);
                      setActiveSession('workroom', session.id);
                    }}
                  >
                    <MessageSquare className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1 truncate">{session.name}</span>
                    <span
                      className={cn(
                        'shrink-0 text-[10px] text-muted-foreground group-hover/unassigned-thread:hidden',
                        unassignedDeleting[session.id] && 'hidden'
                      )}
                    >
                      {timeAgo(session.lastActivityAt)}
                    </span>
                    {unassignedDeleting[session.id] ? (
                      <Loader2
                        data-testid="sidebar-unassigned-thread-deleting"
                        aria-label="Deleting"
                        className="h-3 w-3 shrink-0 animate-spin text-muted-foreground"
                      />
                    ) : (
                      <span
                        role="button"
                        tabIndex={-1}
                        aria-label={`Delete thread ${session.name}`}
                        title="Permanently delete"
                        onClick={(event) => {
                          event.stopPropagation();
                          void removeUnassignedThread(session.id, session.name);
                        }}
                        className="hidden shrink-0 text-muted-foreground hover:text-destructive group-hover/unassigned-thread:inline-flex"
                      >
                        <Trash2 className="h-3 w-3" />
                      </span>
                    )}
                  </button>
                ))}
            </div>
          )}

          {projects.length === 0 && (
            <div className="px-2 py-4 text-xs text-muted-foreground">
              No projects yet. Create one to start working.
            </div>
          )}
        </div>
      </aside>

      <RenameSidebarItemDialog
        target={renameTarget}
        onOpenChange={(open) => {
          if (!open) setRenameTarget(null);
        }}
        onSubmit={(name) => void submitRename(name)}
      />
      {sourceDialogProjectId && (
        <AddGrSourceDialog
          open={sourceDialogOpen}
          onOpenChange={(open) => {
            setSourceDialogOpen(open);
            if (!open) setSourceDialogProjectId(null);
          }}
          projectId={sourceDialogProjectId}
          initialMode={sourceDialogMode}
          folderImportDestination={groundedActive ? 'research' : 'project'}
          onAddProjectFolder={(folderPath) => {
            const project = projects.find((entry) => entry.id === sourceDialogProjectId);
            if (project) return addProjectFolderPath(project, folderPath);
            return undefined;
          }}
        />
      )}
    </>
  );
}

function SidebarSourceRow({
  icon,
  title,
  detail,
  onOpen,
  onRemove,
}: {
  icon: React.ReactNode;
  title: string;
  detail: string;
  onOpen?: () => void;
  onRemove?: () => void;
}) {
  return (
    <div className="group/source flex min-w-0 items-start gap-2 rounded-md border border-border bg-background-tertiary px-2 py-1.5 text-xs">
      <span className="mt-0.5 shrink-0 text-accent">{icon}</span>
      <button
        type="button"
        className="min-w-0 flex-1 text-left disabled:cursor-default"
        disabled={!onOpen}
        title={onOpen ? `Open ${title}` : undefined}
        onClick={onOpen}
      >
        <span className="block truncate font-medium text-foreground">{title}</span>
        <span className="block truncate text-[10px] text-muted-foreground" title={detail}>
          {detail}
        </span>
      </button>
      {onRemove && (
        <button
          type="button"
          className="mt-0.5 shrink-0 opacity-0 transition-opacity group-hover/source:opacity-100"
          title="Remove source from this project"
          aria-label="Remove source from this project"
          onClick={onRemove}
        >
          <Trash2 className="h-3.5 w-3.5 text-muted-foreground hover:text-destructive" />
        </button>
      )}
    </div>
  );
}

function partitionSourcesByFolder(sources: GrSource[]): {
  folderGroups: Array<{ folderPath: string; sources: GrSource[] }>;
  looseSources: GrSource[];
} {
  const grouped = new Map<string, GrSource[]>();
  const looseSources: GrSource[] = [];
  for (const source of sources) {
    const folderPath =
      source.metadata?.provider === 'folder' ? source.metadata.externalItemId : null;
    if (folderPath) {
      grouped.set(folderPath, [...(grouped.get(folderPath) ?? []), source]);
    } else {
      looseSources.push(source);
    }
  }
  return {
    folderGroups: Array.from(grouped, ([folderPath, groupSources]) => ({
      folderPath,
      sources: groupSources,
    })),
    looseSources,
  };
}

function SidebarFolderSourceRow({
  folderPath,
  sources,
  onRemoveAll,
  onOpenSource,
  onRemoveSource,
}: {
  folderPath: string;
  sources: GrSource[];
  onRemoveAll: () => void;
  onOpenSource: (source: GrSource) => void;
  onRemoveSource: (source: GrSource) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="space-y-1">
      <div className="group/source flex min-w-0 items-start gap-1.5 rounded-md border border-border bg-background-tertiary px-2 py-1.5 text-xs">
        <button
          type="button"
          className="mt-0.5 shrink-0 rounded p-0.5 text-muted-foreground hover:text-foreground"
          aria-expanded={expanded}
          title={expanded ? 'Collapse folder' : 'Expand folder'}
          onClick={() => setExpanded((state) => !state)}
        >
          {expanded ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
        </button>
        <span className="mt-0.5 shrink-0 text-accent">
          <Folder className="h-3.5 w-3.5" />
        </span>
        <button
          type="button"
          className="min-w-0 flex-1 text-left"
          onClick={() => setExpanded((state) => !state)}
        >
          <span className="block truncate font-medium text-foreground">{basename(folderPath)}</span>
          <span className="block truncate text-[10px] text-muted-foreground" title={folderPath}>
            {sources.length} {sources.length === 1 ? 'file' : 'files'}
          </span>
        </button>
        <button
          type="button"
          className="mt-0.5 shrink-0 opacity-0 transition-opacity group-hover/source:opacity-100"
          title="Remove folder sources from this project"
          aria-label="Remove folder sources from this project"
          onClick={onRemoveAll}
        >
          <Trash2 className="h-3.5 w-3.5 text-muted-foreground hover:text-destructive" />
        </button>
      </div>
      {expanded && (
        <div className="ml-4 space-y-1">
          {sources.map((source) => (
            <SidebarSourceRow
              key={source.id}
              icon={grSourceIcon(source.sourceType)}
              title={source.title}
              detail={sourceDetailForDisplay(source)}
              onOpen={() => onOpenSource(source)}
              onRemove={() => onRemoveSource(source)}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function grSourceIcon(sourceType: string) {
  const normalized = sourceType.toLowerCase();
  if (normalized.includes('url') || normalized.includes('web') || normalized.includes('youtube')) {
    return <Link className="h-3.5 w-3.5" />;
  }
  if (normalized.includes('folder') || normalized.includes('directory')) {
    return <Folder className="h-3.5 w-3.5" />;
  }
  return <FileText className="h-3.5 w-3.5" />;
}

function ProjectTreeItem({
  project,
  sessions,
  activeSessionId,
  active,
  expanded,
  folders,
  sources,
  spreadsheetModels,
  discoveredSpreadsheets,
  availableFiles,
  sourcesCollapsed,
  onOpen,
  onRevealFolder,
  onToggleCollapsed,
  onToggleSourcesCollapsed,
  onTogglePin,
  onProjectPointerDown,
  onThreadPointerDown,
  dropIndicator,
  consumeSuppressedClick,
  onOpenSession,
  onNewThread,
  onAddSource,
  onRename,
  onDelete,
  onRenameSession,
  onTogglePinSession,
  onDeleteSession,
  onRemoveFolder,
  onOpenGrSource,
  onOpenSpreadsheetModel,
  onOpenDiscoveredSpreadsheet,
  onOpenDiscoveredFile,
  onRemoveGrSource,
  onRemoveGrFolder,
}: {
  project: Project;
  sessions: ReturnType<typeof useSessionStore.getState>['sessions'];
  activeSessionId: string | null;
  active: boolean;
  expanded: boolean;
  folders: string[];
  sources: GrSource[];
  spreadsheetModels: WorkroomSpreadsheetModelSource[];
  discoveredSpreadsheets: ProjectFileDiscovery[];
  availableFiles: ProjectFileDiscovery[];
  sourcesCollapsed: boolean;
  onOpen: () => void;
  onRevealFolder: () => void;
  onToggleCollapsed: () => void;
  onToggleSourcesCollapsed: () => void;
  onTogglePin: () => void;
  onProjectPointerDown: (event: React.PointerEvent) => void;
  onThreadPointerDown: (event: React.PointerEvent, session: ReturnType<typeof useSessionStore.getState>['sessions'][number]) => void;
  dropIndicator: SidebarDropIndicator | null;
  consumeSuppressedClick: () => boolean;
  onOpenSession: (sessionId: string) => void;
  onNewThread: () => void;
  onAddSource: () => void;
  onRename: () => void;
  onDelete: () => void;
  onRenameSession: (sessionId: string, name: string) => void;
  onTogglePinSession: (sessionId: string) => void;
  onDeleteSession: (sessionId: string, name: string) => void;
  onRemoveFolder: (folder: string) => void;
  onOpenGrSource: (sourceId: string) => void;
  onOpenSpreadsheetModel: (session: WorkbenchSession) => void;
  onOpenDiscoveredSpreadsheet: (discovery: ProjectFileDiscovery) => void;
  onOpenDiscoveredFile: (discovery: ProjectFileDiscovery) => void;
  onRemoveGrSource: (sourceId: string, title: string) => void;
  onRemoveGrFolder: (folderPath: string, sourceIds: string[]) => void;
}) {
  const { folderGroups: sourceFolderGroups, looseSources } = useMemo(
    () => partitionSourcesByFolder(sources),
    [sources]
  );
  const sourceCount =
    folders.length +
    sources.length +
    spreadsheetModels.length +
    discoveredSpreadsheets.length +
    availableFiles.length;
  const showSourcesSection = true;
  const projectDropActive =
    dropIndicator?.kind === 'project' && dropIndicator.targetId === project.id;

  return (
    <div className="mb-1">
      <div
        data-sidebar-project-id={project.id}
        data-sidebar-project-pinned={project.pinned ? 'true' : 'false'}
        data-testid={`workroom-project-${project.id}`}
        onPointerDown={onProjectPointerDown}
        className={cn(
          'group flex cursor-grab items-center gap-1 rounded-md px-2 py-1.5 text-sm transition-colors hover:bg-background-hover hover:text-foreground active:cursor-grabbing',
          active
            ? 'bg-background-hover text-foreground'
            : 'text-foreground-secondary',
          projectDropActive && 'bg-accent/10 ring-1 ring-accent/60'
        )}
      >
        <button
          type="button"
          data-no-sidebar-drag
          className="rounded p-0.5 text-muted-foreground hover:text-foreground"
          onClick={onToggleCollapsed}
          aria-expanded={expanded}
          title={expanded ? 'Collapse project' : 'Expand project'}
        >
          {expanded ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
        </button>
        <button
          type="button"
          onClick={(event) => {
            if (consumeSuppressedClick()) {
              event.preventDefault();
              event.stopPropagation();
              return;
            }
            if (active) {
              onRevealFolder();
            } else {
              onOpen();
            }
          }}
          className="flex min-w-0 flex-1 items-center gap-2 text-left"
          data-instant-tooltip-title={project.workingDirectory}
          aria-label={`${project.name} folder — ${project.workingDirectory}`}
        >
          <Folder className={cn('h-3.5 w-3.5 shrink-0', active ? 'text-accent' : 'text-muted-foreground')} />
          <span className="truncate font-medium">{project.name}</span>
        </button>
        <span
          className={cn(
            'flex shrink-0 items-center gap-1 transition-opacity',
            active ? 'opacity-100' : 'opacity-0 group-hover:opacity-100'
          )}
        >
          <button
            type="button"
            data-no-sidebar-drag
            className="rounded p-0.5 text-muted-foreground hover:text-foreground"
            title="New thread"
            aria-label="New thread"
            onMouseDown={(event) => event.stopPropagation()}
            onClick={(event) => {
              event.stopPropagation();
              onNewThread();
            }}
          >
            <MessageSquarePlus className="h-3.5 w-3.5" />
          </button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button
                type="button"
                data-no-sidebar-drag
                title="Project actions"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={(event) => event.stopPropagation()}
              >
                <MoreHorizontal className="h-3.5 w-3.5 text-muted-foreground hover:text-foreground" />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start" className="w-44">
              <DropdownMenuItem onSelect={() => window.setTimeout(onTogglePin, 0)}>
                {project.pinned ? (
                  <PinOff className="mr-2 h-3.5 w-3.5" />
                ) : (
                  <Pin className="mr-2 h-3.5 w-3.5" />
                )}
                {project.pinned ? 'Unpin project' : 'Pin project'}
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => window.setTimeout(onRename, 0)}>
                <Edit3 className="mr-2 h-3.5 w-3.5" />
                Rename project
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                onSelect={() => window.setTimeout(onDelete, 0)}
                className="text-destructive focus:text-destructive"
              >
                <Trash2 className="mr-2 h-3.5 w-3.5" />
                Delete project…
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </span>
      </div>
      {expanded && (
        <div className="ml-6 mt-1 space-y-1 pl-2">
          <ProjectSourceActions
            onAddSource={onAddSource}
          />

          {showSourcesSection && (
            <div className="space-y-1">
              <button
                type="button"
                className="flex w-full items-center gap-1.5 rounded-sm px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground hover:bg-background-hover hover:text-foreground"
                aria-expanded={!sourcesCollapsed}
                onClick={onToggleSourcesCollapsed}
              >
                {sourcesCollapsed ? <ChevronRight className="h-3 w-3" /> : <ChevronDown className="h-3 w-3" />}
                <span>Sources</span>
                {sourceCount > 0 && (
                  <span className="ml-auto rounded-sm border border-border px-1 text-[9px]">
                    {sourceCount}
                  </span>
                )}
              </button>
              {!sourcesCollapsed && sourceCount > 0 && (
                <div className="space-y-1">
                  {spreadsheetModels.slice(0, 4).map((model) => (
                    <SidebarSourceRow
                      key={model.session.id}
                      icon={<Table2 className="h-3.5 w-3.5" />}
                      title={model.title}
                      detail="live · spreadsheet model"
                      onOpen={() => onOpenSpreadsheetModel(model.session)}
                    />
                  ))}
                  {discoveredSpreadsheets
                    .slice(0, Math.max(0, 4 - spreadsheetModels.length))
                    .map((discovery) => (
                      <SidebarSourceRow
                        key={discovery.path}
                        icon={<Table2 className="h-3.5 w-3.5" />}
                        title={discovery.title}
                        detail={[
                          'available',
                          discovery.format.toUpperCase(),
                          typeof discovery.byteSize === 'number' ? compactBytes(discovery.byteSize) : null,
                        ].filter(Boolean).join(' · ')}
                        onOpen={() => onOpenDiscoveredSpreadsheet(discovery)}
                      />
                    ))}
                  {availableFiles.slice(0, 8).map((discovery) => (
                    <SidebarSourceRow
                      key={discovery.path}
                      icon={<FileText className="h-3.5 w-3.5" />}
                      title={discovery.title}
                      detail={[
                        'available',
                        discovery.format.toUpperCase(),
                        typeof discovery.byteSize === 'number'
                          ? compactBytes(discovery.byteSize)
                          : null,
                      ].filter(Boolean).join(' · ')}
                      onOpen={() => onOpenDiscoveredFile(discovery)}
                    />
                  ))}
                  {folders.slice(0, 3).map((folder) => (
                    <SidebarSourceRow
                      key={folder}
                      icon={<Folder className="h-3.5 w-3.5" />}
                      title={basename(folder)}
                      detail={folder}
                      onRemove={() => onRemoveFolder(folder)}
                    />
                  ))}
                  {sourceFolderGroups.slice(0, 4).map((group) => (
                    <SidebarFolderSourceRow
                      key={group.folderPath}
                      folderPath={group.folderPath}
                      sources={group.sources}
                      onRemoveAll={() =>
                        onRemoveGrFolder(
                          group.folderPath,
                          group.sources.map((source) => source.id)
                        )
                      }
                      onRemoveSource={(source) => onRemoveGrSource(source.id, source.title)}
                      onOpenSource={(source) => onOpenGrSource(source.id)}
                    />
                  ))}
                  {looseSources
                    .slice(0, Math.max(0, 4 - sourceFolderGroups.length))
                    .map((source) => (
                      <SidebarSourceRow
                        key={source.id}
                        icon={grSourceIcon(source.sourceType)}
                        title={source.title}
                        detail={sourceDetailForDisplay(source)}
                        onOpen={() => onOpenGrSource(source.id)}
                        onRemove={() => onRemoveGrSource(source.id, source.title)}
                      />
                    ))}
                </div>
              )}
            </div>
          )}

          {sessions.length > 0 && (
            <div className="space-y-0.5">
              {sessions.slice(0, 8).map((session) => {
                const threadDropActive =
                  dropIndicator?.kind === 'thread' && dropIndicator.targetId === session.id;
                const threadActive = activeSessionId === session.id;
                const openThread = (event: React.MouseEvent | React.KeyboardEvent) => {
                  if (consumeSuppressedClick()) {
                    event.preventDefault();
                    event.stopPropagation();
                    return;
                  }
                  onOpenSession(session.id);
                };
                return (
                  <div
                    key={session.id}
                    data-testid={`workroom-thread-${session.id}`}
                    data-sidebar-thread-id={session.id}
                    data-sidebar-thread-project-id={project.id}
                    data-sidebar-thread-starred={session.starred ? 'true' : 'false'}
                    onPointerDown={(event) => onThreadPointerDown(event, session)}
                    onClick={openThread}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' || event.key === ' ') {
                        openThread(event);
                      }
                    }}
                    role="button"
                    tabIndex={0}
                    className={cn(
                      'group/thread flex w-full min-w-0 cursor-grab items-center gap-1.5 rounded-md px-2 py-1 text-sm text-foreground-secondary hover:bg-background-hover hover:text-foreground active:cursor-grabbing',
                      threadActive && 'bg-background-hover text-foreground',
                      threadDropActive && 'bg-accent/10 ring-1 ring-accent/60'
                    )}
                  >
                    <MessageSquare className="h-3.5 w-3.5 shrink-0" />
                    <span className="min-w-0 flex-1 truncate text-left" title={session.name}>
                      {session.name}
                    </span>
                    <ThreadActivityIndicator session={session} />
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <button
                          type="button"
                          data-no-sidebar-drag
                          className={cn('rounded p-0.5 transition-opacity group-hover/thread:opacity-100 group-focus-within/thread:opacity-100 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary data-[state=open]:opacity-100', threadActive ? 'opacity-100' : 'opacity-0')}
                          title="Thread actions"
                          aria-label="Thread actions"
                          onMouseDown={(event) => event.stopPropagation()}
                          onClick={(event) => event.stopPropagation()}
                        >
                          <MoreHorizontal className="h-3.5 w-3.5 text-muted-foreground hover:text-foreground" />
                        </button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="start" className="w-44">
                        <DropdownMenuItem onSelect={() => window.setTimeout(() => onTogglePinSession(session.id), 0)}>
                          {session.starred ? (
                            <PinOff className="mr-2 h-3.5 w-3.5" />
                          ) : (
                            <Pin className="mr-2 h-3.5 w-3.5" />
                          )}
                          {session.starred ? 'Unpin thread' : 'Pin thread to top'}
                        </DropdownMenuItem>
                        <DropdownMenuItem
                          onSelect={() => window.setTimeout(() => onRenameSession(session.id, session.name), 0)}
                        >
                          <Edit3 className="mr-2 h-3.5 w-3.5" />
                          Rename thread
                        </DropdownMenuItem>
                        <DropdownMenuSeparator />
                        <DropdownMenuItem
                          onSelect={() => window.setTimeout(() => onDeleteSession(session.id, session.name), 0)}
                          className="text-destructive focus:text-destructive"
                        >
                          <Trash2 className="mr-2 h-3.5 w-3.5" />
                          Delete thread…
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function ProjectSourceActions({
  onAddSource,
}: {
  onAddSource: () => void;
}) {
  return (
    <div className="space-y-1">
      <AddSourcesButton
        label="Add Sources"
        onClick={onAddSource}
      />
    </div>
  );
}

function ThreadActivityIndicator({ session }: { session: Session }) {
  const running = useAgentStore((state) =>
    state.sessions[session.id]?.isRunning ?? (session.status === 'running' || session.status === 'waiting')
  );
  const unread = useNavigationStore((state) => state.unreadSessions.has(session.id));
  return (
    <span className="ml-auto flex min-w-8 shrink-0 justify-end group-hover/thread:hidden group-focus-within/thread:hidden">
      {running ? (
        <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" aria-label="Working" />
      ) : unread ? (
        <span
          className="mt-1 h-2 w-2 rounded-full bg-primary shadow-[0_0_10px_rgba(108,165,247,0.8)]"
          aria-label="Unread response"
        />
      ) : (
        <span className="text-xs tabular-nums text-muted-foreground/80">
          {compactTimeAgo(session.lastActivityAt)}
        </span>
      )}
    </span>
  );
}

function RenameSidebarItemDialog({
  target,
  onOpenChange,
  onSubmit,
}: {
  target: RenameTarget | null;
  onOpenChange: (open: boolean) => void;
  onSubmit: (name: string) => void;
}) {
  const [value, setValue] = useState('');

  useEffect(() => {
    setValue(target?.currentName ?? '');
  }, [target]);

  const label = target?.kind === 'project' ? 'project' : 'thread';

  return (
    <Dialog open={Boolean(target)} onOpenChange={onOpenChange}>
      <DialogContent className="border-border bg-[var(--gw-solid-base)]">
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            onSubmit(value);
          }}
        >
          <DialogHeader>
            <DialogTitle>Rename {label}</DialogTitle>
          </DialogHeader>
          <Input
            value={value}
            onChange={(event) => setValue(event.target.value)}
            autoFocus
            aria-label={`New ${label} name`}
          />
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" disabled={!value.trim() || value.trim() === target?.currentName}>
              Rename
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
