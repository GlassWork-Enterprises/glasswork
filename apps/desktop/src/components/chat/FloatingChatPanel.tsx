import { useCallback, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { GripHorizontal } from 'lucide-react';
import { cn } from '@/lib/utils';
import {
  clampFloatingPanelSize,
  clampFloatingPanelPixels,
  floatingPanelPixels,
  normalizedPanelPosition,
  resizeFloatingPanel,
  type FloatingPanelPixels,
  type FloatingPanelRect,
  type FloatingPanelResizeEdge,
  type FloatingPanelSize,
  type NormalizedPanelPosition,
} from '@/lib/floatingPanel';

const MINIMUM_CHAT_SIZE: FloatingPanelSize = { width: 480, height: 360 };
const CHAT_HEADER_CONTROL_SELECTOR =
  'button, a[href], input, textarea, select, [role="menuitem"]';

function isChatHeaderControl(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest(CHAT_HEADER_CONTROL_SELECTOR));
}

const RESIZE_HANDLES: Array<{
  edge: FloatingPanelResizeEdge;
  className: string;
}> = [
  { edge: 'n', className: 'left-3 right-3 top-0 h-1.5 cursor-n-resize' },
  { edge: 'e', className: 'bottom-3 right-0 top-3 w-1.5 cursor-e-resize' },
  { edge: 's', className: 'bottom-0 left-3 right-3 h-1.5 cursor-s-resize' },
  { edge: 'w', className: 'bottom-3 left-0 top-3 w-1.5 cursor-w-resize' },
  { edge: 'ne', className: 'right-0 top-0 h-3 w-3 cursor-ne-resize' },
  { edge: 'se', className: 'bottom-0 right-0 h-3 w-3 cursor-se-resize' },
  { edge: 'sw', className: 'bottom-0 left-0 h-3 w-3 cursor-sw-resize' },
  { edge: 'nw', className: 'left-0 top-0 h-3 w-3 cursor-nw-resize' },
];

interface FloatingChatPanelProps {
  label: string;
  role?: 'region' | 'dialog';
  testId: string;
  position: NormalizedPanelPosition;
  size: FloatingPanelSize;
  compact?: boolean;
  onMove: (position: NormalizedPanelPosition) => void;
  onResize: (position: NormalizedPanelPosition, size: FloatingPanelSize) => void;
  onCenter: () => void;
  heading: ReactNode;
  actions: ReactNode;
  children: ReactNode;
}

