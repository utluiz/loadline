'use strict';

// What only the process itself can know: how late its event loop runs, how
// busy the loop is, how full the V8 heap is and how much time goes to garbage
// collection. (Delay and heap are acted on; the other two are reported.) A Node process can be in trouble long before the node's CPU or
// memory show it: one core at 100% on an 8-core machine reads as 12%.

const { constants, monitorEventLoopDelay, performance, PerformanceObserver } = require('node:perf_hooks');
const v8 = require('node:v8');

/** Sampling interval of the delay histogram, ms. Its readings include it. */
const RESOLUTION_MS = 10;
/**
 * The size V8 lets the old generation grow to, which is where a Node process
 * dies of "heap out of memory". `heap_size_limit` is that plus the space
 * reserved for the young generation (192 MB on current versions), so with
 * `--max-old-space-size=512` it reads 704 MB, and a reading of 85% of it is
 * past the point where the process is gone. The flag, when given, is exact.
 */
function oldSpaceLimit(heapSizeLimit, argv = process.execArgv, options = process.env.NODE_OPTIONS || '') {
  let megabytes = null;
  // Command-line flags win over NODE_OPTIONS, and the last one given wins.
  const words = [...options.split(/\s+/).filter(Boolean), ...argv];
  for (let i = 0; i < words.length; i++) {
    const match = /^--max[-_]old[-_]space[-_]size(?:=(\d+))?$/.exec(words[i]);
    if (!match) continue;
    const value = Number(match[1] !== undefined ? match[1] : words[i + 1]);
    if (Number.isFinite(value) && value > 0) megabytes = value;
  }
  return megabytes === null ? heapSizeLimit : Math.min(heapSizeLimit, megabytes * 1024 * 1024);
}

function createRuntimeProbe() {
  const histogram = monitorEventLoopDelay({ resolution: RESOLUTION_MS });
  histogram.enable();
  const heapLimit = oldSpaceLimit(v8.getHeapStatistics().heap_size_limit);
  let utilization = performance.eventLoopUtilization();
  let cpu = process.cpuUsage();
  let last = performance.now();
  let gcMs = 0;
  // Heap in use rises until a collection and then drops, so most readings
  // are mostly garbage. What is left right after a full collection is what
  // the process really holds on to, and the highest such reading is how
  // close it came to its limit.
  let live = null;
  let peak = 0;

  // V8 records the heap as it is right after each collection (Node 18.15+).
  let profiler = null;
  if (typeof v8.GCProfiler === 'function') {
    try {
      profiler = new v8.GCProfiler();
      profiler.start();
    } catch {
      profiler = null;
    }
  }
  const collections = () => {
    if (!profiler) return;
    let records;
    try {
      records = (profiler.stop() || {}).statistics || [];
      profiler.start();
    } catch {
      profiler = null;
      return;
    }
    for (const record of records) {
      gcMs += record.cost / 1000;
      if (record.gcType !== 'MarkSweepCompact') continue;
      live = record.afterGC.heapStatistics.usedHeapSize;
      peak = Math.max(peak, live);
    }
  };

  // Older versions only say that a collection happened, some time after it
  // did. The lowest reading taken then is the nearest thing to what is live;
  // it errs on the low side.
  let observer = null;
  if (!profiler) {
    try {
      observer = new PerformanceObserver((list) => {
        let full = false;
        for (const entry of list.getEntries()) {
          gcMs += entry.duration;
          const kind = entry.detail ? entry.detail.kind : entry.kind;
          if (kind === constants.NODE_PERFORMANCE_GC_MAJOR) full = true;
        }
        if (full) {
          const used = v8.getHeapStatistics().used_heap_size;
          live = live === null ? used : Math.min(live, used);
        }
      });
      observer.observe({ entryTypes: ['gc'] });
    } catch {
      observer = null;
    }
  }

  return {
    /** Readings since the previous call. `expectedMs` is the report interval. */
    sample(expectedMs) {
      const now = performance.now();
      const elapsed = Math.max(1, now - last);
      last = now;

      const current = performance.eventLoopUtilization();
      const elu = performance.eventLoopUtilization(current, utilization).utilization;
      utilization = current;

      // A loop blocked for the whole interval records nothing in the
      // histogram, but this very call then runs late by that much.
      const late = expectedMs ? Math.max(0, elapsed - expectedMs) : 0;
      const p99 = histogram.count > 0 ? histogram.percentile(99) / 1e6 - RESOLUTION_MS : 0;
      histogram.reset();

      collections();
      const heap = v8.getHeapStatistics();
      // Without a full collection since the last report, what is in use now
      // is an upper bound on what is live, and the last collection the best
      // estimate of it.
      if (live !== null) live = Math.min(live, heap.used_heap_size);
      const heapUsed = peak > 0 ? peak : live !== null ? live : heap.used_heap_size;
      peak = 0;

      const gc = Math.min(1, gcMs / elapsed);
      gcMs = 0;

      // Cores in use by this process: lets the agent tell this service's
      // share of a busy machine from everybody else's.
      const used = process.cpuUsage(cpu);
      cpu = process.cpuUsage();
      const cores = (used.user + used.system) / 1000 / elapsed;

      return {
        eld_p99_ms: Math.round(Math.max(0, p99, late) * 100) / 100,
        elu: Math.round(elu * 1000) / 1000,
        heap_used: heapUsed,
        heap_limit: heapLimit,
        rss: process.memoryUsage.rss(),
        cpu: Math.round(cores * 1000) / 1000,
        gc: Math.round(gc * 1000) / 1000,
      };
    },
    stop() {
      histogram.disable();
      if (observer) observer.disconnect();
      if (profiler) {
        try {
          profiler.stop();
        } catch {
          // Already stopped.
        }
        profiler = null;
      }
    },
  };
}

module.exports = { createRuntimeProbe, oldSpaceLimit };
