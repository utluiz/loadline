<p align="center">
  <img src="docs/assets/logo.svg" width="88" height="88" alt="">
</p>

<h1 align="center">loadline</h1>

<p align="center">
  <strong>Find the load your service can take, and hold it there.</strong><br>
  Overload protection and an autoscaling signal, with nothing to configure.
</p>

<p align="center">
  <a href="https://github.com/utluiz/loadline/actions/workflows/ci.yml"><img src="https://github.com/utluiz/loadline/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/utluiz/loadline/releases/latest"><img src="https://img.shields.io/github/v/release/utluiz/loadline?sort=semver" alt="Latest release"></a>
  <a href="https://www.npmjs.com/package/@loadline/node"><img src="https://img.shields.io/npm/v/@loadline/node" alt="npm"></a>
  <a href="https://crates.io/crates/loadline"><img src="https://img.shields.io/crates/v/loadline" alt="crates.io"></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/utluiz/loadline"><img src="https://api.scorecard.dev/projects/github.com/utluiz/loadline/badge" alt="OpenSSF Scorecard"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT"></a>
</p>

---

A service that takes more traffic than it can handle does not slow down
gracefully. Latency climbs, callers time out and retry, memory fills with
requests nobody is waiting for any more, and the node falls over. Its traffic
moves to its neighbours, and they go the same way. The usual protection is an
autoscaler watching average CPU against a threshold somebody guessed.

loadline measures the thing itself. Every request or message tells it when it
starts and ends; from that, and from what the container and the runtime
report, it works out how much concurrent work the node can carry, and then:

- **holds the service at that line.** Excess work waits briefly and is then
  turned away cheaply, so the work that is accepted is served at normal
  speed;
- **reports how full the node is** as one number that means the same for
  every service, for the autoscaler to act on;
- **keeps learning**, because the line moves.

It is one static binary of about 2.5 MB.

```bash
loadline run --listen 8080 -- node server.js
```

## What it does to an overload

The same Node service, the same traffic, on the same machine: 150 requests a
second, then 800 (twice what it can serve) for 30 seconds, then 150 again.
Clients give up after a second. First with loadline only watching, then with
it in charge. Reproduce it with `mise run demo`.

<p align="center">
  <img src="docs/assets/demo-latency.svg" alt="Terminal output of two 55-second runs against the same service at twice its capacity. With loadline only watching, about half the requests fail. With loadline in charge, none fail: the excess is turned away and the rest are answered at normal latency." width="880">
</p>

| 27,750 requests | Answered in time | Turned away | Failed | Median latency in the overload |
|---|---:|---:|---:|---:|
| Watching only | 14,744 | 0 | **13,006** | 190 ms |
| loadline in charge | 15,235 | 12,515 | **0** | 77 ms |

Without it, clients wait up to a second to find out their request failed.
With it, the service does the same amount of useful work, nobody waits for a
failure, and the load factor reads 2.0: the autoscaler is told, in so many
words, that twice the capacity is being asked for.

When requests hold memory, the difference is between serving and
crash-looping (`mise run demo -- memory`, [transcript](docs/assets/demo-memory.txt)):

| 27,750 requests | Answered in time | Failed | Worker crashes |
|---|---:|---:|---:|
| Watching only | 3,507 | 24,243 | 19 |
| loadline in charge | 13,197 | 68 | 2 |

The two crashes are in the first second: that memory cliff is reached faster
than loadline's control loop turns. It learns the limit from them and holds
below it from then on. [What it cannot do](docs/limitations.md) is written
down.

## Start

**Wrap the command.** Works for any HTTP service, in any language.

```bash
loadline run --listen 8080 -- node server.js
```

loadline listens on 8080, starts the service (telling it its port in
`$PORT`), and passes requests on. For Node, Python and Ruby it starts one
worker per CPU and balances across them.

**Or load the SDK** into a Node service: for queue consumers, and to let
loadline see the event loop and the heap.

```bash
npm install @loadline/node
node --require @loadline/node/register server.js
```

**Or add the dependency** to a Spring Boot service, with no code: loadline
then sees the JVM's heap after collection, its garbage collection and its
threads. [JVM SDK](sdk/java/README.md).

```xml
<dependency>
  <groupId>io.github.utluiz</groupId>
  <artifactId>loadline</artifactId>
  <version>0.1.0</version>
</dependency>
```

**Or run it next to a service** you cannot touch.

```bash
loadline agent --listen 8080 --upstream 3000
```

Then look at what it sees:

```bash
loadline status
```

<p align="center">
  <img src="docs/assets/status.svg" alt="Output of loadline status: load factor, the node's CPU and memory, one line per pool with its limit and latency, the worker processes, what each reports about itself, and the recent decisions with their reasons." width="880">
</p>

To try it on something that matters, add `--observe-only`: everything is
measured, nothing is limited, and the status shows each decision loadline
would have made, with its reason.

## Install

