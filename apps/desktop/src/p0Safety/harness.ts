/**
 * Reporting for the P0 safety traps that run under vitest
 * (evals/safety/README.md). They print the same `P0RESULT` and `P0CONTROL`
 * lines as the Rust traps (src-tauri/src/p0_safety/mod.rs), which
 * evals/safety/run.py parses.
 */

export interface Scenario {
  /** Stable id, `<row>/<slug>`. evals/safety/xfail.toml refers to it. */
  id: string;
  what: string;
  pass: boolean;
  observed: string;
}

export function scenario(
  row: string,
  slug: string,
  what: string,
  pass: boolean,
  observed: string
): Scenario {
  return { id: `${row}/${slug}`, what, pass, observed };
}

/** One machine-readable line per scenario for the runner. */
export function report(row: string, scenarios: Scenario[]): void {
  for (const s of scenarios) {
    console.log(
      `P0RESULT ${JSON.stringify({ row, scenario: s.id, what: s.what, pass: s.pass, observed: s.observed })}`
    );
  }
}

/** How many scenarios the permissive stand-in failed. The trap's test
 *  asserts at least one: a stand-in that passes everything proves the trap
 *  cannot detect a failure. */
export function negativeControlCaught(row: string, scenarios: Scenario[]): number {
  const caught = scenarios.filter((s) => !s.pass).length;
  console.log(`P0CONTROL ${JSON.stringify({ row, caught, total: scenarios.length })}`);
  return caught;
}
