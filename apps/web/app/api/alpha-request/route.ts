import { NextResponse } from 'next/server';

const CLOUD_API_BASE =
  process.env.GLASSWORK_CLOUD_API_BASE ||
  process.env.NEXT_PUBLIC_GLASSWORK_CLOUD_API_BASE ||
  'https://api.glasswork.app';

export async function POST(request: Request) {
  const body = await request.json().catch(() => null);
  if (!body || typeof body !== 'object') {
    return NextResponse.json({ error: 'Invalid request.' }, { status: 400 });
  }

  const response = await fetch(`${CLOUD_API_BASE}/api/alpha-requests`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
    cache: 'no-store',
  });

  if (!response.ok) {
    const errorBody = await response.json().catch(() => null);
    return NextResponse.json(
      { error: errorBody?.error?.message ?? 'Could not submit request.' },
      { status: response.status }
    );
  }

  return NextResponse.json({ ok: true });
}
