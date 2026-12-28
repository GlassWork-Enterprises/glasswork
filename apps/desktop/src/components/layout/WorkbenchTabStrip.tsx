import {
  Fragment,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { Check, ChevronDown, FileText, Plus, Presentation, Table2, X } from 'lucide-react';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { cn } from '@/lib/utils';
import { mod } from '@/lib/keyboard';
import {
  listWorkbenchSessions,
  persistWorkbenchSession,
  workbenchRuntimeIdFor,
} from '@/lib/services/workbenchService';
import {
  currentArtifactVersion,
  workbenchProjectKey,
  type WorkbenchMode,
  type WorkbenchSession,
} from '@/lib/workbench';
import { api, tauriListen } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { SPREADSHEET_CELLS_UPDATED_EVENT } from '@/lib/spreadsheetWorkbook';
import {
  confirmWorkbookClose,
  refreshUnsaved,
  savableModelId,
  useWorkbookSaveStore,
} from '@/components/workbench/workbookSave';
import type { SpreadsheetCellsUpdatedEvent } from '@/lib/ipc/spreadsheet';
import { WorkbookSaveDialogs } from '@/components/workbench/WorkbookSaveDialogs';
import {
  computeWorkbenchTabGroups,
  type WorkbenchTabGroup,
} from '@/lib/workbenchTabGroups';
import { useAgentStore } from '@/stores/agentStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';

/**
 * Browser-style Workbench session tabs in the title bar's drag band.
 * Membership/order live in workbenchTabsStore; everything a tab shows is
 * read from the session stores at render time. Tabs are visible from every surface — clicking one lands
 * in Workbench on that session, the same activation path Workbench home uses.
 */

const KIND_ICONS: Record<WorkbenchMode, { icon: typeof Table2; className: string }> = {
  spreadsheet: { icon: Table2, className: 'text-status-green' },
  word: { icon: FileText, className: 'text-primary' },
  slides: { icon: Presentation, className: 'text-status-yellow' },
};

export function WorkbenchTabStrip({ className }: { className?: string }) {
  const tabIds = useWorkbenchTabsStore((state) => state.tabIds);
  const closeTab = useWorkbenchTabsStore((state) => state.closeTab);
  const pruneTabs = useWorkbenchTabsStore((state) => state.pruneTabs);
  const moveTab = useWorkbenchTabsStore((state) => state.moveTab);
  const collapsedGroups = useWorkbenchTabsStore((state) => state.collapsedGroups);
  const toggleGroupCollapsed = useWorkbenchTabsStore((state) => state.toggleGroupCollapsed);
  const expandGroup = useWorkbenchTabsStore((state) => state.expandGroup);
  const projects = useProjectStore((state) => state.projects);
  const agentSessions = useAgentStore((state) => state.sessions);
  const sessions = useSurfaceSessionStore((state) => state.workbenchSessions);
  const activeIds = useSurfaceSessionStore((state) => state.activeWorkbenchSessionIds);
  const activeMode = useSurfaceSessionStore((state) => state.activeWorkbenchMode);
  const setActiveMode = useSurfaceSessionStore((state) => state.setActiveWorkbenchMode);
  const upsertSession = useSurfaceSessionStore((state) => state.upsertWorkbenchSession);
  const hydrateSessions = useSurfaceSessionStore((state) => state.hydrateWorkbenchSessions);
  const setActiveSession = useSurfaceSessionStore((state) => state.setActiveWorkbenchSession);
  const clearActiveSession = useSurfaceSessionStore(
    (state) => state.clearActiveWorkbenchSession
  );
  const activeTab = useNavigationStore((state) => state.activeTab);
  const setActiveTab = useNavigationStore((state) => state.setActiveTab);
  const activeProjectId = useNavigationStore((state) => state.activeProjectId.workroom);

  // Rehydrated tab ids can point at sessions this process has not loaded
  // yet (restart) or that were deleted while the app was closed. One
  // cross-project fetch fills the records; anything the backend no longer
  // lists leaves the working set.
  const needsHydration = tabIds.some((id) => !sessions[id]);
  useEffect(() => {
    if (!needsHydration) return;
    let cancelled = false;
    void listWorkbenchSessions({})
      .then((items) => {
        if (cancelled) return;
        hydrateSessions(items);
        pruneTabs(items.map((item) => item.id));
      })
      .catch(() => {
        // A failed list is not proof the sessions are gone — keep the tabs
        // and let the next successful fetch reconcile.
      });
    return () => {
      cancelled = true;
    };
  }, [needsHydration, hydrateSessions, pruneTabs]);

  // ── Unsaved marks: the host knows whether a workbook's file holds its
  // latest edits. Ask when a tab opens or its file changes, and after every
  // edit, whoever made it. ──
  const unsaved = useWorkbookSaveStore((state) => state.unsaved);
  const savedFiles = tabIds
    .map((id) => (savableModelId(sessions[id]) ? `${id}\n${sessions[id].sourcePath ?? ''}` : ''))
    .filter(Boolean)
    .join('\n\n');
  useEffect(() => {
    for (const entry of savedFiles ? savedFiles.split('\n\n') : []) {
      void refreshUnsaved(entry.split('\n')[0]).catch(() => undefined);
    }
  }, [savedFiles]);
  useEffect(() => {
    let stopped = false;
    let unlisten: (() => void) | undefined;
    const waiting = new Set<string>();
    let timer: number | undefined;
    void tauriListen<SpreadsheetCellsUpdatedEvent>(SPREADSHEET_CELLS_UPDATED_EVENT, (event) => {
      waiting.add(event.modelId);
      // An agent edits in bursts; one read after each burst is enough.
      timer ??= window.setTimeout(() => {
        timer = undefined;
        const edited = new Set(waiting);
        waiting.clear();
        const open = useSurfaceSessionStore.getState().workbenchSessions;
        for (const id of useWorkbenchTabsStore.getState().tabIds) {
          const modelId = savableModelId(open[id]);
          if (modelId && edited.has(modelId)) void refreshUnsaved(id).catch(() => undefined);
        }
      }, 150);
    })
      .then((stop) => {
        if (stopped) stop();
        else unlisten = stop;
      })
      .catch(() => undefined);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      unlisten?.();
    };
  }, []);

  const visibleSessionId = activeIds[workbenchProjectKey(activeProjectId, activeMode)] ?? null;

  // ── Automatic project groups (slice 5): derived from session.projectId,
  // engaged only when the strip is crowded AND spans 2+ projects. The
  // project folder IS the group; a single click on the chip collapses or
  // expands it. ──
  const groups = useMemo(() => computeWorkbenchTabGroups(tabIds, sessions), [tabIds, sessions]);
  const groupLabel = (group: WorkbenchTabGroup) =>
    group.projectId
      ? (projects.find((project) => project.id === group.projectId)?.name ?? 'Project')
      : 'Other';

  // Activating a session hidden inside a collapsed group re-opens the
  // group. Keyed to visibleSessionId CHANGES, so the user can still
  // collapse the group that holds the currently visible session.
  const prevVisibleRef = useRef(visibleSessionId);
  useEffect(() => {
    if (visibleSessionId === prevVisibleRef.current) return;
    prevVisibleRef.current = visibleSessionId;
    if (!visibleSessionId || !groups) return;
    const group = groups.find((entry) => entry.tabIds.includes(visibleSessionId));
    if (group && collapsedGroups[group.id]) expandGroup(group.id);
  }, [visibleSessionId, groups, collapsedGroups, expandGroup]);

  // ── Overflow: fades appear only when there is hidden content on that
  // side, and the visible tab keeps itself scrolled into view. ──
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const [overflow, setOverflow] = useState({ left: false, right: false });
  useEffect(() => {
    const scroller = scrollerRef.current;
    if (!scroller) return;
    const measure = () => {
      const left = scroller.scrollLeft > 1;
      const right = scroller.scrollLeft + scroller.clientWidth < scroller.scrollWidth - 1;
      setOverflow((current) =>
        current.left === left && current.right === right ? current : { left, right }
      );
    };
    measure();
    scroller.addEventListener('scroll', measure, { passive: true });
    const resize = new ResizeObserver(measure);
    resize.observe(scroller);
    return () => {
      scroller.removeEventListener('scroll', measure);
      resize.disconnect();
    };
  }, [tabIds.length]);
  useEffect(() => {
    if (!visibleSessionId) return;
    scrollerRef.current
      ?.querySelector(`[data-session-id="${CSS.escape(visibleSessionId)}"]`)
      ?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [visibleSessionId]);

  // ── Drag-to-reorder + drop-on-chip: plain pointer events (no HTML5 DnD —
  // it fights the title bar's drag region). The drag is driven by WINDOW
  // listeners installed at pointerdown: React relocates the dragged node on
  // every live reorder, which silently releases pointer capture
  // (lostpointercapture), so per-element handlers stop seeing the gesture —
  // notably over group chips, which is exactly where the drop lands. The
  // click that ends a real drag is swallowed. ──
  const dragRef = useRef<{ id: string; startX: number; dragged: boolean } | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const suppressClickRef = useRef(false);
  const revealClickTimerRef = useRef<number | null>(null);
  // The group chip the drag currently hovers: dropping there MOVES the
  // session to that project (grouping doubles as reorganization). Ref for
  // the pointerup logic — state may not have re-rendered between the last
  // move and the up — state for the highlight.
  const dropGroupRef = useRef<string | null>(null);
  const [dropGroupId, setDropGroupId] = useState<string | null>(null);
  const setDropGroup = (id: string | null) => {
    if (dropGroupRef.current === id) return;
    dropGroupRef.current = id;
    setDropGroupId(id);
  };
  useEffect(() => () => dragCleanupRef.current?.(), []);

  const moveSessionToProject = (session: WorkbenchSession, projectId: string | null) => {
    if ((session.projectId ?? null) === projectId) return;
    const updated = { ...session, projectId, updatedAt: new Date().toISOString() };
    upsertSession(updated);
    void persistWorkbenchSession(updated, {
      eventType: 'workbench.session_updated',
      payload: { projectId },
    })
      .then((saved) => upsertSession(saved))
      .catch((error) => console.warn('could not persist Workbench tab project move', error));
  };

  // Reads all drag-time state fresh from the stores: the window listeners
  // outlive the render that created them, and every reorder changes the
  // very order the mapping below depends on.
  const handleDragPointerMove = (event: PointerEvent) => {
    const drag = dragRef.current;
    if (!drag) return;
    if (!drag.dragged && Math.abs(event.clientX - drag.startX) <= 5) return;
    drag.dragged = true;
    const scroller = scrollerRef.current;
    if (!scroller) return;
    const tabIdsNow = useWorkbenchTabsStore.getState().tabIds;
    const grouped = computeWorkbenchTabGroups(
      tabIdsNow,
      useSurfaceSessionStore.getState().workbenchSessions
    );
    if (grouped) {
      // Hovering another group's chip arms drop-to-move instead of reorder.
      const chip = document
        .elementFromPoint(event.clientX, event.clientY)
        ?.closest<HTMLElement>('[data-group-id]');
      const ownGroup = grouped.find((entry) => entry.tabIds.includes(drag.id));
      const targetGroupId = chip?.dataset.groupId ?? null;
      if (targetGroupId && targetGroupId !== ownGroup?.id) {
        setDropGroup(targetGroupId);
        return;
      }
      setDropGroup(null);
      if (!ownGroup) return;
      // Reorder among the group's own tabs, then map the group position
      // back to a tabIds index — within a group, display order == tabIds
      // order, so the group sibling at that position is the anchor.
      let position = 0;
      for (const sibling of scroller.querySelectorAll<HTMLElement>('[data-session-id]')) {
        const siblingId = sibling.dataset.sessionId;
        if (!siblingId || siblingId === drag.id || !ownGroup.tabIds.includes(siblingId)) {
          continue;
        }
        const box = sibling.getBoundingClientRect();
        if (event.clientX > box.left + box.width / 2) position += 1;
      }
      const others = ownGroup.tabIds.filter((id) => id !== drag.id);
      const without = tabIdsNow.filter((id) => id !== drag.id);
      const anchor = others[position];
      const toIndex =
        anchor !== undefined
          ? without.indexOf(anchor)
          : others.length > 0
            ? without.indexOf(others[others.length - 1]) + 1
            : without.length;
      moveTab(drag.id, toIndex);
      return;
    }
    const siblings = [...scroller.querySelectorAll<HTMLElement>('[data-session-id]')];
    let toIndex = 0;
    for (const sibling of siblings) {
      if (sibling.dataset.sessionId === drag.id) continue;
      const box = sibling.getBoundingClientRect();
      if (event.clientX > box.left + box.width / 2) toIndex += 1;
    }
    moveTab(drag.id, toIndex);
  };

  const endDrag = (commit: boolean) => {
    dragCleanupRef.current?.();
    dragCleanupRef.current = null;
    // The click event fires after pointerup; openSession checks the flag,
    // so clear it a tick later.
    const drag = dragRef.current;
    dragRef.current = null;
    const dropId = dropGroupRef.current;
    setDropGroup(null);
    if (drag?.dragged) {
      suppressClickRef.current = true;
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 0);
      if (commit && dropId) {
        const surface = useSurfaceSessionStore.getState();
        const session = surface.workbenchSessions[drag.id];
        const grouped = computeWorkbenchTabGroups(
          useWorkbenchTabsStore.getState().tabIds,
          surface.workbenchSessions
        );
        const target = grouped?.find((entry) => entry.id === dropId);
        if (session && target) moveSessionToProject(session, target.projectId);
      }
    }
  };

  const handleTabPointerDown = (event: ReactPointerEvent<HTMLDivElement>, id: string) => {
    if (event.button !== 0) return;
    const target = event.target as HTMLElement;
    if (target.closest('[data-tab-close="true"]') || target.closest('input')) return;
    dragRef.current = { id, startX: event.clientX, dragged: false };
    const onMove = (moveEvent: PointerEvent) => handleDragPointerMove(moveEvent);
    const onUp = () => endDrag(true);
    const onCancel = () => endDrag(false);
    window.addEventListener('pointermove', onMove, true);
    window.addEventListener('pointerup', onUp, true);
    window.addEventListener('pointercancel', onCancel, true);
    dragCleanupRef.current?.();
    dragCleanupRef.current = () => {
      window.removeEventListener('pointermove', onMove, true);
      window.removeEventListener('pointerup', onUp, true);
      window.removeEventListener('pointercancel', onCancel, true);
    };
  };

  // ── mod+PageDown / mod+PageUp cycle tabs with wrap-around (product review,
  // 2026-08-10; Cmd on macOS, Ctrl elsewhere — the Track C helper). A
  // window-level capture listener so it works from every surface and wins
  // over the spreadsheet grid's own PageUp/PageDown scrolling. ──
  useEffect(() => {
    // While the modifier stays held after a cycle, further PageDown/Up
    // presses CONTINUE cycling tabs even though the freshly-activated
    // spreadsheet grabbed focus — the Ctrl+Tab muscle memory. Releasing
    // the modifier ends the run; the next chord inside the grid is
    // Excel's sheet navigation again.
    let cyclingRun = false;
    const endRun = (event: KeyboardEvent) => {
      if (event.key === 'Meta' || event.key === 'Control') cyclingRun = false;
    };
    const handler = (event: KeyboardEvent) => {
      if (event.key !== 'PageDown' && event.key !== 'PageUp') return;
      if (!mod(event) || event.shiftKey || event.altKey) return;
      // Inside the spreadsheet workspace the same chord is Excel's
      // sheet-tab navigation — that muscle memory wins there (GO6);
      // title-bar cycling covers every other surface and mode, plus a
      // continued cycling run started outside the grid.
      if (
        !cyclingRun &&
        event.target instanceof HTMLElement &&
        event.target.closest('[data-sheet-chords="true"]')
      ) {
        return;
      }
      const { tabIds: storeIds } = useWorkbenchTabsStore.getState();
      if (storeIds.length === 0) return;
      cyclingRun = true;
      event.preventDefault();
      event.stopPropagation();
      const surface = useSurfaceSessionStore.getState();
      // Cycle in DISPLAY order: grouped when the strip is grouped. Tabs
      // hidden in collapsed groups are included — activation re-opens them.
      const grouped = computeWorkbenchTabGroups(storeIds, surface.workbenchSessions);
      const ids = grouped ? grouped.flatMap((entry) => entry.tabIds) : storeIds;
      const navigation = useNavigationStore.getState();
      const projectId = navigation.activeProjectId.workroom;
      const visible =
        surface.activeWorkbenchSessionIds[
          workbenchProjectKey(projectId, surface.activeWorkbenchMode)
        ] ?? null;
      const current = visible ? ids.indexOf(visible) : -1;
      const step = event.key === 'PageDown' ? 1 : -1;
      // An untabbed visible session starts the cycle at the strip's edge.
      const nextIndex =
        current === -1
          ? step === 1
            ? 0
            : ids.length - 1
          : (current + step + ids.length) % ids.length;
      const session = surface.workbenchSessions[ids[nextIndex]];
      if (!session) return;
      surface.upsertWorkbenchSession(session);
      surface.setActiveWorkbenchMode(session.kind);
      surface.setActiveWorkbenchSession(projectId, session.kind, session.id);
      navigation.setActiveTab('workbench');
    };
    window.addEventListener('keydown', handler, true);
    window.addEventListener('keyup', endRun, true);
    return () => {
      window.removeEventListener('keydown', handler, true);
      window.removeEventListener('keyup', endRun, true);
    };
  }, []);

  // ── Double-click the tab title to rename the session (product review,
  // 2026-08-12). Commits on Enter/blur through the same session-update
  // persistence Workbench uses; Escape cancels. ──
  const [renaming, setRenaming] = useState<{ id: string; draft: string } | null>(null);
  const commitRename = (session: WorkbenchSession) => {
    const title = renaming?.draft.trim();
    setRenaming(null);
    if (!title || title === session.title) return;
    const updated = { ...session, title, updatedAt: new Date().toISOString() };
    upsertSession(updated);
    void persistWorkbenchSession(updated, {
      eventType: 'workbench.session_updated',
      payload: { title },
    })
      .then((saved) => upsertSession(saved))
      .catch((error) => console.warn('could not persist Workbench tab rename', error));
  };

  const openSession = (session: WorkbenchSession) => {
    if (suppressClickRef.current) return;
    // Same rebinding path Workbench home uses, plus surfacing Workbench.
    upsertSession(session);
    setActiveMode(session.kind);
    setActiveSession(activeProjectId, session.kind, session.id);
    setActiveTab('workbench');
  };

  const revealSessionFile = (session: WorkbenchSession) => {
    if (activeTab !== 'workbench' || session.id !== visibleSessionId) {
      openSession(session);
      return;
    }
    const path = currentArtifactVersion(session)?.path ?? session.sourcePath;
    if (!path) {
      openSession(session);
      return;
    }
    void api.artifactExportReveal(path).catch((error) => {
      showError(
        error instanceof Error ? error : new Error(String(error)),
        'Could not reveal file'
      );
    });
  };

  useEffect(() => () => {
    if (revealClickTimerRef.current !== null) {
      window.clearTimeout(revealClickTimerRef.current);
    }
  }, []);

  const handleClose = async (session: WorkbenchSession) => {
    if (!(await confirmWorkbookClose(session.id))) return;
    const neighborId = closeTab(session.id);
    // The question can stay up while the user looks at another tab.
    const surface = useSurfaceSessionStore.getState();
    const visibleNow = surface.activeWorkbenchSessionIds[
      workbenchProjectKey(activeProjectId, surface.activeWorkbenchMode)
    ] ?? null;
    if (session.id !== visibleNow) return;
    const neighbor = neighborId ? surface.workbenchSessions[neighborId] : undefined;
    if (neighbor) {
      // Stay wherever the user is: retarget Workbench without switching
      // surface — only a click on a tab surfaces Workbench.
      upsertSession(neighbor);
      setActiveMode(neighbor.kind);
      setActiveSession(activeProjectId, neighbor.kind, neighbor.id);
    } else {
      clearActiveSession(activeProjectId, session.kind);
    }
  };

  const renderGroupChip = (group: WorkbenchTabGroup) => {
    const isCollapsed = Boolean(collapsedGroups[group.id]);
    const label = groupLabel(group);
    const containsVisible = visibleSessionId !== null && group.tabIds.includes(visibleSessionId);
    const running = group.tabIds.some((id) =>
      Boolean(agentSessions[workbenchRuntimeIdFor(sessions[id] ?? { id })]?.isRunning)
    );
    return (
      <button
        key={`group:${group.id}`}
        type="button"
        data-no-window-drag="true"
        data-testid="workbench-tab-group"
        data-group-id={group.id}
        data-collapsed={isCollapsed ? 'true' : 'false'}
        aria-expanded={!isCollapsed}
        title={isCollapsed ? `Expand ${label}` : `Collapse ${label}`}
        onClick={() => toggleGroupCollapsed(group.id)}
        className={cn(
          'mx-1 flex h-6 max-w-[150px] shrink-0 items-center gap-1 self-center rounded-full border border-border px-2 text-[11px]',
          // A collapsed group holding the visible session takes the active
          // look — "you are inside this folder" — but only while Workbench
          // is the surface on screen (same rule as the tabs).
          isCollapsed && containsVisible && activeTab === 'workbench'
            ? 'bg-card text-foreground'
            : 'text-foreground-muted hover:bg-background-hover hover:text-foreground-secondary',
          dropGroupId === group.id && 'ring-2 ring-primary'
        )}
      >
        <ChevronDown
          className={cn('h-3 w-3 shrink-0 transition-transform', isCollapsed && '-rotate-90')}
        />
        <span className="min-w-0 truncate">{label}</span>
        {isCollapsed && <span className="shrink-0">{group.tabIds.length}</span>}
        {isCollapsed && running && (
          <span
            data-testid="workbench-tab-group-running"
            aria-label="Agent running in group"
            className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-primary motion-reduce:animate-none"
          />
        )}
      </button>
    );
  };

  const renderMenuItem = (id: string) => {
    const session = sessions[id];
    if (!session) return null;
    const { icon: Icon, className: iconClass } = KIND_ICONS[session.kind];
    return (
      <DropdownMenuItem key={id} onSelect={() => openSession(session)}>
        <Icon className={cn('mr-2 h-3.5 w-3.5 shrink-0', iconClass)} />
        <span className="min-w-0 flex-1 truncate">{session.title}</span>
        {id === visibleSessionId && <Check className="ml-2 h-3.5 w-3.5 shrink-0" />}
      </DropdownMenuItem>
    );
  };

  // What the scroller shows: chips interleaved with the tabs of expanded
  // groups when grouping is engaged, else the flat working set.
  type StripItem = { kind: 'chip'; group: WorkbenchTabGroup } | { kind: 'tab'; id: string };
  const stripItems: StripItem[] = groups
    ? groups.flatMap((group): StripItem[] => [
        { kind: 'chip', group },
        ...(collapsedGroups[group.id]
          ? []
          : group.tabIds.map((id): StripItem => ({ kind: 'tab', id }))),
      ])
    : tabIds.map((id): StripItem => ({ kind: 'tab', id }));

  if (tabIds.length === 0) {
    return (
      <div data-tauri-drag-region className={className}>
        <WorkbookSaveDialogs />
      </div>
    );
  }

  return (
    <div data-tauri-drag-region className={cn('flex min-w-0 items-stretch', className)}>
      <WorkbookSaveDialogs />
      <div data-tauri-drag-region className="relative flex min-w-0 flex-initial items-stretch">
        <div
          ref={scrollerRef}
          data-tauri-drag-region
          data-testid="workbench-title-tabs"
          data-overflowing={overflow.left || overflow.right ? 'true' : 'false'}
          className="flex min-w-0 items-end gap-px overflow-x-auto [scrollbar-width:none] pt-2"
        >
        {stripItems.map((item) => {
          if (item.kind === 'chip') return renderGroupChip(item.group);
          const id = item.id;
          const session = sessions[id];
          if (!session) return null;
          const { icon: Icon, className: iconClass } = KIND_ICONS[session.kind];
          const isActive = id === visibleSessionId;
          const running = Boolean(agentSessions[workbenchRuntimeIdFor(session)]?.isRunning);
          return (
            // The tab and its close button are siblings: a button may not
            // contain another control. The wrapper keeps the pointer area,
            // so a click on its padding or icon still opens the session.
            <div
              key={id}
              data-no-window-drag="true"
              data-session-id={id}
              title={session.sourcePath ?? session.title}
              onClick={() => openSession(session)}
              onPointerDown={(event) => handleTabPointerDown(event, id)}
              className={cn(
                // Chrome-style width: tabs share space and shrink to a
                // 90px floor before the strip starts scrolling.
                'group/tab relative flex h-full w-[190px] min-w-[90px] shrink touch-none items-center gap-1.5 rounded-t-lg px-3 text-xs',
                // The active look renders ONLY while Workbench is the surface
                // on screen (product decision, 2026-08-13): from Workroom, no tab may
                // read as selected. aria-pressed still tracks the session the
                // strip returns to. Inline hex: the accent.blue token — this
                // codebase maps Tailwind colors from constants, there is no
                // --primary CSS variable to reference.
                isActive && activeTab === 'workbench'
                  ? 'border border-b-0 border-border bg-card text-foreground shadow-[inset_0_-2px_0_0_#6ca5f7]'
                  : 'text-foreground-muted hover:bg-background-hover hover:text-foreground-secondary'
              )}
            >
              <Icon className={cn('h-3.5 w-3.5 shrink-0', iconClass)} />
              {renaming?.id === id ? (
                <input
                  autoFocus
                  data-no-window-drag="true"
                  data-testid="workbench-tab-rename-input"
                  value={renaming.draft}
                  onChange={(event) =>
                    setRenaming({ id, draft: event.target.value })
                  }
                  onClick={(event) => event.stopPropagation()}
                  onDoubleClick={(event) => event.stopPropagation()}
                  onPointerDown={(event) => event.stopPropagation()}
                  onBlur={() => commitRename(session)}
                  onKeyDown={(event) => {
                    event.stopPropagation();
                    if (event.key === 'Enter') commitRename(session);
                    if (event.key === 'Escape') setRenaming(null);
                  }}
                  className="w-28 min-w-0 rounded-sm border border-border bg-background/80 px-1 text-xs text-foreground outline-none focus:ring-1 focus:ring-primary"
                />
              ) : (
                <button
                  type="button"
                  data-testid="workbench-title-tab"
                  aria-pressed={isActive}
                  className="flex h-full min-w-0 flex-1 items-center gap-1.5 text-left"
                >
                  <span
                    className="min-w-0 flex-1 truncate"
                    title={session.sourcePath ? 'Show file location' : session.title}
                    onClick={(event) => {
                      event.stopPropagation();
                      // Keep the existing double-click-to-rename gesture:
                      // defer only the active tab's single-click reveal long
                      // enough for a second click to cancel it. Inactive tabs
                      // still activate immediately.
                      if (event.detail !== 1) return;
                      if (activeTab !== 'workbench' || session.id !== visibleSessionId) {
                        openSession(session);
                        return;
                      }
                      revealClickTimerRef.current = window.setTimeout(() => {
                        revealClickTimerRef.current = null;
                        revealSessionFile(session);
                      }, 250);
                    }}
                    onDoubleClick={(event) => {
                      event.stopPropagation();
                      if (revealClickTimerRef.current !== null) {
                        window.clearTimeout(revealClickTimerRef.current);
                        revealClickTimerRef.current = null;
                      }
                      setRenaming({ id, draft: session.title });
                    }}
                  >
                    {session.title}
                  </span>
                  {running && (
                    <span
                      data-testid="workbench-tab-running"
                      role="img"
                      aria-label="Agent running"
                      className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-primary motion-reduce:animate-none"
                    />
                  )}
                </button>
              )}
              {unsaved[id] && (
                <span
                  data-testid="workbench-tab-unsaved"
                  role="img"
                  aria-label="Unsaved changes"
                  title="Unsaved changes"
                  className="h-1.5 w-1.5 shrink-0 rounded-full bg-foreground-secondary"
                />
              )}
              <button
                type="button"
                aria-label={`Close tab ${session.title}`}
                data-no-window-drag="true"
                data-tab-close="true"
                onClick={(event) => {
                  event.stopPropagation();
                  void handleClose(session);
                }}
                className={cn(
                  'ml-auto flex h-4 w-4 shrink-0 items-center justify-center rounded-sm text-foreground-muted hover:bg-background-hover hover:text-foreground',
                  !(isActive && activeTab === 'workbench') && 'invisible group-hover/tab:visible'
                )}
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          );
        })}
        </div>
        {/* Fade edges signal hidden tabs; pointer-events-none keeps the
            band beneath them draggable and the tabs clickable. */}
        {overflow.left && (
          <div className="pointer-events-none absolute inset-y-0 left-0 w-6 bg-gradient-to-r from-solid-base/80 to-transparent" />
        )}
        {overflow.right && (
          <div className="pointer-events-none absolute inset-y-0 right-0 w-6 bg-gradient-to-l from-solid-base/80 to-transparent" />
        )}
      </div>
      {/* Controls live OUTSIDE the scroller so they never scroll out of
          reach, no matter how many tabs are open. */}
      {(overflow.left || overflow.right) && (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              data-no-window-drag="true"
              aria-label="All Workbench tabs"
              title="All Workbench tabs"
              className="ml-1 flex h-6 w-6 shrink-0 items-center justify-center self-center rounded-md text-foreground-muted hover:bg-background-hover hover:text-foreground"
            >
              <ChevronDown className="h-3.5 w-3.5" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="max-h-80 w-64 overflow-y-auto">
            {groups
              ? groups.map((group) => (
                  <Fragment key={group.id}>
                    <DropdownMenuLabel className="text-[11px] font-normal text-foreground-muted">
                      {groupLabel(group)}
                    </DropdownMenuLabel>
                    {group.tabIds.map(renderMenuItem)}
                  </Fragment>
                ))
              : tabIds.map(renderMenuItem)}
          </DropdownMenuContent>
        </DropdownMenu>
      )}
      <button
        type="button"
        data-no-window-drag="true"
        aria-label="New Workbench tab"
        title="New Workbench tab"
        onClick={() => {
          // Workbench home is the "new tab page".
          clearActiveSession(activeProjectId, activeMode);
          setActiveTab('workbench');
        }}
        className="ml-1 flex h-6 w-6 shrink-0 items-center justify-center self-center rounded-md text-foreground-muted hover:bg-background-hover hover:text-foreground"
      >
        <Plus className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}
