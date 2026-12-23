import { ThreePanelShell } from '@/components/layout/ThreePanelShell';
import { OutputPanel } from '@/components/output/OutputPanel';
import { useNavigationStore } from '@/stores/navigationStore';
import {
  outputProjectKey,
  useOutputTabsStore,
  type OutputTabKind,
} from '@/stores/outputTabsStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { WorkPanel } from './WorkPanel';
import { SourcesSidebar } from './SourcesSidebar';
import { WorkroomTerminalDrawer } from './WorkroomTerminalDrawer';

// Structured 'plan' cards stay inline-only; visual plans open here too, so a
// plan-chip click (or a dismissed inline panel) still has a home on the right.
const SIDEBAR_EXCLUDED_KINDS = ['plan'] as const satisfies readonly OutputTabKind[];

export function WorkroomSurface() {
  const terminalSessionId = useSurfaceSessionStore((state) => state.terminalSessionId);
  const activeProjectId = useNavigationStore((state) => state.activeProjectId.workroom);
  const outputProject = outputProjectKey('workroom', activeProjectId);
  const rightOpen = useOutputTabsStore((state) => state.panelOpenByProject[outputProject] ?? false);

  // Keep xterm mounted while minimized or outside Code mode so its prompt,
  // scrollback, and input subscription survive the reopen.
  return (
    <ThreePanelShell
      left={<SourcesSidebar />}
      center={<WorkPanel />}
      right={<OutputPanel projectKey={outputProject} excludeKinds={SIDEBAR_EXCLUDED_KINDS} />}
      rightLabel="Output"
      rightOpen={rightOpen}
      bottom={terminalSessionId ? <WorkroomTerminalDrawer /> : undefined}
    />
  );
}
