# Licensing

## The project's licence

loadline is licensed under the Apache License, Version 2.0. The text is in [LICENSE](../../LICENSE) and the copyright notice, "Copyright 2026 The loadline authors", is in [NOTICE](../../NOTICE).

The same licence covers everything the project publishes:

- the source code in this repository
- the `loadline` binary in the release archives and in the container image
- the Node.js SDK, npm package `@loadline/node`
- the npm platform packages, which contain the same binary as the release archives, under the same licence

The Cargo manifests and the SDK's `package.json` declare `Apache-2.0` as their SPDX licence.

Contributions are accepted under the same terms, through section 5 of the licence. There is no contributor licence agreement. See [CONTRIBUTING.md](../../CONTRIBUTING.md).

## Third-party licences

The agent depends on a small set of Rust crates (tokio, hyper, serde, clap, libc and what they depend on). The Node.js SDK has no runtime dependencies.

Every crate in the dependency tree is available under MIT or Apache-2.0. One crate that is used only at build time, unicode-ident, additionally carries Unicode-3.0 for the Unicode data it embeds. No dependency is under a copyleft licence.

This is tracked in two places:

- **`deny.toml`, enforced in CI.** [deny.toml](../../deny.toml) holds the list of licences a dependency may have: `MIT`, `Apache-2.0` and `Unicode-3.0`. `cargo deny check` runs on every pull request (`mise run deny`), and a dependency whose licence is not on the list fails the build. Extending the list is a maintainer decision. The same file restricts dependencies to crates.io.
- **`THIRD_PARTY_NOTICES.md`, shipped with every release.** [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) lists each third-party crate with its version, its declared licence and its repository. It separates the crates linked into the binary from those used only at build time, and names the Rust standard library and musl libc, which the binary also contains. It is generated from `Cargo.lock` by `mise run notices` and is shipped in the release archives, in the npm platform packages and in the container image (under `/licenses`).

The notices file identifies each component and its licence. It does not reproduce the full licence text of each crate. Those texts are in each crate's repository, linked from the file, and in the crate's source on crates.io.

## SBOM

Each release has a software bill of materials in CycloneDX JSON format attached to the GitHub release. It lists the components of the release in machine-readable form.

## What the licence does not cover

The Apache License grants no right to use the project's name or marks, beyond describing where the software comes from (section 6). It comes with no warranty (section 7) and limits liability (section 8).
