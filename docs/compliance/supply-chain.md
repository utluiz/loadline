# Supply chain

How loadline releases are built, what goes into them, and how to check that an artifact is what it claims to be.

## How a release is built

- **Built by CI only.** The release workflow in `.github/workflows` builds every artifact on GitHub Actions, from the commit on the default branch that the release is tagged at. No release artifact is built or uploaded from a maintainer's machine.
- **Pinned actions.** The workflows pin the GitHub Actions they use to a commit, so that a release does not pick up a changed action by itself.
- **Pinned tools.** The Rust toolchain, Node.js, Java, Maven and the build and lint tools are pinned in `mise.toml`, and `mise.lock` records the exact versions and checksums (for Java and Maven the exact versions only: mise has no checksums for them). CI and developers install them from the same files.
- **Locked dependencies.** `Cargo.lock` is committed, and every build passes `--locked`, so a build fails instead of resolving a dependency version that was not reviewed. The JVM SDK's `pom.xml` names an exact version of every build plugin and of everything it is compiled and tested against; none of those ends up in the jar.
- **Static Linux binaries.** The Linux binaries are static musl builds and need nothing from the host's C library.

## What is published

- **GitHub release.** One archive per platform with the binary, `LICENSE` and `THIRD_PARTY_NOTICES.md`. A SHA-256 checksums file. An SBOM in CycloneDX JSON format.
- **Container image.** Built from `scratch`: the same static binary and the licence files under `/licenses`. There is no shell, no package manager and no C library in it.
- **npm packages.** The SDK, `@loadline/node`, and one platform package per operating system and CPU that contains the same binary. When the repository is public, the release workflow publishes them with provenance (npm does not accept provenance from a private repository). None of the packages has an install script: there is no `preinstall`, `install` or `postinstall`, and installing them runs no code.
- **Maven artifact.** The JVM SDK, `io.github.utluiz:loadline`: one jar with no dependencies, its sources and its Javadoc. It does not contain the binary. Each file is signed with the project's OpenPGP key, as Maven Central requires. It has no build provenance attestation.

## Provenance

The release workflow creates GitHub artifact attestations (build provenance) for the binaries and for the container image. An attestation is a signed statement that ties an artifact's digest to the repository, the workflow and the commit that built it.

## Verifying a release

Checksums:

```sh
sha256sum --check --ignore-missing SHA256SUMS        # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS    # macOS
```

Build provenance, with the GitHub CLI:

```sh
gh attestation verify <file> --repo utluiz/loadline
gh attestation verify oci://ghcr.io/utluiz/loadline:<version> --repo utluiz/loadline
```

npm provenance, for the packages installed in a project:

```sh
npm audit signatures
```

The signature of the Maven artifact, with the project's public key from a key server:

```sh
gpg --verify loadline-<version>.jar.asc loadline-<version>.jar
```

A checksum shows that a download is intact. An attestation shows where it was built. Check the attestation when the origin matters. The signature of the Maven artifact shows that it was published by whoever holds the project's key, which is the release workflow.

## Dependencies

- **Few of them.** The agent depends directly on tokio, hyper, hyper-util, http-body-util, bytes, serde, serde_json, clap and libc. The control-algorithm crate has no dependencies, and the Node.js SDK has no runtime dependencies. Everything that ends up in the binary is listed in [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md).
- **One source.** `deny.toml` allows crates from crates.io only. Other registries and git dependencies fail CI.
- **Advisories.** `cargo deny check` compares `Cargo.lock` with the RustSec advisory database on every pull request and on a weekly schedule, so that an advisory published against unchanged dependencies is noticed as well. Yanked crate versions fail the check too.
- **Updates.** Dependabot opens pull requests for Cargo dependencies and GitHub Actions, a week after a version is published. The Node.js SDK has no dependencies to update.
- **Licences.** See [Licensing](licensing.md).

## Reporting a problem

A suspected compromise of a release, a workflow or a dependency is a security report. See [SECURITY.md](../../SECURITY.md).

## What this does not give you

The project has no third-party audit and no certification of its build process, and makes no claim to a particular SLSA level. The statements above describe what the workflows do, and each can be checked against the repository and the published artifacts.
