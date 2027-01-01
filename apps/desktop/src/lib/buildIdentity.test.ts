import { afterEach, expect, it, vi } from 'vitest';
import { parseAuthCallback, parseAuthError, parseGrCapture } from './cloudSignIn';

afterEach(() => {
  vi.unstubAllGlobals();
});

it.each([true, false])('only accepts links for the running build (dev=%s)', (dev) => {
  vi.stubGlobal('window', { __GLASSWORK_DEV__: dev });
  for (const scheme of ['glasswork', 'glasswork-dev']) {
    const accepts = scheme === (dev ? 'glasswork-dev' : 'glasswork');
    expect(!!parseAuthCallback(`${scheme}://auth/callback?code=abc&state=s`)).toBe(accepts);
    expect(!!parseAuthError(`${scheme}://auth/error?reason=denied&state=s`)).toBe(accepts);
    expect(!!parseGrCapture(`${scheme}://gr/capture?projectId=p&content=text`)).toBe(accepts);
  }
});
