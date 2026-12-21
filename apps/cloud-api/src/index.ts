import { serve } from '@hono/node-server';
import { createApp } from './app.js';
import { assertGlassRouterConfigured } from './glassrouterTenant.js';
import { maybeStartCloudJobWorker } from './worker.js';

// Refuse to start a misconfigured deploy: GlassRouter is the only gateway.
assertGlassRouterConfigured();

const port = Number(process.env.PORT || 3000);
const app = createApp();
const stopWorker = maybeStartCloudJobWorker();

serve(
  {
    fetch: app.fetch,
    port,
  },
  () => {
    console.log(`GlassWork account service listening on http://127.0.0.1:${port}`);
  }
);

for (const signal of ['SIGINT', 'SIGTERM'] as const) {
  process.once(signal, () => {
    stopWorker?.();
    process.exit(0);
  });
}
