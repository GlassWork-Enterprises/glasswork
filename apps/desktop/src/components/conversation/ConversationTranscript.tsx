import { MessageScroller } from '@shadcn/react/message-scroller';
import { ArrowDown } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, type ReactNode, type UIEvent } from 'react';
import { cn } from '@/lib/utils';
import type { ConversationDensity, ConversationTranscriptItem } from './types';

const CONTENT_DENSITY_CLASSES: Record<ConversationDensity, string> = {
  compact: 'gap-2',
  comfortable: 'gap-3',
  spacious: 'gap-4',
};

interface ConversationScrollSnapshot {
  scrollTop: number;
  atEnd: boolean;
}

const MAX_REMEMBERED_TRANSCRIPTS = 100;
const conversationScrollMemory = new Map<string, ConversationScrollSnapshot>();

function rememberedScrollSnapshot(sessionKey: string): ConversationScrollSnapshot | null {
  return conversationScrollMemory.get(sessionKey) ?? null;
}

function captureScrollSnapshot(viewport: HTMLDivElement): ConversationScrollSnapshot {
  return {
    scrollTop: viewport.scrollTop,
    atEnd: viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight <= 4,
  };
}

function rememberScrollSnapshot(
  sessionKey: string,
  snapshot: ConversationScrollSnapshot,
): void {
  conversationScrollMemory.delete(sessionKey);
  conversationScrollMemory.set(sessionKey, snapshot);
  if (conversationScrollMemory.size > MAX_REMEMBERED_TRANSCRIPTS) {
    const oldestKey = conversationScrollMemory.keys().next().value as string | undefined;
    if (oldestKey) conversationScrollMemory.delete(oldestKey);
  }
}

export interface ConversationTranscriptProps {
  items: readonly ConversationTranscriptItem[];
  /** Recreates scroll state when the user selects a different thread. */
  sessionKey: string;
  accessibleLabel?: string;
  autoFollow?: boolean;
  density?: ConversationDensity;
  emptyContent?: ReactNode;
  leadingContent?: ReactNode;
  trailingContent?: ReactNode;
  hasEarlier?: boolean;
  loadingEarlier?: boolean;
  onLoadEarlier?: () => void | Promise<void>;
  loadEarlierThreshold?: number;
  className?: string;
  viewportClassName?: string;
  contentClassName?: string;
  testId?: string;
}

/**
 * The single transcript interaction policy for every GlassWork conversation.
 *
 * This wrapper intentionally hides the headless scroller dependency. It owns
 * reader-intent detection, follow-while-live behavior, prepend preservation,
 * thread resets, keyboard scrolling, and the jump-to-latest affordance.
 */
export function ConversationTranscript({
  items,
  sessionKey,
  accessibleLabel = 'Conversation messages',
  autoFollow = false,
  density = 'comfortable',
  emptyContent,
  leadingContent,
  trailingContent,
  hasEarlier = false,
  loadingEarlier = false,
  onLoadEarlier,
  loadEarlierThreshold = 240,
  className,
  viewportClassName,
  contentClassName,
  testId,
}: ConversationTranscriptProps) {
  // The scroller reapplies its default when this prop changes. Recording a
  // scroll during this visit must not send the reader back to the top.
  const defaultScrollPosition = useMemo(
    () => rememberedScrollSnapshot(sessionKey) ? 'start' : 'last-anchor',
    [sessionKey],
  );

  return (
    <MessageScroller.Provider
      key={sessionKey}
      autoScroll={autoFollow}
      // Restored transcripts must begin in the scroller's free-scroll mode.
      // Otherwise `last-anchor` keeps re-anchoring to the latest user turn and
      // overwrites the exact position restored by this module.
      defaultScrollPosition={defaultScrollPosition}
      scrollEdgeThreshold={96}
      scrollPreviousItemPeek={48}
    >
      <ConversationTranscriptSession
        items={items}
        sessionKey={sessionKey}
        accessibleLabel={accessibleLabel}
        density={density}
        emptyContent={emptyContent}
        leadingContent={leadingContent}
        trailingContent={trailingContent}
        hasEarlier={hasEarlier}
        loadingEarlier={loadingEarlier}
        onLoadEarlier={onLoadEarlier}
        loadEarlierThreshold={loadEarlierThreshold}
        className={className}
        viewportClassName={viewportClassName}
        contentClassName={contentClassName}
        testId={testId}
      />
    </MessageScroller.Provider>
  );
}

type ConversationTranscriptSessionProps = Omit<ConversationTranscriptProps, 'autoFollow'>;

