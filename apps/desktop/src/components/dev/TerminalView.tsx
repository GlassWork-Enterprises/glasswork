import { Check, ChevronDown, ChevronUp, Pencil, Search, ShieldAlert, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import type { ISearchOptions } from '@xterm/addon-search';
import { useTerminal } from '@/hooks/useTerminal';
import { useTerminalStore } from '@/stores/terminalStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useAgentStore } from '@/stores/agentStore';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { terminalSearch } from '@glasswork/design-system/tokens';
import '@xterm/xterm/css/xterm.css';

interface TerminalViewProps {
  sessionId: string;
  showBadge?: boolean;
  compact?: boolean;
  onActivate?: () => void;
}

const SEARCH_DECORATIONS: ISearchOptions['decorations'] = terminalSearch;

function prettyApprovalInput(value: string) {
  try {
    return JSON.stringify(JSON.parse(value), null, 2);
  } catch {
    return value;
  }
}

export function TerminalView({ sessionId, showBadge = false, compact = false, onActivate }: TerminalViewProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const workingDirectory = useSessionStore((s) => s.sessions.find((session) => session.id === sessionId)?.workingDirectory);
  const { focus, fit } = useTerminal(sessionId, containerRef, workingDirectory);
  const terminalInstance = useTerminalStore((s) => s.terminals.get(sessionId));
  const searchRequest = useTerminalStore((s) => s.searchRequests.get(sessionId));
  const pendingApproval = useAgentStore((s) => s.sessions[sessionId]?.pendingApproval ?? null);
  const approveAction = useAgentStore((s) => s.approveAction);
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [resultIndex, setResultIndex] = useState(-1);
  const [resultCount, setResultCount] = useState(0);
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [regex, setRegex] = useState(false);
  const [searchError, setSearchError] = useState('');
  const [approvalEditorOpen, setApprovalEditorOpen] = useState(false);
  const [approvalText, setApprovalText] = useState('');
  const [approvalBusy, setApprovalBusy] = useState(false);
  const [approvalError, setApprovalError] = useState('');

  const activate = () => {
    onActivate?.();
    focus();
  };

  const searchOptions = useCallback(
    (incremental = false): ISearchOptions => ({
      caseSensitive,
      wholeWord,
      regex,
      incremental,
      decorations: SEARCH_DECORATIONS,
    }),
    [caseSensitive, regex, wholeWord]
  );

  const runSearch = useCallback(
    (direction: 'next' | 'previous', incremental = false) => {
      const term = query;
      if (!terminalInstance || !term) {
        terminalInstance?.searchAddon.clearDecorations();
        setResultIndex(-1);
        setResultCount(0);
        setSearchError('');
        return false;
      }

      if (regex) {
        try {
          new RegExp(term);
        } catch {
          terminalInstance.searchAddon.clearDecorations();
          setResultIndex(-1);
          setResultCount(0);
          setSearchError('Invalid regex');
          return false;
        }
      }

      try {
        const found =
          direction === 'next'
            ? terminalInstance.searchAddon.findNext(term, searchOptions(incremental))
            : terminalInstance.searchAddon.findPrevious(term, searchOptions(false));
        setSearchError(found ? '' : 'No matches');
        if (!found) {
          setResultIndex(-1);
          setResultCount(0);
        }
        return found;
      } catch {
        terminalInstance.searchAddon.clearDecorations();
        setResultIndex(-1);
        setResultCount(0);
        setSearchError('Search failed');
        return false;
      }
    },
    [query, regex, searchOptions, terminalInstance]
  );

  const openSearch = useCallback(() => {
    setSearchOpen(true);
    window.setTimeout(() => {
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    }, 0);
  }, []);

  const closeSearch = useCallback(() => {
    terminalInstance?.searchAddon.clearDecorations();
    setSearchOpen(false);
    setQuery('');
    setResultIndex(-1);
    setResultCount(0);
    setSearchError('');
    window.setTimeout(() => focus(), 0);
  }, [focus, terminalInstance]);

  useEffect(() => {
    // Focus terminal when mounted or session changes
    const timer = setTimeout(() => {
      focus();
    }, 100);

    return () => clearTimeout(timer);
  }, [sessionId, focus]);

  useEffect(() => {
    if (!terminalInstance) return;
    const disposable = terminalInstance.searchAddon.onDidChangeResults((event) => {
      setResultIndex(event.resultIndex);
      setResultCount(event.resultCount);
    });
    return () => {
      disposable.dispose();
      terminalInstance.searchAddon.clearDecorations();
    };
  }, [terminalInstance]);

  useEffect(() => {
    if (!searchRequest) return;
    setSearchOpen(true);
    setQuery(searchRequest.query);
    window.setTimeout(() => {
      searchInputRef.current?.focus();
      if (searchRequest.query) {
        searchInputRef.current?.select();
      }
    }, 0);
  }, [searchRequest]);

  useEffect(() => {
    if (!searchOpen) return;
    runSearch('next', true);
  }, [caseSensitive, query, regex, runSearch, searchOpen, searchRequest?.id, wholeWord]);

  useEffect(() => {
    setApprovalError('');
    setApprovalBusy(false);
    if (!pendingApproval) {
      setApprovalEditorOpen(false);
      setApprovalText('');
      return;
    }
    setApprovalEditorOpen(true);
    setApprovalText(prettyApprovalInput(pendingApproval.toolInput));
  }, [pendingApproval]);

  // Handle container resize
  useEffect(() => {
    const handleResize = () => {
      fit();
    };

    window.addEventListener('resize', handleResize);
    return () => window.removeEventListener('resize', handleResize);
  }, [fit]);

  const handleKeyDownCapture = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'f') {
      event.preventDefault();
      event.stopPropagation();
      openSearch();
    }
  };

  const handleSearchKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    event.stopPropagation();
    if (event.key === 'Escape') {
      event.preventDefault();
      closeSearch();
      return;
    }
    if (event.key === 'Enter') {
      event.preventDefault();
      runSearch(event.shiftKey ? 'previous' : 'next');
    }
  };

  const handleApprovalKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    event.stopPropagation();
    if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
      event.preventDefault();
      void submitApproval(true, approvalText);
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      setApprovalEditorOpen(false);
      setApprovalError('');
    }
  };

  const submitApproval = async (approved: boolean, editedInput?: string | null) => {
    if (!pendingApproval) return;
    setApprovalBusy(true);
    setApprovalError('');
    try {
      await approveAction(sessionId, approved, approved ? editedInput : null);
      setApprovalEditorOpen(false);
      window.setTimeout(() => focus(), 0);
    } catch (error) {
      setApprovalError(error instanceof Error ? error.message : String(error));
    } finally {
      setApprovalBusy(false);
    }
  };

  const resultLabel = searchError
    ? searchError
    : query
      ? resultCount > 0
        ? `${resultIndex >= 0 ? resultIndex + 1 : 'many'} / ${resultCount}`
        : '0 / 0'
      : 'Search scrollback';

  return (
    <div
      // Solid floor on purpose: terminal output keeps a stable contrast
      // base regardless of what the desktop does behind the glass.
      className="relative h-full w-full bg-terminal-bg"
      onKeyDownCapture={handleKeyDownCapture}
    >
      {showBadge && (
        <div className="pointer-events-none absolute right-3 top-2 z-10 max-w-[min(560px,calc(100%-1.5rem))] rounded border border-border bg-background/95 px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground shadow-sm">
          <span className="text-primary">Terminal</span>
          {' '}
          ready
        </div>
      )}
      {/* No floating search button: it covered the first line of output.
          Search opens via ⌘F here, or from the host's header bar through
          terminalStore.requestSearch — the overlay below only appears while
          a search is active. */}
      {searchOpen && (
        <div
          className="absolute left-2 top-2 z-20 flex max-w-[calc(100%-1rem)] flex-wrap items-center gap-1 rounded-md border border-border bg-background/95 p-1 shadow-lg"
          onClick={(event) => event.stopPropagation()}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <Search className="mx-1 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <Input
            ref={searchInputRef}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={handleSearchKeyDown}
            placeholder="Search scrollback"
            className="h-7 w-48 min-w-[8rem] text-xs"
          />
          <span
            className={`min-w-[4.5rem] px-1 text-center text-[10px] ${
              searchError ? 'text-amber-300' : 'text-muted-foreground'
            }`}
          >
            {resultLabel}
          </span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => runSearch('previous')}
            disabled={!query}
            title="Previous match (Shift+Enter)"
          >
            <ChevronUp className="h-3.5 w-3.5" />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => runSearch('next')}
            disabled={!query}
            title="Next match (Enter)"
          >
            <ChevronDown className="h-3.5 w-3.5" />
          </Button>
          <Button
            type="button"
            variant={caseSensitive ? 'secondary' : 'ghost'}
            size="sm"
            className="h-7 px-2 text-[10px]"
            onClick={() => setCaseSensitive((value) => !value)}
            title="Match case"
          >
            Aa
          </Button>
          <Button
            type="button"
            variant={wholeWord ? 'secondary' : 'ghost'}
            size="sm"
            className="h-7 px-2 text-[10px]"
            onClick={() => setWholeWord((value) => !value)}
            title="Whole word"
          >
            Word
          </Button>
          <Button
            type="button"
            variant={regex ? 'secondary' : 'ghost'}
            size="sm"
            className="h-7 px-2 text-[10px]"
            onClick={() => setRegex((value) => !value)}
            title="Regular expression"
          >
            .*
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={closeSearch}
            title="Close search (Esc)"
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        </div>
      )}
      {pendingApproval && (
        <div
          className="absolute bottom-2 left-2 right-2 z-20 rounded-md border border-amber-500/40 bg-background/95 p-2 shadow-lg"
          onClick={(event) => event.stopPropagation()}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <ShieldAlert className="h-4 w-4 shrink-0 text-amber-400" />
              <div className="min-w-0">
                <div className="truncate text-xs font-medium text-amber-100">
                  Approval needed: {pendingApproval.toolName}
                </div>
                <div className="text-[10px] text-muted-foreground">
                  Review or edit the tool input before the run continues.
                </div>
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                type="button"
                variant={approvalEditorOpen ? 'secondary' : 'ghost'}
                size="sm"
                className="h-7 px-2 text-xs"
                onClick={() => setApprovalEditorOpen((open) => !open)}
                disabled={approvalBusy}
                title="Edit approval payload"
              >
                <Pencil className="mr-1 h-3.5 w-3.5" />
                Edit
              </Button>
              <Button
                type="button"
                variant="secondary"
                size="sm"
                className="h-7 px-2 text-xs"
                onClick={() => submitApproval(true, approvalEditorOpen ? approvalText : null)}
                disabled={approvalBusy}
                title="Approve pending action"
              >
                <Check className="mr-1 h-3.5 w-3.5" />
                Approve
              </Button>
              <Button
                type="button"
                variant="destructive"
                size="sm"
                className="h-7 px-2 text-xs"
                onClick={() => submitApproval(false)}
                disabled={approvalBusy}
                title="Deny pending action"
              >
                Deny
              </Button>
            </div>
          </div>
          {approvalEditorOpen && (
            <div className="mt-2 space-y-2">
              <Textarea
                value={approvalText}
                onChange={(event) => setApprovalText(event.target.value)}
                onKeyDown={handleApprovalKeyDown}
                className="max-h-56 min-h-28 resize-y font-mono text-xs"
                spellCheck={false}
              />
              <div className="flex flex-wrap items-center justify-between gap-2 text-[10px] text-muted-foreground">
                <span>
                  Cmd/Ctrl+Enter approves edited input. Esc closes the editor.
                </span>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-[10px]"
                  onClick={() => setApprovalText(prettyApprovalInput(pendingApproval.toolInput))}
                  disabled={approvalBusy}
                >
                  Reset payload
                </Button>
              </div>
            </div>
          )}
          {approvalError && (
            <div className="mt-2 rounded border border-destructive/40 bg-destructive/10 px-2 py-1 text-xs text-destructive">
              {approvalError}
            </div>
          )}
        </div>
      )}
      <div
        ref={containerRef}
        className={`h-full w-full bg-terminal-bg ${compact ? 'text-[11px]' : ''}`}
        onClick={activate}
      />
    </div>
  );
}
