import { useEffect, useRef, useState, type MouseEvent } from 'react';
import { emitTo } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { detachedWindowId, WORKBENCH_WINDOW_PREFIX } from '@/lib/platform';
import { closeWorkbenchWindow, detachWorkbenchTab, moveWorkbenchTab } from '@/lib/services/workbenchWindow';
import { api } from '@/lib/tauri';
import { computeWorkbenchTabGroups } from '@/lib/workbenchTabGroups';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { dockedTabIds, hasDetachedWorkbenchWindow, useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';

interface WindowDrag {
  sessionId: string;
  sourceLabel: string;
  projectId?: string | null;
  dragId: number;
  phase: 'move' | 'drop' | 'cancel';
  /** Pointer in the destination window's viewport, in CSS pixels. */
  x: number;
  y: number;
}

interface WindowDrop {
  dragId: number;
  targetLabel: string;
  phase: WindowDrag['phase'];
  tabIndex: number | null;
  hint?: string;
  band?: { left: number; top: number; width: number; height: number; title: string; marker: number | null };
}

// Raising the source on mouse down can hide the receiving strip. Mirror
// its bounds in the source without changing focus or losing pointer capture.
function describeBand(zone: HTMLElement, marker: number | null) {
  const { left, top, width, height } = zone.getBoundingClientRect();
  const active = zone.querySelector('[data-testid="workbench-title-tab"][aria-pressed="true"]');
  const title = detachedWindowId && active?.textContent?.trim() || 'Workbench';
  return { left, top, width, height, title, marker };
}

// Measure the real title band on every sample, including the final release.
// A drop reorders within the file's project, never changes its project.
function dropTarget(zone: HTMLElement, { sessionId, projectId, x, y }: WindowDrag) {
  const band = zone.getBoundingClientRect();
  if (x < band.left || x >= band.right || y < band.top || y >= band.bottom) return null;
  if (!zone.contains(document.elementFromPoint(x, y))) return null;

  const ids = dockedTabIds();
  const sessions = useSurfaceSessionStore.getState().workbenchSessions;
  const groups = computeWorkbenchTabGroups(ids, sessions);
  // A detached destination loads only its own sessions.
  const project = projectId === undefined ? sessions[sessionId]?.projectId ?? null : projectId;
  const group = groups?.find((item) => item.projectId === project);
  const siblings = group?.tabIds ?? ids;
  const slot = (tabIndex: number, edge: number, hint?: string) => ({
    tabIndex, hint, left: Math.max(2, Math.min(band.width - 4, edge - band.left)),
  });
  if (groups && !group) return slot(ids.length, band.right);
  let edge = band.left;
  let after: string | undefined;
  for (const tab of zone.querySelectorAll<HTMLElement>('[data-session-id]')) {
    const id = tab.dataset.sessionId!;
    if (!siblings.includes(id)) continue;
    const box = tab.getBoundingClientRect();
    // The foreground window can obscure the entire insertion marker.
    const title = sessions[id]?.title;
    if (x < box.left + box.width / 2) {
      return slot(ids.indexOf(id), box.left, title ? `Release before ${title}` : undefined);
    }
    edge = box.right;
    after = title ? `Release after ${title}` : undefined;
  }
  if (group && edge === band.left) {
    // A collapsed group has only its chip. Activation expands it on return.
    const chip = zone.querySelector(`[data-group-id="${CSS.escape(group.id)}"]`);
    if (chip) edge = chip.getBoundingClientRect().right;
  }
  return slot(group ? ids.indexOf(siblings[siblings.length - 1]) + 1 : ids.length, edge, after);
}

/** The destination owns layout and proposes a slot. Only the source can accept it. */
export function useWorkbenchDropZone() {
  const zone = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState<{ sessionId: string; left: number | null } | null>(null);
  const detached = useWorkbenchTabsStore((state) => state.detached);
  useEffect(() => {
    if (!('__TAURI_INTERNALS__' in window)) return;
    let last: WindowDrop | undefined;
    let finished: number | undefined;
    const win = getCurrentWindow();
    const listening = win.listen<WindowDrag>('workbench:window-drag', ({ payload }) => {
      const { sessionId, dragId, phase, sourceLabel = WORKBENCH_WINDOW_PREFIX + sessionId } = payload;
      // Escape can arrive from the editor ahead of queued native moves.
      if (dragId === finished || !zone.current || sourceLabel === win.label) return;
      if (sourceLabel !== 'main' && !sourceLabel.startsWith(WORKBENCH_WINDOW_PREFIX)) return;
      if (detachedWindowId) {
        if (dockedTabIds().includes(sessionId)) return;
      } else {
        const owner = useWorkbenchTabsStore.getState().detached.get(sessionId);
        if (!owner || WORKBENCH_WINDOW_PREFIX + owner !== sourceLabel) return;
      }
      if (phase !== 'move') {
        finished = dragId;
        if (phase === 'cancel' && last && last.dragId !== dragId) return;
      }
      const target = phase === 'cancel' ? null : dropTarget(zone.current, payload);
      const tabIndex = target?.tabIndex ?? null;
      if (phase === 'move' && last?.dragId === dragId && last.tabIndex === tabIndex) return;
      setHover(phase === 'move' ? { sessionId, left: target?.left ?? null } : null);
      const response = {
        dragId, phase, tabIndex, hint: target?.hint, targetLabel: win.label,
        band: phase === 'move' ? describeBand(zone.current, target?.left ?? null) : undefined,
      };
      last = phase === 'move' ? response : undefined;
      void emitTo(sourceLabel, 'workbench:window-drop', response).catch(console.warn);
    });
    return () => { void listening.then((stop) => stop()); };
  }, []);
  const dragging = hover !== null && Boolean(detachedWindowId || detached.has(hover.sessionId));
  return { zone, dragging, marker: dragging ? hover.left : null };
}

function nextDragId() {
  return crypto.getRandomValues(new Uint32Array(1))[0] || 1;
}

type TabTarget = Awaited<ReturnType<typeof api.workbenchTabDragTargets>>[number];
interface TabDrag {
  sessionId: string;
  dragId: number;
  point: PointerEvent | null;
  targets: TabTarget[];
  target?: TabTarget;
  dropping: boolean;
  timeout?: number;
}

function sendTabDrag({ sessionId, dragId, point, target }: TabDrag, phase: WindowDrag['phase']) {
  if (!target) return;
  const message: WindowDrag = {
    sessionId, dragId, phase, sourceLabel: getCurrentWindow().label,
    projectId: useSurfaceSessionStore.getState().workbenchSessions[sessionId]?.projectId,
    x: point ? (point.clientX - target.x) * target.scale : -1,
    y: point ? (point.clientY - target.y) * target.scale : -1,
  };
  void emitTo(target.label, 'workbench:window-drag', message).catch(console.warn);
}

/** An individual tab keeps pointer capture in its source webview. Native
 * bounds are ordered front to back, excluding that webview: bringing the
 * source to the front must not make a covered strip unreachable. */
export function useWorkbenchTabDrag() {
  const active = useRef<TabDrag | null>(null);
  const [feedback, setFeedback] = useState<{ hint: string | null; band?: WindowDrop['band'] } | null>(null);

  const cancel = () => {
    const drag = active.current;
    if (!drag) return;
    active.current = null;
    window.clearTimeout(drag.timeout);
    sendTabDrag(drag, 'cancel');
    setFeedback(null);
  };

  const finish = (drag: TabDrag, tabIndex: number | null) => {
    if (active.current !== drag) return;
    active.current = null;
    window.clearTimeout(drag.timeout);
    setFeedback(null);
    if (!dockedTabIds().includes(drag.sessionId)) return;
    if (drag.target && tabIndex !== null && Number.isSafeInteger(tabIndex) && tabIndex >= 0) {
      void moveWorkbenchTab(drag.sessionId, drag.target.label, tabIndex);
    } else {
      void detachWorkbenchTab(drag.sessionId);
    }
  };

  useEffect(() => {
    if (!('__TAURI_INTERNALS__' in window)) return;
    const listening = getCurrentWindow().listen<WindowDrop>('workbench:window-drop', ({ payload }) => {
      const drag = active.current;
      if (!drag || payload.dragId !== drag.dragId || !drag.target || payload.targetLabel !== drag.target.label) return;
      if (payload.phase === 'drop' && drag.dropping) finish(drag, payload.tabIndex);
      if (payload.phase === 'move' && !drag.dropping) {
        const { x, y, scale } = drag.target;
        const band = payload.band;
        setFeedback({
          hint: payload.tabIndex === null ? null : payload.hint ??
            (payload.targetLabel === 'main' ? 'Release to return to Workbench' : 'Release to move to window'),
          band: band && {
            left: x + band.left / scale, top: y + band.top / scale,
            width: band.width / scale, height: band.height / scale, title: band.title,
            marker: band.marker === null ? null : band.marker / scale,
          },
        });
      }
    });
    return () => {
      cancel();
      void listening.then((stop) => stop());
    };
  }, []);

  const sample = (drag: TabDrag) => {
    const point = drag.point;
    const target = point ? drag.targets.find(({ x, y, width, height }) =>
      point.clientX >= x && point.clientX < x + width && point.clientY >= y && point.clientY < y + height
    ) : undefined;
    if (drag.target && drag.target.label !== target?.label) {
      sendTabDrag(drag, 'cancel');
      drag.dragId = nextDragId();
      setFeedback(null);
    }
    drag.target = target;
    if (!target) {
      if (drag.dropping) finish(drag, null);
      return;
    }
    // A window may close between native enumeration and the event.
    if (drag.dropping) drag.timeout = window.setTimeout(() => finish(drag, null), 800);
    sendTabDrag(drag, drag.dropping ? 'drop' : 'move');
  };

  const update = (sessionId: string, point: PointerEvent | null, dropping = false) => {
    let drag = active.current;
    if (drag && (drag.dropping || drag.sessionId !== sessionId)) {
      cancel();
      drag = null;
    }
    if (!drag && !point) return;
    if (!hasDetachedWorkbenchWindow()) {
      cancel();
      if (dropping) void detachWorkbenchTab(sessionId);
      return;
    }
    const refresh = !drag || dropping;
    drag ??= { sessionId, point, dragId: nextDragId(), targets: [], dropping };
    active.current = drag;
    drag.point = point;
    drag.dropping = dropping;
    if (!refresh) return sample(drag);
    // Query on departure and release only. A late hover response must
    // never supersede the fresh geometry used to commit a drop.
    void api.workbenchTabDragTargets().catch((error) => {
      console.warn('Could not locate other Workbench windows', error);
      return [];
    }).then((targets) => {
      if (active.current !== drag || drag.dropping !== dropping) return;
      drag.targets = targets;
      sample(drag);
    });
  };
  return { hint: feedback?.hint, band: feedback?.band, update, cancel };
}

/** Leave movement and window snapping to the OS. Pointer capture and mouseup
 * in this webview are unreliable once the native window drag takes over. */
export function useWorkbenchWindowDrag(sessionId: string) {
  const active = useRef<number | null>(null);
  const [dropHint, setDropHint] = useState<string | null>(null);
  useEffect(() => {
    const cancel = () => {
      const dragId = active.current;
      if (dragId === null) return;
      active.current = null;
      setDropHint(null);
      void emitTo('main', 'workbench:window-drag', {
        sessionId, sourceLabel: getCurrentWindow().label, dragId, phase: 'cancel',
      }).catch(console.warn);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') cancel();
    };
    const listening = getCurrentWindow().listen<WindowDrop>('workbench:window-drop', ({ payload }) => {
      const { dragId, phase, tabIndex } = payload;
      if (active.current !== dragId || (payload.targetLabel && payload.targetLabel !== 'main')) return;
      const count = dockedTabIds().length;
      let hint = payload.hint ?? 'Release to return to Workbench';
      if (count > 1) hint = `${count} tabs · ${hint}`;
      setDropHint(phase === 'move' && tabIndex !== null ? hint : null);
      if (phase === 'move') return;
      active.current = null;
      if (phase === 'drop' && tabIndex !== null) void closeWorkbenchWindow(sessionId, 'return-all', tabIndex);
    });
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('blur', cancel);
    return () => {
      cancel();
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('blur', cancel);
      void listening.then((stop) => stop());
    };
  }, [sessionId]);

  const startDrag = (event: MouseEvent<HTMLElement>) => {
    if (event.button !== 0 || event.detail !== 1) return;
    if (!(event.target as Element).hasAttribute('data-tauri-drag-region')) return;
    const dragId = nextDragId();
    active.current = dragId;
    setDropHint(null);
    void api.workbenchTrackWindowDrag({ dragId, sessionId }).catch((error) => {
      if (active.current === dragId) active.current = null;
      console.warn('Could not track the Workbench window', error);
    });
  };
  return { startDrag, dropHint };
}
