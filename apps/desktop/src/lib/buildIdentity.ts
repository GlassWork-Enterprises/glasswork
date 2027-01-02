// The native host chooses the profile even when a debug binary embeds built web assets.
export function isDevelopmentBuild(): boolean {
  return typeof window !== 'undefined' && '__GLASSWORK_DEV__' in window && window.__GLASSWORK_DEV__ === true;
}

export function appProtocol(): string {
  return isDevelopmentBuild() ? 'glasswork-dev:' : 'glasswork:';
}
