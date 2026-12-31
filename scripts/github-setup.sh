#!/usr/bin/env bash
# Configures the GitHub repository the way the workflows expect, once.
#
#   scripts/github-setup.sh                    # print what would be done
#   scripts/github-setup.sh --apply            # do it
#
# Options that switch on release channels (each also needs its credentials,
# see docs/releasing.md):
#
#   --npm                          publish the npm packages
#   --crates                       publish the crates
#   --maven                        publish the JVM SDK to Maven Central
#   --homebrew-tap OWNER/REPO      update the formula in that tap
#   --action-repo OWNER/REPO       copy the setup action to that repository
#   --dockerhub NAMESPACE/IMAGE    also push the image to Docker Hub
#   --site                         publish the landing page with GitHub Pages
#
# It needs the GitHub CLI, logged in as an administrator of the repository,
# and is safe to run again: every call sets a state, none adds to one.
#
# Every call it makes is printed. Nothing here is secret, and no secret is
# read or set: those you add yourself (docs/releasing.md lists them).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

apply=false
npm=false
crates=false
maven=false
site=false
tap=""
action=""
dockerhub=""
while [ $# -gt 0 ]; do
  case "$1" in
    --apply) apply=true ;;
    --npm) npm=true ;;
    --crates) crates=true ;;
    --maven) maven=true ;;
    --site) site=true ;;
    --homebrew-tap) tap="${2:?--homebrew-tap needs OWNER/REPO}" && shift ;;
    --action-repo) action="${2:?--action-repo needs OWNER/REPO}" && shift ;;
    --dockerhub) dockerhub="${2:?--dockerhub needs NAMESPACE/IMAGE}" && shift ;;
    -h | --help) sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//' && exit 0 ;;
    *) echo "unknown option $1 (see --help)" >&2 && exit 2 ;;
  esac
  shift
done

repo="$(sed -n 's#^repository = "https://github.com/\(.*\)"#\1#p' Cargo.toml)"
if ! node scripts/set-identity.mjs --check >/dev/null 2>&1; then
  echo "Set the publisher first: mise run identity -- <github-owner> --contact <address>" >&2
  exit 1
fi
description="$(sed -n 's/^description = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
owner="${repo%%/*}"
name="${repo##*/}"
homepage="https://$(printf '%s' "$owner" | tr '[:upper:]' '[:lower:]').github.io/$name/"

# Runs a command, or prints it.
call() {
  printf '  %s\n' "$*"
  if $apply; then "$@" >/dev/null; fi
}
# The same, for a call whose failure is not fatal (a feature the plan or the
# repository's visibility does not have).
try() {
  printf '  %s\n' "$*"
  if $apply && ! "$@" >/dev/null 2>&1; then
    printf '    (not available for this repository; skipped)\n'
  fi
}
# Sends a JSON document to the API.
send() {
  # $1 method, $2 path, $3 JSON
  printf '  gh api -X %s %s --input - <<< %s\n' "$1" "$2" "'$3'"
  if $apply; then printf '%s' "$3" | gh api -X "$1" "$2" --input - >/dev/null; fi
}

echo "Repository: $repo$($apply || echo '   (dry run: pass --apply to do this)')"

echo "About"
call gh api -X PATCH "repos/$repo" -f "description=$description" -f "homepage=$homepage" \
  -F has_issues=true -F has_discussions=true -F has_wiki=false -F has_projects=false
send PUT "repos/$repo/topics" '{"names":["overload-protection","load-shedding","backpressure","concurrency-limits","autoscaling","resilience","reliability","sre","rust","nodejs","kubernetes","proxy"]}'

echo "Pull requests: squashed, titled by the pull request (the changelog is written from those titles)"
call gh api -X PATCH "repos/$repo" -F allow_squash_merge=true -F allow_merge_commit=false -F allow_rebase_merge=false \
  -F delete_branch_on_merge=true -F allow_auto_merge=true -F allow_update_branch=true \
  -f squash_merge_commit_title=PR_TITLE -f squash_merge_commit_message=BLANK

echo "Workflows: read-only by default, and allowed to open the release pull request"
send PUT "repos/$repo/actions/permissions/workflow" '{"default_workflow_permissions":"read","can_approve_pull_request_reviews":true}'

echo "Security"
try gh api -X PUT "repos/$repo/private-vulnerability-reporting"
try gh api -X PUT "repos/$repo/vulnerability-alerts"
try gh api -X PUT "repos/$repo/automated-security-fixes"
printf '  gh api -X PATCH repos/%s (secret scanning and push protection)\n' "$repo"
if $apply; then
  printf '%s' '{"security_and_analysis":{"secret_scanning":{"status":"enabled"},"secret_scanning_push_protection":{"status":"enabled"}}}' |
    gh api -X PATCH "repos/$repo" --input - >/dev/null 2>&1 || printf '    (not available for this repository; skipped)\n'
fi

echo "The default branch: changes arrive by pull request, with CI passing; no force pushes, no deletion"
ruleset='{"name":"default branch","target":"branch","enforcement":"active","conditions":{"ref_name":{"include":["~DEFAULT_BRANCH"],"exclude":[]}},"rules":[{"type":"deletion"},{"type":"non_fast_forward"},{"type":"pull_request","parameters":{"required_approving_review_count":0,"dismiss_stale_reviews_on_push":false,"require_code_owner_review":false,"require_last_push_approval":false,"required_review_thread_resolution":true}},{"type":"required_status_checks","parameters":{"strict_required_status_checks_policy":false,"required_status_checks":[{"context":"CI"}]}}]}'
tags='{"name":"release tags","target":"tag","enforcement":"active","conditions":{"ref_name":{"include":["refs/tags/v*"],"exclude":[]}},"rules":[{"type":"deletion"},{"type":"non_fast_forward"},{"type":"update"}]}'
existing=""
if $apply; then existing="$(gh api "repos/$repo/rulesets" --jq '.[].name' 2>/dev/null || true)"; fi
for pair in "default branch|$ruleset" "release tags|$tags"; do
  label="${pair%%|*}"
  if printf '%s\n' "$existing" | grep -qx "$label"; then
    printf '  ruleset "%s" exists already; left as it is\n' "$label"
  else
    send POST "repos/$repo/rulesets" "${pair#*|}"
  fi
done

echo "The environment that holds the publishing credentials"
call gh api -X PUT "repos/$repo/environments/release"

echo "Release channels"
set_variable() { call gh variable set "$1" --repo "$repo" --body "$2"; }
if $npm; then set_variable PUBLISH_NPM true; fi
if $crates; then set_variable PUBLISH_CRATES true; fi
if $maven; then set_variable PUBLISH_MAVEN true; fi
if [ -n "$tap" ]; then set_variable HOMEBREW_TAP "$tap"; fi
if [ -n "$action" ]; then set_variable SETUP_ACTION_REPO "$action"; fi
if [ -n "$dockerhub" ]; then set_variable DOCKERHUB_IMAGE "$dockerhub"; fi
if $site; then
  try gh api -X POST "repos/$repo/pages" -f build_type=workflow
  set_variable PUBLISH_SITE true
fi
if ! $npm && ! $crates && ! $maven && [ -z "$tap$action$dockerhub" ] && ! $site; then
  echo "  none asked for: releases go to GitHub Releases and ghcr.io, which need nothing"
fi

cat <<NEXT

Left for you, because they are secrets or need a browser (docs/releasing.md):
  - the credentials of each channel you switched on, as secrets of the "release" environment
  - Settings > General > Social preview: upload docs/assets/social-preview.png
  - after the first release: make the container package public, and list the setup action on the Marketplace
NEXT
