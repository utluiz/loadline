#!/bin/sh
# Installs the loadline binary from a GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/your_github_org/loadline/main/install.sh | sh
#
#   LOADLINE_VERSION=0.1.0        a specific release (default: the latest)
#   LOADLINE_INSTALL_DIR=/opt/bin where to put it (default: /usr/local/bin if
#                                 writable, else ~/.local/bin)
#
# The download is checked against the release's SHA256SUMS before anything is
# installed. Nothing is run as root: if the directory is not writable, choose
# another or run this script with the rights you want it to have.
set -eu

repository="your_github_org/loadline"

say() { printf '%s\n' "$*" >&2; }
fail() {
  say "install.sh: $*"
  exit 1
}
need() { command -v "$1" >/dev/null 2>&1 || fail "$1 is required"; }

need curl
need tar
need uname

case "$(uname -s)" in
  Linux) os="unknown-linux-musl" ;;
  Darwin) os="apple-darwin" ;;
  *) fail "no binary for $(uname -s); see https://github.com/$repository#install for other ways" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) fail "no binary for $(uname -m)" ;;
esac
target="$arch-$os"

version="${LOADLINE_VERSION:-}"
if [ -z "$version" ]; then
  # The "latest" page redirects to the newest release; no API, no rate limit.
  latest="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/$repository/releases/latest")" ||
    fail "cannot reach github.com"
  version="${latest##*/v}"
  case "$version" in
    [0-9]*) ;;
    *) fail "cannot tell the latest release from $latest" ;;
  esac
fi
version="${version#v}"

archive="loadline-$version-$target.tar.gz"
base="https://github.com/$repository/releases/download/v$version"
work="$(mktemp -d "${TMPDIR:-/tmp}/loadline-install.XXXXXX")"
trap 'rm -rf "$work"' EXIT INT TERM

say "Downloading loadline $version for $target"
curl -fsSL -o "$work/$archive" "$base/$archive" || fail "cannot download $base/$archive"
curl -fsSL -o "$work/SHA256SUMS" "$base/SHA256SUMS" || fail "cannot download $base/SHA256SUMS"

expected="$(awk -v file="$archive" '$2 == file || $2 == "*" file { print $1 }' "$work/SHA256SUMS")"
[ -n "$expected" ] || fail "$archive is not listed in SHA256SUMS"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$work/$archive" | awk '{ print $1 }')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$work/$archive" | awk '{ print $1 }')"
else
  fail "sha256sum or shasum is required to verify the download"
fi
[ "$expected" = "$actual" ] || fail "checksum mismatch for $archive: expected $expected, got $actual"

tar -xzf "$work/$archive" -C "$work"

dir="${LOADLINE_INSTALL_DIR:-}"
if [ -z "$dir" ]; then
  if [ -w /usr/local/bin ]; then
    dir=/usr/local/bin
  else
    dir="$HOME/.local/bin"
  fi
fi
mkdir -p "$dir" || fail "cannot create $dir"
[ -w "$dir" ] || fail "$dir is not writable: set LOADLINE_INSTALL_DIR, or run with the rights to write there"
install -m 0755 "$work/loadline-$version-$target/loadline" "$dir/loadline"

say "Installed $dir/loadline"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) say "$dir is not on your PATH: add it, or call $dir/loadline" ;;
esac
"$dir/loadline" --version >&2
