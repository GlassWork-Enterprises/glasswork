/**
 * Shared section wrapper for the Get-Started page. Renders an
 * anchor-link h2, an optional eyebrow number, and a prose body. The
 * id is what the OnThisPage index links to.
 */
export interface GsSection {
  id: string;
  number: string;
  title: string;
}

export function Section({
  section,
  children,
}: {
  section: GsSection;
  children: React.ReactNode;
}) {
  return (
    <section id={section.id} className="scroll-mt-20 border-t border-border py-12">
      <div className="mb-6 flex items-baseline gap-3">
        <span className="font-mono text-xs text-accent">{section.number}</span>
        <h2 className="text-2xl font-semibold tracking-tight sm:text-3xl">
          <a href={`#${section.id}`} className="hover:text-accent">
            {section.title}
          </a>
        </h2>
      </div>
      <div className="space-y-4 text-sm leading-7 text-foreground-secondary">{children}</div>
    </section>
  );
}

export function Callout({
  tone = 'info',
  title,
  children,
}: {
  tone?: 'info' | 'warn';
  title?: string;
  children: React.ReactNode;
}) {
  const tones =
    tone === 'warn'
      ? 'border-status-yellow/40 bg-status-yellow/5'
      : 'border-accent/40 bg-accent/5';
  return (
    <aside className={`rounded-lg border-l-2 p-4 text-sm ${tones}`}>
      {title && <div className="mb-1 text-xs font-medium uppercase tracking-wide">{title}</div>}
      <div className="text-foreground-secondary">{children}</div>
    </aside>
  );
}
