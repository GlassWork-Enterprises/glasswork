import { NextResponse } from 'next/server';

const CLOUD_API_BASE =
  process.env.GLASSWORK_CLOUD_API_BASE ||
  process.env.NEXT_PUBLIC_GLASSWORK_CLOUD_API_BASE ||
  'https://api.glasswork.app';

export async function GET(request: Request) {
  const authorization = request.headers.get('authorization') || '';
  if (!authorization) {
    return NextResponse.json({ error: 'Missing admin token.' }, { status: 401 });
  }

  const url = new URL(request.url);
  const response = await fetch(
    `${CLOUD_API_BASE}/api/admin/analytics/summary?${url.searchParams.toString()}`,
    {
      headers: { authorization },
      cache: 'no-store',
    }
  );

  const body = await response.json().catch(() => null);
  return NextResponse.json(body ?? { error: 'Admin analytics request failed.' }, { status: response.status });
}
