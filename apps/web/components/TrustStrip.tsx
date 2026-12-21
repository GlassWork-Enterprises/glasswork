const points = [
  { label: 'Device credential storage', body: 'SQLite and OS keychain store app data and tokens.' },
  { label: 'Open source', body: 'All first-party repository source is Apache-2.0.' },
  { label: 'Bring your own model', body: 'OpenAI, Anthropic, OpenRouter, Ollama, and more.' },
  { label: 'Visible controls', body: 'Ask-first, Auto-apply, hard denials, and the run ledger stay explicit.' },
];

export function TrustStrip() {
  return (
    <section className="border-t border-border py-12">
      <div className="mx-auto grid max-w-page gap-6 px-6 sm:grid-cols-2 lg:grid-cols-4">
        {points.map((p) => (
          <div key={p.label} className="text-sm">
            <div className="text-foreground">{p.label}</div>
            <div className="mt-1 text-xs leading-5 text-foreground-muted">{p.body}</div>
          </div>
        ))}
      </div>
    </section>
  );
}
