import { createHash } from 'node:crypto';
import { Hono } from 'hono';
import { z } from 'zod';
import type { CloudDatabase } from '../db/client.js';

export interface AlphaDeps {
  database: CloudDatabase;
}

const alphaRequestSchema = z.object({
  firstName: z.string().trim().min(1).max(120),
  lastName: z.string().trim().min(1).max(120),
  email: z.string().trim().email().max(254),
  jobTitle: z.string().trim().max(160).optional().or(z.literal('')),
  country: z.string().trim().min(1).max(120),
  phone: z.string().trim().max(80).optional().or(z.literal('')),
  companySize: z.string().trim().min(1).max(80),
  productInterest: z.string().trim().min(1).max(160),
  useCase: z.string().trim().min(12).max(4_000),
  marketingOptIn: z.union([z.literal('yes'), z.literal(true)]).optional(),
});

export function createAlphaRoutes(deps: AlphaDeps): Hono {
  const app = new Hono();

  app.post('/', async (c) => {
    const parsed = alphaRequestSchema.safeParse(await c.req.json().catch(() => null));
    if (!parsed.success) {
      return c.json(
        {
          error: {
            message: 'Please complete the required fields before submitting.',
            issues: parsed.error.flatten().fieldErrors,
          },
        },
        400
      );
    }

    const forwardedFor = c.req.header('x-forwarded-for')?.split(',')[0]?.trim();
    const ipHash = forwardedFor
      ? createHash('sha256')
          .update(`${process.env.ALPHA_REQUEST_IP_SALT || 'glasswork-alpha'}:${forwardedFor}`)
          .digest('hex')
      : null;

    await deps.database.createAlphaRequest({
      ...parsed.data,
      jobTitle: parsed.data.jobTitle || null,
      phone: parsed.data.phone || null,
      marketingOptIn: parsed.data.marketingOptIn === 'yes' || parsed.data.marketingOptIn === true,
      userAgent: c.req.header('user-agent') || null,
      ipHash,
    });

    return c.json({ ok: true }, 201);
  });

  return app;
}
