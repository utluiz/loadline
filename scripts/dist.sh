#!/usr/bin/env bash
# Builds the release archive for one target into dist/.
#
#   scripts/dist.sh x86_64-unknown-linux-musl
#
#   dist/loadline-<version>-<target>.tar.gz   what people download
#   dist/bin/<target>/loadline                the bare binary
#   dist/docker/<arch>/loadline               the same, where the Dockerfile looks
#
# The archive holds the binary and the licence files. Linux targets are static
# binaries linked with the Rust toolchain's own linker (.cargo/config.toml),
# so they run on any distribution and can be built from any machine.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

target="${1:?usage: scripts/dist.sh <target-triple>}"
version="$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "loadline") | .version')"

rustup target add "$target" >/dev/null
cargo build --release --locked -p loadline --target "$target"

name="loadline-$version-$target"
mkdir -p dist
stage="$(mktemp -d "${TMPDIR:-/tmp}/loadline-dist.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
cp "target/$target/release/loadline" "$stage/$name/"
cp LICENSE NOTICE THIRD_PARTY_NOTICES.md README.md "$stage/$name/"
tar -C "$stage" -czf "dist/$name.tar.gz" "$name"

# The bare binary too, for what is assembled from it: the npm packages and,
# for Linux, the container image.
mkdir -p "dist/bin/$target"
cp "target/$target/release/loadline" "dist/bin/$target/loadline"
case "$target" in
  x86_64-unknown-linux-musl) arch=amd64 ;;
  aarch64-unknown-linux-musl) arch=arm64 ;;
  *) arch="" ;;
esac
if [ -n "$arch" ]; then
  mkdir -p "dist/docker/$arch"
  cp "target/$target/release/loadline" "dist/docker/$arch/loadline"
fi

echo "dist/$name.tar.gz"
