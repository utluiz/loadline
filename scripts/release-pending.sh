#!/usr/bin/env bash
# Prints the version that is waiting to be released, or nothing.
#
# A release is pending when the version in Cargo.toml has its section in
# CHANGELOG.md (so the release pull request was merged) and no tag yet (so
# nothing has been published). The release workflow asks this on every push
# to the default branch.
#
#   scripts/release-pending.sh             # prints e.g. 0.2.0, or nothing
#   scripts/release-pending.sh --resume    # also prints a version that is tagged
#                                          # already, to finish a release that
#                                          # stopped half way
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

version="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
[ -n "$version" ] || { echo "release-pending: no version in Cargo.toml" >&2 && exit 1; }

grep -q "^## \[$version\]" CHANGELOG.md || exit 0

tagged() {
  git rev-parse -q --verify "refs/tags/v$version" >/dev/null && return 0
  git remote get-url origin >/dev/null 2>&1 && git ls-remote --exit-code --tags origin "refs/tags/v$version" >/dev/null 2>&1
}
if tagged && [ "${1:-}" != --resume ]; then
  exit 0
fi
echo "$version"
