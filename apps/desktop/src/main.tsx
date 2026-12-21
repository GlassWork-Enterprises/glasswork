import React from 'react';
import ReactDOM from 'react-dom/client';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import App from './App';
import { isMacShell } from './lib/platform';
import { installFrontendErrorCapture } from './lib/crashReports';
import './design/globals.css';

const FULLSCREEN_GLASS_FALLBACK_CLASS = 'fullscreen-glass-fallback';

function hasCurrentTauriWindowMetadata(): boolean {
  const internals = (window as Window & {
    __TAURI_INTERNALS__?: {
      metadata?: {
        currentWindow?: { label?: string };
      };
    };
  }).__TAURI_INTERNALS__;

  return Boolean(internals?.metadata?.currentWindow?.label);
}

async function enableMacFullscreenGlassFallback() {
  try {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    const appWindow = getCurrentWindow();
    let scheduled = false;

    const syncFullscreenClass = async () => {
      try {
        const fullscreen = await appWindow.isFullscreen();
        document.documentElement.classList.toggle(FULLSCREEN_GLASS_FALLBACK_CLASS, fullscreen);
      } catch {
        document.documentElement.classList.remove(FULLSCREEN_GLASS_FALLBACK_CLASS);
      }
    };

    const scheduleSync = () => {
      if (scheduled) return;
      scheduled = true;
      [80, 350, 900].forEach((delay, index, delays) => {
        window.setTimeout(() => {
          if (index === delays.length - 1) {
            scheduled = false;
          }
          void syncFullscreenClass();
        }, delay);
      });
    };

    void syncFullscreenClass();
    window.addEventListener('resize', scheduleSync);
    document.addEventListener('visibilitychange', scheduleSync);
    await appWindow.onResized(scheduleSync);
    await appWindow.onFocusChanged(scheduleSync);
  } catch {
    document.documentElement.classList.remove(FULLSCREEN_GLASS_FALLBACK_CLASS);
  }
}

// Midnight Glass: the macOS shell renders under-window vibrancy
// (tauri.conf.json → windowEffects). Mark <html> so globals.css clears the
// opaque base and the desktop shows through the glass layers; every other
// platform keeps the solid fallback.
if (isMacShell) {
  document.documentElement.classList.add('vibrancy');
  if (hasCurrentTauriWindowMetadata()) {
    void enableMacFullscreenGlassFallback();
  }
}

// Uncaught errors and unhandled rejections leave a local crash report; render
// errors reach it through App's ErrorBoundary.
installFrontendErrorCapture();

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 1000 * 60 * 5, // 5 minutes
      retry: 1,
    },
  },
});

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>
  </React.StrictMode>,
);
