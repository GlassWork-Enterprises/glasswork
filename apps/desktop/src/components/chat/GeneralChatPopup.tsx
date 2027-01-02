import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  Edit3,
  GripHorizontal,
  History,
  Minus,
  MoreHorizontal,
  Plus,
  Trash2,
} from 'lucide-react';
import { EffortPicker } from '@/components/agent/EffortPicker';
import { ModelPicker } from '@/components/agent/ModelPicker';
import {
  CitationInspector,
  type CitationInspectorSelection,
} from '@/components/citations/CitationInspector';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { Input } from '@/components/ui/input';
import {
  ConversationComposer,
  ConversationEmptyState,
  ConversationError,
  ConversationLoadingState,
  ConversationThreadRow,
  ConversationTranscript,
  StreamingAnswerPreview,
  ThreadComposerControls,
  TurnView,
  useConversationComposerFocus,
  useThreadComposer,
  type ComposerSubmitOptions,
} from '@/components/conversation';
import { VoiceInputButton, useVoiceComposer } from '@/features/voice';
import {
  generalChatAgentSessionId,
  generalChatThreadKey,
  deleteGeneralChatThread,
  generalChatProvider,
  listGeneralChatThreads,
  loadGeneralChatTranscript,
  renameGeneralChatThread,
  startGeneralChatTurn,
  stopGeneralChatRun,
} from '@/lib/services/generalChatService';
import {
  subscribeToConversationLedgerEvents,
  type ConversationThread,
} from '@/lib/services/conversationService';
import { confirmAction } from '@/lib/confirmAction';
import { guideToUsableModel } from '@/lib/modelReadiness';
import { presentAgentRun } from '@/lib/runPresentation';
import { showError } from '@/lib/toast';
import { timeAgo } from '@/lib/time';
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
} from '@/lib/floatingPanel';
import { useAgentStore, type AgentSession } from '@/stores/agentStore';
import { useGeneralChatStore } from '@/stores/generalChatStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useSurfaceSessionStore, type WorkroomRunLane, type WorkroomTurn } from '@/stores/surfaceSessionStore';

function scopedAgentSession(session: AgentSession | undefined, startedAt: number): AgentSession | undefined {
  if (!session) return undefined;
  return {
    ...session,
    steps: session.steps.filter((step) => step.timestamp >= startedAt),
  };
}

const DEFAULT_CHAT_SIZE: FloatingPanelSize = { width: 736, height: 608 };
const DEFAULT_CHAT_WITH_CITATION_SIZE: FloatingPanelSize = { width: 1_152, height: 608 };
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

/** One draft for the popup, whichever thread it shows. */
const CHAT_DRAFT_KEY = 'general-chat';

