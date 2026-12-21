import { headers } from 'next/headers';
import { DownloadCTA } from '@/components/DownloadCTA';
import { Footer } from '@/components/Footer';
import { Header } from '@/components/Header';
import { detectPlatform } from '@/lib/platform';
import { getLatestRelease } from '@/lib/release';

// Temporarily hidden — flip to true to restore the download CTA.
const SHOW_DOWNLOAD_CTA = false;
// Temporarily hidden — flip to true to restore the Research Preview line.
const SHOW_RESEARCH_PREVIEW_NOTE = false;

export default async function Home() {
  const requestHeaders = await headers();
  const release = await getLatestRelease();
  const platform = detectPlatform(requestHeaders.get('user-agent'));

  return (
    <main className="min-h-screen bg-background text-foreground">
      <Header />
      <section className="relative overflow-hidden">
        <Background />
        <div className="mx-auto max-w-page px-5 pb-0 pt-6 sm:px-6">
          <h1 className="text-center text-5xl font-bold leading-none text-accent sm:text-7xl lg:text-8xl">
            GlassWork
          </h1>
          <p className="mt-4 text-center text-3xl leading-tight text-foreground sm:text-4xl lg:text-5xl">
            Your AI-native workspace.
          </p>
          <div className="mt-8 grid gap-8 lg:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)] lg:items-stretch">
            <div className="flex lg:items-center">
              <p className="text-base leading-7 text-foreground-secondary sm:text-lg lg:leading-7">
                <span className="block">
                  At a high level GlassWork is an agent harness, or AI coworker,
                  for knowledge work.
                </span>
                <span className="mt-4 block lg:mt-3">
                  But GlassWork is much more than that: GlassWork is designed
                  from the ground up to be the native workspace where humans and
                  AI agents work together.
                </span>
                <span className="mt-4 block lg:mt-3">
                  Excel and other document tools were built for a world
                  without AI agents. GlassWork is rebuilding spreadsheets and
                  documents to be native to both: first-class for agents,
                  familiar for humans.
                </span>
                <span className="mt-4 block lg:mt-3 lg:whitespace-nowrap">
                  Open-source, model-agnostic, local-first, privacy-focused.
                </span>
                {SHOW_RESEARCH_PREVIEW_NOTE && (
                  <span className="mt-4 block">
                    Come test the early stages with us - GlassWork is available
                    in Research Preview.
                  </span>
                )}
              </p>
            </div>
            <div className="w-full">
              <div id="demo" className="aspect-video overflow-hidden rounded-lg border border-border bg-background-secondary">
                <div className="flex h-full items-center justify-center px-6 text-center">
                  <p className="max-w-md text-base leading-7 text-foreground-secondary">
                    Video coming soon.
                  </p>
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>

      {SHOW_DOWNLOAD_CTA && (
        <section id="download">
          <div className="mx-auto max-w-page px-5 pb-8 pt-8 sm:px-6">
            <div className="flex justify-center">
              <DownloadCTA
                platform={platform}
                downloads={release.downloads}
                fallbackHref={release.htmlUrl}
                version={release.version}
              />
            </div>
          </div>
        </section>
      )}
      <Footer />
    </main>
  );
}

function Background() {
  return (
    <div aria-hidden className="pointer-events-none absolute inset-0 -z-10">
      <div className="absolute inset-x-0 top-0 h-64 bg-accent/10" />
      <div className="absolute inset-0 bg-gradient-to-b from-transparent via-background/30 to-background" />
    </div>
  );
}
