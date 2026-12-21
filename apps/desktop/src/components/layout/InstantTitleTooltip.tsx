import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';

const STORED_TITLE_ATTR = 'data-instant-tooltip-title';
const NATIVE_TITLE_MOVED_ATTR = 'data-instant-tooltip-native-title';

interface TooltipState {
  text: string;
  x: number;
  y: number;
  xAlign: 'left' | 'center' | 'right';
  yAlign: 'above' | 'below';
}

function titledElement(target: EventTarget | null): HTMLElement | null {
  return target instanceof Element ? target.closest<HTMLElement>('[title], [data-instant-tooltip-title]') : null;
}

function tooltipText(element: HTMLElement): string {
  return (
    element.getAttribute('title') ||
    element.getAttribute(STORED_TITLE_ATTR) ||
    ''
  ).trim();
}

function hideNativeTooltip(element: HTMLElement) {
  const title = element.getAttribute('title');
  if (!title) return;
  element.setAttribute(STORED_TITLE_ATTR, title);
  element.setAttribute(NATIVE_TITLE_MOVED_ATTR, 'true');
  element.removeAttribute('title');
}

function restoreNativeTooltip(element: HTMLElement | null) {
  if (!element || element.getAttribute(NATIVE_TITLE_MOVED_ATTR) !== 'true') return;
  const title = element.getAttribute(STORED_TITLE_ATTR);
  if (title && !element.hasAttribute('title')) {
    element.setAttribute('title', title);
  }
  element.removeAttribute(STORED_TITLE_ATTR);
  element.removeAttribute(NATIVE_TITLE_MOVED_ATTR);
}

export function InstantTitleTooltip() {
  const [tooltip, setTooltip] = useState<TooltipState | null>(null);

  useEffect(() => {
    let activeElement: HTMLElement | null = null;
    let activeTitleObserver: MutationObserver | null = null;

    const positionFor = (element: HTMLElement): Omit<TooltipState, 'text'> => {
      const rect = element.getBoundingClientRect();
      const centerX = rect.left + rect.width / 2;
      const belowSpace = window.innerHeight - rect.bottom;
      const yAlign = belowSpace < 96 && rect.top > belowSpace ? 'above' : 'below';
      const xAlign =
        centerX > window.innerWidth - 176 ? 'right' : centerX < 176 ? 'left' : 'center';

      return {
        x: xAlign === 'right' ? window.innerWidth - 8 : xAlign === 'left' ? 8 : centerX,
        y: yAlign === 'above' ? rect.top - 8 : rect.bottom + 8,
        xAlign,
        yAlign,
      };
    };

    const refresh = () => {
      if (!activeElement) return;
      hideNativeTooltip(activeElement);
      const text = tooltipText(activeElement);
      if (!text) {
        setTooltip(null);
        return;
      }
      setTooltip({ text, ...positionFor(activeElement) });
    };

    const observeTitle = (element: HTMLElement) => {
      activeTitleObserver?.disconnect();
      activeTitleObserver = new MutationObserver(refresh);
      activeTitleObserver.observe(element, {
        attributes: true,
        attributeFilter: ['title', STORED_TITLE_ATTR],
      });
    };

    const show = (element: HTMLElement) => {
      const text = tooltipText(element);
      if (!text) return;
      if (activeElement && activeElement !== element) {
        activeTitleObserver?.disconnect();
        restoreNativeTooltip(activeElement);
      }
      activeElement = element;
      hideNativeTooltip(element);
      observeTitle(element);
      setTooltip({ text, ...positionFor(element) });
    };

    const hide = () => {
      activeTitleObserver?.disconnect();
      activeTitleObserver = null;
      restoreNativeTooltip(activeElement);
      activeElement = null;
      setTooltip(null);
    };

    const handlePointerOver = (event: PointerEvent) => {
      const element = titledElement(event.target);
      if (!element) return;
      show(element);
    };

    const handlePointerMove = (event: PointerEvent) => {
      const element = activeElement;
      if (!element) return;
      if (event.target instanceof Node && element.contains(event.target)) {
        refresh();
        return;
      }
      setTooltip((current) =>
        current && activeElement === element && element.isConnected
          ? { ...current, ...positionFor(element) }
          : current
      );
    };

    const handlePointerOut = (event: PointerEvent) => {
      if (!activeElement) return;
      const related = event.relatedTarget;
      if (related instanceof Node && activeElement.contains(related)) return;
      hide();
    };

    const handleFocusIn = (event: FocusEvent) => {
      const element = titledElement(event.target);
      if (!element) return;
      show(element);
    };

    const handleFocusOut = () => hide();

    document.addEventListener('pointerover', handlePointerOver, true);
    document.addEventListener('pointermove', handlePointerMove, true);
    document.addEventListener('pointerout', handlePointerOut, true);
    document.addEventListener('focusin', handleFocusIn, true);
    document.addEventListener('focusout', handleFocusOut, true);

    return () => {
      document.removeEventListener('pointerover', handlePointerOver, true);
      document.removeEventListener('pointermove', handlePointerMove, true);
      document.removeEventListener('pointerout', handlePointerOut, true);
      document.removeEventListener('focusin', handleFocusIn, true);
      document.removeEventListener('focusout', handleFocusOut, true);
      hide();
    };
  }, []);

  if (!tooltip) return null;

  const transformX = tooltip.xAlign === 'center' ? '-50%' : '0';
  const transformY = tooltip.yAlign === 'above' ? '-100%' : '0';
  // A right-aligned tooltip is anchored by its right edge. Anchored by
  // `left` at the viewport's edge, a fixed box has only the space right of
  // that edge to lay out in and wraps its text one character per line.
  const horizontal =
    tooltip.xAlign === 'right' ? { right: window.innerWidth - tooltip.x } : { left: tooltip.x };

  return createPortal(
    <div
      className="pointer-events-none fixed z-[1000] max-w-xs rounded-sm border border-border bg-popover px-2 py-1 text-xs font-medium text-popover-foreground shadow-md [overflow-wrap:anywhere]"
      style={{ ...horizontal, top: tooltip.y, transform: `translate(${transformX}, ${transformY})` }}
      role="tooltip"
    >
      {tooltip.text}
    </div>,
    document.body
  );
}
