import { NextResponse } from 'next/server';

const CLOUD_API_BASE =
  process.env.GLASSWORK_CLOUD_API_BASE ||
  process.env.NEXT_PUBLIC_GLASSWORK_CLOUD_API_BASE ||
  'https://api.glasswork.app';

export async function POST(request: Request) {
  const body = await request.json().catch(() => null);
  if (!body || typeof body !== 'object') {
    return NextResponse.json({ ok: true });
  }

  await fetch(`${CLOUD_API_BASE}/api/downloads/events`, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      'user-agent': request.headers.get('user-agent') || '',
    },
    body: JSON.stringify(body),
    cache: 'no-store',
  }).catch(() => undefined);

  return NextResponse.json({ ok: true });
}
