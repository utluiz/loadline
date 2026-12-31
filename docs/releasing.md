# Releasing

A release needs one decision from a person: merging a pull request. This page
is how that works, what to set up once, and what to do when something goes
wrong.

## How a release happens

```
 commits land on main ──▶ "Release pull request" workflow keeps one PR open:
                           chore(release): v0.2.0
                             version in Cargo.toml, package.json, pom.xml,
                             CHANGELOG.md, Cargo.lock, third-party notices
                                        │
                              you merge it  ◀── the only manual step
                                        │
                           "Release" workflow, on that push:
                             build 4 binaries ─▶ tag v0.2.0 + GitHub release
                                                 (checksums, SBOM, provenance)
                                                   ├─▶ container image (ghcr.io)
                                                   ├─▶ npm packages
                                                   ├─▶ crates.io
                                                   ├─▶ Maven Central
                                                   ├─▶ Homebrew tap
                                                   └─▶ setup action repository
```

**The version is worked out from the commits.** Pull requests are squashed
and their titles follow [Conventional Commits](https://www.conventionalcommits.org)
(a check enforces it), so the history says what each change was:

| Title starts with | Changelog section | Version |
|---|---|---|
| `feat:` | Added | minor |
| `fix:` | Fixed | patch |
| `perf:` | Faster | patch |
| `refactor:` | Changed | patch |
| `docs:` | Documentation | patch |
| `chore(deps):`, `build(deps):` | Dependencies | patch |
| `revert:` | Reverted | patch |
| anything with `!` (`feat!:`, `fix(sdk)!:`) | marked **Breaking** | minor before 1.0, major after |
| `chore:`, `ci:`, `test:`, `build:`, `style:` | not listed | none |

If nothing user-visible has landed since the last release, there is no release
pull request.

**To choose the version yourself** (the first stable release, a pre-release),
run the *Release pull request* workflow by hand and give it `1.0.0`, `major`,
`minor`, `patch` or `1.0.0-rc.1`. The pull request is updated to that version.

**A pre-release** (a version with a suffix, such as `0.3.0-rc.1`) is published
as a GitHub pre-release, under the exact tag only on the container registry
(`latest` does not move), and under the `next` tag on npm. Homebrew and the
setup action skip it.

**Nothing is built on a laptop.** The same scripts run locally for rehearsal
(`mise run release:prepare -- minor` shows what a release would change), but
artifacts are only ever built and published by the workflow, from the commit
on `main`.

## Before the first release

Roughly half an hour, once.

### 1. Check that the names are free

```bash
mise run names
```

It asks crates.io, npm, Homebrew and GitHub whether `loadline`,
`loadline-core`, `@loadline/node` and the platform packages exist. If one is
taken, rename before publishing anything: a published name cannot be taken
back. The names appear in `Cargo.toml` (both crates), `sdk/node/package.json`
and the README; the npm scope is changed by the next step.

### 2. Say who publishes it

```bash
mise run identity -- acme --contact oss@acme.example
mise run identity -- acme --npm-scope @acme --contact oss@acme.example   # with another npm scope
```

This replaces the placeholder GitHub owner, the contact address (code of
conduct, security policy) and optionally the npm scope in every file. Review
the diff. `mise run lint:identity` lists what is left; the Release workflow
refuses to publish while placeholders remain.

If the owner is an organization, edit `.github/CODEOWNERS`: an organization
cannot be a code owner, a team can (`* @acme/maintainers`).

### 3. Create the repository and push

The default branch must be called `main`.

```bash
git branch -M main
```

```bash
gh repo create acme/loadline --public --source . --push
```

### 4. Configure the repository

```bash
scripts/github-setup.sh            # prints what it would do
```

```bash
scripts/github-setup.sh --apply --site
```

It sets the description and topics, squash merging with the pull request's
title, branch and tag protection (changes by pull request, with the `CI`
check passing), security features (private vulnerability reporting,
Dependabot alerts, secret scanning), lets workflows open pull requests (the
release pull request needs that), and creates the `release` environment.
Options switch on release channels; see `--help`. What it does can also be
done by hand under Settings, and it prints every call.

### 5. Switch on the channels you want

The GitHub release and the container image on ghcr.io need nothing. Each
other channel needs a credential, stored as a secret of the `release`
environment (Settings > Environments > release), and a repository variable
that switches it on.

| Channel | Variable | Secret | One-time setup |
|---|---|---|---|
| GitHub release | none | none | none |
| ghcr.io | none | none | After the first release: open the package and make it public (Package settings > Change visibility) |
| npm | `PUBLISH_NPM=true` | `NPM_TOKEN` | Create the npm organization for the scope. Create a granular access token with read and write access to it |
| crates.io | `PUBLISH_CRATES=true` | `CARGO_REGISTRY_TOKEN` | Create an API token with the `publish-new` and `publish-update` scopes |
| Maven Central | `PUBLISH_MAVEN=true` | `MAVEN_CENTRAL_USERNAME`, `MAVEN_CENTRAL_PASSWORD`, `MAVEN_GPG_PRIVATE_KEY`, `MAVEN_GPG_PASSPHRASE` | Verify the namespace, create a signing key and a user token: see [listings](listings/maven-central.md) |
| Homebrew | `HOMEBREW_TAP=acme/homebrew-tap` | `HOMEBREW_TAP_TOKEN` | Create the (public) tap repository. A fine-grained token with contents write access to it |
| Setup action | `SETUP_ACTION_REPO=acme/setup-loadline` | `SETUP_ACTION_TOKEN` | Create the (public) repository. A fine-grained token with contents write access to it. After the first release, list it: see [listings](listings/github-marketplace.md) |
| Docker Hub | `DOCKERHUB_IMAGE=acme/loadline` | `DOCKERHUB_USERNAME`, `DOCKERHUB_TOKEN` | Create the repository and an access token |
| Landing page | `PUBLISH_SITE=true` | none | Settings > Pages > Source: GitHub Actions |

```bash
gh secret set NPM_TOKEN --env release
```

**Drop the long-lived tokens after the first release.** npm and crates.io
both support trusted publishing: the registry accepts a publish from this
repository's Release workflow, proven by GitHub, with no stored secret. It can
only be set up for a package that exists, which is why the first release
needs a token.

- npm: for each of the five packages, Settings > Trusted publisher > GitHub
  Actions: this repository, workflow `release.yml`, environment `release`.
- crates.io: for both crates, Settings > Trusted Publishing: the same.

Then delete `NPM_TOKEN` and `CARGO_REGISTRY_TOKEN`. The workflow uses trusted
publishing whenever the secret is absent. Maven Central has no such thing:
its token and the signing key stay.

**Optional: a token for the release pull request.** A pull request opened by
a workflow does not start other workflows. The release pull request workflow
therefore starts CI on its branch explicitly, which satisfies the required
`CI` check. If you would rather have the pull request behave like any other
(and have the title check run on it too), add a secret `RELEASE_TOKEN` at
repository level: a fine-grained token, or a GitHub App token, with contents
and pull requests write access.

### 6. Release

The release pull request `chore(release): v0.1.0` is open by now. Merge it.

## When a release stops half way

Every publishing step first checks what is already published and skips it,
and every channel is assembled from the files attached to the GitHub release,
never rebuilt. So the remedy is always the same:

- **Re-run the failed jobs** of the Release workflow run, once the cause is
  fixed (a missing secret, a registry outage).
- Or **start the Release workflow by hand** (Actions > Release > Run
  workflow). It finds the version that is tagged but not completely
  published, and finishes it from the tagged commit.

A step that failed because of the repository's contents (not its
configuration) needs a fix on `main` and a new patch release; a published
version is never changed.

