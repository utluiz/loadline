# crates.io

Two crates, published by the Release workflow:

| Crate | |
|---|---|
| `loadline` | The agent: `cargo install loadline` builds the `loadline` binary. Its page shows the project README |
| `loadline-core` | The control algorithm as a library with no dependencies: the limiter, the pressure signals and the simulator. For embedding in Rust services, and for anyone who wants to study or test the algorithm |

## What the crate page shows

From `Cargo.toml` (`[workspace.package]`, and each crate's own manifest):

- **Description**: the one-sentence description
- **Keywords** (crates.io allows five): `overload`, `load-shedding`,
  `backpressure`, `autoscaling`, `concurrency` for `loadline`; the last
  two are `concurrency` and `simulation` for `loadline-core`
- **Categories**: `network-programming`, `command-line-utilities`,
  `web-programming::http-server` for `loadline`; `algorithms`,
  `simulation` for `loadline-core`
- **Repository**, **licence** (Apache-2.0), **minimum Rust version**
- **Documentation**: docs.rs builds it from the crate; `loadline-core`'s
  module documentation is the description of the algorithm

`cargo binstall loadline` installs the prebuilt binary from the GitHub
release instead of compiling (`[package.metadata.binstall]` in
`crates/loadline/Cargo.toml`).

## One-time setup

1. Log in to crates.io with the GitHub account, or an account of the
   organization, that should own the crates.
2. Create an API token with the scopes `publish-new` and `publish-update`.
   Store it as `CARGO_REGISTRY_TOKEN` in the repository's `release`
   environment and set the variable `PUBLISH_CRATES=true`.
3. After the first release: add the other maintainers as owners
   (`cargo owner --add github:acme:maintainers loadline`, and the same for
   `loadline-core`), configure trusted publishing for both crates, and delete
   the token. See [releasing](../releasing.md).
