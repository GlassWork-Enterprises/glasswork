export function Surfaces() {
  return (
    <section id="surfaces" className="border-t border-border py-20">
      <div className="mx-auto max-w-page px-6">
        <h2 className="text-2xl font-semibold sm:text-3xl">Two focused work surfaces.</h2>
        <p className="mt-3 max-w-2xl text-sm text-foreground-secondary">
          Workroom handles delegated work in Work, Plan, Code, and Grounded Research modes. Workbench is
          the interactive artifact surface for spreadsheets, documents, and slides.
        </p>
        <div className="mt-10 grid gap-4 sm:grid-cols-2">
          {[
            {
              name: 'Workroom',
              tag: 'Primary surface',
              summary:
                'Delegated work, local project context, diffs, approvals, and task completion, with Plan and Grounded Research modes when the workflow needs them, and a Code mode with its own terminal.',
            },
            {
              name: 'Workbench',
              tag: 'Artifact surface',
              summary:
                'An interactive workspace for spreadsheets, documents, and slides, with the agent working directly against the live artifact.',
            },
          ].map((s) => (
            <div
              key={s.name}
              className="rounded-lg border border-border bg-background-secondary p-5"
            >
              <div className="mb-3 flex items-center justify-between">
                <h3 className="text-base font-semibold text-foreground">{s.name}</h3>
                <span className="rounded-sm border border-border bg-background-tertiary px-2 py-0.5 text-[10px] uppercase tracking-wide text-foreground-muted">
                  {s.tag}
                </span>
              </div>
              <p className="text-sm leading-6 text-foreground-secondary">{s.summary}</p>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
