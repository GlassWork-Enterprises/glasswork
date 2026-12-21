import {
  Check,
  ChevronDown,
  FileText,
  Folder,
  Inbox,
  MessagesSquare,
  Pin,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';

import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { listAdoptableThreads } from '@/lib/services/workbenchService';
import { compactTimeAgo } from '@/lib/time';
import { cn } from '@/lib/utils';
import type { WorkbenchSession } from '@/lib/workbench';
import { useProjectStore } from '@/stores/projectStore';
import {
  UNFILED_SCOPE,
  buildPickerTree,
  scopeKeyFor,
  triggerState,
  type PickerScope,
  type ScopeListing,
} from './threadPickerModel';

export interface WorkbenchThreadPickerProps {
  session: Pick<WorkbenchSession, 'id' | 'projectId' | 'threadId'>;
  /** A run is live on the chat; switching would re-key a transcript mid-turn. */
  running: boolean;
  /** null returns the document to its own chat. */
  onAdopt: (threadId: string | null) => void;
}

/** Where a run adopted from another scope actually executes. A document
 *  with no project runs in its own session workspace, not the chat's
 *  project folder — the note must say so rather than name a folder that
 *  does not exist. */
function sandboxNote(ownScopeIsUnfiled: boolean): string {
  return ownScopeIsUnfiled
    ? 'Runs use this document’s own workspace, not the chat’s project folder.'
    : 'Runs use this document’s project folder.';
}

/**
 * Project › Chat picker for the Workbench chat dock. The document's own
 * project sits inline so the common case is one click; every other project
 * is a submenu; orphaned chats appear under Unfiled only when there are
 * any. Same shape as the Workroom's mode select — a button, a menu, a check
 * — so the two composers read as one control.
 */
export function WorkbenchThreadPicker({ session, running, onAdopt }: WorkbenchThreadPickerProps) {
  const projects = useProjectStore((state) => state.projects);
  const [threadsByScope, setThreadsByScope] = useState<Record<string, ScopeListing>>({});
  const [menuOpens, setMenuOpens] = useState(0);

  // An adopted chat needs its title immediately. A document using its own
  // chat can defer the first ledger read until the user opens this menu.
  const scopeKeys = useMemo(() => {
    const keys = new Set<string>([scopeKeyFor(session.projectId), UNFILED_SCOPE]);
    for (const project of projects) keys.add(project.id);
    return [...keys];
  }, [projects, session.projectId]);

  const needsListing = Boolean(session.threadId) || menuOpens > 0;
  useEffect(() => {
    if (!needsListing) return;
    let current = true;
    const projectIds = scopeKeys.map((key) => (key === UNFILED_SCOPE ? null : key));
    void listAdoptableThreads(projectIds).then(
      (listings) => {
        if (current) {
          setThreadsByScope(Object.fromEntries(
            listings.map(({ projectId, threads }) => [scopeKeyFor(projectId), threads])
          ));
        }
      },
      () => {
        if (current) setThreadsByScope(Object.fromEntries(scopeKeys.map((key) => [key, null])));
      },
    );
    return () => {
      current = false;
    };
  }, [needsListing, menuOpens, scopeKeys]);

  const tree = useMemo(
    () => buildPickerTree({ documentProjectId: session.projectId, projects, threadsByScope }),
    [projects, session.projectId, threadsByScope]
  );
  const state = triggerState(
    session.threadId,
    tree,
    scopeKeys.map((key) => threadsByScope[key])
  );
  const adoptedId = session.threadId ?? null;

  const label =
    state.kind === 'adopted'
      ? state.foreignScope
        ? `${state.foreignScope} › ${state.title}`
        : state.title
      : state.kind === 'unavailable'
        ? 'Chat unavailable'
        : state.kind === 'unresolved'
          ? 'Continuing a chat'
          : 'Continue a chat…';
  const title = running
    ? 'Stop the run to switch chats'
    : state.kind === 'unavailable'
      ? 'The chat this document continued was deleted or archived. Pick another, or Just this document.'
      : state.kind === 'unresolved'
        ? 'The chat list has not loaded yet.'
        : state.kind === 'adopted'
          ? label
          : 'Pick a Workroom chat for this document to continue';

  return (
    <DropdownMenu
      onOpenChange={(open) => {
        if (open) setMenuOpens((count) => count + 1);
      }}
    >
      <DropdownMenuTrigger asChild>
        {/* Stays focusable while a run is live: a native-disabled button
            leaves the tab order and hides its own tooltip. The menu still
            opens; choosing a chat is refused by the dock with a toast. */}
        <button
          type="button"
          aria-disabled={running}
          title={title}
          aria-label={`Conversation: ${label}`}
          data-testid="workmate-thread-picker"
          className={cn(
            'inline-flex h-9 min-w-0 max-w-[280px] flex-1 items-center gap-1.5 rounded-md border border-border bg-control px-2.5 text-xs hover:bg-control-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50',
            state.kind === 'adopted' ? 'font-medium text-foreground' : 'text-muted-foreground',
            state.kind === 'unavailable' && 'italic',
            running && 'cursor-not-allowed opacity-50'
          )}
        >
          <MessagesSquare
            className={cn(
              'h-3.5 w-3.5 shrink-0',
              state.kind === 'adopted' ? 'text-accent' : 'text-muted-foreground'
            )}
          />
          <span className="min-w-0 flex-1 truncate text-left">
            {state.kind === 'adopted' && state.foreignScope ? (
              <>
                <span className="font-normal text-muted-foreground">{state.foreignScope} ›</span>{' '}
                {state.title}
              </>
            ) : (
              label
            )}
          </span>
          <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="start"
        className="w-80 bg-[var(--gw-solid-base)]"
        style={MENU_HEIGHT}
      >
        <DropdownMenuItem
          role="menuitemradio"
          aria-checked={adoptedId === null}
          onSelect={() => onAdopt(null)}
          data-testid="workmate-thread-own"
          className="gap-2"
        >
          <FileText className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <span className="flex-1">Just this document</span>
          {adoptedId === null && <Check className="h-3.5 w-3.5 shrink-0 text-accent" />}
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <ScopeHeader scope={tree.own} />
        <ScopeRows scope={tree.own} adoptedId={adoptedId} onAdopt={onAdopt} indent />
        {tree.others.length > 0 && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuLabel className="text-xs font-medium text-muted-foreground">
              Other projects
            </DropdownMenuLabel>
            {tree.others.map((scope) => (
              <DropdownMenuSub key={scope.key}>
                <DropdownMenuSubTrigger
                  className="gap-2"
                  data-testid={`workmate-thread-scope-${scope.key}`}
                >
                  <ScopeIcon scope={scope} />
                  <span className="flex-1 truncate">{scope.name}</span>
                  <ScopeCount scope={scope} />
                </DropdownMenuSubTrigger>
                <DropdownMenuSubContent
                  className="w-80 bg-[var(--gw-solid-base)]"
                  style={MENU_HEIGHT}
                >
                  <ScopeRows scope={scope} adoptedId={adoptedId} onAdopt={onAdopt} />
                  <DropdownMenuSeparator />
                  <div
                    className="px-2 py-1.5 text-[11px] text-muted-foreground"
                    data-testid="workmate-thread-sandbox-note"
                  >
                    {sandboxNote(tree.own.unfiled)}
                  </div>
                </DropdownMenuSubContent>
              </DropdownMenuSub>
            ))}
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** The Select this replaced scrolled at max-h-96; a menu must too, or a
 *  busy project pushes rows off-screen. Inline so it cannot lose to the
 *  wrapper's overflow-hidden. */
const MENU_HEIGHT = {
  maxHeight: 'var(--radix-dropdown-menu-content-available-height)',
  overflowY: 'auto' as const,
};

function ScopeIcon({ scope }: { scope: PickerScope }) {
  const Icon = scope.unfiled ? Inbox : Folder;
  return <Icon className="h-3 w-3 shrink-0 text-muted-foreground" />;
}

function ScopeCount({ scope }: { scope: PickerScope }) {
  if (!scope.threads) return null;
  return <span className="ml-auto pl-3 text-[11px] text-muted-foreground">{scope.threads.length}</span>;
}

function ScopeHeader({ scope }: { scope: PickerScope }) {
  return (
    <DropdownMenuLabel className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
      <ScopeIcon scope={scope} />
      <span className="truncate">{scope.name}</span>
      <ScopeCount scope={scope} />
    </DropdownMenuLabel>
  );
}

function ScopeRows({
  scope,
  adoptedId,
  onAdopt,
  indent = false,
}: {
  scope: PickerScope;
  adoptedId: string | null;
  onAdopt: (threadId: string) => void;
  /** Own-scope rows align their text with "Just this document" above them. */
  indent?: boolean;
}) {
  if (scope.threads === undefined) {
    return (
      <DropdownMenuItem disabled className={cn(indent && 'pl-[30px]')}>
        Loading…
      </DropdownMenuItem>
    );
  }
  if (scope.threads === null) {
    return (
      <DropdownMenuItem disabled className={cn(indent && 'pl-[30px]')}>
        Couldn’t load chats
      </DropdownMenuItem>
    );
  }
  if (scope.threads.length === 0) {
    return (
      <DropdownMenuItem disabled className={cn(indent && 'pl-[30px]')}>
        No chats yet
      </DropdownMenuItem>
    );
  }
  return (
    <>
      {scope.threads.map((thread) => {
        const adopted = thread.id === adoptedId;
        return (
          <DropdownMenuItem
            key={thread.id}
            role="menuitemradio"
            aria-checked={adopted}
            textValue={thread.title}
            onSelect={() => onAdopt(thread.id)}
            data-testid={`workmate-thread-option-${thread.id}`}
            className={cn('items-start gap-3', indent && 'pl-[30px]')}
          >
            <span className="line-clamp-2 min-w-0 flex-1 leading-tight">
              {thread.pinned && (
                <Pin className="mr-1.5 inline-block h-3 w-3 align-[-1px] text-muted-foreground" />
              )}
              {thread.title}
            </span>
            {adopted ? (
              <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-accent" />
            ) : (
              <span className="shrink-0 pt-0.5 text-[11px] text-muted-foreground">
                {compactTimeAgo(thread.updatedAt)}
              </span>
            )}
          </DropdownMenuItem>
        );
      })}
    </>
  );
}
