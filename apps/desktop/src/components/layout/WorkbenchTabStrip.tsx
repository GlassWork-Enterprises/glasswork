import {
  Fragment,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { Check, ChevronDown, ExternalLink, FileText, Plus, Presentation, Table2, X } from 'lucide-react';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { cn } from '@/lib/utils';
import { mod } from '@/lib/keyboard';
import { detachedWindowId } from '@/lib/platform';
import {
  listWorkbenchSessions,
  persistWorkbenchSession,
  workbenchRuntimeIdFor,
} from '@/lib/services/workbenchService';
import { closeWorkbenchWindow, detachWorkbenchTab, selectDetachedTab } from '@/lib/services/workbenchWindow';
import { useWorkbenchDropZone, useWorkbenchTabDrag } from './workbenchWindowDrag';
import {
  currentArtifactVersion,
  workbenchProjectKey,
  type WorkbenchMode,
  type WorkbenchSession,
} from '@/lib/workbench';
import { api } from '@/lib/tauri';
import { showError } from '@/lib/toast';
import { confirmWorkbookClose } from '@/components/workbench/workbookSave';
import { useWorkbookUnsavedMarks } from '@/components/workbench/useWorkbookUnsavedMarks';
import { WorkbookSaveDialogs } from '@/components/workbench/WorkbookSaveDialogs';
import {
  computeWorkbenchTabGroups,
  type WorkbenchTabGroup,
} from '@/lib/workbenchTabGroups';
import { useAgentStore } from '@/stores/agentStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useProjectStore } from '@/stores/projectStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { dockedTabIds, useDockedTabIds, useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';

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

// Allow some vertical drift during horizontal reorders and chip drops.
function isWindowDrop({ clientX, clientY }: PointerEvent, strip: DOMRect) {
  return clientY <= strip.top - 24 || clientY >= strip.bottom + 24 ||
    clientX < 0 || clientX >= window.innerWidth;
}

function groupAt({ clientX, clientY }: PointerEvent) {
  return document.elementFromPoint(clientX, clientY)
    ?.closest<HTMLElement>('[data-group-id]')?.dataset.groupId;
}

export function WorkbenchTabStrip({ className }: { className?: string }) {
  const { zone, dragging, marker } = useWorkbenchDropZone();
  const tabDrag = useWorkbenchTabDrag();
  const band = tabDrag.band;
  const tabIds = useDockedTabIds();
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

  const unsaved = useWorkbookUnsavedMarks(tabIds);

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

  // Tab drags use window listeners. Capture on the stable strip once a
  // drag starts, so live reorders can move the tab node and a release
  // outside the window still lands here. Ordinary clicks keep their target.
  const dragRef = useRef<{ id: string; startX: number; dragged: boolean } | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const suppressClickRef = useRef(false);
  const revealClickTimerRef = useRef<number | null>(null);
  const [dropGroupId, setDropGroup] = useState<string | null>(null);
  const [preview, setPreview] = useState<{ id: string; x: number; y: number } | null>(null);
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
    const scroller = scrollerRef.current;
    if (!drag || !scroller) return;
    const bounds = scroller.getBoundingClientRect();
    const detach = isWindowDrop(event, bounds);
    if (!drag.dragged) {
      if (!detach && Math.abs(event.clientX - drag.startX) <= 5) return;
      drag.dragged = true;
      scroller.setPointerCapture(event.pointerId);
      if (revealClickTimerRef.current !== null) {
        window.clearTimeout(revealClickTimerRef.current);
        revealClickTimerRef.current = null;
      }
    }
    setPreview(detach ? { id: drag.id, x: event.clientX, y: event.clientY } : null);
    tabDrag.update(drag.id, detach ? event : null);
    if (detach || event.clientY < bounds.top || event.clientY > bounds.bottom) {
      setDropGroup(null);
      return;
    }
    const tabIdsNow = dockedTabIds();
    const grouped = computeWorkbenchTabGroups(
      tabIdsNow,
      useSurfaceSessionStore.getState().workbenchSessions
    );
    if (grouped) {
      // Hovering another group's chip arms drop-to-move instead of reorder.
      const ownGroup = grouped.find((entry) => entry.tabIds.includes(drag.id));
      const targetGroupId = groupAt(event);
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

  const endDrag = (drop?: PointerEvent) => {
    dragCleanupRef.current?.();
    dragCleanupRef.current = null;
    // The click event fires after pointerup; openSession checks the flag,
    // so clear it a tick later.
    const drag = dragRef.current;
    dragRef.current = null;
    setPreview(null);
    setDropGroup(null);
    if (drag?.dragged) {
      suppressClickRef.current = true;
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 0);
      const scroller = scrollerRef.current;
      if (!drop || !scroller || !dockedTabIds().includes(drag.id)) return tabDrag.cancel();
      if (isWindowDrop(drop, scroller.getBoundingClientRect())) {
        tabDrag.update(drag.id, drop, true);
        return;
      }
      tabDrag.cancel();
      const dropId = groupAt(drop);
      if (dropId) {
        const surface = useSurfaceSessionStore.getState();
        const session = surface.workbenchSessions[drag.id];
        const grouped = computeWorkbenchTabGroups(
          dockedTabIds(),
          surface.workbenchSessions
        );
        const target = grouped?.find((entry) => entry.id === dropId);
        if (session && target) moveSessionToProject(session, target.projectId);
      }
    }
  };

  const handleTabPointerDown = (event: ReactPointerEvent<HTMLDivElement>, id: string) => {
    if (event.button !== 0 || !event.isPrimary) return;
    if ((event.target as Element).closest('[data-tab-action], input')) return;
    const { pointerId } = event;
    dragRef.current = { id, startX: event.clientX, dragged: false };
    const onMove = (move: PointerEvent) => {
      if (move.pointerId === pointerId) handleDragPointerMove(move);
    };
    const onUp = (up: PointerEvent) => {
      if (up.pointerId === pointerId) endDrag(up);
    };
    const onCancel = (cancel: PointerEvent) => {
      if (cancel.pointerId === pointerId) endDrag();
    };
    const onBlur = () => endDrag();
    const onKey = (key: KeyboardEvent) => {
      if (key.key !== 'Escape' || !dragRef.current?.dragged) return;
      key.preventDefault();
      key.stopPropagation();
      endDrag();
    };
    window.addEventListener('pointermove', onMove, true);
    window.addEventListener('pointerup', onUp, true);
    window.addEventListener('pointercancel', onCancel, true);
    window.addEventListener('blur', onBlur);
    window.addEventListener('keydown', onKey, true);
    dragCleanupRef.current?.();
    dragCleanupRef.current = () => {
      window.removeEventListener('pointermove', onMove, true);
      window.removeEventListener('pointerup', onUp, true);
      window.removeEventListener('pointercancel', onCancel, true);
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('keydown', onKey, true);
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
      const storeIds = dockedTabIds();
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
      if (detachedWindowId) return void selectDetachedTab(session.id);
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
    if (detachedWindowId) return void selectDetachedTab(session.id);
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
    if (detachedWindowId) return closeWorkbenchWindow(session.id, 'close');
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

  return (
    <div ref={zone} data-tauri-drag-region data-testid="workbench-drop-zone"
      className={cn('relative flex min-w-0 items-stretch', className,
        marker !== null && 'rounded-md bg-primary/10 ring-1 ring-inset ring-primary')}>
      <WorkbookSaveDialogs />
      {marker !== null && (
        <div data-testid="workbench-drop-marker" aria-hidden
          className="pointer-events-none absolute inset-y-1 z-10 w-0.5 rounded-full bg-primary"
          style={{ left: marker }} />
      )}
      {dragging && tabIds.length === 0 && (
        <div className="pointer-events-none mx-2 my-1 flex min-w-0 flex-1 items-center justify-center rounded-md border border-dashed border-primary/60 px-2 text-xs text-primary">
          <span className="truncate">Drop here to return to Workbench</span>
        </div>
      )}
      {preview && band && (
        <div
          data-testid="workbench-window-target"
          aria-hidden
          className={cn(
            'pointer-events-none fixed z-[1000] flex items-center overflow-hidden rounded-md border border-primary bg-popover px-3 text-xs shadow-lg',
            band.marker === null ? 'border-dashed text-foreground-secondary' : 'text-primary'
          )}
          style={{ left: band.left, top: band.top, width: band.width, height: band.height }}
        >
          <span className="truncate">{band.title}</span>
          {band.marker !== null && (
            <div className="absolute inset-y-1 w-0.5 rounded-full bg-primary" style={{ left: band.marker }} />
          )}
        </div>
      )}
      {preview && (
        <div
          data-testid="workbench-window-preview"
          className="pointer-events-none fixed z-[1001] flex h-14 w-56 items-center gap-3 rounded-lg border border-primary bg-popover px-3 text-xs shadow-xl"
          style={{
            left: `clamp(8px, ${preview.x + 12}px, calc(100vw - 14rem - 8px))`,
            top: `clamp(8px, ${preview.y + 12}px, calc(100vh - 3.5rem - 8px))`,
          }}
        >
          <ExternalLink aria-hidden className="h-4 w-4 shrink-0 text-primary" />
          <div className="min-w-0">
            <div className="truncate font-medium text-foreground">{sessions[preview.id]?.title}</div>
            <div className="truncate text-foreground-secondary">
              {tabDrag.hint ?? (detachedWindowId && tabIds.length === 1 ? 'Drag to a tab bar' : 'Move to new window')}
            </div>
          </div>
        </div>
      )}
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
          const actionClass = cn(
            'flex h-4 w-4 shrink-0 items-center justify-center rounded-sm text-foreground-muted hover:bg-background-hover hover:text-foreground',
            !(isActive && activeTab === 'workbench') && 'invisible group-hover/tab:visible group-focus-within/tab:visible'
          );
          return (
            // The tab and its actions are siblings: a button may not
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
                'group/tab relative flex h-full w-[190px] min-w-[90px] shrink touch-none items-center gap-1 rounded-t-lg px-2 text-xs',
                preview?.id === id && 'opacity-50',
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
                  data-no-window-drag="true"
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
                      if (suppressClickRef.current || event.detail !== 1) return;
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
                      if (suppressClickRef.current) return;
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
              {renaming?.id !== id && (!detachedWindowId || tabIds.length > 1) && (
                <button
                  type="button"
                  aria-label={`Move ${session.title} to new window`}
                  title="Move to new window"
                  data-no-window-drag="true"
                  data-tab-action="detach"
                  className={actionClass}
                  onClick={(event) => {
                    event.stopPropagation();
                    void detachWorkbenchTab(id);
                  }}
                >
                  <ExternalLink aria-hidden className="h-3 w-3" />
                </button>
              )}
              <button
                type="button"
                aria-label={`Close tab ${session.title}`}
                data-no-window-drag="true"
                data-tab-action="close"
                onClick={(event) => {
                  event.stopPropagation();
                  void handleClose(session);
                }}
                className={actionClass}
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
      {!detachedWindowId && tabIds.length > 0 && (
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
      )}
    </div>
  );
}
