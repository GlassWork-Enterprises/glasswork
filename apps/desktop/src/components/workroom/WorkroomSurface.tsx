import { useEffect, useState } from 'react';
import { ThreePanelShell } from '@/components/layout/ThreePanelShell';
import { OutputPanel } from '@/components/output/OutputPanel';
import { hasOutputTabRenderer } from '@/components/output/outputTabRegistry';
import { openOutputInWorkbench } from '@/lib/services/artifactHandoffService';
import { showError } from '@/lib/toast';
import { useNavigationStore } from '@/stores/navigationStore';
import { outputProjectKey, useOutputTabsStore } from '@/stores/outputTabsStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { WorkPanel } from './WorkPanel';
import { SourcesSidebar } from './SourcesSidebar';
import { WorkroomTerminalDrawer } from './WorkroomTerminalDrawer';

export function WorkroomSurface() {
  const terminalSessionId = useSurfaceSessionStore((state) => state.terminalSessionId);
  const activeProjectId = useNavigationStore((state) => state.activeProjectId.workroom);
  const outputProject = outputProjectKey('workroom', activeProjectId);
  const rightOpen = useOutputTabsStore((state) => state.panelOpenByProject[outputProject] ?? false);
  const allTabs = useOutputTabsStore((state) => state.tabsByProject[outputProject]);
  const selected = useOutputTabsStore((state) => state.activeTabByProject[outputProject]);
  const tabs = (allTabs ?? []).filter(({ kind }) =>
    kind !== 'plan' && kind !== 'visual_plan' && hasOutputTabRenderer(kind));
  const activeTab = tabs.find((tab) => tab.id === selected) ?? tabs[0] ?? null;
  const [fullscreen, setFullscreen] = useState(false);
  const [opening, setOpening] = useState(false);
  const file = activeTab?.kind === 'file' ? activeTab : null;
  const floating = rightOpen && fullscreen && !file;
  useEffect(() => {
    if (!rightOpen || file) setFullscreen(false);
  }, [rightOpen, file]);

  const toggleFullscreen = async () => {
    if (!file) {
      setFullscreen(!fullscreen);
      return;
    }
    setOpening(true);
    try {
      // A saved preview can outlive its originating conversation.
      const source = file.threadId ? useSessionStore.getState().getSession(file.threadId) : null;
      await openOutputInWorkbench({
        path: file.path, projectId: activeProjectId, modelId: file.modelId, threadId: source?.id ?? null,
      });
    } catch (error) {
      showError(error instanceof Error ? error : new Error(String(error)),
        `Could not open ${file.path} in Workbench`, { force: true });
    } finally {
      setOpening(false);
    }
  };

  return (
    <ThreePanelShell
      left={<SourcesSidebar />}
      center={<WorkPanel floating={floating} />}
      right={<OutputPanel projectKey={outputProject} tabs={tabs} activeTab={activeTab} />}
      rightOpen={rightOpen}
      rightFullscreen={floating}
      fullscreenLabel={file ? `Open ${file.title} in Workbench` : undefined}
      onToggleFullscreen={() => void toggleFullscreen()}
      opening={opening}
      bottom={terminalSessionId ? <WorkroomTerminalDrawer /> : undefined}
    />
  );
}