## Taking a release back

Published versions are immutable by design, here and on the registries.
What can be done:

| Channel | Withdraw |
|---|---|
| GitHub | Edit the release: mark as pre-release, and say why at the top of the notes. Do not delete the tag: installers pinned to it would break |
| ghcr.io | Point `latest` back: `docker buildx imagetools create -t ghcr.io/acme/loadline:latest ghcr.io/acme/loadline:<good version>` |
| npm | `npm deprecate @acme/node@<version> "reason"` (and for the platform packages). It warns on install and stops being suggested |
| crates.io | `cargo yank --version <version> loadline` and `loadline-core`. Existing lock files keep working; nothing new resolves to it |
| Maven Central | Nothing can be withdrawn or marked there. Say so in the release notes, and release the fix |
| Homebrew | Revert the commit in the tap |

Then release a fixed patch version the normal way.

A security problem in a release is handled under [SECURITY.md](../SECURITY.md).

## The workflows

| Workflow | Runs on | Does |
|---|---|---|
| `ci.yml` | pull requests, `main`, merge queue | Lint, tests on Linux x64, Linux arm64 and macOS, the Node SDK on Node 18, 20, 22 and 24, the JVM SDK on Java 17, 21 and 25 and with Spring Boot 3 and 4, the oldest supported Rust, a run under container limits, the two real overload demos, and a dry run of the release packaging. `CI` is the one check to require |
| `pr-title.yml` | pull requests | The title follows Conventional Commits |
| `release-pr.yml` | `main`, by hand | Opens or updates the release pull request |
| `release.yml` | `main`, by hand | Publishes a merged release; finishes an interrupted one |
| `security.yml` | weekly, changes to dependencies or workflows | Dependency advisories and licences (`cargo deny`), workflow audit (`zizmor`) |
| `codeql.yml` | pull requests, `main`, weekly | Code scanning of the Rust, JavaScript, Java and workflow code |
| `scorecard.yml` | weekly, `main` | OpenSSF Scorecard (public repositories only) |
| `pages.yml` | changes to `site/` | Publishes the landing page |

Dependabot proposes updates of Rust dependencies, of what the JVM SDK is
built and tested against, and of the pinned GitHub Actions weekly, grouped, a
week after each release at the earliest.

Every tool the workflows use is pinned in `mise.toml` and `mise.lock` and
loaded with `mise`, so CI and a laptop run the same versions. Actions are
pinned to commit hashes.

## The local loop

```bash
mise install        # every tool, once
mise run ci         # what a pull request has to pass
mise tasks          # everything else
```