| | |
|---|---|
| Shell | `curl -fsSL https://raw.githubusercontent.com/utluiz/loadline/main/install.sh \| sh` |
| Homebrew | `brew install utluiz/tap/loadline` |
| npm | `npm install @loadline/node` (the SDK and the binary; `npx loadline`) |
| Maven | `io.github.utluiz:loadline` (the JVM SDK; the binary comes from one of the other rows) |
| Container | `COPY --from=ghcr.io/utluiz/loadline:0.1 /loadline /usr/local/bin/loadline` |
| Cargo | `cargo install loadline --locked`, or `cargo binstall loadline` |
| GitHub Actions | `uses: utluiz/loadline/packaging/setup-action@v0.1.0` |
| By hand | An archive from [Releases](https://github.com/utluiz/loadline/releases), checked against `SHA256SUMS` |

Linux (x86_64 and arm64, any distribution) and macOS. Every release has
checksums, a software bill of materials and build provenance:
`gh attestation verify <archive> --repo utluiz/loadline`.

## How it decides

loadline starts with no limit. A service that never gets into trouble is
never touched. A limit appears when there is evidence that the node is past
its line: latency above what the profile tolerates, work piling up, the
container's CPU or memory at its target, a Node event loop running late, a
heap still full after garbage collection, or a worker that died.

Then it does what naive limiters do not: it judges every cut by what it
bought. If lowering concurrency left throughput where it was, the node really
was saturated and the cut stays. If throughput fell with the limit, the
bottleneck is somewhere else, a slow database, say, and loadline restores the
limit rather than strangle the service over something it cannot fix. That is
what keeps it from turning a slow dependency into an outage.

When the evidence is gone, the limit grows back within seconds.

The whole algorithm is a dependency-free library with a deterministic
simulator, so its behaviour is tested against overload scenarios in
milliseconds, and you can replay them:

```bash
loadline simulate            # lists the scenarios
```

```bash
loadline simulate retry-storm
```

[How it works](docs/how-it-works.md) has the full account.

## One number to scale on

The **load factor** is demand over measured capacity: 0.5 is half full, 1 is
full, 2 means twice as much work is arriving as the node can take. "Keep the
nodes 70% full" is then the same target for every service, with no CPU
threshold to find and maintain.

```yaml
# Kubernetes HorizontalPodAutoscaler
metrics:
  - type: Pods
    pods:
      metric: { name: loadline_load_factor }
      target: { type: AverageValue, averageValue: 700m }
```

It is exported for Prometheus, CloudWatch (with no agent and no credentials)
and StatsD. Ready-made manifests for Kubernetes (HPA, KEDA), ECS, systemd and
Docker are in [`deploy/`](deploy); [autoscaling](docs/autoscaling.md) explains
them.

## One choice worth making

```bash
loadline run --profile latency ...
```

| Profile | For | Latency may grow to |
|---|---|---|
| `latency` | APIs that someone is waiting on | 1.5 × normal |
| `balanced` (default) | anything | 2 × normal |
| `throughput` | queue consumers, batch work | 3 × normal |

Everything else is optional: [configuration](docs/configuration.md).

## Documentation

| | |
|---|---|
| [How it works](docs/how-it-works.md) | The model, the rules, and why |
| [Deployment](docs/deployment.md) | Containers, Kubernetes, ECS, systemd, sidecars |
| [Autoscaling](docs/autoscaling.md) | Scaling on the load factor |
| [Configuration](docs/configuration.md) | Every option |
| [Operations](docs/operations.md) | Reading the status, "why did it do that", logs, signals |
| [Node SDK](sdk/node/README.md) | HTTP servers, consumers, pools, custom signals |
| [JVM SDK](sdk/java/README.md) | Spring Boot with no code, servlet filter, thread pools, consumers, the JVM's own signals |
| [SDK protocol](docs/protocol.md) | For writing an SDK in another language |
| [Sample consumers](examples/consumers/README.md) | Two endless consumers to run and watch: one bound by its event loop, one by CPU |
| [Limitations](docs/limitations.md) | What it does not do |
| [Releasing](docs/releasing.md) | How releases are made, and the one-time setup |
| [Compliance](docs/compliance/README.md) | Privacy, licensing, supply chain, export |

## Status

loadline is new. The control algorithm is tested against simulated and real
overloads on every change, and the numbers above are from real runs; it has
not yet run for years in anyone's production. Start with `--observe-only`,
read what it says, and tell us what you find.

SDKs exist for Node.js and the JVM. Services in other languages are protected
through the proxy, which needs no SDK; the [protocol](docs/protocol.md) for
writing one is small, and Go is next.

## Contributing

```bash
mise install     # every tool, pinned
mise run ci      # what a pull request has to pass
```

[CONTRIBUTING.md](CONTRIBUTING.md) has the rest. Security reports go through
[SECURITY.md](SECURITY.md), not public issues.

## Licence

[MIT](LICENSE). Third-party components, with their licence texts, are in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
