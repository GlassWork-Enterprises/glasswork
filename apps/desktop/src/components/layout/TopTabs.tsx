import { useEffect, useSyncExternalStore, type MouseEvent } from 'react';
import { cn } from '@/lib/utils';
import {
  PanelLeftClose,
  PanelLeftOpen,
  PanelRightClose,
  PanelRightOpen,
  RefreshCw,
  Settings as SettingsIcon,
} from 'lucide-react';
import { Button } from '@/components/ui/button';
import { GeneralChatLauncher } from '@/components/chat/GeneralChatLauncher';
import { WorkbenchTabStrip } from '@/components/layout/WorkbenchTabStrip';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { useSettingsStore } from '@/stores/settingsStore';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSurfaceSessionStore } from '@/stores/surfaceSessionStore';
import { outputProjectKey, useOutputTabsStore } from '@/stores/outputTabsStore';
import {
  cancelWaitingRelaunch,
  getAppUpdateState,
  getAppUpdateVersion,
  isWaitingToRelaunch,
  relaunchToApplyUpdate,
  startAppUpdateChecks,
  subscribeToAppUpdateState,
} from '@/lib/appUpdates';
import { getEnabledSurfaceDefinitions, type SurfaceId } from '@/lib/surfaces';
// With titleBarStyle Overlay (macOS) the traffic lights float over our
// header, so the brand needs to clear them (pl-[84px] below). Windows
// runs decorations:false and draws its own WindowControls at the right
// edge; Linux keeps native decorations and needs no inset.
import { isMacShell, isWindowsShell } from '@/lib/platform';
import { WindowControls } from '@/components/layout/WindowControls';
import logoUrl from '@/assets/glasswork-logo-transparent.png';

const SURFACE_TITLES: Record<SurfaceId, string> = {
  workroom: 'Put GlassWork to work for you',
  workbench: 'Work hand-in-hand with GlassWork on your documents',
};

