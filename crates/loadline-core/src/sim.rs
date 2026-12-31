//! A small simulator of a service under load, used to test the limiter and to
//! show what it does (`loadline simulate`).
//!
//! The model is deliberately simple but has the properties that matter:
//!
//! * Each request waits on a dependency (pure delay) and then needs CPU work.
//! * CPU work is shared among all requests that want it (processor sharing),
//!   so throughput stops growing once every server is busy and latency rises in
//!   proportion to what is in flight. Beyond that point efficiency degrades
//!   further (`thrash`), as it does with real context switching and GC.
//! * Clients give up after a timeout and may retry, while the server keeps
//!   working on the abandoned request. That is the mechanism behind
//!   metastable failures: wasted work keeps the service overloaded after the
//!   original spike is gone.
//! * Optionally every in-flight request holds memory, and the process is killed
//!   when it runs out.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::limiter::{Action, Limiter, LimiterConfig, Phase, Profile, WindowSample};
use crate::pressure::{evaluate, Rising, Signals, Targets};
use crate::stats::{percentile_sorted, trimmed_mean, Rng};

/// The service at a point in time.
#[derive(Clone, Copy, Debug)]
pub struct Service {
    /// Requests that can use a CPU at once.
    pub servers: f64,
    /// Mean CPU work per request, ms.
    pub cpu_ms: f64,
    /// Mean time waiting on a dependency per request, ms.
    pub dep_ms: f64,
}

#[derive(Clone, Debug)]
pub struct SimConfig {
    pub seed: u64,
    pub duration_s: f64,
    /// Control window.
    pub window_s: f64,
    /// Integration step, ms.
    pub dt_ms: f64,
    /// Coefficient of variation of CPU work.
    pub cpu_cv: f64,
    /// Efficiency lost per unit of oversubscription.
    pub thrash: f64,
    /// Share of the memory limit used with nothing in flight.
    pub mem_base: f64,
    /// Share of the memory limit held by each in-flight request. Zero disables
    /// the memory model.
    pub mem_per_request: f64,
    /// Memory is not handed back when work finishes, as with most runtimes:
    /// it stays at its highest point until the process restarts.
    pub mem_sticky: bool,
    /// Downtime after the process is killed for running out of memory.
    pub restart_s: f64,
    pub client_timeout_ms: f64,
    /// Times a client retries a failed or timed-out request.
    pub retries: u32,
    pub retry_backoff_ms: f64,
    /// `None` runs the service unprotected.
    pub limiter: Option<LimiterConfig>,
    pub targets: Targets,
}

impl SimConfig {
    pub fn new(duration_s: f64, profile: Profile) -> Self {
        Self {
            seed: 7,
            duration_s,
            window_s: 0.25,
            dt_ms: 1.0,
            cpu_cv: 0.5,
            thrash: 0.02,
            mem_base: 0.0,
            mem_per_request: 0.0,
            mem_sticky: false,
            restart_s: 5.0,
            client_timeout_ms: 2_000.0,
            retries: 0,
            retry_backoff_ms: 200.0,
            limiter: Some(LimiterConfig::for_profile(profile)),
            targets: Targets::for_profile(profile),
        }
    }

    pub fn unprotected(mut self) -> Self {
        self.limiter = None;
        self
    }
}

pub struct Scenario {
    pub name: &'static str,
    pub about: &'static str,
    pub cfg: SimConfig,
    /// Arrivals per second at time `t`.
    pub rate: fn(f64) -> f64,
    pub service: fn(f64) -> Service,
}

/// One control window of the run.
#[derive(Clone, Debug)]
pub struct Tick {
    pub t: f64,
    pub offered: u32,
    pub shed: u32,
    pub completed: u32,
    /// Completions the client was still waiting for.
    pub good: u32,
    pub latency_ms: f64,
    pub p99_ms: f64,
    pub inflight: u32,
    pub limit: Option<u32>,
    pub phase: Option<Phase>,
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub ticks: Vec<Tick>,
    /// Limit changes and other notable decisions: `(time, description)`.
    pub events: Vec<(f64, String)>,
    pub crashes: u32,
}

