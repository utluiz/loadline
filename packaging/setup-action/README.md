# Setup loadline

Installs [loadline](https://github.com/your_github_org/loadline) on a GitHub
Actions runner and puts it on the `PATH`.

loadline finds out how much concurrent work a service can handle, holds it at
that line, and turns the excess away before it does damage. In CI it is
useful for load tests that should exercise the service the way production
runs it, and for replaying overload scenarios with `loadline simulate`.

```yaml
steps:
  - uses: actions/checkout@v5
  - uses: your_github_org/loadline/packaging/setup-action@v0.1.0
  - run: loadline run --listen 8080 -- node server.js &
  - run: npx autocannon -c 200 -d 20 http://127.0.0.1:8080/
  - run: loadline status
```

## Inputs

| Input | Default | |
|---|---|---|
| `version` | `latest` | The release to install, such as `0.1.0` |
| `repository` | `your_github_org/loadline` | Where to download the release from. For forks and mirrors |

## Outputs

| Output | |
|---|---|
| `version` | The version that was installed |

## What it does

It downloads the release archive for the runner's operating system and CPU
(Linux and macOS, x86_64 and arm64), checks it against the release's
`SHA256SUMS`, verifies its build provenance attestation with `gh attestation
verify` (the archive was built by that repository's release workflow), and
adds the binary to the `PATH`. Nothing else is installed and nothing is
compiled.

It needs no permissions beyond reading public releases, and uses the job's
`github.token` only for that.

## License

Apache-2.0.
