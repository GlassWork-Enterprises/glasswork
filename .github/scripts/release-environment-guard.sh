#!/usr/bin/env bash
# Check protection metadata, not secret values. GitHub creates an empty
# environment when a job references a missing name, so check before scheduling
# protected jobs and again in each job before it uses a secret or publishes.
# The owner must also disable admin bypass in GitHub's environment settings;
# the environment REST response does not expose that setting.
set -euo pipefail

fail() {
  echo "::error::$1 See docs/release/signing-setup.md."
  exit 1
}

environment="${1:-}"
case "$GITHUB_EVENT_NAME:$GITHUB_REF:$environment" in
  workflow_dispatch:refs/heads/main:signing|push:refs/tags/v*:signing|push:refs/tags/v*:release) ;;
  *) fail "Release protection only permits manual builds from main or v* tag pushes." ;;
esac

endpoint="repos/$GITHUB_REPOSITORY/environments/$environment"
if ! metadata="$(gh api "$endpoint")"; then
  fail "Cannot read the $environment environment."
fi
if ! jq -e '
  .deployment_branch_policy.custom_branch_policies == true and
  .deployment_branch_policy.protected_branches == false and
  ([.protection_rules[]? | select(.type == "required_reviewers") | .reviewers[]?]
    | length == 1 and .[0].type == "User" and
      (.[0].reviewer.login | type == "string" and length > 0))
' <<< "$metadata" >/dev/null; then
  fail "The $environment environment needs one named user reviewer and selected branch/tag policies."
fi

# There should be at most two policies. Compare the count to the returned
# entries so pagination cannot hide extra, broader refs. Require typed
# branch/tag policies; a branch named v* is not a release tag policy.
if ! policies="$(gh api "$endpoint/deployment-branch-policies?per_page=100")"; then
  fail "Cannot read the $environment environment's deployment policies."
fi
if ! jq -e --arg environment "$environment" '
  .total_count == (.branch_policies | length) and
  ([.branch_policies[] | [.type, .name]] | sort) ==
    (if $environment == "signing" then [["branch", "main"], ["tag", "v*"]]
     else [["tag", "v*"]] end)
' <<< "$policies" >/dev/null; then
  fail "The $environment environment does not have the exact permitted branch/tag policies."
fi
echo "Verified protection metadata for $environment."