/// Aggregate over a time range of an `Outcome`.
#[derive(Clone, Debug, Default)]
pub struct Slice {
    pub seconds: f64,
    pub offered: u64,
    pub shed: u64,
    pub completed: u64,
    pub good: u64,
    /// Completion-weighted mean of window latencies.
    pub latency_ms: f64,
    /// Worst window p99.
    pub worst_p99_ms: f64,
    pub min_limit: Option<u32>,
    pub max_limit: Option<u32>,
    pub max_inflight: u32,
}

impl Slice {
    pub fn goodput(&self) -> f64 {
        self.good as f64 / self.seconds.max(1e-9)
    }

    pub fn shed_share(&self) -> f64 {
        self.shed as f64 / (self.offered.max(1)) as f64
    }
}

impl Outcome {
    pub fn between(&self, from: f64, to: f64) -> Slice {
        let mut s = Slice::default();
        let mut weighted = 0.0;
        for t in self.ticks.iter().filter(|t| t.t > from && t.t <= to) {
            s.offered += t.offered as u64;
            s.shed += t.shed as u64;
            s.completed += t.completed as u64;
            s.good += t.good as u64;
            weighted += t.latency_ms * t.completed as f64;
            s.worst_p99_ms = s.worst_p99_ms.max(t.p99_ms);
            s.max_inflight = s.max_inflight.max(t.inflight);
            if let Some(l) = t.limit {
                s.min_limit = Some(s.min_limit.map_or(l, |m| m.min(l)));
                s.max_limit = Some(s.max_limit.map_or(l, |m| m.max(l)));
            }
        }
        s.seconds = to - from;
        s.latency_ms = weighted / (s.completed.max(1)) as f64;
        s
    }

    pub fn total(&self) -> Slice {
        let end = self.ticks.last().map_or(0.0, |t| t.t);
        self.between(0.0, end)
    }
}

struct Job {
    start: f64,
    work_s: f64,
    attempt: u32,
    abandoned: bool,
}

/// Ordering key for non-negative times.
fn key(t: f64) -> u64 {
    t.max(0.0).to_bits()
}

