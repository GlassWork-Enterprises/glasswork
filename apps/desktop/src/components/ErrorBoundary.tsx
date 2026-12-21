import React from 'react';
import { openFeedbackIssue } from '@/lib/feedback';
import { recordFrontendError, revealCrashReport } from '@/lib/crashReports';

interface Props {
  children: React.ReactNode;
}

interface State {
  hasError: boolean;
  error?: Error;
  /** The crash report written for this error, once it is on disk. */
  reportName?: string | null;
}

export class ErrorBoundary extends React.Component<Props, State> {
  constructor(props: Props) {
    super(props);
    this.state = { hasError: false };
  }

  static getDerivedStateFromError(error: Error): State {
    return { hasError: true, error };
  }

  componentDidCatch(error: Error, info: React.ErrorInfo) {
    console.error('GlassWork Error:', error, info);
    void recordFrontendError('render', error, info.componentStack ?? null).then((reportName) =>
      this.setState({ reportName })
    );
  }

  render() {
    if (this.state.hasError) {
      const { reportName } = this.state;
      return (
        <div className="flex h-screen items-center justify-center bg-background p-8">
          <div className="max-w-md text-center">
            <h1 className="text-2xl font-bold text-foreground">Something went wrong</h1>
            <p className="mt-4 text-muted-foreground">
              GlassWork encountered an unexpected error.
              {reportName ? ' A crash report is saved on this computer; nothing was sent.' : ''}
            </p>
            {this.state.error && (
              <pre className="mt-4 max-h-32 overflow-auto rounded bg-muted p-3 text-left text-xs">
                {this.state.error.message}
              </pre>
            )}
            <div className="mt-6 flex flex-wrap justify-center gap-2">
              <button
                className="rounded bg-accent px-4 py-2 text-sm text-accent-foreground"
                onClick={() => {
                  this.setState({ hasError: false, error: undefined, reportName: undefined });
                  window.location.reload();
                }}
              >
                Reload App
              </button>
              <button
                className="rounded border border-border px-4 py-2 text-sm text-foreground"
                onClick={() => void openFeedbackIssue('bug')}
              >
                Report on GitHub
              </button>
              {reportName && (
                <button
                  className="rounded border border-border px-4 py-2 text-sm text-foreground"
                  onClick={() => void revealCrashReport(reportName)}
                >
                  Show report
                </button>
              )}
            </div>
          </div>
        </div>
      );
    }

    return this.props.children;
  }
}