export function TopTabs() {
  const settings = useSettingsStore((state) => state.settings);
  const activeTab = useNavigationStore((state) => state.activeTab);
  const activeWorkroomProjectId = useNavigationStore(
    (state) => state.activeProjectId.workroom
  );
  const sidebarCollapsed = useNavigationStore((state) => state.sidebarCollapsed);
  const toggleSidebar = useNavigationStore((state) => state.toggleSidebar);
  const setActiveTab = useNavigationStore((state) => state.setActiveTab);
  const setShowSettings = useNavigationStore((state) => state.setShowSettings);
  const activeWorkbenchMode = useSurfaceSessionStore((state) => state.activeWorkbenchMode);
  const clearActiveWorkbenchSession = useSurfaceSessionStore(
    (state) => state.clearActiveWorkbenchSession
  );
  const outputProject = outputProjectKey('workroom', activeWorkroomProjectId);
  const outputOpen = useOutputTabsStore(
    (state) => state.panelOpenByProject[outputProject] ?? false
  );
  const setOutputOpen = useOutputTabsStore((state) => state.setPanelOpen);
  const surfaces = getEnabledSurfaceDefinitions(settings);
  const updateState = useSyncExternalStore(subscribeToAppUpdateState, getAppUpdateState);
  const updateWaits = useSyncExternalStore(subscribeToAppUpdateState, isWaitingToRelaunch);

  // Launch check + four-hour interval. Downloads install silently in the
  // background; the relaunch affordance below appears once one is ready.
  useEffect(() => startAppUpdateChecks(), []);

  const isInteractiveChromeTarget = (target: HTMLElement | null) =>
    Boolean(
      target?.closest(
        'button,a,input,textarea,select,[role="button"],[role="menuitem"],[data-no-window-drag="true"]'
      )
    );

  const handleWindowDoubleClick = (event: MouseEvent<HTMLElement>) => {
    if (event.button !== 0 || !('__TAURI_INTERNALS__' in window)) return;
    if (isInteractiveChromeTarget(event.target as HTMLElement | null)) return;
    // macOS already applies the system title-bar double-click preference to
    // Tauri drag regions. Calling toggleMaximize as well makes one gesture
    // maximize and immediately restore (the visible "bounce").
    if (isMacShell) return;
    event.preventDefault();
    void import('@tauri-apps/api/window')
      .then(({ getCurrentWindow }) => getCurrentWindow().toggleMaximize())
      .catch(() => undefined);
  };

  const selectSurface = (surfaceId: SurfaceId) => {
    if (surfaceId === 'workbench' && activeTab === 'workbench') {
      // The Workbench surface button is its durable home affordance. Session
      // tabs remain the direct route back into open documents.
      clearActiveWorkbenchSession(activeWorkroomProjectId, activeWorkbenchMode);
    }
    setActiveTab(surfaceId);
  };

  return (
    <header
      data-tauri-drag-region
      onDoubleClickCapture={handleWindowDoubleClick}
      className="flex h-12 select-none items-center border-b border-border"
    >
      {/* Left cluster: sidebar toggle · logo mark · surfaces, one shared gap
          (the locked title-bar layout). */}
      <div
        data-tauri-drag-region
        className={cn('flex flex-none items-center gap-3', isMacShell ? 'pl-[84px]' : 'pl-3')}
      >
        {activeTab === 'workroom' ? (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            data-no-window-drag="true"
            className="h-8 w-8 shrink-0 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
            onClick={toggleSidebar}
            title={`${sidebarCollapsed ? 'Expand' : 'Collapse'} sources sidebar`}
            aria-label={`${sidebarCollapsed ? 'Expand' : 'Collapse'} sources sidebar`}
          >
            {sidebarCollapsed ? (
              <PanelLeftOpen className="h-4 w-4" />
            ) : (
              <PanelLeftClose className="h-4 w-4" />
            )}
          </Button>
        ) : (
          // Reserved so the logo and surface buttons hold the same position
          // on every surface — the toggle only exists in Workroom.
          <div aria-hidden data-tauri-drag-region className="h-8 w-8 shrink-0" />
        )}
        <img
          src={logoUrl}
          alt="GlassWork"
          data-testid="titlebar-logo"
          title="GlassWork: Your AI Work and Research Companion"
          className="h-8 w-8 shrink-0 object-contain"
        />
        <nav data-tauri-drag-region className="flex items-center gap-3" aria-label="Surfaces">
          {surfaces.map((surface) => (
            <Button
              key={surface.id}
              type="button"
              variant="ghost"
              size="sm"
              data-no-window-drag="true"
              aria-pressed={activeTab === surface.id}
              className={cn(
                'h-8 justify-start gap-2 px-2 text-foreground-secondary hover:bg-background-hover hover:text-foreground',
                activeTab === surface.id && 'bg-background-hover text-foreground'
              )}
              onClick={() => selectSurface(surface.id)}
              title={SURFACE_TITLES[surface.id]}
            >
              <span>{surface.label}</span>
            </Button>
          ))}
        </nav>
      </div>

      {/* Workbench session tabs live in the drag band; the strip renders a
          plain draggable div while no tabs are open. */}
      <WorkbenchTabStrip className="ml-3 min-w-0 flex-1 self-stretch" />

      <div
        data-tauri-drag-region
        className={cn(
          'flex flex-none items-center gap-3',
          // On Windows the caption buttons must sit flush with the window edge.
          isWindowsShell ? 'pr-0' : 'pr-4'
        )}
      >
        {updateState === 'ready' && (
          <TooltipProvider>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  size="sm"
                  data-no-window-drag="true"
                  data-testid="update-relaunch-button"
                  aria-label={updateWaits ? 'Updating when finished: cancel' : 'Update: relaunch GlassWork'}
                  className="h-7 gap-1.5 rounded-full px-3"
                  onClick={() => (updateWaits ? cancelWaitingRelaunch() : void relaunchToApplyUpdate())}
                >
                  <RefreshCw className="h-3.5 w-3.5" aria-hidden />
                  <span>{updateWaits ? 'Updating when finished' : 'Update'}</span>
                </Button>
              </TooltipTrigger>
              <TooltipContent side="bottom">
                {updateWaits
                  ? 'GlassWork restarts once the running work ends. Click to cancel.'
                  : `GlassWork ${getAppUpdateVersion()} is ready. Relaunch to use it.`}
              </TooltipContent>
            </Tooltip>
          </TooltipProvider>
        )}
        <GeneralChatLauncher
          className="h-8 w-auto px-2 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
        />
        <div aria-hidden data-tauri-drag-region className="h-5 w-px bg-border" />
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-no-window-drag="true"
          className="h-8 justify-start gap-2 px-2 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
          onClick={() => setShowSettings(true, 'account')}
          title="Settings"
        >
          <SettingsIcon className="h-4 w-4" />
          <span>Settings</span>
        </Button>
        {activeTab === 'workroom' && (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            data-no-window-drag="true"
            className="h-8 w-8 text-foreground-secondary hover:bg-background-hover hover:text-foreground"
            onClick={() => setOutputOpen(outputProject, !outputOpen)}
            title={`${outputOpen ? 'Collapse' : 'Expand'} output sidebar`}
            aria-label={`${outputOpen ? 'Collapse' : 'Expand'} output sidebar`}
          >
            {outputOpen ? (
              <PanelRightClose className="h-4 w-4" />
            ) : (
              <PanelRightOpen className="h-4 w-4" />
            )}
          </Button>
        )}
        <WindowControls />
      </div>
    </header>
  );
}
