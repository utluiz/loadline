#!/usr/bin/env bash
# Fetches the binaries of a published release into dist/, laid out as
# scripts/dist.sh leaves them. The container image and the npm packages are
# assembled from these, so every channel ships the very files that the GitHub
# release lists in SHA256SUMS.
#
#   scripts/dist-from-release.sh 0.2.0
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

version="${1:?usage: scripts/dist-from-release.sh <version>}"
repository="${GITHUB_REPOSITORY:-$(sed -n 's#^repository = "https://github.com/\(.*\)"#\1#p' Cargo.toml)}"

work="$(mktemp -d "${TMPDIR:-/tmp}/loadline-release.XXXXXX")"
trap 'rm -rf "$work"' EXIT
gh release download "v$version" --repo "$repository" --dir "$work" --pattern 'loadline-*.tar.gz' --pattern SHA256SUMS
if command -v sha256sum >/dev/null; then
  (cd "$work" && sha256sum -c SHA256SUMS)
else
  (cd "$work" && shasum -a 256 -c SHA256SUMS)
fi

for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl aarch64-apple-darwin x86_64-apple-darwin; do
  name="loadline-$version-$target"
  # Listed in SHA256SUMS, so it was verified above.
  grep -q " $name.tar.gz\$" "$work/SHA256SUMS" || { echo "v$version has no archive for $target" >&2 && exit 1; }
  tar -xzf "$work/$name.tar.gz" -C "$work"
  mkdir -p "dist/bin/$target"
  cp "$work/$name/loadline" "dist/bin/$target/loadline"
  case "$target" in
    x86_64-unknown-linux-musl) arch=amd64 ;;
    aarch64-unknown-linux-musl) arch=arm64 ;;
    *) arch="" ;;
  esac
  if [ -n "$arch" ]; then
    mkdir -p "dist/docker/$arch"
    cp "$work/$name/loadline" "dist/docker/$arch/loadline"
  fi
done
echo "dist/: the binaries of v$version"
