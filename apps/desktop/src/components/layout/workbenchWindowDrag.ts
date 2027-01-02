import { useEffect, useRef, useState, type MouseEvent } from 'react';
import { emitTo } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { WORKBENCH_WINDOW_PREFIX } from '@/lib/platform';
import { closeWorkbenchWindow } from '@/lib/services/workbenchWindow';
import { api } from '@/lib/tauri';
import { computeWorkbenchTabGroups } from '@/lib/workbenchTabGroups';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { dockedTabIds, useWorkbenchTabsStore } from '@/stores/workbenchTabsStore';

interface WindowDrag {
  sessionId: string;
  dragId: number;
  phase: 'move' | 'drop' | 'cancel';
  /** Pointer in the main window's viewport, in CSS pixels. */
  x: number;
  y: number;
}

interface WindowDrop {
  dragId: number;
  phase: WindowDrag['phase'];
  tabIndex: number | null;
  hint?: string;
}

// Measure the real title band on every sample, including the final release.
// A drop reorders within the file's project, never changes its project.
function dropTarget(zone: HTMLElement, { sessionId, x, y }: WindowDrag) {
  const band = zone.getBoundingClientRect();
  if (x < band.left || x >= band.right || y < band.top || y >= band.bottom) return null;
  if (!zone.contains(document.elementFromPoint(x, y))) return null;

  const ids = dockedTabIds();
  const sessions = useSurfaceSessionStore.getState().workbenchSessions;
  const groups = computeWorkbenchTabGroups(ids, sessions);
  const project = sessions[sessionId]?.projectId ?? null;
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

/** Main owns layout and proposes a slot. Only the editor can accept it. */
export function useWorkbenchDropZone() {
  const zone = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState<{ sessionId: string; left: number | null } | null>(null);
  const detached = useWorkbenchTabsStore((state) => state.detached);
  useEffect(() => {
    if (!('__TAURI_INTERNALS__' in window)) return;
    let last: WindowDrop | undefined;
    let finished: number | undefined;
    const listening = getCurrentWindow().listen<WindowDrag>('workbench:window-drag', ({ payload }) => {
      const { sessionId, dragId, phase } = payload;
      // Escape can arrive from the editor ahead of queued native moves.
      if (dragId === finished || !zone.current || !useWorkbenchTabsStore.getState().detached.has(sessionId)) return;
      if (phase !== 'move') {
        finished = dragId;
        if (phase === 'cancel' && last && last.dragId !== dragId) return;
      }
      const target = phase === 'cancel' ? null : dropTarget(zone.current, payload);
      const tabIndex = target?.tabIndex ?? null;
      if (phase === 'move' && last?.dragId === dragId && last.tabIndex === tabIndex) return;
      setHover(phase === 'move' ? { sessionId, left: target?.left ?? null } : null);
      const response = { dragId, phase, tabIndex, hint: target?.hint };
      last = phase === 'move' ? response : undefined;
      void emitTo(WORKBENCH_WINDOW_PREFIX + sessionId, 'workbench:window-drop', response).catch(console.warn);
    });
    return () => { void listening.then((stop) => stop()); };
  }, []);
  const dragging = hover !== null && detached.has(hover.sessionId);
  return { zone, dragging, marker: dragging ? hover.left : null };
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
      void emitTo('main', 'workbench:window-drag', { sessionId, dragId, phase: 'cancel' }).catch(console.warn);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') cancel();
    };
    const listening = getCurrentWindow().listen<WindowDrop>('workbench:window-drop', ({ payload }) => {
      const { dragId, phase, tabIndex } = payload;
      if (active.current !== dragId) return;
      setDropHint(phase === 'move' && tabIndex !== null
        ? payload.hint ?? 'Release to return to Workbench'
        : null);
      if (phase === 'move') return;
      active.current = null;
      if (phase === 'drop' && tabIndex !== null) void closeWorkbenchWindow(sessionId, 'return', tabIndex);
    });
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('blur', cancel);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('blur', cancel);
      void listening.then((stop) => stop());
    };
  }, [sessionId]);

  const startDrag = (event: MouseEvent<HTMLElement>) => {
    if (event.button !== 0 || event.detail !== 1) return;
    if (!(event.target as Element).hasAttribute('data-tauri-drag-region')) return;
    const dragId = crypto.getRandomValues(new Uint32Array(1))[0] || 1;
    active.current = dragId;
    setDropHint(null);
    void api.workbenchTrackWindowDrag({ dragId }).catch((error) => {
      if (active.current === dragId) active.current = null;
      console.warn('Could not track the Workbench window', error);
    });
  };
  return { startDrag, dropHint };
}
