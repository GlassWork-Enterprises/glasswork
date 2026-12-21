import { getVersion } from '@tauri-apps/api/app';
import { openInBrowser } from '@/lib/shell';
import { osLabel } from '@/lib/platform';

const ISSUES_URL_BASE = 'https://github.com/GlassWork-Enterprises/glasswork/issues/new';

const FEEDBACK_TEMPLATES = {
  bug: 'bug-report.yml',
  change: 'change-request.yml',
} as const;

export type FeedbackKind = keyof typeof FEEDBACK_TEMPLATES;

/** Prefills the issue form's "version" and "os" fields via query params. */
export function buildFeedbackUrl(kind: FeedbackKind, version: string, os: string): string {
  const params = new URLSearchParams({
    template: FEEDBACK_TEMPLATES[kind],
    version,
    os,
  });
  return `${ISSUES_URL_BASE}?${params.toString()}`;
}

/** Click handler for the title-bar feedback menu items. */
export async function openFeedbackIssue(kind: FeedbackKind): Promise<void> {
  const version = await getVersion().catch(() => 'development');
  await openInBrowser(buildFeedbackUrl(kind, version, osLabel()));
}
