/** The root error boundary writes a local crash report and offers it. */
import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

const mocks = vi.hoisted(() => ({
  recordFrontendError: vi.fn(),
  revealCrashReport: vi.fn(),
}));
vi.mock('@/lib/crashReports', () => mocks);
vi.mock('@/lib/feedback', () => ({ openFeedbackIssue: vi.fn() }));

import { ErrorBoundary } from './ErrorBoundary';

describe('ErrorBoundary', () => {
  it('records a render error with its component stack and keeps the report name', async () => {
    mocks.recordFrontendError.mockResolvedValue('20261017T000000.000Z-frontend.txt');
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const boundary = new ErrorBoundary({ children: null });
    boundary.setState = vi.fn();
    const error = new Error('Cannot read properties of undefined');

    boundary.componentDidCatch(error, { componentStack: '\n    at Grid' });

    expect(mocks.recordFrontendError).toHaveBeenCalledWith('render', error, '\n    at Grid');
    await vi.waitFor(() =>
      expect(boundary.setState).toHaveBeenCalledWith({
        reportName: '20261017T000000.000Z-frontend.txt',
      })
    );
  });

  it('offers the report and the bug form once the report is written', () => {
    const boundary = new ErrorBoundary({ children: null });
    boundary.state = { hasError: true, error: new Error('boom') };
    const before = renderToStaticMarkup(<>{boundary.render()}</>);
    expect(before).toContain('Report on GitHub');
    expect(before).not.toContain('Show report');

    boundary.state = { ...boundary.state, reportName: '20261017T000000.000Z-frontend.txt' };
    const after = renderToStaticMarkup(<>{boundary.render()}</>);
    expect(after).toContain('Show report');
    expect(after).toContain('nothing was sent');
  });
});
