import { Check, ChevronDown, MessagesSquare } from 'lucide-react';
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { isRuntimeSessionId } from '@/lib/services/threadRuntime';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSessionStore } from '@/stores/sessionStore';

/** Keep the output's project mounted when switching the floating composer. */
export function WorkroomThreadPicker() {
  const sessions = useSessionStore((state) => state.sessions);
  const projectId = useNavigationStore((state) => state.activeProjectId.workroom);
  const activeId = useNavigationStore((state) => state.activeSessionId.workroom);
  const select = useNavigationStore((state) => state.setActiveSession);
  const chats = sessions.filter((session) =>
    session.surface === 'workroom' && session.sessionType === 'chat' &&
    (session.projectId ?? null) === projectId && !isRuntimeSessionId(session.id)
  );
  const name = chats.find((chat) => chat.id === activeId)?.name ?? 'New chat';
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" aria-label={`Conversation: ${name}`}
          className="inline-flex h-8 min-w-0 max-w-72 items-center gap-2 rounded px-2 text-xs hover:bg-background-hover">
          <MessagesSquare className="h-3.5 w-3.5 shrink-0 text-primary" />
          <span className="truncate">{name}</span>
          <ChevronDown className="h-3.5 w-3.5 shrink-0" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="max-h-80 w-72 overflow-y-auto bg-[var(--gw-solid-base)]">
        <DropdownMenuItem onSelect={() => select('workroom', null)}>New chat</DropdownMenuItem>
        {chats.map((chat) => (
          <DropdownMenuItem key={chat.id} onSelect={() => select('workroom', chat.id)}>
            <span className="flex-1 truncate">{chat.name}</span>
            {chat.id === activeId && <Check className="h-4 w-4 text-primary" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
