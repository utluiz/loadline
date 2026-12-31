# Sample consumers

Two consumers that never run out of work, for watching loadline decide how
much of it one process takes on at a time.

Both are written the same way: a producer that always has another event, and
more workers than the process could ever keep busy. Neither sample decides
how many of them work. A worker asks loadline for a slot before it takes an
event; loadline finds the number the process can carry, and moves it when the
work changes.

| | An event is | What changes during a run |
|---|---|---|
| [`async-io.ts`](async-io.ts) | one HTTP request, and 40 kB of JSON to receive and parse | the service called answers in 20 ms, then 60 ms, then 20 ms again |
| [`cpu-bound.ts`](cpu-bound.ts) | 1 ms of computing on the thread that runs all the JavaScript | an event costs 1 ms, then 0.5 ms, then 1 ms again |

Left alone, both do the same thing to themselves: every worker is busy, the
event loop has no idle time left and runs late, and an event takes two to
four times as long as it needs to. Held by loadline, the same process keeps
a tenth of its event loop free, its timers fire on time, and every event
takes what the work takes.

## Run one

```bash
mise run sample -- async
```

```bash
mise run sample -- cpu
```

Without mise it is `cargo build --release`, then
`node examples/consumers/run.ts async`. Node 22.18 or later runs the
TypeScript as it is: there is nothing to install or compile.

The runner starts a loadline agent and the sample, and prints once a second
what loadline measures and what it decides, until Ctrl-C. The three phases
repeat for as long as it runs. This is the CPU-bound sample: 96 workers start
at once, four cuts in four seconds bring them to the 22 the thread carries,
twice as many are allowed while the work is half as heavy, and the limit
comes back down when it is not.

```
CPU for every event: 1 ms each, then 0.5 ms, then 1 ms again.
A phase lasts 20 s, and the service may use 1 CPU. Ctrl-C to stop.

 time  phase              limit active events/s latency loop busy loop delay  cpu memory heap  gc load  pressure
       ↳ limit unlimited -> 89: event_loop_delay pressure 1.08
 0:01  1 ms CPU/event        88     88      549  92.1ms       95%     92.3ms  96%  82MiB   0%  0%  0.2  1.01 cpu
 0:02  1 ms CPU/event        88     88      946  89.0ms       98%     80.9ms  99%  83MiB   0%  0%  0.3  1.04 cpu
       ↳ limit 89 -> 62: event_loop_delay pressure 1.16
 0:03  1 ms CPU/event        62     88      976  91.5ms       99%     86.7ms  95%  83MiB   0%  0%  0.5  1.04 main_thread
       ↳ limit 62 -> 43: main_thread pressure 1.11
 0:04  1 ms CPU/event        43     62      977  69.6ms      100%     63.4ms  97%  83MiB   0%  0%  0.6  1.05 main_thread
       ↳ limit 43 -> 22: main_thread pressure 1.11
 0:05  1 ms CPU/event        21     43      981  46.3ms      100%     38.9ms  98%  84MiB   0%  0%  0.7  1.05 main_thread
 0:06  1 ms CPU/event        21     21      877  27.5ms       89%     13.3ms  88%  86MiB   0%  0%  0.8  0.94 main_thread
 0:07  1 ms CPU/event        21     21      818  25.6ms       85%      4.3ms  84%  87MiB   0%  0%  0.8  0.89 main_thread
 0:08  1 ms CPU/event        22     22      813  25.4ms       85%      4.9ms  84%  87MiB   0%  0%  0.8  0.90 main_thread
 0:09  1 ms CPU/event        22     22      868  25.2ms       88%      2.3ms  87%  87MiB   0%  0%  0.9  0.93 main_thread
   …
 0:20  1 ms CPU/event        22     22      871  25.2ms       89%      1.2ms  87%  86MiB   0%  0%  1.0  0.94 main_thread
 0:21  0.5 ms CPU/event      26     24      874  24.9ms       63%      1.0ms  61%  86MiB   0%  0%  1.0  0.67 main_thread
 0:22  0.5 ms CPU/event      35     32     1056  24.9ms       62%      1.5ms  60%  89MiB   0%  0%  1.0  0.65 main_thread
 0:23  0.5 ms CPU/event      45     43     1377  26.2ms       73%      2.7ms  72%  89MiB   0%  0%  1.0  0.76 main_thread
 0:24  0.5 ms CPU/event      46     46     1657  26.5ms       84%      3.8ms  83%  89MiB   0%  0%  1.0  0.88 main_thread
 0:25  0.5 ms CPU/event      46     46     1749  25.7ms       89%      3.0ms  88%  89MiB   0%  0%  1.0  0.93 main_thread
 0:26  0.5 ms CPU/event      46     46     1745  25.6ms       90%      3.2ms  89%  89MiB   0%  0%  1.0  0.95 main_thread
   …
 0:40  0.5 ms CPU/event      48     48     1701  27.0ms       88%      5.7ms  87%  96MiB   0%  0%  1.0  0.93 main_thread
       ↳ limit 48 -> 46: main_thread pressure 1.05
 0:41  1 ms CPU/event        45     48     1413  42.4ms       96%     24.5ms  93%  96MiB   0%  0%  1.0  0.99 main_thread
 0:42  1 ms CPU/event        45     45      982  46.0ms       99%     28.8ms  94%  96MiB   0%  0%  1.0  1.04 main_thread
       ↳ limit 46 -> 32: main_thread pressure 1.10
 0:43  1 ms CPU/event        32     45      979  45.4ms       99%     30.0ms  98%  96MiB   0%  0%  1.0  1.04 main_thread
 0:44  1 ms CPU/event        32     32      986  34.4ms      100%     15.9ms  97%  93MiB   0%  0%  1.0  1.05 main_thread
       ↳ limit 32 -> 16: main_thread pressure 1.11
 0:45  1 ms CPU/event        16     16      867  27.4ms       77%      6.4ms  75%  93MiB   0%  0%  1.0  0.86 main_thread
 0:46  1 ms CPU/event        16     16      623  25.6ms       67%      3.1ms  66%  93MiB   0%  0%  1.0  0.72 main_thread
 0:47  1 ms CPU/event        19     18      630  25.5ms       68%      2.0ms  68%  93MiB   0%  0%  1.0  0.69 main_thread
 0:48  1 ms CPU/event        23     23      753  25.3ms       83%      1.0ms  82%  93MiB   0%  0%  1.0  0.83 main_thread
```

