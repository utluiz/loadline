#!/usr/bin/env bash
#
# Regenerates THIRD_PARTY_NOTICES.md from Cargo.lock.
#
#   scripts/third-party-notices.sh             write THIRD_PARTY_NOTICES.md
#   scripts/third-party-notices.sh --check     write nothing, fail if it is out of date
#   scripts/third-party-notices.sh --offline   use only crates that are already downloaded
#                                              (same as CARGO_NET_OFFLINE=true)
#
# The first table lists every third-party crate linked into the `loadline`
# binary on at least one release target. The second lists the crates that only
# run in the compiler: procedural macros, build dependencies and what those
# depend on. Dev-dependencies are in neither. The output depends on Cargo.lock
# alone, so it is the same on every machine.
#
# Fails if a crate declares no licence, or if the Node SDK gains a dependency
# that is not a loadline package.
#
# Needs cargo and jq. NOTICES_TARGETS overrides the list of release targets.

set -euo pipefail

usage() {
  echo "usage: $(basename "$0") [--check] [--offline]"
}

fail() {
  echo "third-party-notices: $1" >&2
  exit "${2:-1}"
}

check=0
offline=0
for arg in "$@"; do
  case "$arg" in
    --check) check=1 ;;
    --offline) offline=1 ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      usage >&2
      fail "unknown option: $arg" 2
      ;;
  esac
done

for tool in cargo jq; do
  command -v "$tool" >/dev/null 2>&1 || fail "$tool is required" 2
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="$root/THIRD_PARTY_NOTICES.md"
# The crate that builds the `loadline` binary.
bin_crate="loadline"
sdk_manifest="$root/sdk/node/package.json"
targets="${NOTICES_TARGETS:-x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin}"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/third-party-notices.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# One dependency graph per target: a crate that is only built for Linux, or
# only for macOS, still ships in that platform's binary.
cargo_args=(metadata --format-version 1 --locked --manifest-path "$root/Cargo.toml")
if [ "$offline" -eq 1 ]; then
  cargo_args+=(--offline)
fi
for target in $targets; do
  cargo "${cargo_args[@]}" --filter-platform "$target" >>"$tmp/metadata.json"
  echo >>"$tmp/metadata.json"
done

# For every third-party crate the build uses: name, version, licence,
# repository, and whether it is linked into the binary on some target.
jq --slurp --arg bin "$bin_crate" '
  # Ids of the packages reachable from $root over the dependency edges that
  # `edge` accepts, without looking past the packages that `stop` accepts.
  def reach($nodes; $root; edge; stop):
    {seen: {}, todo: [$root]}
    | until(.todo == [];
        .todo[0] as $id
        | .todo |= .[1:]
        | if .seen[$id] then .
          else
            .seen[$id] = true
            | if ($id | stop) then .
              else .todo += [$nodes[$id][] | select(edge) | .pkg]
              end
          end)
    | .seen;

  [ .[]
    | . as $m
    | ($m.resolve.nodes | map({key: .id, value: .deps}) | from_entries) as $nodes
    | ($m.packages
        | map(select(any(.targets[]; .kind | index("proc-macro"))) | {key: .id, value: true})
        | from_entries) as $macros
    | ($m.packages[] | select(.name == $bin and .source == null) | .id) as $root
    # Linked: normal dependencies only. A procedural macro runs in the
    # compiler, so neither it nor what it depends on is linked.
    | reach($nodes; $root; any(.dep_kinds[]; .kind == null); $macros[.] == true) as $linked
    # Used: everything the build touches, which leaves out dev-dependencies.
    | reach($nodes; $root; any(.dep_kinds[]; .kind != "dev"); false) as $used
    | $m.packages[]
    | select(.source != null and $used[.id] == true)
    | {
        name,
        version,
        license,
        repository: (.repository // .homepage // "https://crates.io/crates/\(.name)"),
        linked: ($linked[.id] == true and $macros[.id] != true)
      }
  ]
  | group_by([.name, .version])
  | map(.[0] + {linked: any(.[]; .linked)})
' "$tmp/metadata.json" >"$tmp/crates.json"

missing="$(jq -r '.[] | select((.license // "") == "") | "  \(.name) \(.version)"' "$tmp/crates.json")"
if [ -n "$missing" ]; then
  echo "third-party-notices: no licence is declared by:" >&2
  echo "$missing" >&2
  fail "find out how each of them is licensed before it ships"
fi

rows() {
  jq -r --argjson linked "$1" '
    .[] | select(.linked == $linked) | "| \(.name) | \(.version) | \(.license) | \(.repository) |"
  ' "$tmp/crates.json"
}

linked_rows="$(rows true)"
build_rows="$(rows false)"
if [ -z "$linked_rows" ]; then
  fail "no third-party crate found under the $bin_crate crate: has it been renamed?"
fi

# The statement about the Node SDK is only true while it depends on nothing
# but the packages of its own npm scope, which carry the loadline binary.
sdk_name="$(jq -r '.name' "$sdk_manifest")"
sdk_deps="$(jq -r '
  (.name | split("/")[0] + "/") as $scope
  | [.dependencies, .optionalDependencies, .peerDependencies]
  | map(. // {} | keys[])
  | map(select(startswith($scope) | not))
  | unique
  | .[]
' "$sdk_manifest")"
if [ -n "$sdk_deps" ]; then
  echo "third-party-notices: $sdk_manifest now depends on:" >&2
  echo "$sdk_deps" >&2
  fail "list these in the Node.js SDK section of this script"
fi

table() {
  echo "| Crate | Version | Licence | Repository |"
  echo "| --- | --- | --- | --- |"
  echo "$1"
}

{
  cat <<'EOF'
# Third-party notices

<!-- Generated by scripts/third-party-notices.sh (`mise run notices`). Do not edit by hand. -->

loadline is licensed under the Apache License, Version 2.0 (see [LICENSE](LICENSE) and [NOTICE](NOTICE)). It is built from the third-party software listed here, which remains the work of its authors and is distributed under its own licences. The licence column is the SPDX expression each crate declares.

## Rust crates in the `loadline` binary

Linked into the `loadline` binary on at least one supported platform: Linux (x86_64, aarch64) and macOS (x86_64, arm64).

EOF
  table "$linked_rows"
  cat <<'EOF'

The binary also contains parts of the Rust standard library, which is distributed under `MIT OR Apache-2.0`: https://github.com/rust-lang/rust

The Linux binaries are statically linked, so they also contain musl libc, which is distributed under the MIT licence: https://musl.libc.org

## Rust crates used only at build time

Procedural macros, build dependencies and the crates those depend on. They run in the compiler and are not linked into the binary.

EOF
  if [ -n "$build_rows" ]; then
    table "$build_rows"
  else
    echo "None."
  fi
  cat <<EOF

## Node.js SDK

The Node.js SDK (\`sdk/node\`, npm package \`$sdk_name\`) has no third-party runtime dependencies. Its optional dependencies are the packages that carry the \`loadline\` binary for each platform.
EOF
} >"$tmp/notices.md"

if [ "$check" -eq 1 ]; then
  if ! diff -u "$out" "$tmp/notices.md" >&2; then
    fail "THIRD_PARTY_NOTICES.md is out of date, regenerate it with: mise run notices"
  fi
else
  cp "$tmp/notices.md" "$out"
fi
