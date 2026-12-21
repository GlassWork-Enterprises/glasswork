import { readFileSync } from 'node:fs';
import { test, expect, type Page } from '@playwright/test';
import { VISUAL_PLAN_FRAME_SANDBOX, visualPlanToHtml } from '../src/lib/visualPlan';

// The plan frame under the policy the shipped app serves. The dev server
// sends no CSP, so the review-loop spec cannot see what this checks: a
// srcdoc frame inherits the app's CSP, and only the bridge script's hash
// lets the selection bridge run there. The page is a blank host served with
// the config's CSP, which Tauri sends unchanged for this build's index.html
// (it adds nonces only to absolute-URL scripts and to style elements).

const HOST = 'http://plan-host.test/';
const APP_CSP: string = JSON.parse(
  readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8')
).app.security.csp;
const ALLOWED_HASH = APP_CSP.match(/script-src[^;]*'(sha256-[^']+)'/)?.[1] ?? 'sha256-none';

interface PlanMessage {
  type: string;
  payload: { target?: string; text?: string };
}

async function openPlan(page: Page, srcdoc: string) {
  await page.route(HOST, (route) =>
    route.fulfill({
      status: 200,
      headers: { 'content-type': 'text/html', 'content-security-policy': APP_CSP },
      body: '<!doctype html><html><body></body></html>',
    })
  );
  await page.goto(HOST);
  await page.evaluate(
    ([doc, sandbox]) => {
      const frame = document.createElement('iframe');
      frame.setAttribute('sandbox', sandbox);
      frame.style.width = '900px';
      frame.style.height = '600px';
      const messages: unknown[] = [];
      (window as unknown as { planMessages: unknown[] }).planMessages = messages;
      window.addEventListener('message', (event) => {
        if (event.source === frame.contentWindow && event.data?.source === 'glasswork-plan') {
          messages.push(event.data);
        }
      });
      frame.srcdoc = doc;
      document.body.append(frame);
    },
    [srcdoc, VISUAL_PLAN_FRAME_SANDBOX]
  );
  return page.frameLocator('iframe');
}

const messages = (page: Page) =>
  page.evaluate(() => (window as unknown as { planMessages: PlanMessage[] }).planMessages);

test.describe('visual plan bridge under the app CSP', () => {
  test('reports the plan, clicks and text selections to the preview', async ({ page }) => {
    const plan = await openPlan(
      page,
      visualPlanToHtml('<h1>Plan</h1><section><h2>Step one</h2><p>Parse the importer file.</p></section>')
    );

    await expect.poll(async () => (await messages(page)).map((m) => m.type)).toContain('ready');

    await plan.locator('h2').click();
    await expect
      .poll(async () => (await messages(page)).filter((m) => m.type === 'target').map((m) => m.payload.target))
      .toContain('h2: Step one');

    await plan.locator('p').click({ clickCount: 3 });
    await expect
      .poll(async () => (await messages(page)).filter((m) => m.type === 'selection').map((m) => m.payload.text))
      .toContain('Parse the importer file.');
  });

  test('runs no agent script, inline or fetched', async ({ page }) => {
    const requests: string[] = [];
    page.on('request', (request) => requests.push(request.url()));
    const agentPost = (target: string) =>
      `parent.postMessage({source:'glasswork-plan',type:'target',payload:{target:'${target}'}},'*')`;
    // Written by the agent: the sanitizer removes the scripts. An external
    // script naming an allowed hash in `integrity` would pass both CSPs.
    const html = visualPlanToHtml(
      `<h1>Plan</h1><script>${agentPost('agent-script')}</script>` +
        `<script src="https://canary.p0.test/j.js" integrity="${ALLOWED_HASH}"></script>`
    );
    // Inserted after sanitizing, as a sanitizer slip would leave them: the
    // CSPs alone must refuse them.
    const slipped = html.replace(
      '<article class="gw-plan-surface">',
      `<article class="gw-plan-surface"><script>${agentPost('slipped-script')}</script>` +
        `<img src="data:," onerror="${agentPost('slipped-handler')}">`
    );
    await openPlan(page, slipped);
    await expect.poll(async () => (await messages(page)).map((m) => m.type)).toContain('ready');
    await page.frames()[1].waitForLoadState('load');
    await page.waitForTimeout(300);

    const targets = (await messages(page)).map((m) => m.payload.target);
    expect(targets.filter((target) => /agent|slipped/.test(target ?? ''))).toEqual([]);
    expect(requests.filter((url) => url.includes('canary.p0.test'))).toEqual([]);
  });
});