pub fn run(s: &Scenario) -> Outcome {
    let cfg = &s.cfg;
    let mut mem_high: f64 = 0.0;
    let mut rising = Rising::new();
    let dt = cfg.dt_ms / 1000.0;
    let steps = (cfg.duration_s / dt).round() as u64;
    let per_window = ((cfg.window_s / dt).round() as u64).max(1);

    let mut rng = Rng::new(cfg.seed);
    let mut limiter = cfg.limiter.clone().map(Limiter::new);
    let mut out = Outcome::default();

    let mut jobs: HashMap<u64, Job> = HashMap::new();
    let mut next_id = 0u64;
    let mut waiting: BinaryHeap<Reverse<(u64, u64)>> = BinaryHeap::new();
    let mut running: BinaryHeap<Reverse<(u64, u64)>> = BinaryHeap::new();
    let mut deadlines: BinaryHeap<Reverse<(u64, u64)>> = BinaryHeap::new();
    let mut retries: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::new();
    let mut virtual_work = 0.0f64;
    let mut down_until = -1.0f64;

    let (mut offered, mut shed, mut completed, mut good) = (0u32, 0u32, 0u32, 0u32);
    let mut max_inflight = 0u32;
    let mut area = 0.0f64;
    let mut busy = 0.0f64;
    let mut latencies: Vec<f64> = Vec::new();

    for step in 0..steps {
        let t = step as f64 * dt;
        let svc = (s.service)(t);
        let limit = limiter.as_ref().and_then(|l| l.limit());

        // Arrivals: new requests plus retries that are due.
        let mut arrivals: Vec<u32> = vec![0; rng.poisson((s.rate)(t) * dt) as usize];
        while let Some(&Reverse((at, attempt))) = retries.peek() {
            if at > key(t) {
                break;
            }
            retries.pop();
            arrivals.push(attempt);
        }
        let mut failed: Vec<u32> = Vec::new();
        for attempt in arrivals {
            if attempt == 0 {
                offered += 1;
            }
            if t < down_until {
                failed.push(attempt);
                continue;
            }
            if limit.is_some_and(|l| jobs.len() as u32 >= l) {
                shed += 1;
                failed.push(attempt);
                continue;
            }
            let id = next_id;
            next_id += 1;
            let work_s = rng.lognormal(svc.cpu_ms, cfg.cpu_cv) / 1000.0;
            jobs.insert(id, Job { start: t, work_s, attempt, abandoned: false });
            if svc.dep_ms > 0.0 {
                waiting.push(Reverse((key(t + rng.exp(svc.dep_ms) / 1000.0), id)));
            } else {
                running.push(Reverse((key(virtual_work + work_s), id)));
            }
            deadlines.push(Reverse((key(t + cfg.client_timeout_ms / 1000.0), id)));
        }

        // Dependency calls that returned now need CPU.
        while let Some(&Reverse((at, id))) = waiting.peek() {
            if at > key(t) {
                break;
            }
            waiting.pop();
            if let Some(job) = jobs.get(&id) {
                running.push(Reverse((key(virtual_work + job.work_s), id)));
            }
        }

        // Processor sharing: every runnable request advances at the same speed.
        let runnable = running.len() as f64;
        if runnable > 0.0 {
            let over = (runnable - svc.servers).max(0.0) / svc.servers;
            let speed = (svc.servers / runnable).min(1.0) / (1.0 + cfg.thrash * over);
            virtual_work += dt * speed;
            busy += (runnable.min(svc.servers) / svc.servers) * dt;
        }
        while let Some(&Reverse((at, id))) = running.peek() {
            if at > key(virtual_work) {
                break;
            }
            running.pop();
            if let Some(job) = jobs.remove(&id) {
                completed += 1;
                latencies.push((t + dt - job.start) * 1000.0);
                if !job.abandoned {
                    good += 1;
                }
            }
        }

        // Clients that stopped waiting. The server keeps working regardless.
        while let Some(&Reverse((at, id))) = deadlines.peek() {
            if at > key(t) {
                break;
            }
            deadlines.pop();
            if let Some(job) = jobs.get_mut(&id) {
                if !job.abandoned {
                    job.abandoned = true;
                    failed.push(job.attempt);
                }
            }
        }

        // Out of memory: the process dies and takes everything in flight with it.
        let held = cfg.mem_base + cfg.mem_per_request * jobs.len() as f64;
        mem_high = if cfg.mem_sticky { mem_high.max(held) } else { held };
        let memory = mem_high;
        if cfg.mem_per_request > 0.0 && memory >= 1.0 {
            mem_high = 0.0;
            out.crashes += 1;
            out.events.push((t, format!("crashed: out of memory with {} in flight", jobs.len())));
            if let Some(l) = limiter.as_mut() {
                if let Action::Cut { to, cause, .. } = l.on_crash(jobs.len() as u32).action {
                    out.events.push((t, format!("limit -> {to:.0}: {cause}")));
                }
            }
            failed.extend(jobs.values().filter(|j| !j.abandoned).map(|j| j.attempt));
            jobs.clear();
            waiting.clear();
            running.clear();
            deadlines.clear();
            down_until = t + cfg.restart_s;
        }

        for attempt in failed {
            if attempt < cfg.retries {
                let backoff = cfg.retry_backoff_ms / 1000.0 * (0.5 + rng.next_f64());
                retries.push(Reverse((key(t + backoff), attempt + 1)));
            }
        }
        max_inflight = max_inflight.max(jobs.len() as u32);
        area += jobs.len() as f64 * dt;

        if (step + 1) % per_window == 0 {
            // Compute each boundary directly. Adding dt to a rounded time
            // can put the final tick just beyond a requested reporting range.
            let now = (step + 1) as f64 * dt;
            let p99 = {
                latencies.sort_unstable_by(|a, b| a.total_cmp(b));
                percentile_sorted(&latencies, 0.99).unwrap_or(0.0)
            };
            let latency = trimmed_mean(&mut latencies, 0.1).unwrap_or(0.0);
            let inflight = jobs.len() as u32;
            if let Some(l) = limiter.as_mut() {
                // As the agent does: memory counts while it climbs.
                let climbing = rising.observe(now, memory);
                let signals = Signals {
                    cpu: Some((busy / cfg.window_s).min(1.0)),
                    memory: if cfg.mem_per_request > 0.0 { climbing } else { None },
                    ..Default::default()
                };
                let sample = WindowSample {
                    duration_s: cfg.window_s,
                    completed,
                    latency_ms: latency,
                    inflight,
                    avg_inflight: area / cfg.window_s,
                    max_inflight,
                    rejected: shed,
                };
                let decision = l.update(now, &sample, &evaluate(&signals, &cfg.targets));
                match decision.action {
                    Action::Cut { from, to, cause } => {
                        let from =
                            if from >= crate::UNLIMITED { "unlimited".to_string() } else { format!("{from:.0}") };
                        out.events.push((now, format!("limit {from} -> {to:.0}: {cause}")));
                    }
                    Action::Rebase { baseline_ms, restored } => out.events.push((
                        now,
                        format!(
                            "cutting did not help: baseline rebased to {baseline_ms:.0}ms, limit restored to {}",
                            if restored >= crate::UNLIMITED {
                                "unlimited".to_string()
                            } else {
                                format!("{restored:.0}")
                            }
                        ),
                    )),
                    Action::GaveUp { .. } => {
                        out.events.push((now, "in-flight work did not drain: limit restored".into()))
                    }
                    Action::Recovered => out.events.push((
                        now,
                        format!("recovered at limit {}", l.limit().map_or("unlimited".into(), |v| v.to_string())),
                    )),
                    Action::Unmoved { source, pressure, restored } => out.events.push((
                        now,
                        format!(
                            "{source} pressure {pressure:.2} did not respond to cuts: ignored, limit restored to {}",
                            if restored >= crate::UNLIMITED {
                                "unlimited".to_string()
                            } else {
                                format!("{restored:.0}")
                            }
                        ),
                    )),
                    Action::Grow { .. } | Action::Hold => {}
                }
            }
            out.ticks.push(Tick {
                t: now,
                offered,
                shed,
                completed,
                good,
                latency_ms: latency,
                p99_ms: p99,
                inflight,
                limit: limiter.as_ref().and_then(|l| l.limit()),
                phase: limiter.as_ref().map(|l| l.phase()),
            });
            (offered, shed, completed, good) = (0, 0, 0, 0);
            max_inflight = inflight;
            area = 0.0;
            busy = 0.0;
            latencies.clear();
        }
    }
    out
}

