# loadline-core

The control algorithms behind [loadline](https://github.com/your_github_org/loadline),
as a library with no I/O and no dependencies:

- `Limiter`: an adaptive concurrency limiter. It starts with no limit, learns
  what latency looks like when the node is healthy, cuts when latency or
  resource pressure says the node is past what it can carry, and checks every
  cut against what happened to throughput before keeping it.
- `pressure`: turns CPU, memory, stall, event-loop and heap readings into one
  number, where 1.0 means "at the target".
- `sim`: a discrete-event simulator of a service under load, used to test the
  limiter against overload, retry storms, slow dependencies, memory cliffs
  and cold starts.
- `workers`: how many worker processes a node should run.

Most people want the `loadline` binary, not this crate. Use this crate to
embed the limiter in your own Rust service, or to experiment with the
algorithm:

```sh
cargo run --release --example sim
```

Licensed under Apache-2.0.
