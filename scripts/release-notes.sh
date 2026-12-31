#!/usr/bin/env bash
# Prints the notes of one release: its section of CHANGELOG.md, followed by
# how to install that version.
#
#   scripts/release-notes.sh 0.2.0
#   scripts/release-notes.sh 0.2.0 --changes-only
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

version="${1:?usage: scripts/release-notes.sh <version> [--changes-only]}"
changes="$(awk -v want="## [$version]" '
  index($0, want) == 1 { printing = 1; next }
  printing && /^## \[/ { exit }
  printing { lines[++n] = $0 }
  END {
    first = 1
    while (first <= n && lines[first] ~ /^[[:space:]]*$/) first++
    last = n
    while (last >= first && lines[last] ~ /^[[:space:]]*$/) last--
    for (i = first; i <= last; i++) print lines[i]
  }
' CHANGELOG.md)"
if [ -z "$changes" ]; then
  echo "release-notes: CHANGELOG.md has nothing under [$version]" >&2
  exit 1
fi
printf '%s\n' "$changes"
[ "${2:-}" = --changes-only ] && exit 0

repository="$(sed -n 's#^repository = "https://github.com/\(.*\)"#\1#p' Cargo.toml)"
image="ghcr.io/$(printf '%s' "$repository" | tr '[:upper:]' '[:lower:]')"
scope="$(jq -r '.name | split("/")[0]' sdk/node/package.json)"
cat <<NOTES

### Install

| | |
|---|---|
| Shell | \`curl -fsSL https://raw.githubusercontent.com/$repository/v$version/install.sh \| LOADLINE_VERSION=$version sh\` |
| npm | \`npm install $scope/node@$version\` |
| Container | \`COPY --from=$image:$version /loadline /usr/local/bin/loadline\` |
| Cargo | \`cargo install loadline --version $version --locked\` |
| GitHub Actions | \`uses: $repository/packaging/setup-action@v$version\` |

Every archive below is listed in \`SHA256SUMS\` and has a build provenance
attestation: \`gh attestation verify loadline-$version-<target>.tar.gz --repo $repository\`.
The software bill of materials is \`loadline-$version.cdx.json\`.
NOTES
