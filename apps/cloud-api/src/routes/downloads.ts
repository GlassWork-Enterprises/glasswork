import { Hono } from 'hono';
import { z } from 'zod';
import type { CloudDatabase } from '../db/client.js';

export interface DownloadDeps {
  database: CloudDatabase;
}

const downloadSchema = z.object({
  platform: z.string().min(1).max(80),
  asset: z.string().max(500).optional(),
  version: z.string().max(80).optional(),
  source: z.string().max(80).optional(),
});

export function createDownloadRoutes(deps: DownloadDeps): Hono {
  const app = new Hono();

  app.post('/events', async (c) => {
    const parsed = downloadSchema.safeParse(await c.req.json().catch(() => null));
    if (!parsed.success) {
      return c.json({ error: { message: 'Invalid download event.' } }, 400);
    }
    await deps.database.recordDownloadEvent({
      ...parsed.data,
      userAgent: (c.req.header('user-agent') || '').slice(0, 300) || null,
    });
    return c.json({ ok: true });
  });

  return app;
}
