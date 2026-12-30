import { describe, expect, it, vi } from 'vitest';

vi.mock('@/lib/shell', () => ({ openInBrowser: vi.fn() }));
vi.mock('@/lib/platform', () => ({ isMacShell: false, osLabel: () => 'macOS' }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: vi.fn() }));

import { getVersion } from '@tauri-apps/api/app';
import { openInBrowser } from '@/lib/shell';
import { buildFeedbackUrl, openFeedbackIssue } from '@/lib/feedback';

describe('Feedback issue links', () => {
  it('clicking "Report a bug" opens the bug-report template with version and os prefilled', async () => {
    vi.mocked(getVersion).mockResolvedValue('1.2.3-test');

    await openFeedbackIssue('bug');

    expect(openInBrowser).toHaveBeenCalledTimes(1);
    expect(openInBrowser).toHaveBeenCalledWith(
      'https://github.com/GlassWork-Enterprises/glasswork/issues/new?template=bug-report.yml&version=1.2.3-test&os=macOS'
    );
  });

  it('clicking "Request a change" opens the change-request template with version and os prefilled', async () => {
    vi.mocked(getVersion).mockResolvedValue('1.2.3-test');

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
