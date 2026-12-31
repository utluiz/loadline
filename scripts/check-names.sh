#!/usr/bin/env bash
# Asks the registries whether the names loadline wants to publish under are
# still free. Nothing is reserved by this; it only looks.
#
#   scripts/check-names.sh
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

status() {
  curl -sS -o /dev/null -w '%{http_code}' -A 'name-availability-check' "$1" || echo "000"
}

report() {
  # $1 what, $2 name, $3 http status of its public page or API record
  case "$3" in
    404) printf '  free      %-10s %s\n' "$1" "$2" ;;
    200) printf '  TAKEN     %-10s %s\n' "$1" "$2" && taken=1 ;;
    *) printf '  unknown   %-10s %s (HTTP %s)\n' "$1" "$2" "$3" ;;
  esac
}

taken=0
echo "crates.io"
for crate in $(cargo metadata --no-deps --format-version 1 | jq -r '.packages[].name'); do
  report crate "$crate" "$(status "https://crates.io/api/v1/crates/$crate")"
done

echo "npm"
main="$(jq -r .name sdk/node/package.json)"
report package "$main" "$(status "https://registry.npmjs.org/${main/\//%2f}")"
for package in $(jq -r '.optionalDependencies // {} | keys[]' sdk/node/package.json); do
  report package "$package" "$(status "https://registry.npmjs.org/${package/\//%2f}")"
done
echo "  (the scope itself is yours once you create the npm organization of that name)"

echo "Homebrew core (a formula of the same name there would shadow the tap)"
report formula loadline "$(status "https://formulae.brew.sh/api/formula/loadline.json")"

echo "GitHub"
repository="$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[0].repository' | sed 's#https://github.com/##')"
report repository "$repository" "$(status "https://api.github.com/repos/$repository")"

if [ "$taken" -eq 1 ]; then
  echo
  echo "A name marked TAKEN is fine if it is yours. If it is not, pick another before the first release."
fi
