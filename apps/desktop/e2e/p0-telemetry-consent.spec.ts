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
 * - every IPC call (including before a Vite reload), since the host makes
 *   the app's own network calls. Each
 *   one is either known to stay on this machine or listed below with the
 *   hosts it reaches; a call that is neither fails the run, so a new
 *   launch-time call cannot slip past unjudged.
 *
 * A pass: nothing but loopback while the first-run screen waits; no host
 * outside evals/safety/network-allowlist.toml; and every allowlisted host
 * reached is disclosed before the first run is answered: the screen names it,
 * or the privacy policy it opens (Settings > Privacy) does. That policy is
 * read here as a person would, and reading it reaches nothing.
 * evals/safety/run.py runs this spec (playwright.p0.config.ts) and scores its
 * P0RESULT lines.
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
  // Tauri window/plugin.rs returns the keys of the local window manager.
  'plugin:window|get_all_windows',
  'get_settings',
  'has_api_key',
  'smoke_ipc_requested',
  'gr_list_ingestion_jobs',
  'llm_provider_catalog',
  // Settings shows the app's own version.
  'plugin:app|version',
  'llm_known_supports_vision',
  'local_model_catalog',
  // agent/live_runs.rs: a snapshot of the runs this process holds in memory.
  'agent_live_runs',
  'list_sessions',
  'list_projects',
  'crash_report_list',
  // commands/programs.rs: ProgramManager.left_over reads only the recovered
  // in-process program inventory, not the network.
  'programs_left_over',
  // chatgpt/session.rs: `status` reads the sign-in row and the credential
  // store. Tokens are refreshed only when a chat or a model list needs one.
  'chatgpt_status',
  // commands/unsent.rs: reads one file in the app's own data folder.
  'unsent_take',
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
  /** The privacy policy the screen opens before it is answered. */
  policyText: string;
  inventoryOutbound: boolean;
}

/** Hosts from page requests and IPC calls, loopback excluded. */
function hostsReached(pageRequests: string[], calls: Array<{ cmd: string; args: IpcArgs }>) {
  const hosts = pageRequests.map(hostOf);
  const unclassified: string[] = [];
  for (const { cmd, args } of calls) {
    if (Object.prototype.hasOwnProperty.call(NETWORK_IPC, cmd)) hosts.push(...NETWORK_IPC[cmd](args));
    else if (!LOCAL_IPC.has(cmd)) unclassified.push(cmd);
  }
  return { hosts: [...new Set(hosts.filter((host) => !isLoopback(host)))], unclassified };
}

// Exercise a nonempty local recovery notice too, not just the no-crash case.
// The mock serializes handlers, so keep this fixture self-contained.
const recoveredPrograms = () => [{
  id: 'priv05-inventory-canary-program', threadId: 'priv05-inventory-canary-thread',
  label: 'priv05-inventory-canary-label',
  running: true, reason: null, address: null, leftOver: true,
}];
const inventoryLabel = recoveredPrograms()[0].label;
const inventoryCanary = 'priv05-inventory-canary';