| Column | |
|---|---|
| `limit` | Workers loadline allows at once. `open` until it has had a reason for a limit |
| `active` | Workers holding a slot |
| `events/s`, `latency` | Events finished a second, and how long one takes from slot to done |
| `loop busy` | Share of the time the event loop is doing work, garbage collection not counted. 90% is the line |
| `loop delay` | How late the event loop runs (99th percentile) |
| `cpu` | CPUs the process uses, all of its threads counted, against the one CPU it is allowed. 90% is the line |
| `memory`, `heap`, `gc` | Resident memory, the heap in use as a share of its limit, and the share of the time spent collecting |
| `load` | The load factor: demand over capacity, the number to scale on. The producer never runs dry, so it stays above 1 |
| `pressure` | The resource signal closest to its line, and which one. 1.00 is on the line |

Lines starting with `↳` are loadline's decisions, with their reasons.

| Option | |
|---|---|
| `--phase-seconds N` | Length of a phase. 20 by default |
| `--observe-only` | loadline measures and limits nothing, and says what it would have done |
| `--cpus N` | The CPUs the agent is told the service may use. 1 by default |
| `--check` | The one-minute check below, instead of running until Ctrl-C |
| `--seconds N` | Length of the check's main run. 60 by default, in three phases |
| `--attempts N` | How often the check is run before giving up on a machine that is busy. 3 by default |

The samples read `WORKERS` (256 for `async`, 96 for `cpu`) from the
environment, and `cpu` reads `TAKE_MS`, the time it takes to fetch an event
(24).

## The one-minute check

```bash
mise run test:samples
```

or one of them, with `node examples/consumers/run.ts cpu --check`. It runs
the sample for 8 seconds with loadline only watching, then for a minute with
loadline in charge, and judges each of the three phases on its last 40%,
after the limit has found its place. It exits with 1 unless all of this
holds:

1. Left alone, the sample takes more than its event loop can carry. Otherwise
   the rest proves nothing.
2. Events are handled in every phase, and none fails.
3. The event loop stays below saturation.
4. The process stays within its one CPU, with room to spare.
5. The event loop runs on time: no more than 30 ms late.
6. An event takes no longer than it has to: at most 60% of what it takes
   when the sample is left alone.
7. What the process may use is put to use: the busier of event loop and CPU
   is at 75% or more, not held far below the line.
8. Nothing is wasted: a second of CPU handles as many events as when left
   alone.
