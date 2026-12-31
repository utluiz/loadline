'use strict';

// An open-loop load generator: requests are sent on schedule whether or not
// earlier ones have been answered, as real clients do. (A closed-loop tool
// that waits for each response slows down with the server and hides overload.)
//
//   node loadgen.js http://127.0.0.1:8080/ 10:150,20:800,10:150
//
// The schedule is `seconds:requests-per-second` phases. A request counts as
// answered only if it succeeds within the client's timeout.

const http = require('node:http');

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  return sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))];
}

function parsePhases(text) {
  return text.split(',').map((part) => {
    const [seconds, rate] = part.split(':').map(Number);
    return { seconds, rate };
  });
}

/**
 * Runs the schedule against `url`. Calls `onInterval(row)` every
 * `intervalSeconds` and resolves with the totals.
 */
function run({ url, phases, timeoutMs = 1000, intervalSeconds = 5, onInterval = () => {} }) {
  const target = new URL(url);
  const agent = new http.Agent({ keepAlive: true, maxSockets: Infinity });
  const totals = { sent: 0, ok: 0, shed: 0, failed: 0, latencies: [] };
  let window = { sent: 0, ok: 0, shed: 0, failed: 0, latencies: [] };
  const duration = phases.reduce((sum, p) => sum + p.seconds, 0);
  const rateAt = (t) => {
    let end = 0;
    for (const phase of phases) {
      end += phase.seconds;
      if (t < end) return phase.rate;
    }
    return 0;
  };

  function send() {
    const start = performance.now();
    let settled = false;
    const settle = (kind, ms) => {
      if (settled) return;
      settled = true;
      for (const bucket of [window, totals]) {
        bucket[kind]++;
        if (kind === 'ok') bucket.latencies.push(ms);
      }
    };
    window.sent++;
    totals.sent++;
    const req = http.request(
      { host: target.hostname, port: target.port, path: target.pathname + target.search, agent },
      (res) => {
        res.resume();
        res.on('end', () => {
          const ms = performance.now() - start;
          if (res.statusCode === 200 && ms <= timeoutMs) settle('ok', ms);
          else if (res.headers['x-loadline'] === 'shed') settle('shed');
          else settle('failed');
        });
        res.on('error', () => settle('failed'));
      },
    );
    // The client gives up. The server may still be working on the request.
    req.setTimeout(timeoutMs, () => req.destroy());
    req.on('error', () => settle('failed'));
    req.end();
  }

  return new Promise((resolve) => {
    const started = performance.now();
    let due = 0;
    let reported = 0;
    const tick = () => {
      const elapsed = (performance.now() - started) / 1000;
      // Send what the schedule says is due by now.
      const step = 0.001;
      while (due < Math.min(elapsed, duration)) {
        due += step;
        tick.carry = (tick.carry || 0) + rateAt(due) * step;
        while (tick.carry >= 1) {
          tick.carry -= 1;
          send();
        }
      }
      if (elapsed >= (reported + 1) * intervalSeconds || elapsed >= duration + timeoutMs / 1000 + 0.2) {
        const sorted = window.latencies.sort((a, b) => a - b);
        const from = reported * intervalSeconds;
        reported++;
        onInterval({
          t: Math.min(reported * intervalSeconds, duration),
          offered: rateAt(from + 0.001),
          sent: window.sent,
          ok: window.ok,
          shed: window.shed,
          failed: window.failed,
          p50: percentile(sorted, 50),
          p99: percentile(sorted, 99),
          seconds: intervalSeconds,
        });
        window = { sent: 0, ok: 0, shed: 0, failed: 0, latencies: [] };
      }
      if (elapsed >= duration + timeoutMs / 1000 + 0.2) {
        agent.destroy();
        const sorted = totals.latencies.sort((a, b) => a - b);
        resolve({
          sent: totals.sent,
          ok: totals.ok,
          shed: totals.shed,
          failed: totals.failed,
          p50: percentile(sorted, 50),
          p99: percentile(sorted, 99),
        });
        return;
      }
      setTimeout(tick, 1);
    };
    tick();
  });
}

function header() {
  return '    t  offered   ok/s  shed/s  failed/s  p50 ms  p99 ms';
}

function format(row) {
  const per = (n) => String(Math.round(n / row.seconds)).padStart(7);
  return `${String(row.t).padStart(4)}s ${String(row.offered).padStart(8)}${per(row.ok)}${per(row.shed).padStart(8)}${per(row.failed).padStart(10)}${row.p50.toFixed(0).padStart(8)}${row.p99.toFixed(0).padStart(8)}`;
}

module.exports = { run, parsePhases, header, format };

if (require.main === module) {
  const [url, schedule = '10:150,20:800,10:150'] = process.argv.slice(2);
  if (!url) {
    console.error('usage: node loadgen.js URL [seconds:rps,seconds:rps,...]');
    process.exit(2);
  }
  console.log(header());
  run({ url, phases: parsePhases(schedule), onInterval: (row) => console.log(format(row)) }).then((totals) => {
    console.log(
      `\nanswered in time: ${totals.ok} of ${totals.sent}  (turned away: ${totals.shed}, failed or timed out: ${totals.failed})  p50 ${totals.p50.toFixed(0)} ms, p99 ${totals.p99.toFixed(0)} ms`,
    );
  });
}