/** Chat and the artifact composers share one bounded, non-modal window. */
export function FloatingChatPanel({
  label, role = 'dialog', testId, position, size: preferredSize, compact = false,
  onMove, onResize, onCenter, heading, actions, children,
}: FloatingChatPanelProps) {
  const overlayRef = useRef<HTMLDivElement>(null);
  const panelRef = useRef<HTMLElement>(null);
  const dragRef = useRef<{
    pointerId: number;
    grabX: number;
    grabY: number;
  } | null>(null);
  const resizeRef = useRef<{
    pointerId: number;
    edge: FloatingPanelResizeEdge;
    startX: number;
    startY: number;
    startRect: FloatingPanelRect;
  } | null>(null);
  const resizingRef = useRef(false);
  const [panelPixels, setPanelPixels] = useState<FloatingPanelPixels | null>(null);
  const [panelSize, setPanelSize] = useState<FloatingPanelSize | null>(null);
  const [dragging, setDragging] = useState(false);
  const [resizing, setResizing] = useState(false);

  const syncPanelPosition = useCallback(() => {
    if (resizingRef.current) return;
    const overlay = overlayRef.current;
    if (!overlay) return;
    const nextSize = clampFloatingPanelSize(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      preferredSize,
      MINIMUM_CHAT_SIZE,
    );
    // A compact composer follows its content, including approvals and attachments.
    if (compact && panelRef.current) nextSize.height = panelRef.current.offsetHeight;
    const next = floatingPanelPixels(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      nextSize,
      position,
    );
    setPanelSize((current) =>
      current?.width === nextSize.width && current.height === nextSize.height ? current : nextSize,
    );
    setPanelPixels((current) =>
      current?.left === next.left && current.top === next.top ? current : next,
    );
  }, [compact, position, preferredSize]);

  useLayoutEffect(() => {
    syncPanelPosition();
    const observer = new ResizeObserver(syncPanelPosition);
    if (overlayRef.current) observer.observe(overlayRef.current);
    if (panelRef.current) observer.observe(panelRef.current);
    return () => observer.disconnect();
  }, [syncPanelPosition]);

  const startDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (event.button !== 0) return;
    // Menus portal to the document body but their events still bubble through
    // this React header. Never capture a menu selection as a drag.
    if (!event.currentTarget.contains(event.target as Node) || isChatHeaderControl(event.target)) return;
    const overlay = overlayRef.current;
    const panel = panelRef.current;
    if (!overlay || !panel) return;
    const panelRect = panel.getBoundingClientRect();
    dragRef.current = {
      pointerId: event.pointerId,
      grabX: event.clientX - panelRect.left,
      grabY: event.clientY - panelRect.top,
    };
    event.currentTarget.setPointerCapture(event.pointerId);
    setDragging(true);
    event.preventDefault();
  };

  const moveDrag = (event: React.PointerEvent<HTMLElement>) => {
    const drag = dragRef.current;
    const overlay = overlayRef.current;
    const panel = panelRef.current;
    if (!drag || drag.pointerId !== event.pointerId || !overlay || !panel) return;
    const overlayRect = overlay.getBoundingClientRect();
    setPanelPixels(clampFloatingPanelPixels(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      { width: panel.offsetWidth, height: panel.offsetHeight },
      {
        left: event.clientX - overlayRect.left - drag.grabX,
        top: event.clientY - overlayRect.top - drag.grabY,
      },
    ));
  };

  const finishDrag = (event: React.PointerEvent<HTMLElement>) => {
    const drag = dragRef.current;
    const overlay = overlayRef.current;
    const panel = panelRef.current;
    if (!drag || drag.pointerId !== event.pointerId || !overlay || !panel) return;
    const overlayRect = overlay.getBoundingClientRect();
    const panelRect = panel.getBoundingClientRect();
    onMove(normalizedPanelPosition(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      { width: panel.offsetWidth, height: panel.offsetHeight },
      { left: panelRect.left - overlayRect.left, top: panelRect.top - overlayRect.top },
    ));
    dragRef.current = null;
    setDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  };

  const resizeRectForEvent = (event: React.PointerEvent<HTMLElement>): FloatingPanelRect | null => {
    const resize = resizeRef.current;
    const overlay = overlayRef.current;
    if (!resize || resize.pointerId !== event.pointerId || !overlay) return null;
    return resizeFloatingPanel(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      resize.startRect,
      resize.edge,
      { x: event.clientX - resize.startX, y: event.clientY - resize.startY },
      MINIMUM_CHAT_SIZE,
    );
  };

  const startResize = (
    edge: FloatingPanelResizeEdge,
    event: React.PointerEvent<HTMLDivElement>,
  ) => {
    if (event.button !== 0) return;
    const overlay = overlayRef.current;
    const panel = panelRef.current;
    if (!overlay || !panel) return;
    const overlayRect = overlay.getBoundingClientRect();
    const panelRect = panel.getBoundingClientRect();
    resizeRef.current = {
      pointerId: event.pointerId,
      edge,
      startX: event.clientX,
      startY: event.clientY,
      startRect: {
        left: panelRect.left - overlayRect.left,
        top: panelRect.top - overlayRect.top,
        width: panelRect.width,
        height: panelRect.height,
      },
    };
    resizingRef.current = true;
    event.currentTarget.setPointerCapture(event.pointerId);
    setResizing(true);
    event.preventDefault();
    event.stopPropagation();
  };

  const moveResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const rect = resizeRectForEvent(event);
    if (!rect) return;
    setPanelPixels({ left: rect.left, top: rect.top });
    setPanelSize({ width: rect.width, height: rect.height });
  };

  const finishResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const rect = resizeRectForEvent(event);
    const overlay = overlayRef.current;
    if (!rect || !overlay) return;
    const size = { width: rect.width, height: rect.height };
    setPanelPixels({ left: rect.left, top: rect.top });
    setPanelSize(size);
    onResize(
      normalizedPanelPosition(
        { width: overlay.clientWidth, height: overlay.clientHeight },
        size,
        { left: rect.left, top: rect.top },
      ),
      size,
    );
    resizeRef.current = null;
    resizingRef.current = false;
    setResizing(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  };

  return (
    <div ref={overlayRef} className="pointer-events-none absolute inset-0 z-30">
      <section
        ref={panelRef}
        className={cn(
          'pointer-events-auto absolute flex min-h-0 min-w-0 flex-col overflow-hidden rounded-lg border border-border bg-[var(--gw-solid-base)] shadow-2xl',
          resizing && 'select-none',
        )}
        style={{
          width: panelSize?.width ?? preferredSize.width,
          height: compact ? undefined : panelSize?.height ?? preferredSize.height,
          maxWidth: 'calc(100% - 1rem)',
          maxHeight: 'calc(100% - 1rem)',
          ...(panelPixels
            ? { left: panelPixels.left, top: panelPixels.top }
            : { left: '50%', top: '50%', transform: 'translate(-50%, -50%)' }),
        }}
        role={role}
        aria-modal={role === 'dialog' ? false : undefined}
        aria-label={label}
        data-testid={`${testId}-popup`}
      >
        <header
          className={cn(
            'flex h-11 shrink-0 touch-none select-none items-center justify-between gap-3 px-4',
            dragging ? 'cursor-grabbing' : 'cursor-grab',
          )}
          data-testid={`${testId}-drag-handle`}
          title="Drag Chat; double-click to center"
          onPointerDown={startDrag}
          onPointerMove={moveDrag}
          onPointerUp={finishDrag}
          onPointerCancel={finishDrag}
          onDoubleClick={(event) => {
            if (isChatHeaderControl(event.target)) return;
            onCenter();
          }}
        >
          <div className="flex min-w-0 items-center gap-2">
            <GripHorizontal className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
            {heading}
          </div>
          <div className="flex shrink-0 items-center gap-1">{actions}</div>
        </header>
        {children}
        {!compact && RESIZE_HANDLES.map(({ edge, className }) => (
          <div
            key={edge}
            className={cn('absolute z-50 touch-none', className)}
            data-testid={`${testId}-resize-${edge}`}
            onPointerDown={(event) => startResize(edge, event)}
            onPointerMove={moveResize}
            onPointerUp={finishResize}
            onPointerCancel={finishResize}
          />
        ))}
      </section>
    </div>
  );
}
