import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';

const script = fileURLToPath(new URL('./release-environment-guard.sh', import.meta.url));
const signing = {
  deployment_branch_policy: { protected_branches: false, custom_branch_policies: true },
  protection_rules: [{ type: 'branch_policy' }],
};
const owner = { type: 'User', reviewer: { login: 'JonathanCornishGlassWork' } };
const other = { type: 'User', reviewer: { login: 'other' } };
function publication(reviewers = [owner], prevent_self_review = false) {
  return {
    ...signing,
    protection_rules: [
      ...signing.protection_rules,
      { type: 'required_reviewers', prevent_self_review, reviewers },
    ],
  };
}
const metadata = publication();
const oldPolicies = {
  total_count: 2,
  branch_policies: [{ name: 'main', type: 'branch' }, { name: 'v*', type: 'tag' }],
};
const releasePolicies = {
  total_count: 1,
  branch_policies: [{ name: 'v*', type: 'tag' }],
};

function guard({
  environment = 'signing', event = 'push', ref = 'refs/tags/v0.0.2-beta.1', protectedRef = 'true',
  env = environment === 'signing' ? signing : metadata,
  policies = releasePolicies,
  envStatus = 0, policyStatus = 0,
} = {}) {
  const bin = mkdtempSync(join(tmpdir(), 'release-policy-'));
  try {
    // No actual gh token, secret, network or repository is involved.
    writeFileSync(join(bin, 'gh'), `#!/bin/bash
set -eu
test "$1" = api
case "$2" in
  "repos/example/project/environments/$MOCK_ENVIRONMENT")
    printf '%s' "$MOCK_METADATA"
    exit "$MOCK_ENV_STATUS"
    ;;
  "repos/example/project/environments/$MOCK_ENVIRONMENT/deployment-branch-policies?per_page=100")
    printf '%s' "$MOCK_POLICIES"
    exit "$MOCK_POLICY_STATUS"
    ;;
  *) exit 90 ;;
esac
`, { mode: 0o700 });
    const result = spawnSync('bash', [script, environment], {
      env: {
        PATH: `${bin}:${process.env.PATH}`,
        GITHUB_EVENT_NAME: event,
        GITHUB_REF: ref,
        GITHUB_REF_PROTECTED: protectedRef,
        GITHUB_REPOSITORY: 'example/project',
        MOCK_ENVIRONMENT: environment,
        MOCK_METADATA: typeof env === 'string' ? env : JSON.stringify(env),
        MOCK_POLICIES: typeof policies === 'string' ? policies : JSON.stringify(policies),
        MOCK_ENV_STATUS: String(envStatus),
        MOCK_POLICY_STATUS: String(policyStatus),
      },
      encoding: 'utf8',
    });
    assert.ifError(result.error);
    return { status: result.status, output: result.stdout + result.stderr };
  } finally {
    rmSync(bin, { recursive: true, force: true });
  }
}

test('protected tags sign automatically and require final approval', () => {
  for (const environment of ['signing', 'release']) {
    const result = guard({ environment });
    assert.equal(result.status, 0, result.output);
  }
});

const rejected = [
  ['manual publication', { environment: 'release', event: 'workflow_dispatch' }],
  ['manual main', { event: 'workflow_dispatch', ref: 'refs/heads/main', env: metadata, policies: oldPolicies }],
  ['manual tag', { event: 'workflow_dispatch' }],
  ['main push', { ref: 'refs/heads/main' }],
  ['version branch', { ref: 'refs/heads/v1' }],
  ['unprotected tag', { protectedRef: 'false' }],
  ['missing protection', { protectedRef: '' }],
  ['unprotected publication', { environment: 'release', protectedRef: 'false' }],
  ['signing approval', { env: metadata }],
  ['signing allows main', { policies: oldPolicies }],
  ['wrong tag', { event: 'push', ref: 'refs/tags/not-a-release' }],
  ['PR event', { event: 'pull_request' }],
  ['unconfigured environment', { envStatus: 1 }],
  ['malformed environment', { env: '{not-json' }],
  ['missing protection metadata', { env: { ...signing, protection_rules: null } }],
  ['self approval blocked', { environment: 'release', env: publication([owner], true) }],
  ['wrong owner', { environment: 'release', env: publication([other]) }],
  ['no reviewer', { environment: 'release', env: signing }],
  ['reviewer team', { environment: 'release', env: publication([{ type: 'Team' }]) }],
  ['extra reviewer', { environment: 'release', env: publication([owner, other]) }],
  ['all deployment refs', { env: { ...signing, deployment_branch_policy: null } }],
  ['protected branches only', {
    env: { ...signing, deployment_branch_policy: { protected_branches: true, custom_branch_policies: false } },
  }],
  ['unreadable deployment policies', { policyStatus: 1 }],
  ['malformed deployment policies', { policies: 'not-json' }],
  ['missing tag policy', {
    policies: { total_count: 1, branch_policies: [{ name: 'main', type: 'branch' }] },
  }],
  ['missing ref type', {
    policies: { ...oldPolicies, branch_policies: [{ name: 'main' }, { name: 'v*' }] },
  }],
  ['tag/branch types swapped', {
    policies: { ...oldPolicies, branch_policies: [{ name: 'main', type: 'tag' }, { name: 'v*', type: 'branch' }] },
  }],
  ['extra broad policy', {
    policies: { total_count: 3, branch_policies: [...oldPolicies.branch_policies, { name: '*', type: 'branch' }] },
  }],
  ['truncated policy list', { policies: { ...releasePolicies, total_count: 2 } }],
  ['publication allows main branch', {
    environment: 'release', event: 'push', ref: 'refs/tags/v0.0.2-beta.1', policies: oldPolicies,
  }],
];
for (const [name, args] of rejected) {
  test(`fails closed: ${name}`, () => {
    const result = guard(args);
    assert.equal(result.status, 1, result.output);
    assert.match(result.output, /::error::/);
  });
}
