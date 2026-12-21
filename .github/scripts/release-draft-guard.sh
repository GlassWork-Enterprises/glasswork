#!/usr/bin/env bash
# Refuses a release this run must not touch: one already published, or a
# draft made from another commit. tauri-action uploads into any release
# that has the tag, published or not, and keeps that release's name and
# body (its src/create-release.ts), so a stale draft such as the unsigned
# v1.1.0 to v1.1.13 ones would collect this build's files under an old
# body. A draft this commit created may be reused, which keeps re-runs
# working.
#
# release.yml runs this in every job that uploads or publishes, because
# "Re-run failed jobs" does not re-run a job that already passed.
#
# Needs RELEASE_TAG, GITHUB_REPOSITORY, GITHUB_SHA and GH_TOKEN. The token
# needs contents: write: GitHub lists draft releases only to push access,
# so a read token would report "release not found" for a draft.
set -euo pipefail

if ! release="$(gh release view "$RELEASE_TAG" --repo "$GITHUB_REPOSITORY" \
  --json isDraft,targetCommitish --jq '"\(.isDraft) \(.targetCommitish)"' 2>&1)"; then
  if [ "$release" = 'release not found' ]; then exit 0; fi
  echo "::error::Could not check for an existing $RELEASE_TAG release: $release"
  exit 1
fi
read -r is_draft target <<< "$release"
if [ "$is_draft" != true ]; then
  echo "::error::$RELEASE_TAG is already published. Bump the version."
  exit 1
fi
if [ "$target" != "$GITHUB_SHA" ]; then
  echo "::error::A draft for $RELEASE_TAG already exists from commit $target, not $GITHUB_SHA. Delete it (gh release delete $RELEASE_TAG) or bump the version. See docs/release/signing-setup.md."
  exit 1
fi
