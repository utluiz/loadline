# GitHub

## The repository page

Set by `scripts/github-setup.sh --apply`:

- **Description**: the one-sentence description from `Cargo.toml`.
- **Website**: the landing page, `https://<owner>.github.io/loadline/`.
- **Topics**: `overload-protection` `load-shedding` `backpressure`
  `concurrency-limits` `autoscaling` `resilience` `reliability` `sre` `rust`
  `nodejs` `kubernetes` `proxy`

By hand, once (there is no API for it):

- **Social preview**: Settings > General > Social preview > upload
  `docs/assets/social-preview.png` (1280 × 640; render it with
  `mise run assets`).
- **About > Releases, Packages**: leave both ticked, so the latest release
  and the container image show in the sidebar.

Community health files that GitHub picks up by itself: `README.md`,
`LICENSE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`,
`SUPPORT.md`, `.github/CODEOWNERS`, the issue forms and the pull request
template. The community profile (Insights > Community standards) should show
every item ticked.

## Releases

The Release workflow writes each release. Title: `loadline <version>`. Body:
that version's section of `CHANGELOG.md`, then a table of how to install it,
then how to verify what was downloaded (`scripts/release-notes.sh`). Attached:

| Asset | |
|---|---|
| `loadline-<version>-x86_64-unknown-linux-musl.tar.gz` | Linux x86_64, static |
| `loadline-<version>-aarch64-unknown-linux-musl.tar.gz` | Linux arm64, static |
| `loadline-<version>-aarch64-apple-darwin.tar.gz` | macOS, Apple silicon |
| `loadline-<version>-x86_64-apple-darwin.tar.gz` | macOS, Intel |
| `SHA256SUMS` | Checksums of the four archives |
| `loadline-<version>.cdx.json` | Software bill of materials, CycloneDX |

Each archive holds the binary, `LICENSE`, `NOTICE`, `THIRD_PARTY_NOTICES.md`
and `README.md`, and has a build provenance attestation.

## Discussions

Enabled by the setup script. Suggested categories: Q&A (for "is loadline
right for…" and "why did it…"), Ideas, Show and tell. `SUPPORT.md` sends
questions there and bugs to issues.
