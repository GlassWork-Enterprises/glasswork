import { X } from 'lucide-react';
import { cn } from '@/lib/utils';
import { getOutputTabRenderer } from './outputTabRegistry';
import { useOutputTabsStore, type OutputTab } from '@/stores/outputTabsStore';

interface OutputPanelProps {
  projectKey: string;
  tabs: OutputTab[];
  activeTab: OutputTab | null;
}

export function OutputPanel({ projectKey, tabs, activeTab }: OutputPanelProps) {
  const setActiveTab = useOutputTabsStore((state) => state.setActiveTab);
  const closeTab = useOutputTabsStore((state) => state.closeTab);
  if (!activeTab) {
    return (
      <div className="flex h-full items-center justify-center p-4 text-center text-sm leading-6 text-muted-foreground">
        Outputs from Work mode and Grounded Research will appear here.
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
                  closeTab(projectKey, tab.id);
                }}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault();
                    event.stopPropagation();
                    closeTab(projectKey, tab.id);
                  }
                }}
              >
                <X className="h-3 w-3" />
              </span>
            </button>
          );
        })}
      </div>
      <div className={cn('min-h-0 flex-1', activeTab.kind === 'file' ? 'flex flex-col overflow-hidden' : 'overflow-auto p-3')}>
        {renderer.render(activeTab, {
          projectKey,
          closeTab: (tabId) => closeTab(projectKey, tabId),
        })}
      </div>
    </div>
  );
}
