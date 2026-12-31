#!/usr/bin/env bash
# Runs loadline inside a container with CPU and memory limits and checks that
# it sees them: the code that reads cgroups, /proc and pressure stall
# information only runs on Linux, and only does something under a limit.
#
#   scripts/container-smoke.sh          # needs Docker and a Linux binary in dist/
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

case "$(uname -m)" in
  x86_64 | amd64) target=x86_64-unknown-linux-musl ;;
  arm64 | aarch64) target=aarch64-unknown-linux-musl ;;
  *) echo "no Linux binary for $(uname -m)" >&2 && exit 1 ;;
esac
binary="dist/bin/$target/loadline"
[ -x "$binary" ] || scripts/dist.sh "$target" >/dev/null

name="loadline-smoke-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT

docker run -d --name "$name" --cpus 1 --memory 256m \
  -v "$PWD/$binary:/usr/local/bin/loadline:ro" \
  -v "$PWD/examples:/app/examples:ro" \
  -v "$PWD/sdk/node:/app/node_modules/@loadline/node:ro" \
  -w /app -e CPU_MS=2 -e WAIT_MS=5 \
  node:24-slim \
  loadline run --listen 8080 --workers 2 --admin 127.0.0.1:9191 --state-file off -- node examples/server.js >/dev/null

inside() { docker exec "$name" node -e "$1"; }

# Wait for both workers, then send some traffic through the proxy. (The
# script is JavaScript: nothing in it is for the shell to expand.)
# shellcheck disable=SC2016
inside '
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  (async () => {
    for (let i = 0; ; i++) {
      try {
        const doc = await (await fetch("http://127.0.0.1:9191/status")).json();
        if (doc.workers.filter((w) => w.state === "ready").length === 2) break;
      } catch {}
      if (i > 150) throw new Error("loadline did not come up");
      await wait(100);
    }
    for (let i = 0; i < 400; i++) {
      const res = await fetch("http://127.0.0.1:8080/");
      if (res.status !== 200) throw new Error(`request ${i}: HTTP ${res.status}`);
      await res.text();
    }
    await wait(1500);
  })().catch((e) => { console.error(e.message); process.exit(1); });
'

status="$(inside 'fetch("http://127.0.0.1:9191/status").then((r) => r.text()).then(console.log)')"
echo "$status" | jq '{node, clients: [.clients[] | {runtime, heap, event_loop_delay_ms}], pool: .pools[0] | {name, completed_total, latency_ms}}'

check() {
  if echo "$status" | jq -e "$1" >/dev/null; then
    echo "ok    $2"
  else
    echo "FAIL  $2  ($1)"
    failed=1
  fi
}
failed=0
check '.node.cpu_scope == "cgroup"' "CPU usage is read from the container's cgroup"
check '.node.memory_scope == "cgroup"' "memory usage is read from the container's cgroup"
check '.node.cpus == 1' "the CPU limit of 1 is seen"
check '.node.memory_limit_bytes == 268435456' "the memory limit of 256 MiB is seen"
check '.node.cpu != null and .node.memory != null and .node.memory > 0' "CPU and memory are being measured"
check '.pools[0].completed_total >= 400' "requests went through the proxy"
check '[.workers[] | select(.rss_bytes > 0)] | length == 2' "each worker process is measured"
check '(.clients | length) == 2 and all(.clients[]; .heap != null)' "the SDK was injected into both workers and reports"
check '.events | map(.event) | any(test("limit")) | not' "nothing was throttled at this load"

metrics="$(inside 'fetch("http://127.0.0.1:9191/metrics").then((r) => r.text()).then(console.log)')"
if echo "$metrics" | grep -q '^loadline_load_factor '; then
  echo "ok    /metrics has the autoscaling signal"
else
  echo "FAIL  /metrics has the autoscaling signal"
  failed=1
fi

# A clean shutdown: workers stopped, exit status 0.
docker stop -t 15 "$name" >/dev/null
code="$(docker inspect -f '{{.State.ExitCode}}' "$name")"
if [ "$code" = 0 ]; then
  echo "ok    clean exit on SIGTERM"
else
  echo "FAIL  exit status $code on SIGTERM"
  docker logs "$name" 2>&1 | tail -20
  failed=1
fi

exit "$failed"