export function GeneralChatPopup() {
  const open = useGeneralChatStore((state) => state.open);
  const activeThreadId = useGeneralChatStore((state) => state.activeThreadId);
  const showRecents = useGeneralChatStore((state) => state.showRecents);
  const activeRun = useGeneralChatStore((state) =>
    state.activeThreadId ? state.activeRuns[state.activeThreadId] : undefined,
  );
  const popupPosition = useGeneralChatStore((state) => state.popupPosition);
  const popupSize = useGeneralChatStore((state) => state.popupSize);
  const closeChat = useGeneralChatStore((state) => state.closeChat);
  const startNewChat = useGeneralChatStore((state) => state.startNewChat);
  const selectThread = useGeneralChatStore((state) => state.selectThread);
  const toggleRecents = useGeneralChatStore((state) => state.toggleRecents);
  const setPopupPosition = useGeneralChatStore((state) => state.setPopupPosition);
  const setPopupGeometry = useGeneralChatStore((state) => state.setPopupGeometry);
  const resetPopupPosition = useGeneralChatStore((state) => state.resetPopupPosition);
  const settings = useSettingsStore((state) => state.settings);
  const setChatDefaultProvider = useSettingsStore((state) => state.setChatDefaultProvider);

  const [threads, setThreads] = useState<ConversationThread[]>([]);
  const [threadsHydrated, setThreadsHydrated] = useState(false);
  const [threadsLoading, setThreadsLoading] = useState(false);
  const [threadsError, setThreadsError] = useState<string | null>(null);
  const [turns, setTurns] = useState<WorkroomTurn[]>([]);
  const message = useSurfaceSessionStore((state) => state.composerDrafts[CHAT_DRAFT_KEY] ?? '');
  const setMessage = useCallback((text: string) => {
    useSurfaceSessionStore.getState().setComposerDraft(CHAT_DRAFT_KEY, text);
  }, []);
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [deletingThreadId, setDeletingThreadId] = useState<string | null>(null);
  const [renamingThread, setRenamingThread] = useState<ConversationThread | null>(null);
  const [renaming, setRenaming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [citationSelection, setCitationSelection] = useState<CitationInspectorSelection | null>(null);
  const messageTextareaRef = useRef<HTMLTextAreaElement>(null);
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

  const agentSessionId = activeThreadId ? generalChatAgentSessionId(activeThreadId) : null;
  const agentSession = useAgentStore((state) =>
    agentSessionId ? state.sessions[agentSessionId] : undefined,
  );
  const chatThreadKey = activeThreadId ? generalChatThreadKey(activeThreadId) : 'chat:none';
  // Chat runs one agent session per thread. A drained message is projected
  // into the local transcript; the ledger reload at run end replaces it.
  const composer = useThreadComposer({
    threadId: activeThreadId,
    threadKey: chatThreadKey,
    // No Edit control while a run row exists but its loop is not up yet —
    // the same window the composer's `disabled` covers.
    turns: activeRun ? undefined : turns,
    draft: message,
    setDraft: setMessage,
    ownRuntimeIds: agentSessionId ? [agentSessionId] : [],
    start: async (content, _options, context) => {
      // Before an edit prunes its turns or a thread is written: the text stays.
      if (await guideToUsableModel(generalChatProvider(settings), settings)) return;
      await startChatRun(content, context.edit.consume());
    },
    stop: async () => {
      if (!activeThreadId) return;
      try {
        await stopGeneralChatRun(activeThreadId);
        await refreshTranscript();
      } catch (cause) {
        const nextError = cause instanceof Error ? cause : new Error(String(cause));
        setError(nextError.message);
        showError(nextError, 'Could not stop Chat');
      }
    },
    projectDrained: ({ prompt }) =>
      setTurns((previous) => [
        ...previous,
        {
          id: `queued:${crypto.randomUUID()}`,
          role: 'user',
          content: prompt,
          threadKey: chatThreadKey,
          createdAt: Date.now(),
        },
      ]),
  });
  // Agent-store truth only: the popup keeps its own "a run row exists but
  // the loop is not up yet" window (see the composer's `disabled`).
  const running = Boolean(agentSession?.isRunning);
  const messageEdit = composer.edit;
  const activeThread = threads.find((thread) => thread.id === activeThreadId) ?? null;
  const provider = generalChatProvider(settings);
  const voiceComposer = useVoiceComposer({
    ownerKey: `chat:${activeThreadId ?? 'new'}`,
    value: message,
    onChange: setMessage,
    textareaRef: messageTextareaRef,
    enabled: open,
  });
  useConversationComposerFocus({
    textareaRef: messageTextareaRef,
    requestKey: `${open}:${activeThreadId ?? 'new'}:${showRecents}`,
    enabled: open && !showRecents,
  });

  const refreshThreads = useCallback(async () => {
    setThreadsLoading(true);
    try {
      const next = await listGeneralChatThreads();
      setThreads(next);
      setThreadsHydrated(true);
      setThreadsError(null);
    } catch (cause) {
      setThreadsError(cause instanceof Error ? cause.message : String(cause));
      throw cause;
    } finally {
      setThreadsLoading(false);
    }
  }, []);

  const refreshTranscript = useCallback(async () => {
    if (!activeThreadId) {
      setTurns([]);
      return;
    }
    setLoading(true);
    try {
      const loaded = await loadGeneralChatTranscript(activeThreadId);
      setTurns(loaded.turns);
    } finally {
      setLoading(false);
    }
  }, [activeThreadId]);

  useEffect(() => {
    if (!open) return;
    void (async () => {
      try {
        await refreshThreads();
      } catch {
        // The service exhausts bounded startup retries before surfacing this.
      }
    })();
    void refreshTranscript().catch(() => undefined);
  }, [open, refreshThreads, refreshTranscript]);

  useEffect(() => {
    let disposed = false;
    let cleanup: (() => void) | undefined;
    void subscribeToConversationLedgerEvents((payload) => {
      if (disposed) return;
      if (open) void refreshThreads().catch(() => undefined);
      if (payload.threadId === activeThreadId) {
        window.setTimeout(() => void refreshTranscript().catch(() => undefined), 80);
      }
    }).then((unlisten) => {
      if (disposed) unlisten();
      else cleanup = unlisten;
    });
    return () => {
      disposed = true;
      cleanup?.();
    };
  }, [activeThreadId, open, refreshThreads, refreshTranscript]);

  const liveTurn = useMemo<WorkroomTurn | null>(() => {
    if (!activeThreadId || !activeRun) return null;
    const session = scopedAgentSession(agentSession, activeRun.startedAt);
    const lane: WorkroomRunLane = {
      sessionId: agentSessionId ?? activeThreadId,
      threadKey: generalChatThreadKey(activeThreadId),
      label: 'Chat response',
      startedAt: activeRun.startedAt,
      runMode: 'work',
      providerType: activeRun.providerType,
      model: activeRun.model,
      ledgerRunId: activeRun.runId,
    };
    const presentation = presentAgentRun({
      session,
      lane,
      status: 'running',
    });
    return {
      id: `live:${activeRun.runId}`,
      role: 'system',
      content: presentation.content,
      status: 'running',
      runId: activeRun.runId,
      runLog: presentation.runLog,
      threadKey: generalChatThreadKey(activeThreadId),
      createdAt: activeRun.startedAt,
    };
  }, [activeRun, activeThreadId, agentSession, agentSessionId]);

  const syncPanelPosition = useCallback(() => {
    if (resizingRef.current) return;
    const overlay = overlayRef.current;
    if (!overlay) return;
    const preferredSize = popupSize ?? (
      citationSelection ? DEFAULT_CHAT_WITH_CITATION_SIZE : DEFAULT_CHAT_SIZE
    );
    const nextSize = clampFloatingPanelSize(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      preferredSize,
      MINIMUM_CHAT_SIZE,
    );
    const next = floatingPanelPixels(
      { width: overlay.clientWidth, height: overlay.clientHeight },
      nextSize,
      popupPosition,
    );
    setPanelSize((current) =>
      current?.width === nextSize.width && current.height === nextSize.height ? current : nextSize,
    );
    setPanelPixels((current) =>
      current?.left === next.left && current.top === next.top ? current : next,
    );
  }, [citationSelection, popupPosition, popupSize]);

  useLayoutEffect(() => {
    if (!open) return;
    syncPanelPosition();
    const observer = new ResizeObserver(syncPanelPosition);
    if (overlayRef.current) observer.observe(overlayRef.current);
    if (panelRef.current) observer.observe(panelRef.current);
    return () => observer.disconnect();
  }, [open, syncPanelPosition]);

  const startDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (event.button !== 0) return;
    if (isChatHeaderControl(event.target)) return;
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
    setPopupPosition(normalizedPanelPosition(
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
    setPopupGeometry(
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

  const submit = async (options?: ComposerSubmitOptions) => {
    if (submitting) return;
    await composer.submit(options);
  };

  // Start a run on the chat's own runtime. The composer hook has already
  // tried the queue; `editOfMessageId` is set when re-sending an edited
  // message, whose replaced turns have just been pruned.
  async function startChatRun(content: string, editOfMessageId: string | null) {
    if (activeRun) return;
    setSubmitting(true);
    setError(null);
    setMessage('');
    try {
      const started = await startGeneralChatTurn({
        threadId: activeThreadId,
        content,
        editOfMessageId,
      });
      await refreshThreads().catch(() => undefined);
      const loaded = await loadGeneralChatTranscript(started.thread.id);
      setTurns(loaded.turns);
    } catch (cause) {
      const nextError = cause instanceof Error ? cause : new Error(String(cause));
      setMessage(content);
      setError(nextError.message);
      showError(nextError, 'Chat could not start');
    } finally {
      setSubmitting(false);
    }
  }

  const deleteChat = async (thread: ConversationThread) => {
    const confirmed = await confirmAction(
      `Delete "${thread.title}"? This permanently removes its messages, run history, citations, and captured source data.`,
      'Delete',
    );
    if (!confirmed) return;
    setDeletingThreadId(thread.id);
    try {
      await deleteGeneralChatThread(thread.id);
      setThreads((current) => current.filter((entry) => entry.id !== thread.id));
      if (activeThreadId === thread.id) {
        setTurns([]);
        setCitationSelection(null);
      }
    } catch (cause) {
      const nextError = cause instanceof Error ? cause : new Error(String(cause));
      setError(nextError.message);
      showError(nextError, 'Chat could not be deleted');
    } finally {
      setDeletingThreadId(null);
    }
  };

  const renameChat = async (title: string) => {
    if (!renamingThread) return;
    setRenaming(true);
    try {
      const renamed = await renameGeneralChatThread(renamingThread.id, title);
      setThreads((current) =>
        current.map((thread) => (thread.id === renamed.id ? renamed : thread)),
      );
      setRenamingThread(null);
    } catch (cause) {
      const nextError = cause instanceof Error ? cause : new Error(String(cause));
      setError(nextError.message);
      showError(nextError, 'Chat could not be renamed');
    } finally {
      setRenaming(false);
    }
  };

  if (!open) return null;

  const historyOnly = showRecents && Boolean(activeThreadId);
  const initialPanelSize = citationSelection
    ? DEFAULT_CHAT_WITH_CITATION_SIZE
    : DEFAULT_CHAT_SIZE;

  return (
    <div ref={overlayRef} className="pointer-events-none absolute inset-0 z-30">
      <section
        ref={panelRef}
        className={cn(
          'pointer-events-auto absolute flex min-h-0 min-w-0 flex-col overflow-hidden rounded-lg border border-border bg-[var(--gw-solid-base)] shadow-2xl',
          resizing && 'select-none',
        )}
        style={{
          width: panelSize?.width ?? popupSize?.width ?? initialPanelSize.width,
          height: panelSize?.height ?? popupSize?.height ?? initialPanelSize.height,
          maxWidth: 'calc(100% - 1rem)',
          maxHeight: 'calc(100% - 1rem)',
          ...(panelPixels
            ? { left: panelPixels.left, top: panelPixels.top }
            : { left: '50%', top: '50%', transform: 'translate(-50%, -50%)' }),
        }}
        role="dialog"
        aria-modal="false"
        aria-label="Project-independent Chat"
        data-testid="general-chat-popup"
      >
        <header
          className={cn(
            'flex h-11 shrink-0 touch-none select-none items-center justify-between gap-3 px-4',
            dragging ? 'cursor-grabbing' : 'cursor-grab',
          )}
          data-testid="general-chat-drag-handle"
          title="Drag Chat; double-click to center"
          onPointerDown={startDrag}
          onPointerMove={moveDrag}
          onPointerUp={finishDrag}
          onPointerCancel={finishDrag}
          onDoubleClick={(event) => {
            if (isChatHeaderControl(event.target)) return;
            resetPopupPosition();
          }}
        >
          <div className="flex min-w-0 items-center gap-2">
            <GripHorizontal className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
            <div className="min-w-0 truncate text-sm font-medium text-foreground">
              {historyOnly ? 'Recent chats' : activeThread?.title ?? 'New chat'}
            </div>
            {activeThread && !historyOnly && (
              <ChatActionsMenu
                thread={activeThread}
                align="start"
                triggerClassName="flex h-6 w-6 items-center justify-center rounded text-muted-foreground hover:bg-background-hover hover:text-foreground"
                deleting={deletingThreadId === activeThread.id}
                onRename={setRenamingThread}
                onDelete={(thread) => void deleteChat(thread)}
              />
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <Button
              variant="ghost"
              size="icon"
              className="h-7 w-7"
              onClick={() => {
                setCitationSelection(null);
                startNewChat();
              }}
              title="New chat"
              aria-label="New chat"
            >
              <Plus className="h-4 w-4" />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              className={cn('h-7 w-7', showRecents && 'bg-background-hover')}
              onClick={() => {
                setCitationSelection(null);
                toggleRecents();
              }}
              title="Recent chats"
              aria-label="Recent chats"
              aria-pressed={showRecents}
            >
              <History className="h-4 w-4" />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              className="h-7 w-7"
              onClick={() => {
                setCitationSelection(null);
                closeChat();
              }}
              title="Minimize Chat"
              aria-label="Minimize Chat"
            >
              <Minus className="h-4 w-4" />
            </Button>
          </div>
        </header>

        <div className="flex min-h-0 flex-1">
          <div className="flex min-w-0 flex-1 flex-col">
            {showRecents ? (
              <div
                className="min-h-0 flex-1 overflow-y-auto px-5 py-4"
                data-testid="general-chat-recents"
              >
              <div className={cn('flex min-h-full flex-col', !activeThreadId && 'justify-end')}>
              <div className="mb-2 text-xs font-medium text-muted-foreground">Recent chats</div>
              {!threadsHydrated && threadsLoading ? (
                <ConversationLoadingState label="Loading chats…" className="pb-4" />
              ) : threadsError && !threadsHydrated ? (
                <ConversationError
                  message="Chat history could not be loaded."
                  className="pb-4"
                  onRetry={() => void refreshThreads().catch(() => undefined)}
                />
              ) : threads.length === 0 ? (
                <div className="pb-4 text-sm text-muted-foreground">No chats yet.</div>
              ) : (
                <div className="flex flex-col pb-3">
                  {threads.map((thread) => (
                    <ConversationThreadRow
                      key={thread.id}
                      title={thread.title}
                      metadata={timeAgo(thread.updatedAt)}
                      selected={activeThreadId === thread.id}
                      onSelect={() => {
                          setCitationSelection(null);
                          selectThread(thread.id);
                      }}
                      actions={<ChatActionsMenu
                        thread={thread}
                        align="end"
                        triggerClassName="mr-2 opacity-0 transition-opacity group-hover/conversation-row:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100"
                        deleting={deletingThreadId === thread.id}
                        onRename={setRenamingThread}
                        onDelete={(selectedThread) => void deleteChat(selectedThread)}
                      />}
                    />
                  ))}
                </div>
              )}
            </div>
            </div>
          ) : (
            <ConversationTranscript
              sessionKey={`chat:${activeThreadId ?? 'new-chat'}`}
              items={[
                ...turns.map((turn) => ({
                  id: turn.id,
                  scrollAnchor: turn.role === 'user',
                  content: (
                    <TurnView
                      turn={turn}
                      onOpenCitation={(citation, claim) => setCitationSelection({ citation, claim })}
                      onEdit={
                        turn.id === messageEdit.editableTurnId
                          ? () => void messageEdit.begin(turn)
                          : undefined
                      }
                      editProminent={messageEdit.editProminent}
                    />
                  ),
                })),
                ...(liveTurn ? [{ id: liveTurn.id, content: <TurnView turn={liveTurn} /> }] : []),
              ]}
              emptyContent={loading
                ? <ConversationLoadingState label="Loading chat…" />
                : <ConversationEmptyState>Start a conversation.</ConversationEmptyState>}
              trailingContent={running ? <StreamingAnswerPreview sessionId={agentSessionId} /> : null}
              viewportClassName="px-5 py-4"
              contentClassName="mx-auto w-full max-w-4xl"
              testId="general-chat-transcript"
            />
          )}

            {!historyOnly && (
              <div className="shrink-0 p-3 pt-0">
            <ThreadComposerControls
                composer={composer}
                running={running}
                draft={message}
                className="mx-auto mb-2 w-full max-w-4xl"
                testIdPrefix="general-chat"
              />
            <ConversationComposer
                voice={voiceComposer}
                textareaRef={messageTextareaRef}
                value={message}
                onValueChange={setMessage}
                onSubmit={submit}
                onStop={composer.stop}
                running={running}
                runningSubmitBehavior="submit-or-stop"
                sendLabel={running ? 'Steer run' : 'Send message'}
                submitting={submitting}
                disabled={Boolean(activeRun) && !running}
                placeholder="Message GlassWork Chat"
                className="mx-auto w-full max-w-4xl"
                testId="general-chat-composer"
                error={error ? <ConversationError message={error} className="mb-2 px-2 text-xs" /> : null}
                toolbar={<>
                  <ModelPicker
                    providerType={provider.providerType}
                    model={provider.model}
                    baseUrl={provider.baseUrl}
                    onChange={(providerType, model) => {
                      const baseUrl = providerType === provider.providerType ? provider.baseUrl : undefined;
                      void setChatDefaultProvider(providerType, model, baseUrl).catch((cause) => {
                        showError(cause, 'Could not save Chat model');
                      });
                    }}
                    triggerVariant="compact"
                    className="max-w-[14rem]"
                  />
                  <EffortPicker
                    providerType={provider.providerType}
                    model={provider.model}
                    className="h-8 rounded-full bg-background-tertiary px-2.5 hover:bg-background-hover"
                  />
                </>}
                actions={<VoiceInputButton
                    controller={voiceComposer}
                    disabled={submitting || (Boolean(activeRun) && !running)}
                    className="h-8 w-8 rounded-full"
                  />}
            />
              </div>
            )}
          </div>
          {citationSelection && (
            <CitationInspector
              selection={citationSelection}
              onClose={() => setCitationSelection(null)}
            />
          )}
        </div>
        {RESIZE_HANDLES.map(({ edge, className }) => (
          <div
            key={edge}
            className={cn('absolute z-50 touch-none', className)}
            data-testid={`general-chat-resize-${edge}`}
            onPointerDown={(event) => startResize(edge, event)}
            onPointerMove={moveResize}
            onPointerUp={finishResize}
            onPointerCancel={finishResize}
          />
        ))}
      </section>
      <RenameChatDialog
        thread={renamingThread}
        submitting={renaming}
        onOpenChange={(nextOpen) => {
          if (!nextOpen && !renaming) setRenamingThread(null);
        }}
        onSubmit={renameChat}
      />
    </div>
  );
}

function ChatActionsMenu({
  thread,
  align,
  triggerClassName,
  deleting,
  onRename,
  onDelete,
}: {
  thread: ConversationThread;
  align: 'start' | 'center' | 'end';
  triggerClassName?: string;
  deleting: boolean;
  onRename: (thread: ConversationThread) => void;
  onDelete: (thread: ConversationThread) => void;
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className={cn('shrink-0', triggerClassName)}
          title={`Chat actions for ${thread.title}`}
          aria-label={`Chat actions for ${thread.title}`}
        >
          <MoreHorizontal className="h-3.5 w-3.5" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align={align} className="w-44">
        <DropdownMenuItem onSelect={() => window.setTimeout(() => onRename(thread), 0)}>
          <Edit3 className="mr-2 h-3.5 w-3.5" />
          Rename chat
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem
          onSelect={() => window.setTimeout(() => onDelete(thread), 0)}
          disabled={deleting}
          className="text-destructive focus:text-destructive"
        >
          <Trash2 className="mr-2 h-3.5 w-3.5" />
          Delete chat…
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function RenameChatDialog({
  thread,
  submitting,
  onOpenChange,
  onSubmit,
}: {
  thread: ConversationThread | null;
  submitting: boolean;
  onOpenChange: (open: boolean) => void;
  onSubmit: (title: string) => Promise<void>;
}) {
  const [value, setValue] = useState('');

  useEffect(() => {
    setValue(thread?.title ?? '');
  }, [thread]);

  return (
    <Dialog open={Boolean(thread)} onOpenChange={onOpenChange}>
      <DialogContent className="border-border bg-[var(--gw-solid-base)]">
        <form
          className="space-y-4"
          onSubmit={(event) => {
            event.preventDefault();
            void onSubmit(value);
          }}
        >
          <DialogHeader>
            <DialogTitle>Rename chat</DialogTitle>
          </DialogHeader>
          <Input
            value={value}
            onChange={(event) => setValue(event.target.value)}
            autoFocus
            aria-label="New chat name"
            disabled={submitting}
          />
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => onOpenChange(false)}
              disabled={submitting}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              disabled={!value.trim() || value.trim() === thread?.title || submitting}
            >
              Rename
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