/// The reference service used by the built-in scenarios: 8 CPUs, 10 ms of CPU
/// and 40 ms of dependency time per request. It peaks at 800 requests per
/// second with about 40 in flight and 50 ms latency.
pub fn reference_service(_t: f64) -> Service {
    Service { servers: 8.0, cpu_ms: 10.0, dep_ms: 40.0 }
}

fn overload_rate(t: f64) -> f64 {
    if (30.0..90.0).contains(&t) {
        1600.0
    } else {
        400.0
    }
}

fn light_rate(_t: f64) -> f64 {
    300.0
}

fn slow_dependency(t: f64) -> Service {
    Service { dep_ms: if (40.0..100.0).contains(&t) { 160.0 } else { 40.0 }, ..reference_service(t) }
}

fn capacity_drop_rate(_t: f64) -> f64 {
    500.0
}

fn capacity_drop(t: f64) -> Service {
    Service { servers: if (40.0..100.0).contains(&t) { 3.0 } else { 8.0 }, ..reference_service(t) }
}

fn sustained_rate(_t: f64) -> f64 {
    1200.0
}

fn flood_rate(_t: f64) -> f64 {
    2400.0
}

fn ramp_rate(t: f64) -> f64 {
    if t < 30.0 {
        400.0
    } else if t < 50.0 {
        400.0 + (t - 30.0) * 60.0
    } else if t < 90.0 {
        1600.0
    } else {
        400.0
    }
}

