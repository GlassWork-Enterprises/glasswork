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
  push:refs/tags/v*:signing|push:refs/tags/v*:release) ;;
  *) fail "Only v* release tag pushes are permitted." ;;
esac
[[ "${GITHUB_REF_PROTECTED:-}" == true ]] || fail "The release tag must be protected."

endpoint="repos/$GITHUB_REPOSITORY/environments/$environment"
if ! metadata="$(gh api "$endpoint")"; then
  fail "Cannot read the $environment environment."
fi
if ! jq -e --arg environment "$environment" '
  .deployment_branch_policy.custom_branch_policies == true and
  .deployment_branch_policy.protected_branches == false and
  (.protection_rules | map(.type) | sort) ==
    (if $environment == "signing" then ["branch_policy"]
     else ["branch_policy", "required_reviewers"] end) and
  all(.protection_rules[] | select(.type == "required_reviewers");
    .prevent_self_review == false and
    (.reviewers | length == 1 and .[0].type == "User" and
      .[0].reviewer.login == "JonathanCornishGlassWork"))
' <<< "$metadata" >/dev/null; then
  fail "Expected automatic signing and one release owner approval for publication. Check $environment protection."
fi

# Check both counts so pagination cannot hide additional allowed refs.
if ! policies="$(gh api "$endpoint/deployment-branch-policies?per_page=100")"; then
  fail "Cannot read the $environment environment's deployment policies."
fi
if ! jq -e '
  .total_count == 1 and
  [.branch_policies[] | [.type, .name]] == [["tag", "v*"]]
' <<< "$policies" >/dev/null; then
  fail "The $environment environment does not have the exact permitted branch/tag policies."
fi
echo "Verified protection metadata for $environment."
