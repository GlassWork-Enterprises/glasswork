import { SECTIONS } from './sections';

/**
 * Right-side anchor index. Hidden below lg breakpoint.
 */
export function OnThisPage() {
  return (
    <aside
      className="sticky top-20 hidden h-fit shrink-0 lg:block"
      aria-label="On this page"
    >
      <div className="text-[10px] uppercase tracking-wide text-foreground-muted">
        On this page
      </div>
      <ol className="mt-3 space-y-2 border-l border-border pl-4">
        {SECTIONS.map((s) => (
          <li key={s.id}>
            <a
              href={`#${s.id}`}
              className="block text-xs leading-5 text-foreground-secondary hover:text-foreground"
            >
              {s.title}
            </a>
          </li>
        ))}
      </ol>
    </aside>
  );
}
