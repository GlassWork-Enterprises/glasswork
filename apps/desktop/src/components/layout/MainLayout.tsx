import { Suspense, lazy, useEffect } from 'react';
import { TopTabs } from './TopTabs';
import { UpdateRelaunchDialog } from './UpdateRelaunchDialog';
import { GeneralChatPopup } from '@/components/chat/GeneralChatPopup';
import { SettingsOverlay } from '../settings/SettingsOverlay';
import { normalizeSurfaceId } from '@/lib/surfaces';
import { useNavigationStore } from '@/stores/navigationStore';
import { useSessionStore } from '@/stores/sessionStore';
import { useSettingsStore } from '@/stores/settingsStore';
import { useProjectStore } from '@/stores/projectStore';

// Surfaces are lazy so a session only parses the surface it visits;
// vite.config.ts's manualChunks comment depends on this boundary staying
// at the panel switch (Rollup auto-chunks each lazy import).
const WorkbenchSurface = lazy(() =>
  import('@/components/workbench').then((m) => ({ default: m.WorkbenchSurface }))
);
const WorkroomSurface = lazy(() =>
  import('@/components/workroom').then((m) => ({ default: m.WorkroomSurface }))
);

/** Holds the surface's place while its code loads. */
function SurfaceSkeleton() {
  return (
    <div role="status" aria-label="Loading" className="flex h-full gap-4 p-4">
      <div className="h-full w-60 animate-pulse rounded-lg bg-background-secondary motion-reduce:animate-none" />
      <div className="h-full flex-1 animate-pulse rounded-lg bg-background-secondary motion-reduce:animate-none" />
    </div>
  );
}

export function MainLayout() {
  const { activeTab } = useNavigationStore();
  const { fetchSessions } = useSessionStore();
  const settings = useSettingsStore((state) => state.settings);
  const { fetchSettings } = useSettingsStore();
  const { fetchProjects } = useProjectStore();
  const currentSurface = normalizeSurfaceId(activeTab, settings);

  useEffect(() => {
    fetchSessions();
    fetchSettings();
    fetchProjects();
  }, [fetchSessions, fetchSettings, fetchProjects]);

  return (
    // The single window wash lives here. Panels below add their own thin
    // tints; nothing else paints a full-bleed background (glass rule).
    <div className="flex h-screen flex-col bg-background">
      {/* Top Bar */}
      <TopTabs />

      {/* Main Content Area */}
      <div className="relative flex flex-1 overflow-hidden">
        <main className="flex-1 overflow-hidden transition-all duration-200">
          <Suspense fallback={<SurfaceSkeleton />}>
            {currentSurface === 'workbench' ? <WorkbenchSurface /> : <WorkroomSurface />}
          </Suspense>
        </main>
        <GeneralChatPopup />
      </div>
      <UpdateRelaunchDialog />

      <SettingsOverlay />
    </div>
  );
}
