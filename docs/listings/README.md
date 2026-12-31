# Listings

What each place loadline is published to shows about it, and where that text
comes from. Most of it is taken from files in this repository by the release
workflow; what has to be typed into a web form is written out here so that it
is typed the same way everywhere.

| Where | Page | What is shown comes from |
|---|---|---|
| GitHub repository | [github.md](github.md) | `scripts/github-setup.sh`, `README.md`, a social preview you upload once |
| GitHub releases | [github.md](github.md#releases) | `CHANGELOG.md` through `scripts/release-notes.sh` |
| npm | [npm.md](npm.md) | `sdk/node/package.json`, `sdk/node/README.md` |
| crates.io and docs.rs | [crates-io.md](crates-io.md) | `Cargo.toml`, `README.md`, `crates/loadline-core/README.md` |
| Maven Central | [maven-central.md](maven-central.md) | `sdk/java/pom.xml` |
| ghcr.io, Docker Hub | [container.md](container.md) | labels in `Dockerfile`; a description you paste once on Docker Hub |
| Homebrew tap | [homebrew.md](homebrew.md) | `scripts/homebrew-formula.sh` |
| GitHub Marketplace | [github-marketplace.md](github-marketplace.md) | `packaging/setup-action/action.yml` and its `README.md`; a form you fill in once |

## The words

Use these, unchanged, wherever a form asks.

**Name**: loadline

**Tagline** (under 60 characters):

> Find the load your service can take, and hold it there.

**One sentence** (under 160 characters; the repository description and the
`description` of every package):

> Overload protection and an autoscaling signal for services: finds the load a node can carry, holds it there, and reports how full it is.

**Short description** (about 50 words):

> loadline sits in front of a service, measures how much concurrent work it
> can handle before it degrades, and holds it at that line: excess requests
> are turned away cheaply instead of dragging everything down. It
> reports one number, the load factor, for autoscaling. One small binary,
> nothing to configure.

**Long description**:

> Services fail in two ways: they sit idle on machines you pay for, or they
> take more traffic than they can handle, slow down, and fall over, taking
> their neighbours with them. Both come from the same gap: nobody knows how
> much a node can actually take, so it is guessed, as a CPU threshold in an
> autoscaler.
>
> loadline measures it. Every request or message tells loadline when it
> starts and ends. From latency, throughput, the container's CPU and memory,
> and what the runtime reports about itself (event loop delay, heap after
> garbage collection), it finds the concurrency at which the service is
> still healthy, and keeps it there. Work beyond that waits briefly and is
> then turned away cheaply, so the work that is accepted is served at normal
> speed. A slow dependency is recognised as such and does not make loadline
> strangle the service.
>
> The same measurement gives autoscaling a signal that means the same for
> every service: the load factor, demand over measured capacity. "Keep nodes
> 70% full" replaces a CPU threshold per service.
>
> It is one static binary of about 2.5 MB. Put it in front of any HTTP
> service (`loadline run --listen 8080 -- node server.js`), or load the SDK
> to pace queue consumers and see inside the runtime. It starts by letting
> everything through and acts only on evidence.

**Keywords**: overload protection, load shedding, backpressure, adaptive
concurrency limits, autoscaling, admission control, resilience, reliability,
SRE, proxy, sidecar, Node.js, Kubernetes, Rust

**Categories**: reliability and resilience; infrastructure; developer tools

**Audience**: backend and platform engineers, SREs

**Licence**: MIT

**Price**: free

**Links**

| | |
|---|---|
| Source | `https://github.com/utluiz/loadline` |
| Documentation | `https://github.com/utluiz/loadline/tree/main/docs` |
| Landing page | `https://utluiz.github.io/loadline/` |
| Issues and support | `https://github.com/utluiz/loadline/issues`, [SUPPORT.md](../../SUPPORT.md) |
| Security contact | [SECURITY.md](../../SECURITY.md) (GitHub private vulnerability reporting) |
| Privacy | [docs/compliance/privacy-and-data.md](../compliance/privacy-and-data.md): loadline collects nothing and sends nothing anywhere you did not configure |

## The pictures

All in [`docs/assets`](../assets). The terminal pictures are regenerated from
real runs by `mise run screenshots` (`mise run screenshots -- demo` for the
two that take four minutes), each with a `.txt` transcript next to it for
places that want text, and for alternative text.

| File | Shows | Use |
|---|---|---|
| `logo.svg` | The mark: a load line | Avatars, favicons |
| `social-preview.svg`, `social-preview.png` (1280 × 640) | Name, tagline and the idea in one picture | GitHub social preview, link previews, Docker Hub |
| `demo-latency.svg` | A real service under twice its capacity, without and with loadline | The first screenshot everywhere |
| `demo-memory.svg` | The same with requests that hold memory: crash loop without, served with | Second screenshot |
| `status.svg` | `loadline status` during an overload | Third screenshot |
| `simulate.svg` | `loadline simulate overload` | Documentation |

`mise run assets` renders the PNG versions (`social-preview.png`, `logo.png`
and one per screenshot) for the places that do not take SVG.

Alternative text to use with them:

- `demo-latency`: "Terminal output of two 55-second runs against the same
  service at twice its capacity. With loadline only watching, about half the
  requests fail. With loadline in charge, none fail: the excess is turned
  away and the rest are answered at normal latency."
- `demo-memory`: "Terminal output of two runs where each request holds
  memory. Without protection the workers run out of memory and restart for
  the whole overload. With loadline in charge two workers are lost in the
  first second, the limit drops below the cliff, and requests keep being
  answered."
- `status`: "Output of loadline status: load factor, the node's CPU and
  memory, one line per pool with its limit and latency, the worker processes,
  what each reports about itself, and the recent decisions with their
  reasons."

## Compliance answers

Marketplaces and procurement forms ask the same few questions. The answers,
with their evidence, are in [`docs/compliance`](../compliance):

| Question | Answer |
|---|---|
| Does it collect personal data, telemetry or analytics? | No. [privacy-and-data.md](../compliance/privacy-and-data.md) |
| Does it use encryption (export classification)? | It contains no cryptography. [export-and-cryptography.md](../compliance/export-and-cryptography.md) |
| Licence, and licences of what it includes? | MIT; dependencies are MIT, Apache-2.0 and Unicode-3.0, with their licence texts shipped in every release. [licensing.md](../compliance/licensing.md), `THIRD_PARTY_NOTICES.md` |
| How are releases built and can they be verified? | By CI only, with checksums, an SBOM and build provenance. [supply-chain.md](../compliance/supply-chain.md) |
| Accessibility and languages? | Command-line and text output, English. [accessibility-and-localization.md](../compliance/accessibility-and-localization.md) |
| How are vulnerabilities reported and handled? | [SECURITY.md](../../SECURITY.md) |
