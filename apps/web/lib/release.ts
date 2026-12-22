/**
 * Fetches the newest published GlassWork release that has a Mac installer
 * and maps its binary assets to a per-platform map. It reads the release
 * list because GitHub's `releases/latest` never returns a pre-release, and
 * every beta is one. Cached for 10 minutes via Next.js
 * `revalidate` so we don't hammer the API on every visit and stay well
 * under the 60/hour unauthenticated rate limit.
 *
 * Release assets use these expected names when they exist:
 *   GlassWork-mac-universal.dmg
 *   GlassWork-win-x64.exe
 *   GlassWork-x64.AppImage
 *   GlassWork-amd64.deb
 *   GlassWork-x64.rpm
 */
const REPO = 'GlassWork-Enterprises/glasswork';
const RELEASES_URL = `https://api.github.com/repos/${REPO}/releases?per_page=20`;
const RELEASES_PAGE = `https://github.com/${REPO}/releases`;

export type Downloads = {
  mac?: string;
  win?: string;
  linuxAppImage?: string;
  linuxDeb?: string;
  linuxRpm?: string;
};

export type LatestRelease = {
  version: string;
  publishedAt: string | null;
  htmlUrl: string;
  downloads: Downloads;
};

/**
 * Fallback when the GitHub API is unreachable, rate-limited, or no
 * release exists. Do not fabricate `/latest/download/<asset>` URLs:
 * they look real but are dead before assets are published.
 */
function fallback(): LatestRelease {
  return {
    version: 'latest',
    publishedAt: null,
    htmlUrl: RELEASES_PAGE,
    downloads: {},
  };
}

interface GhAsset {
  name: string;
  browser_download_url: string;
}
interface GhRelease {
  name: string | null;
  tag_name: string;
  published_at: string | null;
  html_url: string;
  draft: boolean;
  assets: GhAsset[];
}

export async function getLatestRelease(): Promise<LatestRelease> {
  try {
    const res = await fetch(RELEASES_URL, {
      headers: { Accept: 'application/vnd.github+json' },
      next: { revalidate: 600 },
    });
    if (!res.ok) return fallback();
    const releases: GhRelease[] = await res.json();
    const json = releases.find(
      (release) =>
        !release.draft && release.assets.some((asset) => asset.name.toLowerCase().endsWith('.dmg')),
    );
    if (!json) return fallback();
    const downloads: Downloads = {};
    for (const asset of json.assets) {
      const n = asset.name.toLowerCase();
      const url = asset.browser_download_url;
      if (n.endsWith('.dmg')) downloads.mac = url;
      else if (n.endsWith('.exe') || n.endsWith('.msi')) downloads.win = url;
      else if (n.endsWith('.appimage')) downloads.linuxAppImage = url;
      else if (n.endsWith('.deb')) downloads.linuxDeb = url;
      else if (n.endsWith('.rpm')) downloads.linuxRpm = url;
    }
    return {
      version: json.tag_name || json.name || 'latest',
      publishedAt: json.published_at,
      htmlUrl: json.html_url,
      downloads,
    };
  } catch {
    return fallback();
  }
}

export const RELEASES_PAGE_URL = RELEASES_PAGE;
