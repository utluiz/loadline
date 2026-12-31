# Privacy and data handling

What data loadline touches, where that data goes, and who is responsible for it. This page is information for operators. It is not legal advice.

## Summary

- loadline is self-hosted. It runs on your hosts, next to your service.
- The project and its maintainers run no service that loadline talks to, and receive no data from any installation.
- There is no telemetry, no analytics, no crash reporting, no update check and no licence check.
- Traffic that is proxied passes through the loadline process. Its headers and bodies are forwarded. They are not logged and not stored.

## What loadline processes

### Proxied HTTP traffic

This applies when loadline runs as a proxy (`--listen`). Requests and responses are streamed between the client and the service on `127.0.0.1`.

loadline reads these parts of a request to make its decision:

- the path, to recognise its own health path (`/__loadline/health`) and the paths given with `--health-path`
- the `User-Agent` header, to recognise load-balancer health checks
- the `x-loadline-priority` header, only with `--trust-priority-header`
- the `Connection` and `Upgrade` headers and the other hop-by-hop headers, to handle them as HTTP requires

It changes these headers:

- It adds the client's IP address to `x-forwarded-for` on the request it passes to the service, after any value that was already there.
- It sets `x-forwarded-proto: http` on that request when the header is absent.
- It removes hop-by-hop headers in both directions.
- With `--load-header`, it adds `endpoint-load-metrics` to responses.

So the client's IP address reaches your service in a header, as it does behind any reverse proxy. loadline keeps no record of it. Nothing else from a request or a response (URL, headers, body) is written to a log, a file, a metric or the status document.

### Measurements

loadline keeps the following in memory while it runs:

- per pool: counts of admitted, completed and shed work, work in flight, latency figures, the learned limit and the baseline latency
- for the node: CPU and memory readings, taken from `/proc` and the cgroup files on Linux and from system calls on macOS
- per worker process it started: process id, port, CPU, memory, restart count
- per connected SDK: process id, runtime name and version, event-loop delay and utilisation, heap use, time in garbage collection, memory, CPU
- gauges and pressure values that the service reports, with the names the service gave them
- the last 50 limiter decisions as text, for example `[http] limit 40 -> 22: latency 80ms over threshold 60ms`

All of it is gone when the process exits, except for what the next section lists.

### What the SDK sends to the agent

The Node.js SDK reports to the agent over a Unix domain socket on the same host, a few times a second: its process id, the Node.js version, the pools it declared, counts of work done and turned away, a sample of latencies in milliseconds, the runtime figures above, and the gauges and pressure values the service registered. It sends no request content: no URLs, no headers, no bodies.

The JVM SDK sends the same over the same kind of socket, with the Java version in place of the Node.js one and the JVM's own figures: heap in use after collection and its maximum, time in garbage collection, the number of live threads, CPU, and on Linux its resident memory, which it reads from `/proc/self/status`. It opens no network connection and writes no file.

Inside the service's process the SDKs look at the `User-Agent` header and the request path to recognise health checks, and at the response `Content-Type` to recognise event streams. These stay in the process.

### Names chosen by the service

Pool names, gauge names and pressure names come from the service. With the `sqs-consumer` integration a pool is named after its queue (`sqs:<queue name>`). The service name defaults to the name of the working directory. These names appear in the status document, in metrics and in log lines, so do not put personal data in them.

## What is written to disk

- **State file.** A small JSON file with a timestamp and the learned concurrency limit of each pool, so that a restart under load starts protected. By default it is `loadline-<name>.state.json` in the temp directory. `--state-file PATH` moves it and `--state-file off` turns it off. A file older than 15 minutes is ignored.
- **Metrics file.** Only with `--emit emf:PATH`: metric lines in CloudWatch Embedded Metric Format, appended to that file.
- **Socket.** The Unix socket file that SDKs connect to. It is removed on a clean exit.

Nothing else. Log lines go to standard error. Where they end up is decided by whatever collects the service's output.

## What leaves the host

Nothing, unless the operator configures it:

- The admin endpoint serves `/status`, `/metrics` and `/health` to whoever can reach it. It binds to `127.0.0.1:9191` by default. It exposes the measurements above: numbers, names and limiter decisions, no payloads.
- `--emit statsd://HOST:PORT` sends the same gauges as UDP datagrams to that address, tagged with the service name and pool names.
- `--emit emf` writes metric lines to standard output. They leave the host only if your log pipeline ships them.
- A client whose request is turned away receives a 503 response (the status is configurable) with `Retry-After: 1` and `x-loadline: shed`.

## Logs

loadline logs to standard error, each line prefixed with `loadline:`. The lines contain the start-up summary (including the service's command line and the listen addresses), limiter decisions, and worker starts and exits with process ids and exit statuses. They do not contain requests, client addresses, headers or bodies. `--quiet` limits the log to errors.

A secret passed on the service's command line would appear in the start-up line, as it does in the process list. Pass secrets through the environment or a file instead.

## Personal data and data protection law

- The maintainers do not collect personal data through the software and receive none from it.
- When loadline proxies traffic that contains personal data, that happens on the operator's infrastructure and under the operator's control. In GDPR terms the operator decides the purposes and means of that processing, as controller or as processor for its own customers. The loadline project is neither, because the data never reaches it. For the same reason the project does not collect, sell or share personal information in the sense of the CCPA, and is not a service provider to operators.
- There is nothing for the project to search, export or erase in response to a data subject request, and no retention period to state: loadline stores no personal data, and what it holds in memory ends with the process.
- The only personal data the maintainers handle is what people choose to share when they take part in the project: GitHub accounts, issues, pull requests, discussions and commit metadata, which are held by GitHub under its own terms, and messages sent to the conduct contact address.

Operators remain responsible for their own assessment, including whether the IP address that loadline forwards in `x-forwarded-for` and whatever their service logs are personal data in their jurisdiction.
