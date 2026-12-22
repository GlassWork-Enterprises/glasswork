'use client';

import { Downloads } from '@/lib/release';
import { DetectedPlatform, platformLabel } from '@/lib/platform';
import { trackDownloadClick } from '@/lib/downloadTracking';

interface DownloadCTAProps {
  platform: DetectedPlatform;
  downloads: Downloads;
  fallbackHref: string;
  version: string;
}

export function DownloadCTA({ platform, downloads, fallbackHref, version }: DownloadCTAProps) {
  const isComingSoon = platform === 'win' || platform === 'linux';
  const primaryHref = primaryAsset('mac', downloads) ?? fallbackHref;
  const hasDirectDownload = primaryHref !== fallbackHref;

  return (
    <div className="flex flex-col items-center gap-3">
      {isComingSoon ? (
        <button
          type="button"
          disabled
          className="inline-flex min-h-20 min-w-52 cursor-not-allowed items-center justify-center rounded-lg border border-border bg-background-secondary px-10 text-lg font-semibold text-foreground-muted"
        >
          Coming soon
        </button>
      ) : (
        <a
          href={primaryHref}
          onClick={() => {
            if (hasDirectDownload) {
              trackDownloadClick({
                platform: platformLabel('mac'),
                asset: primaryHref,
                version,
                source: 'hero',
              });
            }
          }}
          className="inline-flex min-h-20 min-w-52 items-center justify-center rounded-lg bg-accent px-10 text-lg font-semibold text-background shadow-lg shadow-accent/20 hover:bg-accent-hover"
        >
          Download for Mac (beta)
        </a>
      )}
      {!isComingSoon && (
        <span className="text-xs text-foreground-secondary">
          {version !== 'latest' && `${version} · `}macOS 13 or newer, Apple Silicon recommended
        </span>
      )}
    </div>
  );
}

function primaryAsset(platform: DetectedPlatform, d: Downloads): string | undefined {
  switch (platform) {
    case 'mac':
      return d.mac;
    case 'win':
      return d.win;
    case 'linux':
      return d.linuxAppImage ?? d.linuxDeb ?? d.linuxRpm;
    default:
      return undefined;
  }
}
