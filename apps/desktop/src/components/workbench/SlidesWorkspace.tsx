import type { WorkbenchSession } from '@/lib/workbench';

export function SlidesWorkspace({
  session,
  onOpenSource,
}: {
  session: WorkbenchSession;
  onOpenSource: () => void;
}) {
  return (
    <div className="p-5 text-sm">
      <p className="mb-3 text-muted-foreground">Extracted slide text only. Open the original application for legacy presentation layout.</p>
      <button type="button" onClick={onOpenSource} className="mb-4 text-primary">Open source</button>
      {session.importModel?.slides?.slides.map((slide, index) => (
        <section key={index} className="mb-5"><h2 className="font-medium">{index + 1}. {slide.title}</h2><p className="whitespace-pre-wrap text-foreground-secondary">{slide.body}</p></section>
      ))}
    </div>
  );
}