9. More workers are allowed in the second phase, when each of them needs
   less of the process.
10. Fewer again in the third.

```
Where it settled:
                               workers  events/s  latency  loop busy  loop delay  cpu  memory
watching only, 1 ms CPU/event      all       965   99.4ms       100%       115ms  99%   85MiB
phase 1, 1 ms CPU/event             22       871   25.2ms        89%       1.2ms  88%   85MiB
phase 2, 0.5 ms CPU/event           47      1655   27.2ms        87%       5.0ms  86%   95MiB
phase 3, 1 ms CPU/event             22       871   25.2ms        89%       1.3ms  88%   91MiB

ok    left alone, the sample takes more than its event loop can carry: the loop is never idle (100%), runs 115ms late, CPU at 99%
ok    events are handled in every phase, none fails: 871, 1655, 871 events/s, 0 errors
ok    the event loop is kept below saturation (90% is the line): loop busy 89%, 87%, 89%
ok    the process stays within its one CPU, with room to spare (90% is the line): cpu 88%, 86%, 88%
ok    the event loop runs on time: loop delay 1.2ms, 5.0ms, 1.3ms, against 115ms left alone
ok    an event takes no longer than it has to: 25.2ms and 25.2ms per event, against 99.4ms left alone
ok    what the process may use is put to use, not held far below the line: busier of event loop and CPU 89%, 87%, 89%
ok    nothing is wasted: a second of CPU handles as many events as when left alone: 992 events per second of CPU, against 975 left alone
ok    more workers while an event needs half the CPU: 22 -> 47 workers
ok    fewer workers again once it needs all of it: 47 -> 22 workers

loadline held the sample where it should be.
```

CI runs both on every change (the `samples` job) and puts the two tables in
the job summary.

The check measures a real process on a real machine, and a machine that is
busy with something else spoils it. That is detected: an event loop cannot be
busy for longer than its process is on a CPU, so if it reads 98% busy on 60%
of a CPU, the process was waiting for one. A run that fails that way is set
aside and run again, up to three times in all (`--attempts N`).

| Exit code | |
|---|---|
| 0 | loadline held the sample where it should be |
| 1 | It did not |
| 75 | Checks failed on every attempt, and the machine was too busy each time to say why |

## How a consumer is written

```ts
import loadline from '@loadline/node';

const pool = loadline.pool('events', { profile: 'latency' });

async function worker(): Promise<void> {
  while (!stopping) {
    await pool.run(async () => handle(await producer.take()));
  }
}

for (let i = 0; i < WORKERS; i++) void worker();
```

`pool.run` waits for a slot, runs the function, and gives the slot back. The
event is taken inside the slot: an event that was taken and then waits for a
slot is already load on the process. `latency` is the profile that backs off
earliest, at 90% of what the process may use. The SDK reports what it reads
from the runtime four times a second, and the limit arrives the same way.

## What to know

- **The agent is told the service has one CPU** (`--cpus 1`). A Node process
  has one thread for its JavaScript, so that is what it can use, whatever
  the machine has. In a container with a CPU limit loadline reads the limit
  itself.
- **In the HTTP sample the CPU is reached before the event loop is full.**
  V8 compiles and collects on other threads, and they count: the process is
  at 90% of a CPU while its event loop is busy about 70% of the time.
  loadline holds to whichever line comes first. Allow it two CPUs
  (`--cpus 2`) and the event loop is the line: about 100 workers instead of
  75, on a CPU and a tenth.
- **Holding back is not free.** The line is at 90%, so the last tenth is
  given up: the CPU-bound sample handles 871 events a second held and 965
  left alone. The HTTP sample handles 3,500 against 5,100, because left
  alone it takes a CPU and a quarter and here it is allowed one. What a
  second of CPU gets done is the same either way; what changes is that an
  event takes 20 ms and not 50.
- **The service the HTTP sample calls runs in a process of its own**
  ([`upstream.ts`](upstream.ts)). Inside the same process it would share the
  event loop it is there to load, and a full event loop cannot accept
  connections fast enough: they are refused, the requests fail, and the
  retries make it worse.
- **A slower service costs two seconds.** When the service called goes from
  20 ms to 60 ms, latency triples, and loadline at first takes that for
  congestion and halves the limit. Throughput falls by as much, which tells
  it the cut bought nothing: it takes the new latency as normal, restores the
  limit and grows to the 180 to 200 workers the process now carries.