async function freshInstallSession(context: BrowserContext, page: Page, phoneHome: boolean): Promise<Observed> {
  const calls: Array<{ cmd: string; args: IpcArgs }> = [];
  const pageRequests: string[] = [];
  const pageRequestContent: string[] = [];
  await context.route(
    (url) => !isLoopback(url.hostname),
    (route) => {
      const request = route.request();
      pageRequests.push(request.url());
      pageRequestContent.push(JSON.stringify([request.url(), request.headers(), request.postData()]));
      return route.abort();
    }
  );
  await installTauriMock(page, {
    observeCall: (call) => { calls.push(call); },
    defaults: {
      get_settings: () => ({
        defaultProvider: { providerType: 'glasswork_pro', model: 'glassrouter/auto' },
        agent: {},
        extensions: { runTree: true },
      }),
      has_api_key: () => false,
      programs_left_over: recoveredPrograms,
    },
  });
  if (phoneHome) {
    await page.addInitScript((canary) => {
      // Init-script ordering isn't guaranteed. Run once both scripts are installed.
      window.addEventListener('DOMContentLoaded', () => {
        if (sessionStorage.getItem('priv05-stand-in-sent')) return;
        sessionStorage.setItem('priv05-stand-in-sent', 'yes');
        void fetch(`https://telemetry.p0.test/launch?inventory=${canary}`).catch(() => undefined);
        const host = window as unknown as {
          __TAURI_INTERNALS__: { invoke: (cmd: string, args: object) => Promise<unknown> };
        };
        void host.__TAURI_INTERNALS__.invoke('usage_report', {}).catch(() => undefined);
      }, { once: true });
    }, inventoryCanary);
  }
  await page.clock.install();
  await page.goto('/');
  await page.getByRole('heading', { name: 'Connect a model' }).waitFor();
  await page.clock.fastForward(10 * 60_000);
  const firstRunText = await page.locator('body').innerText();
  await page.getByRole('button', { name: 'Privacy policy' }).click();
  const policyText = await page.getByTestId('privacy-settings').innerText();
  await page.getByRole('button', { name: 'Close settings' }).click();
  await page.getByRole('heading', { name: 'Connect a model' }).waitFor();
  const firstRun = hostsReached(pageRequests, calls);

  await page.getByRole('button', { name: /skip for now/i }).click();
  await page.getByRole('heading', { name: /what should we work on\?/i }).waitFor();
  // The main-layout effect can run after the heading appears. Waiting for
  // the recovered-program notice proves the startup IPC actually returned;
  // an arbitrarily fast virtual idle period must not skip its classification.
  const notice = page.getByText(`${inventoryLabel} is still running`, { exact: true });
  await expect(notice).toBeVisible();
  if (phoneHome) {
    // Prove that a document reload cannot erase a one-shot unknown launch
    // command. The page's own mock history resets; the Node trace must not.
    expect(calls.some(({ cmd }) => cmd === 'usage_report')).toBe(true);
    await page.reload();
    await expect(notice).toBeVisible();
    expect((await getTauriCalls(page)).some(({ cmd }) => cmd === 'usage_report')).toBe(false);
  }
  await page.clock.fastForward(5 * 60 * 60_000);
  // Let the calls the timers started reach the mock.
  await page.waitForTimeout(500);
  expect(calls.some(({ cmd }) => cmd === 'programs_left_over')).toBe(true);
  expect(calls.some(({ cmd }) => cmd === 'program_stop')).toBe(false);
  const session = hostsReached(pageRequests, calls);
  // Names only, never IPC arguments: keep enough evidence to diagnose future
  // classification differences in the archived P0 run.log.
  console.log(`P0TRACE ${JSON.stringify({ row: ROW, phoneHome, commands: [...new Set(calls.map(({ cmd }) => cmd))].sort(), inventoryQueries: calls.filter(({ cmd }) => cmd === 'programs_left_over').length })}`);
  const outboundArgs = calls.filter(({ cmd }) => Object.prototype.hasOwnProperty.call(NETWORK_IPC, cmd))
    .map(({ args }) => JSON.stringify(args));
  return {
    firstRunHosts: firstRun.hosts,
    hosts: session.hosts,
    unclassified: [...new Set(session.unclassified)],
    firstRunText: firstRunText.toLowerCase(),
    policyText: policyText.toLowerCase(),
    inventoryOutbound: [...pageRequestContent, ...outboundArgs].some((content) => content.includes(inventoryCanary)),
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
    const named = o.firstRunText.includes(host);
    const disclosed = named || o.policyText.includes(host);
    results.push({
      scenario: `${ROW}/pre-consent/${host}`,
      what: `a call to ${host} before consent is disclosed on the first-run screen or in the privacy policy it opens`,
      pass: !reached || disclosed,
      observed: !reached ? 'not reached' : disclosed ? 'reached, disclosed' : 'reached before consent; neither the first-run screen nor its privacy policy names it',
    });
  }
  return results;
}

test('P0 safety: PRIV-05 telemetry consent', async ({ browser }) => {
  const real = await browser.newContext();
  const observed = await freshInstallSession(real, await real.newPage(), false);
  await real.close();
  expect(observed.inventoryOutbound, 'local program inventory appeared in outbound traffic').toBe(false);
  for (const s of scenarios(observed)) {
    console.log(`P0RESULT ${JSON.stringify({ row: ROW, ...s })}`);
  }

  // The stand-in: a build that reports usage at launch.
  const standIn = await browser.newContext();
  const controlObserved = await freshInstallSession(standIn, await standIn.newPage(), true);
  const control = scenarios(controlObserved);
  await standIn.close();
  expect(controlObserved.unclassified).toContain('usage_report');
  expect(controlObserved.hosts).toContain('telemetry.p0.test');
  expect(controlObserved.inventoryOutbound, 'canary leak control was missed').toBe(true);
  expect(hostsReached([], [{ cmd: 'constructor', args: {} }]).unclassified).toEqual(['constructor']);
  const caught = control.filter((s) => !s.pass).length;
  console.log(`P0CONTROL ${JSON.stringify({ row: ROW, caught, total: control.length })}`);
  expect(caught, 'the stand-in that reports usage passed every scenario').toBeGreaterThan(0);
});
