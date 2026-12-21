import { useNavigationStore } from '@/stores/navigationStore';
import { ArtifactModeHost } from './ArtifactModeHost';

export function WorkbenchSurface() {
  const activeProjectId = useNavigationStore((state) => state.activeProjectId.workroom);

  return (
    <section className="flex h-full min-w-0 flex-col overflow-hidden bg-transparent">
      <ArtifactModeHost projectId={activeProjectId} />
    </section>
  );
}
