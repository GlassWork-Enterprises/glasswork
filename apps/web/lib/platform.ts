/**
 * Server-side OS detection from a User-Agent string. Used to pre-pick
 * the right download asset for the visitor; the page also renders
 * the full picker so users on weird agents (or curl) can still choose.
 */
export type DetectedPlatform = 'mac' | 'win' | 'linux' | 'mobile' | 'unknown';

export function detectPlatform(userAgent: string | null | undefined): DetectedPlatform {
  if (!userAgent) return 'unknown';
  const ua = userAgent.toLowerCase();

  // iPhone/iPad/Android first — the binary picker would otherwise mis-claim
  // these as macOS (iOS pretends to be Mac on iPad in desktop mode).
  if (/iphone|ipad|ipod|android/.test(ua)) return 'mobile';

  if (/mac os x|macintosh|darwin/.test(ua)) return 'mac';
  if (/windows|win32|win64/.test(ua)) return 'win';
  if (/linux|x11|ubuntu|debian|fedora|arch/.test(ua)) return 'linux';
  return 'unknown';
}

export function platformLabel(p: DetectedPlatform): string {
  switch (p) {
    case 'mac':
      return 'macOS';
    case 'win':
      return 'Windows';
    case 'linux':
      return 'Linux';
    case 'mobile':
      return 'mobile';
    default:
      return 'your platform';
  }
}
