interface DownloadTrackingInput {
  platform: string;
  asset?: string;
  version: string;
  source: string;
}

export function trackDownloadClick(input: DownloadTrackingInput): void {
  const payload = JSON.stringify({
    platform: input.platform,
    asset: input.asset,
    version: input.version,
    source: input.source,
  });

  if (typeof navigator !== 'undefined' && 'sendBeacon' in navigator) {
    const blob = new Blob([payload], { type: 'application/json' });
    if (navigator.sendBeacon('/api/download-events', blob)) return;
  }

  fetch('/api/download-events', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: payload,
    keepalive: true,
  }).catch(() => undefined);
}
