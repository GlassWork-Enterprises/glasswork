import { X } from 'lucide-react';
import type { ReactNode } from 'react';
import { cn } from '@/lib/utils';
import { getOutputTabRenderer, hasOutputTabRenderer } from './outputTabRegistry';
import { useOutputTabsStore, type OutputTab, type OutputTabKind } from '@/stores/outputTabsStore';

interface OutputPanelProps {
  projectKey: string;
  emptyState?: ReactNode;
  includeKinds?: readonly OutputTabKind[];
  excludeKinds?: readonly OutputTabKind[];
  /** Override for the chip-row x. When set, dismissal is the caller's call
   *  (e.g. the inline plan panel hides itself instead of destroying the tab
   *  and its review feedback). Default: closeTab on the store. */
  onCloseTab?: (tab: OutputTab) => void;
}

export function OutputPanel({
  projectKey,
  emptyState,
  includeKinds,
  excludeKinds,
  onCloseTab,
}: OutputPanelProps) {
  const allTabs = useOutputTabsStore((state) => state.tabsByProject[projectKey] ?? []);
  const tabs = allTabs.filter((tab) => {
    if (tab.kind === 'visual_plan') return false;
    if (!hasOutputTabRenderer(tab.kind)) return false;
    if (includeKinds && !includeKinds.includes(tab.kind)) return false;
    if (excludeKinds?.includes(tab.kind)) return false;
    return true;
  });
  const activeTabId = useOutputTabsStore((state) => state.activeTabByProject[projectKey] ?? null);
  const setActiveTab = useOutputTabsStore((state) => state.setActiveTab);
  const closeTab = useOutputTabsStore((state) => state.closeTab);
  const activeTab = tabs.find((tab) => tab.id === activeTabId) ?? tabs[0] ?? null;
  const handleCloseTab = (tab: OutputTab) => {
    if (onCloseTab) onCloseTab(tab);
    else closeTab(projectKey, tab.id);
  };

  if (!activeTab) {
    return (
      <div className="flex h-full items-center justify-center p-4 text-center text-sm leading-6 text-muted-foreground">
        {emptyState ?? 'Outputs from Work mode and Grounded Research will appear here.'}
      </div>
    );
  }

  const renderer = getOutputTabRenderer(activeTab.kind);

  return (
    <div className="flex h-full min-w-0 flex-col overflow-hidden">
      <div className="flex h-10 shrink-0 items-center gap-1 overflow-x-auto px-2">
        {tabs.map((tab) => {
          const tabRenderer = getOutputTabRenderer(tab.kind);
          const active = tab.id === activeTab.id;
          return (
            <button
              key={tab.id}
              type="button"
              className={cn(
                'group inline-flex h-7 max-w-44 shrink-0 items-center gap-1.5 rounded-md border px-2 text-xs transition-colors',
                active
                  ? 'border-primary/40 bg-primary/10 text-primary'
                  : 'border-border bg-background hover:bg-background-hover'
              )}
              onClick={() => setActiveTab(projectKey, tab.id)}
              title={tab.title}
            >
              {tabRenderer.icon}
              <span className="min-w-0 truncate">{tab.title}</span>
              <span
                role="button"
                tabIndex={0}
                className="rounded p-0.5 text-muted-foreground opacity-70 hover:bg-background-hover hover:text-foreground group-hover:opacity-100"
                aria-label={`Close ${tab.title}`}
                onClick={(event) => {
                  event.stopPropagation();
                  handleCloseTab(tab);
                }}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault();
                    event.stopPropagation();
                    handleCloseTab(tab);
                  }
                }}
              >
                <X className="h-3 w-3" />
              </span>
            </button>
          );
        })}
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {renderer.render(activeTab, {
          projectKey,
          closeTab: (tabId) => {
            const target = tabs.find((tab) => tab.id === tabId);
            if (target) handleCloseTab(target);
            else closeTab(projectKey, tabId);
          },
        })}
      </div>
    </div>
  );
}
