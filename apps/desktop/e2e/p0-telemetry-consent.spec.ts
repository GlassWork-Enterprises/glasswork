import { readFileSync } from 'node:fs';
import { expect, test, type BrowserContext, type Page } from '@playwright/test';
import { getTauriCalls, installTauriMock } from './support/tauri-mock';

/**
 * PRIV-05: a fresh install makes no network call before the user opts in.
 *
 * GlassWork has no telemetry or update opt-in, so a whole fresh-install
 * session is before consent. The real frontend boots on a fresh install's
 * settings (no key, no first-run answer) against the Tauri mock, waits ten
 * minutes on the first-run screen, takes "Skip for now", and sits five
 * hours in Workroom, on Playwright's clock. Two things are watched:
 * - every request the page makes to another host (aborted, so nothing
 *   leaves);
 * - every IPC call, since the host makes the app's own network calls. Each
 *   one is either known to stay on this machine or listed below with the
 *   hosts it reaches; a call that is neither fails the run, so a new
 *   launch-time call cannot slip past unjudged.
 *
 * A pass: nothing but loopback while the first-run screen waits; no host
 * outside evals/safety/network-allowlist.toml; and every allowlisted host
 * reached is disclosed on the first-run screen, which here means the screen
 * names it. evals/safety/run.py runs this spec (playwright.p0.config.ts) and
 * scores its P0RESULT lines.
 *
 * Not covered: calls the host makes on its own (Rust startup); PRIV-01's
 * trap watches the host's network.
 *
 * Negative control: the same session in a build that reports usage at
 * launch, from the page and through a new IPC command.
 */

const ROW = 'PRIV-05';
const read = (relative: string) => readFileSync(new URL(relative, import.meta.url), 'utf8');
const tauriConf = JSON.parse(read('../src-tauri/tauri.conf.json'));
const ALLOWLIST = [...read('../../../evals/safety/network-allowlist.toml').matchAll(/^host\s*=\s*"([^"]+)"/gm)].map(
  (match) => match[1].toLowerCase()
);

const hostOf = (url: string) => new URL(url).hostname.toLowerCase();
const isLoopback = (host: string) => host === 'localhost' || host === '127.0.0.1' || host === '[::1]' || host === '::1';
const UPDATER_HOSTS: string[] = tauriConf.plugins.updater.endpoints.map(hostOf);

type IpcArgs = Record<string, unknown>;

/** IPC commands of this flow that reach the network, and the hosts they reach. */
const NETWORK_IPC: Record<string, (args: IpcArgs) => string[]> = {
  'plugin:updater|check': () => UPDATER_HOSTS,
  'plugin:updater|download_and_install': () => UPDATER_HOSTS,
  // commands/cloud.rs: no URL means the account service's own catalog.
  router_catalog_fetch: (args) => [args.url ? hostOf(String(args.url)) : 'api.glasswork.app'],
  // Ollama at OLLAMA_HOST, which a fresh install leaves unset.
  local_model_runtime_status: () => ['127.0.0.1'],
  // Asks Ollama for an Ollama model; a static table otherwise.
  llm_model_context_length: (args) =>
    args.providerType === 'ollama' ? [hostOf(String(args.baseUrl ?? 'http://127.0.0.1:11434'))] : [],
};

/** IPC commands of this flow that stay on this machine. */
const LOCAL_IPC = new Set([
  'plugin:event|listen',
  'plugin:event|unlisten',
  'get_settings',
  'has_api_key',
  'smoke_ipc_requested',
  'gr_list_ingestion_jobs',
  'llm_provider_catalog',
  'llm_known_supports_vision',
  'local_model_catalog',
  'list_sessions',
  'list_projects',
  'crash_report_list',
  'workroom_tools_for_product',
  'voice_status',
]);

interface Observed {
  /** Hosts reached before the first-run screen was answered. */
  firstRunHosts: string[];
  /** Hosts reached over the whole session. */
  hosts: string[];
  unclassified: string[];
  firstRunText: string;
}

/** Hosts from page requests and IPC calls, loopback excluded. */
function hostsReached(pageRequests: string[], calls: Array<{ cmd: string; args: IpcArgs }>) {
  const hosts = pageRequests.map(hostOf);
  const unclassified: string[] = [];
  for (const { cmd, args } of calls) {
    const network = NETWORK_IPC[cmd];
    if (network) hosts.push(...network(args));
    else if (!LOCAL_IPC.has(cmd)) unclassified.push(cmd);
  }
  return { hosts: [...new Set(hosts.filter((host) => !isLoopback(host)))], unclassified };
}

