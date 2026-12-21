/** Contract tests for the title-bar Send feedback button. */
import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

// FeedbackButton pulls in shell IPC + tauri app metadata edges; stub them so
// the button renders and its click handler runs in the node test environment
// (real menu interaction is a Radix portal, which needs a DOM).
vi.mock('@/lib/shell', () => ({ openInBrowser: vi.fn() }));
vi.mock('@/lib/platform', () => ({ isMacShell: false, osLabel: () => 'macOS' }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn() }));

import { getVersion } from '@tauri-apps/api/app';
import { openInBrowser } from '@/lib/shell';
import { buildFeedbackUrl, openFeedbackIssue } from '@/lib/feedback';
import { FeedbackButton } from './FeedbackButton';

describe('FeedbackButton', () => {
  it('renders an accessible ghost trigger that opts out of window drag', () => {
    const markup = renderToStaticMarkup(<FeedbackButton />);
    expect(markup).toContain('aria-label="Send feedback"');
    expect(markup).toContain('data-no-window-drag="true"');
  });

  it('clicking "Report a bug" opens the bug-report template with version and os prefilled', async () => {
    vi.mocked(getVersion).mockResolvedValue('1.2.3-test');

    // openFeedbackIssue('bug') is the onSelect handler of the "Report a bug"
    // menu item (see FeedbackButton.tsx); real menu clicks are a Radix
    // portal interaction, which needs a DOM the node test env lacks.
    await openFeedbackIssue('bug');

    expect(openInBrowser).toHaveBeenCalledTimes(1);
    expect(openInBrowser).toHaveBeenCalledWith(
      'https://github.com/GlassWork-Enterprises/glasswork/issues/new?template=bug-report.yml&version=1.2.3-test&os=macOS'
    );
  });

  it('clicking "Request a change" opens the change-request template with version and os prefilled', async () => {
    vi.mocked(getVersion).mockResolvedValue('1.2.3-test');

    // openFeedbackIssue('change') is the onSelect handler of the
    // "Request a change" menu item.
    await openFeedbackIssue('change');

    expect(openInBrowser).toHaveBeenCalledTimes(1);
    expect(openInBrowser).toHaveBeenCalledWith(
      'https://github.com/GlassWork-Enterprises/glasswork/issues/new?template=change-request.yml&version=1.2.3-test&os=macOS'
    );
  });

  it('falls back to the development version label when getVersion rejects', async () => {
    vi.mocked(getVersion).mockRejectedValue(new Error('not in tauri'));

    await openFeedbackIssue('bug');

    expect(openInBrowser).toHaveBeenCalledWith(
      expect.stringContaining('version=development')
    );
  });

  it('URL-encodes the version and os query params', () => {
    expect(buildFeedbackUrl('bug', '1.2.3 beta', 'Windows 11')).toBe(
      'https://github.com/GlassWork-Enterprises/glasswork/issues/new?template=bug-report.yml&version=1.2.3+beta&os=Windows+11'
    );
  });
});
