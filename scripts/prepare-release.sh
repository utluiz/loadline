#!/usr/bin/env bash
# Prepares a release: sets the version everywhere it is written down, moves
# the unreleased changes in CHANGELOG.md under that version and refreshes the
# third-party notices. It does not tag, push or publish; merging the result
# into the default branch is what makes CI release it.
#
#   scripts/prepare-release.sh 0.2.0
#   scripts/prepare-release.sh minor        # or major, patch
#   scripts/prepare-release.sh auto         # from the commits since the last release
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

want="${1:?usage: scripts/prepare-release.sh <version|major|minor|patch|auto>}"
current="$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "loadline") | .version')"
IFS=. read -r major minor patch <<<"${current%%-*}"

case "$want" in
  major) version="$((major + 1)).0.0" ;;
  minor) version="$major.$((minor + 1)).0" ;;
  patch) version="$major.$minor.$((patch + 1))" ;;
  auto)
    if git describe --tags --abbrev=0 --match 'v*' >/dev/null 2>&1; then
      version="$(git cliff --bumped-version | sed 's/^v//')"
    else
      # Nothing released yet: the version in the manifest is the first one.
      version="$current"
    fi
    ;;
  *) version="${want#v}" ;;
esac
if ! printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
  echo "\`$version\` is not a version such as 1.2.3" >&2
  exit 2
fi
if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
  echo "v$version has already been released" >&2
  exit 2
fi
# Commits that belong in a changelog, since the last release.
if [ "$(git cliff --unreleased --context | jq '[.[].commits | length] | add // 0')" = 0 ] && ! grep -q "^## \[$version\]" CHANGELOG.md; then
  echo "nothing to release: no feature, fix or other user-visible change since the last release" >&2
  exit 2
fi

# Cargo: the workspace version, and the version the agent asks of the core crate.
# (The script is JavaScript: nothing in it is for the shell to expand.)
# shellcheck disable=SC2016
VERSION="$version" node -e '
  const fs = require("node:fs");
  const before = fs.readFileSync("Cargo.toml", "utf8");
  const after = before
    .replace(/(\[workspace\.package\]\nversion = ")[^"]+/, `$1${process.env.VERSION}`)
    .replace(/(loadline-core = \{ path = "crates\/loadline-core", version = ")[^"]+/, `$1${process.env.VERSION}`);
  if ((after.match(new RegExp(`"${process.env.VERSION.replace(/[.+]/g, "\\$&")}"`, "g")) || []).length < 2) {
    console.error("prepare-release: could not find the versions to set in Cargo.toml");
    process.exit(1);
  }
  fs.writeFileSync("Cargo.toml", after);
'
cargo update --workspace --offline >/dev/null 2>&1 || cargo update --workspace

# npm: the SDK and the binary packages it pulls in are one version.
VERSION="$version" node -e '
  const fs = require("node:fs");
  const file = "sdk/node/package.json";
  const pkg = JSON.parse(fs.readFileSync(file, "utf8"));
  pkg.version = process.env.VERSION;
  for (const name of Object.keys(pkg.optionalDependencies || {})) pkg.optionalDependencies[name] = process.env.VERSION;
  fs.writeFileSync(file, JSON.stringify(pkg, null, 2) + "\n");
'

# Maven: the JVM SDK, the example built on it, and the version the documentation tells people to ask for.
# shellcheck disable=SC2016
VERSION="$version" node -e '
  const fs = require("node:fs");
  const artifact = /(<artifactId>loadline(?:-example-spring-boot)?<\/artifactId>\s*<version>)[^<]+/g;
  const gradle = /(:loadline:)\d[^"\x27\s)<]*/g;
  const site = fs.readFileSync("site/index.html", "utf8");
  if (!site.match(gradle)) throw new Error("No JVM SDK version on the landing page");
  fs.writeFileSync("site/index.html", site.replace(gradle, "$1" + process.env.VERSION));
  for (const file of ["sdk/java/pom.xml", "examples/spring-boot/pom.xml", "sdk/java/README.md", "README.md", "docs/deployment.md"]) {
    const before = fs.readFileSync(file, "utf8");
    if (!before.match(artifact)) {
      console.error(`prepare-release: could not find the version to set in ${file}`);
      process.exit(1);
    }
    fs.writeFileSync(file, before.replace(artifact, `$1${process.env.VERSION}`).replace(gradle, `$1${process.env.VERSION}`));
  }
'

# Changelog: everything since the last release, under the new version.
if grep -q "^## \[$version\]" CHANGELOG.md; then
  echo "CHANGELOG.md already has $version"
else
  git cliff --unreleased --tag "v$version" --prepend CHANGELOG.md
fi

scripts/third-party-notices.sh

echo "$version"