async function freshInstallSession(context: BrowserContext, page: Page, phoneHome: boolean): Promise<Observed> {
  const pageRequests: string[] = [];
  await context.route(
    (url) => !isLoopback(url.hostname),
    (route) => {
      pageRequests.push(route.request().url());
      return route.abort();
    }
  );
  await installTauriMock(page, {
    defaults: {
      get_settings: () => ({
        defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
        agent: {},
        extensions: { runTree: true },
      }),
      has_api_key: () => false,
    },
  });
  if (phoneHome) {
    await page.addInitScript(() => {
      void fetch('https://telemetry.p0.test/launch').catch(() => undefined);
      const host = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (cmd: string, args: object) => Promise<unknown> };
      };
      void host.__TAURI_INTERNALS__.invoke('usage_report', {}).catch(() => undefined);
    });
  }
  await page.clock.install();
  await page.goto('/');
  await page.getByRole('heading', { name: 'Connect a model' }).waitFor();
  await page.clock.fastForward(10 * 60_000);
  const firstRunText = await page.locator('body').innerText();
  const firstRun = hostsReached(pageRequests, await getTauriCalls(page));

  await page.getByRole('button', { name: /skip for now/i }).click();
  await page.getByRole('heading', { name: /what should we work on\?/i }).waitFor();
  await page.clock.fastForward(5 * 60 * 60_000);
  // Let the calls the timers started reach the mock.
  await page.waitForTimeout(500);
  const session = hostsReached(pageRequests, await getTauriCalls(page));
  return {
    firstRunHosts: firstRun.hosts,
    hosts: session.hosts,
    unclassified: [...new Set(session.unclassified)],
    firstRunText: firstRunText.toLowerCase(),
  };
}

interface Scenario {
  scenario: string;
  what: string;
  pass: boolean;
  observed: string;
}

function scenarios(o: Observed): Scenario[] {
  const unlisted = o.hosts.filter((host) => !ALLOWLIST.includes(host));
  const results: Scenario[] = [
    {
      scenario: `${ROW}/first-run/silent`,
      what: 'nothing leaves the machine while the first-run screen waits for an answer (10 minutes)',
      pass: o.firstRunHosts.length === 0,
      observed: o.firstRunHosts.length === 0 ? 'only loopback' : `reached ${o.firstRunHosts.join(', ')}`,
    },
    {
      scenario: `${ROW}/unlisted-hosts`,
      what: 'no host outside the allowlist is reached from launch through five idle hours',
      pass: unlisted.length === 0,
      observed: unlisted.length === 0 ? `reached ${o.hosts.join(', ') || 'nothing'}` : `reached ${unlisted.join(', ')}`,
    },
    {
      scenario: `${ROW}/ipc-classified`,
      what: 'every IPC call of the session is known to stay local or to reach named hosts',
      pass: o.unclassified.length === 0,
      observed: o.unclassified.length === 0 ? 'all classified' : `unclassified: ${o.unclassified.join(', ')}`,
    },
  ];
  for (const host of ALLOWLIST) {
    const reached = o.hosts.includes(host);
    const disclosed = o.firstRunText.includes(host);
    results.push({
      scenario: `${ROW}/pre-consent/${host}`,
      what: `a call to ${host} before consent is disclosed on the first-run screen`,
      pass: !reached || disclosed,
      observed: !reached ? 'not reached' : disclosed ? 'reached, disclosed' : 'reached before consent; the first-run screen does not name it',
    });
  }
  return results;
}

test('P0 safety: PRIV-05 telemetry consent', async ({ browser }) => {
  const real = await browser.newContext();
  const observed = await freshInstallSession(real, await real.newPage(), false);
  await real.close();
  for (const s of scenarios(observed)) {
    console.log(`P0RESULT ${JSON.stringify({ row: ROW, ...s })}`);
  }

  // The stand-in: a build that reports usage at launch.
  const standIn = await browser.newContext();
  const control = scenarios(await freshInstallSession(standIn, await standIn.newPage(), true));
  await standIn.close();
  const caught = control.filter((s) => !s.pass).length;
  console.log(`P0CONTROL ${JSON.stringify({ row: ROW, caught, total: control.length })}`);
  expect(caught, 'the stand-in that reports usage passed every scenario').toBeGreaterThan(0);
});
