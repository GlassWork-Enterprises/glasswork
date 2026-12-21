/**
 * Open-source contribution invite. Sits between How-It-Works and the
 * download grid so visitors who want to read the code can find their
 * way to GitHub instead of bouncing.
 */
export function Contribute() {
  return (
    <section className="border-t border-border py-20">
      <div className="mx-auto max-w-page px-6">
        <div className="rounded-xl border border-border bg-background-secondary p-8 sm:p-10">
          <div className="grid gap-8 lg:grid-cols-[1.2fr_1fr] lg:items-center">
            <div>
              <span className="inline-flex items-center gap-2 rounded-full border border-border bg-background-tertiary px-3 py-1 text-xs text-foreground-secondary">
                <span className="h-1.5 w-1.5 rounded-full bg-status-green" />
                Apache-2.0 open source
              </span>
              <h2 className="mt-4 text-2xl font-semibold sm:text-3xl">
                Built in the open. Help us make it better.
              </h2>
              <p className="mt-3 text-sm leading-6 text-foreground-secondary">
                All first-party repository code is Apache-2.0 open source — the desktop app, agent runtime,
                account service, connector framework, and landing page. If something is broken or could be sharper,
                we want to hear about it. Tell us what you want changed and why, in plain English —
                no code required.
              </p>
            </div>
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-1">
              <Cta
                href="https://github.com/GlassWork-Enterprises/glasswork"
                title="Read the code"
                body="Repo on GitHub. Tauri 2 + Rust + React."
              />
              <Cta
                href="https://github.com/GlassWork-Enterprises/glasswork/issues"
                title="Open an issue"
                body="Bug report, feature ask, or rough idea."
              />
              <Cta
                href="https://github.com/GlassWork-Enterprises/glasswork/blob/main/CONTRIBUTING.md"
                title="Contributing guide"
                body="Project structure, dev loop, and DCO."
              />
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}

function Cta({ href, title, body }: { href: string; title: string; body: string }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer"
      className="group flex flex-col rounded-lg border border-border bg-background p-4 transition hover:border-accent/60 hover:bg-background-tertiary"
    >
      <span className="flex items-center justify-between text-sm font-medium text-foreground">
        {title}
        <span className="text-xs text-accent group-hover:text-foreground">-&gt;</span>
      </span>
      <span className="mt-1 text-xs leading-5 text-foreground-muted">{body}</span>
    </a>
  );
}
