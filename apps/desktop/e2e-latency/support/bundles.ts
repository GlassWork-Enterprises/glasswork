/** Where `playwright.latency.config.ts` serves this checkout's bundle. */
export const bundlePort = Number(process.env.GLASSWORK_LATENCY_PORT ?? 14273);

/**
 * Another commit's built bundle (the absolute path of its
 * `apps/desktop/dist`), served beside this checkout's so that a paired gate
 * times the same interaction on both in one run. Unset, the paired gates
 * skip.
 */
export const baseBundleDist = process.env.GLASSWORK_LATENCY_BASE_DIST || null;
export const baseBundleUrl = baseBundleDist ? `http://127.0.0.1:${bundlePort + 1}` : null;

/**
 * How much more an interaction may cost on this bundle than on the base
 * one. Two builds of one tree measure 0.85x to 1.09x of each other
 * (docs/latency.md), so 1.5x passes noise and fails an interaction made
 * twice as slow: the slowdown at every size that a growth gate cannot see.
 */
export const PAIR_ALLOWANCE = 1.5;