function ConversationTranscriptSession({
  items,
  sessionKey,
  accessibleLabel,
  density = 'comfortable',
  emptyContent,
  leadingContent,
  trailingContent,
  hasEarlier,
  loadingEarlier,
  onLoadEarlier,
  loadEarlierThreshold = 240,
  className,
  viewportClassName,
  contentClassName,
  testId,
}: ConversationTranscriptSessionProps) {
  const loadInFlight = useRef<Promise<void> | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const rememberedPosition = rememberedScrollSnapshot(sessionKey);
  const hasRememberedPosition = rememberedPosition !== null;
  const restorationPending = useRef(hasRememberedPosition);
  const restorationComplete = useRef(!hasRememberedPosition);
  const latestSnapshot = useRef<ConversationScrollSnapshot | null>(
    rememberedPosition,
  );

  const setViewportRef = useCallback((nextViewport: HTMLDivElement | null) => {
    const previousViewport = viewportRef.current;
    if (previousViewport && !nextViewport) {
      rememberScrollSnapshot(
        sessionKey,
        latestSnapshot.current ?? captureScrollSnapshot(previousViewport),
      );
    }
    viewportRef.current = nextViewport;
  }, [sessionKey]);

  const requestEarlier = useCallback(() => {
    if (!hasEarlier || loadingEarlier || !onLoadEarlier || loadInFlight.current) return;
    const request = Promise.resolve(onLoadEarlier()).then(() => undefined);
    loadInFlight.current = request;
    void request.finally(() => {
      if (loadInFlight.current === request) loadInFlight.current = null;
    });
  }, [hasEarlier, loadingEarlier, onLoadEarlier]);

  const handleScroll = useCallback((event: UIEvent<HTMLDivElement>) => {
    const viewport = event.currentTarget;
    if (viewport.scrollTop <= loadEarlierThreshold) requestEarlier();
    if (!restorationPending.current) {
      const snapshot = captureScrollSnapshot(viewport);
      latestSnapshot.current = snapshot;
      rememberScrollSnapshot(sessionKey, snapshot);
    }
  }, [loadEarlierThreshold, requestEarlier, sessionKey]);

  useEffect(() => {
    const viewport = viewportRef.current;
    const snapshot = rememberedScrollSnapshot(sessionKey);
    if (restorationComplete.current) return;
    if (!viewport || !snapshot || items.length === 0) {
      if (!snapshot) {
        restorationPending.current = false;
        restorationComplete.current = true;
      }
      return;
    }

    restorationPending.current = true;
    let restored = false;
    let restorationFrame = 0;
    let restorationTimeout = 0;
    let resizeObserver: ResizeObserver | null = null;
    const finishRestoration = (force = false) => {
      if (restored) return;
      const maximumScrollTop = Math.max(0, viewport.scrollHeight - viewport.clientHeight);
      // Lazy surfaces can commit their transcript items before the streamed
      // preview has its measured height. Wait for enough layout to restore
      // the saved reader position; eventually clamp if the transcript really
      // became shorter while it was away.
      if (!force && !snapshot.atEnd && maximumScrollTop < snapshot.scrollTop) return;

      restored = true;
      const restoredScrollTop = snapshot.atEnd
        ? maximumScrollTop
        : Math.min(snapshot.scrollTop, maximumScrollTop);
      viewport.scrollTop = restoredScrollTop;
      restorationPending.current = false;
      restorationComplete.current = true;
      const restoredSnapshot = captureScrollSnapshot(viewport);
      latestSnapshot.current = restoredSnapshot;
      rememberScrollSnapshot(sessionKey, restoredSnapshot);
      resizeObserver?.disconnect();
      window.clearTimeout(restorationTimeout);
    };
    restorationFrame = window.requestAnimationFrame(() => finishRestoration());
    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver = new ResizeObserver(() => finishRestoration());
      resizeObserver.observe(viewport);
      const content = viewport.querySelector(':scope > [role="log"]');
      if (content) resizeObserver.observe(content);
    }
    restorationTimeout = window.setTimeout(() => finishRestoration(true), 10_000);

    return () => {
      window.cancelAnimationFrame(restorationFrame);
      window.clearTimeout(restorationTimeout);
      resizeObserver?.disconnect();
    };
  }, [items.length, sessionKey]);

  const empty = items.length === 0;
  const contentClasses = cn(
    'flex min-h-full min-w-0 flex-col',
    CONTENT_DENSITY_CLASSES[density],
    contentClassName,
  );
  return (
    <MessageScroller.Root
      className={cn('relative flex min-h-0 min-w-0 flex-1', className)}
    >
      <MessageScroller.Viewport
        ref={setViewportRef}
        className={cn('min-h-0 min-w-0 flex-1 overflow-y-auto', viewportClassName)}
        aria-label={accessibleLabel}
        data-testid={testId}
        preserveScrollOnPrepend
        onScroll={handleScroll}
      >
        {/* The loading indicator must not shift the message held in place during prepend. */}
        {leadingContent && <div className="relative z-10 h-0">{leadingContent}</div>}
        {/* Keep Content mounted and empty until hydration. The scroller counts
            every direct child as a message when deciding where a page starts. */}
        {empty && (
          <div className={contentClasses} role="log" aria-relevant="additions">
            {emptyContent}
            {trailingContent}
          </div>
        )}
        <MessageScroller.Content hidden={empty} className={empty ? undefined : contentClasses}>
          {items.map((item) => (
            <MessageScroller.Item
              key={item.id}
              messageId={item.id}
              scrollAnchor={item.scrollAnchor}
              className={cn('flex min-w-0 flex-col', item.className)}
            >
              {item.content}
            </MessageScroller.Item>
          ))}
          {!empty && trailingContent}
        </MessageScroller.Content>
      </MessageScroller.Viewport>
      <MessageScroller.Button
        direction="end"
        className="absolute bottom-3 left-1/2 z-20 inline-flex -translate-x-1/2 items-center gap-1.5 rounded-full border border-border bg-[var(--gw-solid-base)] px-3 py-1.5 text-xs font-medium text-foreground-secondary shadow-lg transition hover:border-primary/50 hover:text-foreground data-[active=false]:pointer-events-none data-[active=false]:opacity-0"
        aria-label="Jump to latest message"
        title="Jump to latest message"
      >
        <ArrowDown className="h-3.5 w-3.5" />
        Latest
      </MessageScroller.Button>
    </MessageScroller.Root>
  );
}
