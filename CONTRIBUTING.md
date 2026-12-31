# Contributing to loadline

Bug reports, fixes, tests, documentation and new ideas are all welcome. This page covers how to set up, what the development loop looks like, and what a pull request needs before it can be merged.

- Questions and ideas: [GitHub Discussions](https://github.com/utluiz/loadline/discussions).
- Bugs and feature requests: [issues](https://github.com/utluiz/loadline/issues).
- Vulnerabilities: never in public. See [SECURITY.md](SECURITY.md).
- Everyone taking part is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

For anything larger than a small fix, open an issue or a discussion first, so that the approach is agreed before the work is done.

## Setup

Tools are pinned with [mise](https://mise.jdx.dev). It installs the Rust toolchain, Node.js and the linters at the versions in `mise.toml`, and runs the project's tasks. Nothing else needs to be installed by hand.

```sh
git clone https://github.com/utluiz/loadline
cd loadline
mise install        # once, and again when mise.toml changes
```

mise asks you to trust the repository's `mise.toml` the first time. Development works on Linux and macOS. Windows is not supported.

## Development loop

| Command | What it does |
| --- | --- |
| `mise run build` | Builds the release binary, `target/release/loadline` |
| `mise run test` | Runs every test. `test:core`, `test:agent` and `test:sdk` run one part each |
| `mise run lint` | Runs every linter |
| `mise run fmt` | Formats the Rust code |
| `mise run demo` | Overloads a sample service with and without loadline and compares the two |
| `mise run ci` | Runs everything CI runs on a pull request |
| `mise run notices` | Regenerates `THIRD_PARTY_NOTICES.md`. Run it after changing a dependency |

`mise tasks` lists the rest. To run a single Rust test, name it: `mise exec -- cargo test -p loadline-core <test name>`.

## Repository layout

| Path | Contents |
| --- | --- |
| `crates/loadline-core` | The control algorithm: the concurrency limiter (`limiter.rs`), pressure signals (`pressure.rs`), worker sizing (`workers.rs`), statistics (`stats.rs`) and the simulator (`sim.rs`). No I/O and no dependencies |
| `crates/loadline` | The agent and its command line, the `loadline` binary: reverse proxy (`proxy.rs`), worker supervisor (`supervisor.rs`), SDK socket (`ipc.rs`), admission pools (`pool.rs`), control loop (`state.rs`), status and metrics (`admin.rs`), CPU and memory readings (`sysmon.rs`) |
| `sdk/node` | The Node.js SDK, `@loadline/node`. No runtime dependencies. Tests are in `sdk/node/test` |
| `sdk/java` | The JVM SDK, `io.github.utluiz:loadline`, built with Maven. No runtime dependencies; the servlet API and Spring Boot are compiled against and not required. Tests are in `sdk/java/src/test` |
| `examples` | A sample service, a load generator and the comparison behind `mise run demo` |
| `scripts` | Scripts behind the mise tasks |
| `docs` | Documentation, including the compliance pack in `docs/compliance` |
| `.github` | Workflows, issue forms and the pull request template |

## Tests

A change in behaviour comes with a test that fails without it.

- **Rust.** Unit tests sit at the bottom of the file they test, in `#[cfg(test)] mod tests`. Tests of the agent that need the runtime use `#[tokio::test]`, and `Config::for_tests()` gives them a configuration to start from. Tests are named after the behaviour they pin down, for example `turns_requests_away_beyond_the_limit`.
- **Node SDK.** Tests use the built-in `node:test` runner and live in `sdk/node/test/*.test.js`. Shared helpers are in `helpers.js`. `e2e.test.js` runs against the real binary, which is why `mise run test:sdk` builds it first.
- **JVM SDK.** Tests use JUnit and live in `sdk/java/src/test/java/loadline`. `FakeAgent.java` plays the agent on a Unix socket, `FilterTest` and `SpringApplicationTest` run an embedded Tomcat and a real Spring Boot application, and `EndToEndTest` runs against the real binary, which is why `mise run test:java` builds it first. A single class: `mise exec -- mvn -f sdk/java/pom.xml test -Dtest=PoolTest`.
- Tests use loopback addresses and temp directories only, never the outside network.

### Changes to the control algorithm

A change to how the limiter or the pressure signals behave (anything in `crates/loadline-core`) needs evidence, because a limiter that looks right in one situation can oscillate or collapse in another. Every such change comes with at least one of:

- A simulator scenario in `crates/loadline-core/src/sim.rs`. Scenarios are listed in `scenarios()`. Each has a name, a traffic pattern and a model of the service, and the tests in the same file run it with and without the limiter and assert on goodput, latency, shed share and the limit. `loadline simulate <scenario>` replays one on the terminal.
- A limiter test in `crates/loadline-core/src/limiter.rs` that feeds the limiter the windows that show the problem and asserts on its decisions.

The simulator takes time as an input, so a scenario produces the same result on every run. Say in the pull request which scenario or test shows the improvement, and check that the existing ones still pass with `mise run test:core`.

## Commit messages

Commits follow [Conventional Commits](https://www.conventionalcommits.org/). The changelog is generated from them, so the subject line is what users will read.

```text
feat(proxy): add --health-path for services with a custom health check
fix(limiter): do not cut the limit on a single slow window
docs: explain load_factor for CloudWatch target tracking
perf(sdk): sample latencies instead of recording every one
test(sim): add a slow-dependency scenario
feat(sdk)!: require Node.js 20
```

The types are `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`, `ci`, `chore` and `revert`. The scope is optional. A breaking change has `!` after the type or scope, or a `BREAKING CHANGE:` footer that says what users have to do. The pull request title follows the same format.

## Licence of contributions

loadline is licensed under [MIT](LICENSE). There is no contributor licence agreement and no DCO sign-off. By submitting a contribution you agree that it is licensed under the same MIT terms, which is also what GitHub's terms of service provide for contributions to a repository that has a licence.

Only submit work you have the right to submit. Do not paste code from projects under other licences. A new dependency has to pass `mise run deny`, which allows only the licences listed in `deny.toml`.

## Pull request checklist

- The title is a Conventional Commit.
- The description says what changes and why.
- `mise run ci` passes, or at least the parts that cover the change.
- New behaviour has a test. Control-algorithm changes have a simulator scenario or a limiter test.
- Documentation and `--help` text are updated when flags, metrics or behaviour change.
- `mise run notices` was run if dependencies changed, and the result is part of the pull request.
- No secrets, real hostnames or personal data in code, tests, fixtures or logs.

A maintainer reviews every pull request. See [GOVERNANCE.md](GOVERNANCE.md) for who that is and how decisions are made.

## Releases

Releases are cut by CI, never from a laptop. A workflow keeps a release pull request open that holds the next version (worked out from the commit messages), the changelog and the third-party notices; a maintainer merges it, and everything after that is automatic. Contributors do not bump versions or edit the changelog. [docs/releasing.md](docs/releasing.md) has the details.
