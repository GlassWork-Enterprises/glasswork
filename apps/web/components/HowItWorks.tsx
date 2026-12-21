const steps = [
  {
    n: '01',
    title: 'Plan',
    body: 'An orchestrator reads your task and writes a structured plan. A separate critic reviews it before any tool fires.',
  },
  {
    n: '02',
    title: 'Execute',
    body: 'The executor runs each step. Pre-execution checks enforce hard denials and apply the run\'s Ask-first or Auto-apply policy.',
  },
  {
    n: '03',
    title: 'Verify',
    body: 'Every code change runs typecheck, lint, build, and a headless browser pass. UI changes capture screenshots into the run trace.',
  },
  {
    n: '04',
    title: 'Trace',
    body: 'A complete execution trace — plan, verdicts, retries, evidence, screenshots — is exportable as JSON or browsable inline.',
  },
];

export function HowItWorks() {
  return (
    <section id="how" className="border-t border-border bg-background-secondary py-20">
      <div className="mx-auto max-w-page px-6">
        <h2 className="text-2xl font-semibold sm:text-3xl">Verification-first by design.</h2>
        <p className="mt-3 max-w-2xl text-sm text-foreground-secondary">
          The orchestrator, executor, and critic are three different roles with different prompts. The agent
          can&apos;t bypass hard safety denials, and approvals, tool output, and changes remain visible in the run ledger.
        </p>
        <div className="mt-10 grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
          {steps.map((s) => (
            <div key={s.n} className="rounded-lg border border-border bg-background p-5">
              <div className="font-mono text-xs text-accent">{s.n}</div>
              <h3 className="mt-2 text-sm font-semibold">{s.title}</h3>
              <p className="mt-2 text-xs leading-5 text-foreground-secondary">{s.body}</p>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
