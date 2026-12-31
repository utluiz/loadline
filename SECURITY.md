# Security policy

## Supported versions

loadline is pre-1.0. Security fixes go into the latest release only. There are no maintenance branches and no backports.

| Version | Security fixes |
| --- | --- |
| Latest release | Yes |
| Anything older | No, upgrade to the latest release |

## Reporting a vulnerability

Report it privately through GitHub: <https://github.com/utluiz/loadline/security/advisories/new>

Do not open a public issue, discussion or pull request for a suspected vulnerability. There is no security mailbox. The advisory form is the private channel.

Please include:

- The loadline version (`loadline --version`) and, if the SDK is involved, the `@loadline/node` and Node.js versions.
- How loadline runs: `loadline run`, `loadline agent`, or started by the SDK. The flags and `LOADLINE_*` variables in use.
- Operating system, architecture, and whether it runs in a container.
- What an attacker gains, and what the attacker needs to begin with (network access to the proxy port, a local account, control of the service, and so on).
- Steps to reproduce, or a proof of concept.
- Whether the problem is already public, and any deadline you are working to.

## What to expect

These are targets, not guarantees.

- An acknowledgement within 3 working days.
- An assessment within 10 working days: whether we treat it as a vulnerability, how severe we think it is, and what happens next.
- Updates in the advisory thread until the report is closed.

## Disclosure

Disclosure is coordinated. We ask you to keep the report private until a fixed release is out, and we aim to get there well inside 90 days. 90 days after the report you are free to publish, whether or not a fix exists. If both sides agree, the date can move earlier.

A fix is published as a new release together with a GitHub security advisory. The advisory credits the reporter unless the reporter asks not to be named.

## Scope

In scope:

- The agent: the `loadline` binary, built from `crates/loadline` and `crates/loadline-core`.
- The Node.js SDK (`sdk/node`, npm package `@loadline/node`).
- The JVM SDK (`sdk/java`, Maven artifact `io.github.utluiz:loadline`).
- Release artifacts: the archives and checksums on GitHub releases, the container image, the npm packages, the Maven artifact.
- The build and release workflows under `.github/workflows`.

Not vulnerabilities:

- Behaviour described under "Security model" below, such as an admin endpoint that someone chose to expose.
- A host that falls over because it was sent more traffic than any software on it could refuse. A request that crashes or hangs the agent is a different matter and is in scope.
- Problems in the service that loadline runs or proxies.
- The demo code under `examples/`.

## Security model

What loadline assumes about its surroundings, and what it does not do.

**Admin endpoint.** `--admin` (default `127.0.0.1:9191`) serves `/status`, `/metrics` and `/health` over plain HTTP without authentication. It is read-only: nothing it serves changes what the agent does. It shows operational detail (service name, process ids, ports, limits, recent limiter decisions). It binds to loopback by default and is meant to stay there. Do not expose it to a network you do not trust. If a metrics scraper has to reach it from another host, restrict who can connect at the network level. `--admin off` turns it off.

**SDK socket.** SDKs reach the agent over a Unix domain socket (`--socket`). There is no authentication on it. Access control is the file permissions of the socket and of the directory it is in. loadline creates the socket readable and writable by its own user only (mode 600); `--socket-mode 660` opens it to the group when the service runs as a different user. A process that can connect can declare pools and report measurements, and so influence the limits. A process that can create the socket path first can pose as the agent to the SDKs. By default the socket is in the temp directory (`loadline agent` uses `/tmp/loadline.sock`). On a host with local users you do not trust, point `--socket` at a directory that only the service's user can write.

**State file.** The learned limits are kept across restarts in a small JSON file, by default in the temp directory. Someone who can write that file can set the limit the next start begins with. The same advice applies: use `--state-file` with a path in a private directory, or `--state-file off`. The container image keeps both the socket and the state file in `/run/loadline`.

**Proxy.** The proxy speaks plain HTTP/1.1. It does not terminate TLS and has no TLS client. It forwards only to the service on `127.0.0.1`. A bare port (`--listen 8080`) binds every interface; pass `HOST:PORT` to bind one. The proxy appends the peer's address to `x-forwarded-for` and keeps whatever the client put there, so the service should trust only the entries added by proxies it knows.

**Priority header.** The proxy ignores the `x-loadline-priority` request header unless `--trust-priority-header` is set. With the flag, any caller can mark its requests `critical`. Use it only where every caller is trusted, or where the header is set or removed by something in front.

**Health-check detection.** By default the proxy and HTTP SDKs prioritize requests whose `User-Agent` starts with `ELB-HealthChecker`, `kube-probe` or `GoogleHC`. Configure explicit health paths at the enforcing layer to replace this heuristic. List every path that needs automatic priority. A `User-Agent` can be spoofed. What a spoofer gains is small: critical work may exceed the limit by a tenth (at least one slot). It does not bypass the limit.

**Worker processes.** `loadline run` executes the command it is given, with loadline's own privileges and environment. For Node.js commands it adds `--require <path to @loadline/node/register.js>` to `NODE_OPTIONS` when the SDK is installed in a `node_modules` directory at or above the working directory. `--no-inject` turns that off.

**Network.** The agent accepts connections on the proxy address, the admin address and the Unix socket. It connects to the service on `127.0.0.1` and, with `--emit statsd://HOST:PORT`, sends UDP datagrams to that address. It makes no other outbound connection: no telemetry, no update check, no licence check.

**What loadline is not.** It is not a web application firewall, not an authentication or authorisation layer, and not a DDoS mitigation service. It does not inspect or filter request content. It limits how much work reaches a service that is otherwise healthy. Keep the load balancer, TLS termination and access controls you would have without it.

## Verifying a release

Every GitHub release carries a SHA-256 checksums file. Download it next to the archive and check:

```sh
sha256sum --check --ignore-missing SHA256SUMS        # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS    # macOS
```

Release binaries and the container image have build provenance attestations, which show that the artifact was built by this repository's release workflow. Verify one with the GitHub CLI:

```sh
gh attestation verify <file> --repo utluiz/loadline
gh attestation verify oci://ghcr.io/utluiz/loadline:<version> --repo utluiz/loadline
```

The npm packages are published with provenance when the repository is public. `npm audit signatures` checks it for the packages installed in a project.

The JVM SDK on Maven Central is signed with the project's OpenPGP key; the `.asc` file next to each file is its signature.

More detail is in [docs/compliance/supply-chain.md](docs/compliance/supply-chain.md).
