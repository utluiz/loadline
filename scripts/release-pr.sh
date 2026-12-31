#!/usr/bin/env bash
# Opens the release pull request, or brings the open one up to date.
#
# The pull request holds what a release changes in the repository: the version
# number everywhere it is written down, the changelog and the third-party
# notices. Merging it is the one decision a release needs from a person; the
# release workflow does the rest.
#
# Run by .github/workflows/release-pr.yml on every push to the default branch.
#
#   scripts/release-pr.sh [auto|major|minor|patch|<version>]
#
# Environment: GH_TOKEN (to push and to talk to GitHub), GITHUB_REPOSITORY,
# BASE (the default branch), DISPATCH_CI=1 to start CI on the branch (needed
# when GH_TOKEN is the workflow's own token, whose pull requests do not start
# workflows by themselves). RELEASE_REMOTE replaces the URL that is pushed to,
# for rehearsals against a local repository.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

want="${1:-auto}"
branch="release/next"
base="${BASE:-main}"
remote="${RELEASE_REMOTE:-https://x-access-token:${GH_TOKEN:?}@github.com/${GITHUB_REPOSITORY:?}.git}"

# The release is prepared in the working tree, which is put back afterwards.
if [ -n "$(git status --porcelain)" ]; then
  echo "release-pr: the working tree has changes; this runs on a clean checkout" >&2
  exit 1
fi
start="$(git symbolic-ref -q --short HEAD || git rev-parse HEAD)"
body="$(mktemp "${TMPDIR:-/tmp}/release-pr.XXXXXX")"
trap 'rm -f "$body"; git reset -q --hard; git checkout -q "$start"' EXIT

pending="$(scripts/release-pending.sh)"
if [ -n "$pending" ]; then
  echo "v$pending was merged and is being published by the Release workflow."
  exit 0
fi
# Commits that belong in a changelog, since the last release.
if [ "$(git cliff --unreleased --context | jq '[.[].commits | length] | add // 0')" = 0 ]; then
  echo "Nothing to release: no feature, fix or other user-visible change since the last release."
  exit 0
fi

# The release commit: the default branch as it is, with the release applied.
git checkout -q --detach "origin/$base"
version="$(scripts/prepare-release.sh "$want" | tail -n 1)"
git add -A
tree="$(git write-tree)"
title="chore(release): v$version"

commit() {
  # $@: parent commits
  local parents=()
  for parent in "$@"; do parents+=(-p "$parent"); done
  GIT_AUTHOR_NAME="github-actions[bot]" GIT_AUTHOR_EMAIL="41898282+github-actions[bot]@users.noreply.github.com" \
    GIT_COMMITTER_NAME="github-actions[bot]" GIT_COMMITTER_EMAIL="41898282+github-actions[bot]@users.noreply.github.com" \
    git commit-tree "$tree" "${parents[@]}" -m "$title"
}

{
  echo "Merging this pull request releases **v$version**: the Release workflow tags the merge commit, builds the binaries and publishes them everywhere loadline is distributed. Nothing is published before the merge."
  echo
  echo "This pull request is kept up to date by the Release pull request workflow as changes land on \`$base\`. To release a different version, run that workflow by hand with the version you want."
  echo
  if ! node scripts/set-identity.mjs --check >/dev/null 2>&1; then
    echo "> [!WARNING]"
    echo "> The publisher has not been set yet, and the Release workflow will refuse to publish until it is: \`mise run identity -- <github-owner> --contact <address>\`. See docs/releasing.md."
    echo
  fi
  echo "## Changes in v$version"
  echo
  scripts/release-notes.sh "$version" --changes-only
} >"$body"

if git fetch -q origin "$branch" 2>/dev/null; then
  if [ "$(git rev-parse "FETCH_HEAD^{tree}")" = "$tree" ]; then
    echo "The release pull request is up to date (v$version)."
    exit 0
  fi
  # A commit on top of the branch as it was, with the default branch as its
  # second parent, so that the push is a fast-forward: nothing is overwritten.
  old="$(git rev-parse FETCH_HEAD)"
  if ! git push -q "$remote" "$(commit "$old" "origin/$base"):refs/heads/$branch"; then
    # The workflow's own token may not push a commit that brings workflow
    # changes to a branch. Start the branch again from the default branch.
    echo "Could not update $branch; starting it again from $base."
    git push -q "$remote" --delete "$branch"
    git push -q "$remote" "$(commit "origin/$base"):refs/heads/$branch"
  fi
else
  git push -q "$remote" "$(commit "origin/$base"):refs/heads/$branch"
fi

number="$(gh pr list --head "$branch" --base "$base" --state open --json number --jq '.[0].number // empty')"
if [ -n "$number" ]; then
  gh pr edit "$number" --title "$title" --body-file "$body" >/dev/null
  echo "Updated the release pull request #$number (v$version)."
else
  gh pr create --head "$branch" --base "$base" --title "$title" --body-file "$body"
fi

if [ "${DISPATCH_CI:-}" = 1 ]; then
  gh workflow run ci.yml --ref "$branch"
fi