fn spike_rate(t: f64) -> f64 {
    if (30.0..50.0).contains(&t) {
        2000.0
    } else {
        560.0
    }
}

/// Built-in scenarios. Each returns the protected configuration; call
/// `cfg.unprotected()` on a copy to see the same load without loadline.
pub fn scenarios(profile: Profile) -> Vec<Scenario> {
    let mut flood = SimConfig::new(60.0, profile);
    flood.mem_base = 0.3;
    flood.mem_per_request = 0.0001;

    let mut spike = SimConfig::new(120.0, profile);
    spike.retries = 3;
    spike.client_timeout_ms = 1_000.0;

    let mut light = SimConfig::new(120.0, profile);
    light.cpu_cv = 1.0;

    // A worker that tolerates five times its baseline latency would hold about
    // 200 requests in flight. Memory runs out at 150.
    let mut memory = SimConfig::new(120.0, profile);
    memory.mem_base = 0.4;
    memory.mem_per_request = 0.004;
    if let Some(l) = memory.limiter.as_mut() {
        l.tolerance = 5.0;
    }

    vec![
        Scenario {
            name: "overload",
            about: "Twice the capacity for a minute (t=30..90), then back to normal.",
            cfg: SimConfig::new(120.0, profile),
            rate: overload_rate,
            service: reference_service,
        },
        Scenario {
            name: "retry-storm",
            about: "A 20 s spike (t=30..50) with clients that time out after 1 s and retry 3 times.",
            cfg: spike,
            rate: spike_rate,
            service: reference_service,
        },
        Scenario {
            name: "cold-start",
            about: "A new node takes three times its capacity from its first second and runs out of memory at 7000 in flight.",
            cfg: flood,
            rate: flood_rate,
            service: reference_service,
        },
        Scenario {
            name: "memory",
            about: "Load ramps to twice the capacity (t=30..50). Each request in flight holds memory and the process dies at 150 in flight.",
            cfg: memory,
            rate: ramp_rate,
            service: reference_service,
        },
        Scenario {
            name: "capacity-drop",
            about: "The node loses 5 of its 8 CPUs for a minute (t=40..100) at a steady 500 rps.",
            cfg: SimConfig::new(140.0, profile),
            rate: capacity_drop_rate,
            service: capacity_drop,
        },
        Scenario {
            name: "slow-dependency",
            about: "A dependency gets four times slower for a minute (t=40..100). The node itself is not saturated.",
            cfg: SimConfig::new(140.0, profile),
            rate: light_rate,
            service: slow_dependency,
        },
        Scenario {
            name: "light-load",
            about: "Well under capacity with very noisy request costs. Nothing should be shed.",
            cfg: light,
            rate: light_rate,
            service: reference_service,
        },
        Scenario {
            name: "sustained",
            about: "One and a half times the capacity for half an hour.",
            cfg: SimConfig::new(1800.0, profile),
            rate: sustained_rate,
            service: reference_service,
        },
    ]
}

