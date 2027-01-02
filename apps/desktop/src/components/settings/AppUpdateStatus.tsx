import { useSyncExternalStore } from 'react';
import { isDevelopmentBuild } from '@/lib/buildIdentity';
import {
  getAppUpdateState,
  getAppUpdateVersion,
  relaunchToApplyUpdate,
  runAppUpdateCheck,
  subscribeToAppUpdateState,
} from '@/lib/appUpdates';

/** The last update check's outcome beside the app version, and the next step. */
export function AppUpdateStatus() {
  const state = useSyncExternalStore(subscribeToAppUpdateState, getAppUpdateState);
  if (isDevelopmentBuild()) return <span>GlassWork Dev · Updates disabled</span>;
  const version = getAppUpdateVersion();
  const outcome = {
    idle: null,
    checking: 'Checking for updates…',
    current: 'Up to date',
    failed: 'Could not get updates',
    downloading: `Downloading ${version}…`,
    ready: `${version} is ready`,
  }[state];
  const busy = state === 'checking' || state === 'downloading';

  return (
    <>
      <span role="status">{outcome}</span>
      {!busy && (
        <button
          type="button"
          className="hover:text-foreground hover:underline"
          onClick={() => void (state === 'ready' ? relaunchToApplyUpdate() : runAppUpdateCheck())}
        >
          {state === 'ready' ? 'Relaunch to update' : 'Check for updates'}
        </button>
      )}
    </>
  );
}
