import { useCallback, useEffect, useRef, useState } from 'react';
import { Minus, Search, TerminalSquare, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { TerminalViewLazy } from '@/components/dev/TerminalViewLazy';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useTerminalStore } from '@/stores/terminalStore';
import { showError } from '@/lib/toast';
import { cn } from '@/lib/utils';

const MIN_HEIGHT = 160;
const MAX_HEIGHT = 560;
const DEFAULT_HEIGHT = 288;

/**
 * The Workroom terminal: a resizable drawer under the chat column — not an
 * Output tab and never a separate window. Minimize keeps the shell session
 * alive for instant reopen; close also forgets the session so the next
 * open starts a fresh shell.
 *
 * Only Code mode shows it. Another mode hides it exactly as minimize does and
 * leaves `terminalOpen` alone, so Code mode finds it open or minimized as left.
 */
export function WorkroomTerminalDrawer() {
  const { terminalOpen, terminalSessionId, setTerminalOpen, setTerminalSessionId } =
    useSurfaceSessionStore();
  const visible = useSurfaceSessionStore((s) => s.terminalOpen && s.runMode === 'code');
  const workingDirectory = useSessionStore((s) =>
    s.sessions.find((session) => session.id === terminalSessionId)?.workingDirectory
  );
  const deleteSession = useSessionStore((state) => state.deleteSession);
  const requestSearch = useTerminalStore((s) => s.requestSearch);
  const fitTerminal = useTerminalStore((s) => s.fitTerminal);
  const getTerminal = useTerminalStore((s) => s.getTerminal);
  const [height, setHeight] = useState(DEFAULT_HEIGHT);
  const dragState = useRef<{ startY: number; startHeight: number } | null>(null);

  useEffect(() => {
    if (!visible || !terminalSessionId) return;
    const frame = requestAnimationFrame(() => fitTerminal(terminalSessionId));
    return () => cancelAnimationFrame(frame);
  }, [fitTerminal, terminalSessionId, visible]);

  // Focus follows opening the terminal, never a change of mode or thread: someone
  // who returns to a Code thread and types a task must not type it into the shell.
  useEffect(() => {
    if (!terminalOpen || !terminalSessionId) return;
    const frame = requestAnimationFrame(() => getTerminal(terminalSessionId)?.terminal.focus());
    return () => cancelAnimationFrame(frame);
  }, [getTerminal, terminalOpen, terminalSessionId]);

  const onDragStart = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      dragState.current = { startY: event.clientY, startHeight: height };
      const onMove = (move: PointerEvent) => {
        if (!dragState.current) return;
        const delta = dragState.current.startY - move.clientY;
        const next = Math.min(
          MAX_HEIGHT,
          Math.max(MIN_HEIGHT, dragState.current.startHeight + delta)
        );
        setHeight(next);
      };
      const onUp = () => {
        dragState.current = null;
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
    },
    [height]
  );

  if (!terminalSessionId) return null;

  return (
    <div
      className={cn('shrink-0 border-t border-border', !visible && 'hidden')}
      style={{ height }}
      data-testid="workroom-terminal-drawer"
    >
      {/* Resize handle */}
      <div
        className="h-1 w-full cursor-row-resize bg-transparent hover:bg-accent/30"
        onPointerDown={onDragStart}
        title="Drag to resize"
      />
      <div className="flex h-8 items-center gap-2 border-b border-border px-3">
        <TerminalSquare className="h-3.5 w-3.5 text-accent" />
        <span className="text-xs font-medium">Terminal</span>
        {workingDirectory && (
          <span
            className="truncate font-mono text-[10px] text-muted-foreground"
            title={workingDirectory}
          >
            {workingDirectory}
          </span>
        )}
        <span className="min-w-0 flex-1" />
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="h-6 w-6"
          onClick={() => requestSearch(terminalSessionId)}
          title="Search scrollback (⌘F)"
        >
          <Search className="h-3.5 w-3.5" />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="h-6 w-6"
          onClick={() => setTerminalOpen(false)}
          title="Minimize — keeps the shell running"
        >
          <Minus className="h-3.5 w-3.5" />
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="h-6 w-6"
          onClick={() => {
            const closingSessionId = terminalSessionId;
            setTerminalOpen(false);
            setTerminalSessionId(null);
            void deleteSession(closingSessionId).catch((error) => {
              showError(error, 'Could not close terminal');
            });
          }}
          title="Close terminal"
        >
          <X className="h-3.5 w-3.5" />
        </Button>
      </div>
      <div className="h-[calc(100%-2.25rem)] overflow-hidden">
        <TerminalViewLazy sessionId={terminalSessionId} showBadge={false} />
      </div>
    </div>
  );
}