pub fn scenario(name: &str, profile: Profile) -> Option<Scenario> {
    scenarios(profile).into_iter().find(|s| s.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protected(name: &str) -> Outcome {
        run(&scenario(name, Profile::Balanced).unwrap())
    }

    fn unprotected(name: &str) -> Outcome {
        let mut s = scenario(name, Profile::Balanced).unwrap();
        s.cfg = s.cfg.unprotected();
        run(&s)
    }

    fn dump(o: &Outcome) -> String {
        o.events.iter().map(|(t, e)| format!("  {t:7.1}s {e}")).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn overload_keeps_goodput_and_latency() {
        let o = protected("overload");
        let during = o.between(45.0, 90.0);
        assert!(during.goodput() > 700.0, "goodput {:.0}\n{}", during.goodput(), dump(&o));
        assert!(during.latency_ms < 150.0, "latency {:.0}\n{}", during.latency_ms, dump(&o));
        let limit = during.max_limit.expect("limited");
        assert!((40..=120).contains(&limit), "limit {limit}\n{}", dump(&o));
        // Back to normal as soon as the load is: nothing shed, latency at baseline.
        let after = o.between(95.0, 120.0);
        assert_eq!(after.shed, 0, "{}", dump(&o));
        assert!(after.latency_ms < 70.0, "after {:.0}", after.latency_ms);
    }

    #[test]
    fn overload_without_protection_collapses() {
        let o = unprotected("overload");
        let during = o.between(45.0, 90.0);
        assert!(during.goodput() < 50.0, "goodput {:.0}", during.goodput());
        // Still broken after the load is back to normal: the backlog has to drain.
        let after = o.between(95.0, 120.0);
        assert!(after.goodput() < 50.0, "after {:.0}", after.goodput());
    }

    #[test]
    fn light_load_is_never_throttled() {
        let o = protected("light-load");
        let all = o.total();
        assert_eq!(all.shed, 0, "{}", dump(&o));
        assert_eq!(all.max_limit, None, "{}", dump(&o));
    }

    #[test]
    fn slow_dependency_does_not_collapse_the_limit() {
        let o = protected("slow-dependency");
        let during = o.between(40.0, 100.0);
        assert!(during.shed_share() < 0.05, "shed {:.3}\n{}", during.shed_share(), dump(&o));
        // Whatever limit is in place at the end leaves room for the traffic.
        let end = o.between(130.0, 140.0);
        assert_eq!(end.shed, 0, "{}", dump(&o));
    }

    #[test]
    fn capacity_drop_is_followed_down_and_back_up() {
        let o = protected("capacity-drop");
        let during = o.between(60.0, 100.0);
        // 3 CPUs at 10 ms each: 300 rps is all there is.
        assert!(during.goodput() > 250.0, "goodput {:.0}\n{}", during.goodput(), dump(&o));
        assert!(during.latency_ms < 200.0, "latency {:.0}\n{}", during.latency_ms, dump(&o));
        let after = o.between(120.0, 140.0);
        assert!(after.shed_share() < 0.01, "shed {:.3}\n{}", after.shed_share(), dump(&o));
        assert!(after.goodput() > 480.0, "goodput {:.0}", after.goodput());
    }

    #[test]
    fn sustained_overload_does_not_ratchet() {
        let o = protected("sustained");
        let early = o.between(60.0, 360.0);
        let late = o.between(1500.0, 1800.0);
        assert!(early.goodput() > 700.0, "early {:.0}\n{}", early.goodput(), dump(&o));
        assert!(late.goodput() > 700.0, "late {:.0}", late.goodput());
        assert!(
            late.latency_ms < early.latency_ms * 1.3 && late.latency_ms < 150.0,
            "latency drifted from {:.0} to {:.0}\n{}",
            early.latency_ms,
            late.latency_ms,
            dump(&o)
        );
    }

    #[test]
    fn cold_start_flood_survives_and_finds_the_knee() {
        let o = protected("cold-start");
        assert_eq!(o.crashes, 0, "{}", dump(&o));
        let settled = o.between(30.0, 60.0);
        assert!(settled.goodput() > 700.0, "goodput {:.0}\n{}", settled.goodput(), dump(&o));
        assert!(settled.latency_ms < 150.0, "latency {:.0}\n{}", settled.latency_ms, dump(&o));

        let u = unprotected("cold-start");
        assert!(u.crashes >= 3, "unprotected crashes {}", u.crashes);
    }

    #[test]
    fn retry_storm_recovers_when_the_spike_ends() {
        let o = protected("retry-storm");
        let after = o.between(60.0, 120.0);
        assert!(after.goodput() > 530.0, "goodput {:.0}\n{}", after.goodput(), dump(&o));

        // Without protection the retries keep the service down after the spike.
        let u = unprotected("retry-storm");
        let stuck = u.between(60.0, 120.0);
        assert!(stuck.goodput() < 100.0, "unprotected goodput {:.0}", stuck.goodput());
    }

    #[test]
    fn memory_pressure_keeps_the_process_alive() {
        // Latency alone would let this service hold about 200 in flight.
        // Memory runs out at 150, so memory has to be what stops it.
        let unprotected = {
            let mut u = scenario("memory", Profile::Throughput).unwrap();
            u.cfg = u.cfg.unprotected();
            run(&u)
        };
        assert!(unprotected.crashes >= 5, "unprotected crashes {}", unprotected.crashes);

        for seed in 1..=12 {
            let mut s = scenario("memory", Profile::Throughput).unwrap();
            s.cfg.seed = seed;
            let o = run(&s);
            // In-flight can jump past the cliff within one control window while
            // nothing is limited yet. That may happen once; never twice.
            assert!(o.crashes <= 1, "seed {seed}: {} crashes\n{}", o.crashes, dump(&o));
            let during = o.between(60.0, 90.0);
            assert!(during.goodput() > 680.0, "seed {seed}: goodput {:.0}\n{}", during.goodput(), dump(&o));
            assert!(during.max_inflight < 150, "seed {seed}: in flight {}", during.max_inflight);
        }
    }

    #[test]
    fn holds_across_seeds_and_profiles() {
        for profile in [Profile::Latency, Profile::Balanced, Profile::Throughput] {
            for seed in 1..=8 {
                let with = |name: &str| {
                    let mut s = scenario(name, profile).unwrap();
                    s.cfg.seed = seed;
                    run(&s)
                };
                let tag = format!("{} seed {seed}", profile.as_str());

                let o = with("overload");
                let s = o.between(40.0, 90.0);
                assert!(s.goodput() > 620.0, "{tag}: overload goodput {:.0}\n{}", s.goodput(), dump(&o));
                assert!(s.latency_ms < 160.0, "{tag}: overload latency {:.0}\n{}", s.latency_ms, dump(&o));

                let o = with("cold-start");
                assert_eq!(o.crashes, 0, "{tag}: cold start crashed\n{}", dump(&o));
                let s = o.between(20.0, 60.0);
                assert!(s.goodput() > 620.0, "{tag}: cold start goodput {:.0}\n{}", s.goodput(), dump(&o));

                let o = with("slow-dependency");
                let s = o.between(40.0, 100.0);
                assert!(s.shed_share() < 0.06, "{tag}: slow dependency shed {:.3}\n{}", s.shed_share(), dump(&o));

                let o = with("capacity-drop");
                let s = o.between(55.0, 100.0);
                assert!(s.goodput() > 200.0, "{tag}: capacity drop goodput {:.0}\n{}", s.goodput(), dump(&o));

                let o = with("light-load");
                assert_eq!(o.total().shed, 0, "{tag}: light load shed\n{}", dump(&o));
            }
        }
    }

    #[test]
    fn a_hard_cap_covers_cliffs_closer_than_the_reaction_time() {
        // A step to twice the capacity fills memory in a fraction of a second,
        // before any feedback loop can react. A configured cap needs no reaction.
        let mut s = scenario("overload", Profile::Throughput).unwrap();
        s.cfg.mem_base = 0.4;
        s.cfg.mem_per_request = 0.006;
        let mut capped = s.cfg.clone();
        assert!(run(&s).crashes > 0, "the step is too fast for feedback alone");

        capped.limiter.as_mut().unwrap().max_limit = 80.0;
        s.cfg = capped;
        let o = run(&s);
        assert_eq!(o.crashes, 0, "{}", dump(&o));
        assert!(o.between(45.0, 90.0).goodput() > 700.0);
    }
}
