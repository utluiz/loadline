# Licensing

## The project's licence

loadline is licensed under the MIT licence. The text, with the copyright notice "Copyright (c) 2026 The loadline authors", is in [LICENSE](../../LICENSE).

The same licence covers everything the project publishes:

- the source code in this repository
- the `loadline` binary in the release archives and in the container image
- the Node.js SDK, npm package `@loadline/node`
- the npm platform packages, which contain the same binary as the release archives, under the same licence
- the JVM SDK, Maven artifact `io.github.utluiz:loadline`

The Cargo manifests, the Node.js SDK's `package.json` and the JVM SDK's `pom.xml` declare `MIT` as their SPDX licence, and every published package carries the `LICENSE` file: the release archives, the container image (under `/licenses`), each npm package, each crate and the JVM SDK's jar (under `META-INF`).

Contributions are accepted under the same terms. There is no contributor licence agreement. See [CONTRIBUTING.md](../../CONTRIBUTING.md).

## Third-party licences

The agent depends on a small set of Rust crates (tokio, hyper, serde, clap, libc and what they depend on). The Node.js SDK has no runtime dependencies. Neither has the JVM SDK: the servlet API and Spring Boot are used when the service brings them, are not part of the jar and are not pulled in by it, and its build fails if a dependency is added that would be. What it is compiled and tested against is under Apache-2.0, EPL-2.0 or MIT, and none of it is distributed. The one published file with third-party content is the SDK's Javadoc jar: the JDK's `javadoc` tool, which generates it, adds its own stylesheet and scripts (GPL-2.0 with the Classpath exception) and jQuery and jQuery UI (MIT) for the search box, and puts their licence texts in the jar's `legal` directory.

Every crate in the dependency tree is available under MIT or Apache-2.0. Most offer both, and loadline uses those under MIT. One crate, sync_wrapper, is offered under Apache-2.0 only. One crate that is used only at build time, unicode-ident, additionally carries Unicode-3.0 for the Unicode data it embeds. No dependency is under a copyleft licence, and none places a condition on the licence of the program that uses it, so all of them can be part of an MIT-licensed binary.

What those licences do ask is that their text and copyright notices travel with every copy. This is tracked in two places:

- **`deny.toml`, enforced in CI.** [deny.toml](../../deny.toml) holds the list of licences a dependency may have: `MIT`, `Apache-2.0` and `Unicode-3.0`. `cargo deny check` runs on every pull request (`mise run deny`), and a dependency whose licence is not on the list fails the build. Extending the list is a maintainer decision. The same file restricts dependencies to crates.io.
- **`THIRD_PARTY_NOTICES.md`, shipped with every release.** [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) lists each third-party crate with its version, its declared licence and its repository, and separates the crates linked into the binary from those used only at build time. It ends with the licence texts and copyright notices of everything the binary contains: each linked crate's own licence file, the Rust standard library's, and musl libc's, which the Linux binaries link statically. It is generated from `Cargo.lock` by `mise run notices`, CI fails when it is out of date, and it is shipped in the release archives, in the npm platform packages and in the container image (under `/licenses`).

Two limits of that file, stated plainly:

- The crates used only at build time (procedural macros and build dependencies) are listed without their texts, because no part of them is distributed.
- The Rust standard library is itself built from other components. The file reproduces the standard library's own licence and names where the Rust project publishes the notices of those components (`COPYRIGHT-library.html` in every toolchain). It does not reproduce that document, which is larger than the binary.

## Other material in the repository

- **Code of conduct.** [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) is adapted from the Contributor Covenant 2.1, which is published under CC BY 4.0, and carries the attribution that licence asks for.
- **Pictures.** The logo, the social preview and the terminal pictures in `docs/assets` are original. The terminal pictures are drawn from the output of this project's own commands. No font file and no third-party image is embedded in them or in the landing page.
- **Examples and deployment files.** Written for this project. The container images they start from (such as `node:24-slim` in `deploy/docker`) are pulled by whoever builds them and are not redistributed by the project.

## SBOM

Each release has a software bill of materials in CycloneDX JSON format attached to the GitHub release. It lists the components of the release in machine-readable form.

## What the licence does not cover

The MIT licence grants no right to use the project's name or marks, and it contains no patent grant. The software comes with no warranty, and the licence excludes liability.

## What this page is not

It describes what the project ships and how that is checked. It is not legal advice.
