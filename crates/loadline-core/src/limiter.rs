//! The adaptive concurrency limiter.
//!
//! One `Limiter` governs one pool of work (HTTP requests, messages from one
//! queue). It is fed a summary of each control window and answers with the
//! number of units of work that may be in flight at once.
//!
//! # Model
//!
//! Latency as a function of concurrency is flat up to a knee and then rises in
//! proportion to concurrency, because past the knee extra work only queues
//! inside the service. Throughput does the opposite: it rises to the knee and
//! then stays flat. Two quantities describe the curve:
//!
//! * `R0`, the uncongested latency: a windowed minimum of smoothed latency.
//! * `X`, the capacity: a windowed maximum of throughput.
//!
//! By Little's law the concurrency at the knee is `X * R0`. Operating exactly
//! there is not observable from below, so the limiter aims slightly past it,
//! where latency is `tolerance * R0`:
//!
//! ```text
//! limit = X * tolerance * R0
//! ```
//!
//! This is the shape of TCP BBR (`cwnd = gain * BtlBw * RTprop`) applied to
//! requests. Because the target depends on throughput, which is current, and
//! not on latency samples, which lag by one request duration, applying it
//! repeatedly does not compound.
//!
//! # Rules
//!
//! * **Open.** Nothing is limited until there is evidence of trouble.
//! * **Trigger.** Any of: latency above the threshold; work piling up
//!   (in-flight far above what throughput times latency accounts for, and still
//!   rising), which needs no baseline; resource pressure above its target.
//! * **Cut.** A latency cut is an experiment, so it is made decisive: it leaves
//!   at most 70% of the concurrency in use and, until a cut has been shown to
//!   help, at least half (a quarter when work is visibly piling up). Within
//!   those bounds it aims for the target. A pressure cut is proportional to how
//!   far the signal is over its target. The exception is a process whose one
//!   thread has no idle time left: that reading is at the top of its range
//!   and cannot say how far over the process is, so it gets a decisive cut
//!   too, and a deeper one if the thread is still full afterwards.
//! * **Judge.** After a cut the limiter waits for work admitted under the old
//!   limit to finish and then asks one question: did throughput hold up?
//!   * It held: the node was saturated and the extra concurrency was only
//!     queueing. With a trusted baseline the next cut goes straight to the
//!     target. Without one (the service was saturated from its first request)
//!     the limiter keeps cutting until a cut costs throughput; that is the
//!     knee, and the latency measured below it becomes the baseline. No prior
//!     knowledge is needed.
//!   * It fell with concurrency: the node was not the bottleneck (a slow
//!     dependency, a change in request mix). The baseline is rebased to the new
//!     latency and the limit is restored. This is what keeps the limit from
//!     collapsing when a downstream gets slower, and what stops the baseline
//!     from ratcheting upward during sustained overload.
//! * **Judge a pressure cut.** The same question: a reading that stays where
//!   it was while throughput falls with the cuts is not caused by the work in
//!   flight, so the limit is restored and the reading ignored until it rises.
//!   For a thread with no idle time that takes a deep cut to tell, because
//!   such a reading stays where it is until the cut reaches what the thread
//!   carries.
//! * **Grow.** While the limit is binding and the service is healthy the limit
//!   grows, more slowly as latency approaches the threshold or pressure
//!   approaches its target, and stops just short of the target. A resource
//!   reading trails the limit by about a second, so it is set against the
//!   limit of a second ago: growth goes no further than that reading says
//!   fits.
//! * **Crash.** If the process dies of resource exhaustion, the limit drops
//!   below what was in flight at the time (`on_crash`). Feedback has a reaction
//!   time; a cliff closer than that is hit once, not repeatedly.

use std::collections::VecDeque;

use crate::pressure::Pressure;
use crate::stats::{Ewma, Windowed};

/// Limits at or above this value mean "not limited".
pub const UNLIMITED: f64 = 1e9;

/// Throughput is averaged over at least this long before it is used.
const RATE_SPAN_S: f64 = 1.0;
/// A window with too few completions is merged with the next ones, up to this many.
const MAX_ACC_WINDOWS: u32 = 4;
/// Latency observations needed before latency may trigger a cut.
const WARMUP_OBSERVATIONS: u32 = 4;
/// Consecutive bad observations needed to enter congestion.
const DEBOUNCE: u32 = 2;
/// In-flight at or above this share of the limit means the limit is shaping
/// traffic, so observed latency is not evidence of the uncongested baseline.
const BOUND_FRACTION: f64 = 0.7;
/// In-flight must come down to at most this share of what it was for the
/// effect of a cut on throughput to be judged.
const JUDGEABLE_CUT: f64 = 0.75;
/// The same for a reading at the top of its range. It cannot come down until
/// the cut reaches what the thread carries, so that it stayed where it was
/// means nothing before the cut is a deep one.
const JUDGEABLE_FULL_CUT: f64 = 0.3;
/// A latency cut is an experiment, and an experiment has to be decisive: it
/// leaves at most this share of the concurrency in use.
const DECISIVE_CUT: f64 = 0.7;
/// Pressure has to exceed its target by more than rounding error.
const OVER_TARGET: f64 = 1.001;
/// Share of throughput retained after a cut, on a scale where 0 means it fell
/// in proportion to concurrency and 1 means it did not fall at all. Below this
/// the cut is judged not to have been justified.
const UNRESPONSIVE: f64 = 0.3;
/// Above this both ends of the cut are judged to be past the knee.
const HELD: f64 = 0.7;
/// Consecutive uncongested observations that must agree for the baseline to be
/// trusted, and how far apart (max / min) they may be.
const STABLE_OBSERVATIONS: usize = 4;
const STABLE_SPREAD: f64 = 1.5;
/// Pressure at or above this is acted on at once, without waiting for a
/// second window to confirm it.
const URGENT_PRESSURE: f64 = 1.25;
/// Fall of a pressure reading, since cuts for it began, that shows they work.
const PRESSURE_RELIEF: f64 = 0.02;
/// A cut that would leave more than this share of the limit is not made.
const NOT_WORTH_CUTTING: f64 = 0.99;
/// Pressure at which growth stops. A target is a ceiling, not a set point:
/// growth that only stops on the line keeps creeping across it, and the limit
/// then spends its time a little over the target instead of a little under.
const GROWTH_CEILING: f64 = 0.98;
/// How far behind the limit a resource reading is: it is sampled a few times a
/// second and smoothed.
const READING_LAG_S: f64 = 0.7;
/// Rise of a sticky pressure, since the last cut for it, that justifies another.
const STICKY_STEP: f64 = 0.03;
/// In-flight this many times above what Little's law predicts means work is
/// arriving faster than it finishes.
const BACKLOG_FACTOR: f64 = 3.0;
/// Completions needed before a cut can be judged at all, and enough to call
/// it early when throughput plainly did not fall.
const EVAL_SAMPLES: u32 = 40;
/// A cut is normally judged over at least this long and this many completions,
/// because the verdict compares two noisy rates.
const EVAL_MIN_S: f64 = 1.0;
const EVAL_GOOD_SAMPLES: u32 = 150;
/// Seconds after which a cut is judged with whatever completed.
const EVAL_MAX_S: f64 = 5.0;
/// Latency over the threshold triggers a cut once in-flight has stopped
/// moving, or after this long. Readings taken while in-flight is still
/// adjusting to a change make a poor reference for judging the cut.
const SETTLE_WAIT_S: f64 = 1.0;

/// What the service optimises for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Profile {
    /// User-facing APIs: stay close to the knee, shed early.
    Latency,
    /// Reasonable default for most services.
    #[default]
    Balanced,
    /// Background workers: use the node fully, tolerate slower processing.
    Throughput,
}

impl Profile {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "latency" | "api" => Some(Self::Latency),
            "balanced" | "default" => Some(Self::Balanced),
            "throughput" | "worker" | "batch" => Some(Self::Throughput),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Latency => "latency",
            Self::Balanced => "balanced",
            Self::Throughput => "throughput",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LimiterConfig {
    /// The limit never goes below this, so the service always makes progress.
    pub min_limit: f64,
    /// Hard cap. `UNLIMITED` by default.
    pub max_limit: f64,
    /// Starting limit. `None` starts open, which is the default: nothing is
    /// throttled until the service shows it is struggling.
    pub initial_limit: Option<f64>,
    /// Latency inflation over the uncongested baseline that is accepted.
    pub tolerance: f64,
    /// Optional absolute latency objective in ms. The effective threshold is the
    /// lower of this and `tolerance * baseline`.
    pub latency_target_ms: Option<f64>,
    /// Completions needed for a latency observation.
    pub min_samples: u32,
    /// Fractional growth per second while the limit is binding and latency is at
    /// the baseline.
    pub growth_per_s: f64,
    /// Lowest factor a single unvalidated cut may apply. When the evidence of
    /// overload is strong the square of this is used.
    pub max_cut: f64,
    /// Share of the limit that must be in use for it to be considered binding.
    pub busy_fraction: f64,
    /// How long an uncongested latency observation stays the baseline.
    pub baseline_horizon_s: f64,
    /// How long a throughput observation counts towards capacity.
    pub capacity_horizon_s: f64,
}

impl LimiterConfig {
    pub fn for_profile(profile: Profile) -> Self {
        let tolerance = match profile {
            Profile::Latency => 1.5,
            Profile::Balanced => 2.0,
            Profile::Throughput => 3.0,
        };
        Self {
            min_limit: 1.0,
            max_limit: UNLIMITED,
            initial_limit: None,
            tolerance,
            latency_target_ms: None,
            min_samples: 8,
            growth_per_s: 0.3,
            max_cut: 0.5,
            busy_fraction: 0.9,
            baseline_horizon_s: 600.0,
            capacity_horizon_s: 5.0,
        }
    }
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self::for_profile(Profile::Balanced)
    }
}

/// Summary of one control window for one pool.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowSample {
    pub duration_s: f64,
    /// Units of work that finished in the window.
    pub completed: u32,
    /// Representative latency of those completions in ms (see
    /// `stats::trimmed_mean`). Ignored when `completed` is zero.
    pub latency_ms: f64,
    /// Work in flight at the end of the window.
    pub inflight: u32,
    /// Time-weighted mean of work in flight during the window. Pass `NAN` if
    /// it is not tracked and the limiter will estimate it.
    pub avg_inflight: f64,
    /// Peak work in flight during the window.
    pub max_inflight: u32,
    /// Work that was refused or made to wait because the limit was reached.
    pub rejected: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Never constrained: everything is admitted.
    Open,
    /// A limit is in place and the service is healthy.
    Steady,
    /// Backing off, or waiting to see whether the last cut helped.
    Congested,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Steady => "steady",
            Self::Congested => "congested",
        }
    }
}

/// What an update did, with enough detail to explain it to an operator.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Hold,
    Cut {
        from: f64,
        to: f64,
        cause: String,
    },
    Grow {
        from: f64,
        to: f64,
    },
    /// Cutting did not reduce latency: the slowdown is external. The baseline
    /// moved to `baseline_ms` and the limit went back to `restored`.
    Rebase {
        baseline_ms: f64,
        restored: f64,
    },
    /// In-flight work never came down to the new limit (long-lived work such as
    /// streams, or a hung service), so the cut could not be judged. The limit
    /// went back to `restored`.
    GaveUp {
        restored: f64,
    },
    /// Latency is back under the threshold.
    Recovered,
    /// Cutting cost throughput and left the pressure reading where it was, so
    /// the work in flight is not what causes it. The limit went back to
    /// `restored` and the reading is ignored until it rises further.
    Unmoved {
        source: String,
        pressure: f64,
        restored: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub limit: f64,
    pub action: Action,
}

/// Read-only view for status output and metrics.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// `None` when unlimited.
    pub limit: Option<f64>,
    pub phase: Phase,
    pub baseline_ms: Option<f64>,
    pub latency_ms: Option<f64>,
    pub threshold_ms: Option<f64>,
    /// Recent completions per second.
    pub rate: f64,
    /// Peak recent completions per second.
    pub capacity: Option<f64>,
    pub pressure: f64,
    pub pressure_source: String,
}

/// Importance of a unit of work. Lower priorities are turned away first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, PartialOrd, Ord)]
pub enum Priority {
    /// Health checks and work that must not be shed. May exceed the limit a little.
    Critical,
    #[default]
    Normal,
    /// Work that can be retried later: stops being admitted at 80% of the limit.
    Low,
}

impl Priority {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "critical" | "high" => Some(Self::Critical),
            "normal" | "default" => Some(Self::Normal),
            "low" | "sheddable" | "background" => Some(Self::Low),
            _ => None,
        }
    }

    /// In-flight count below which this priority is admitted under `limit`.
    pub fn ceiling(&self, limit: u32) -> u32 {
        match self {
            Self::Critical => limit.saturating_add((limit / 10).max(1)),
            Self::Normal => limit,
            Self::Low => ((limit as u64 * 8 / 10) as u32).max(1),
        }
    }
}

/// The pool before the first of a run of pressure cuts, to judge afterwards
/// whether the cuts achieved anything.
#[derive(Clone, Debug)]
struct Episode {
    source: String,
    level: f64,
    /// Infinite when there was no limit.
    limit: f64,
    occupancy: f64,
    rate: f64,
}

#[derive(Clone, Debug)]
struct Cut {
    /// Mean work in flight before the cut.
    occupancy_before: f64,
    /// Completions per second before the cut.
    rate_before: f64,
    by_latency: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    /// There is no latency cut waiting to be judged.
    NotApplicable,
    /// Too little traffic to tell whether throughput changed.
    Thin,
    /// In-flight did not come down enough for the comparison to mean anything.
    /// Carries what was measured, which is a clean reference for the next cut.
    Shallow { occupancy: f64, rate: f64 },
    /// Throughput fell with concurrency: the node was not saturated.
    Unjustified,
    /// Throughput held, fully (`strong`) or in part: the node was saturated.
    Justified { strong: bool },
}

#[derive(Debug, Clone)]
pub struct Limiter {
    cfg: LimiterConfig,
    limit: f64,
    phase: Phase,

    short: Ewma,
    mid: Ewma,
    observations: u32,
    baseline: Windowed,
    /// Advances only while the service is uncongested and has traffic, so a
    /// long overload cannot age the true baseline away.
    age_clock: f64,
    /// Whether the baseline was seen to be stable while uncongested. A service
    /// that is saturated from its first request never produces such a baseline.
    trusted: bool,
    recent: VecDeque<f64>,

    /// Recent windows: `(completed, duration, mean in flight)`.
    rates: VecDeque<(u32, f64, f64)>,
    rate: f64,
    /// Mean work in flight over the same span as `rate`.
    occupancy: f64,
    capacity: Windowed,

    acc_sum: f64,
    acc_n: u32,
    acc_windows: u32,
    stall_s: f64,
    prev_inflight: u32,

    over: u32,
    over_s: f64,
    backlog_over: u32,
    backlog_enabled: bool,
    pressure_over: u32,
    /// Level of a sticky pressure at the last cut made for it. Zero when none.
    sticky_level: f64,
    episode: Option<Episode>,
    /// A pressure source that cuts did not bring down, and its level then.
    unmoved: Option<(String, f64)>,
    /// The last cut made for pressure: the level then, and the factor applied.
    pressure_cut: Option<(f64, f64)>,
    /// The limit as resource readings have had time to see it: the limit,
    /// trailing itself by `READING_LAG_S`.
    seen_limit: f64,
    hold_until: f64,
    drained: bool,
    drain_min: f64,
    drain_stale_s: f64,
    eval_sum: f64,
    eval_n: u32,
    eval_completed: u32,
    eval_s: f64,
    eval_area: f64,
    eval_windows: u32,
    idle_windows: u32,
    cut: Option<Cut>,
    validated: bool,
    /// The evidence of overload is strong (work piling up, or the last cut
    /// cost no throughput), so the next cut may go deeper.
    strong: bool,
    /// Limit to return to if the cuts since then turn out to be unjustified.
    safe_limit: f64,
    /// Latency cuts do not go below this until one of them has been shown to
    /// help, so a run of cuts that cannot be judged cannot spiral down.
    episode_floor: f64,
    pressure: Pressure,
}

impl WindowSample {
    /// Mean work in flight, estimated from the end and peak values when the
    /// caller does not track it.
    pub fn occupancy(&self) -> f64 {
        if self.avg_inflight.is_finite() && self.avg_inflight >= 0.0 {
            self.avg_inflight
        } else {
            (self.inflight as f64 + self.max_inflight as f64) / 2.0
        }
    }
}

impl Limiter {
    pub fn new(cfg: LimiterConfig) -> Self {
        let limit = cfg.initial_limit.unwrap_or(cfg.max_limit).clamp(cfg.min_limit, cfg.max_limit);
        let phase = if limit >= UNLIMITED { Phase::Open } else { Phase::Steady };
        Self {
            short: Ewma::new(0.5),
            mid: Ewma::new(0.2),
            observations: 0,
            baseline: Windowed::min(cfg.baseline_horizon_s, 12),
            age_clock: 0.0,
            trusted: false,
            recent: VecDeque::with_capacity(STABLE_OBSERVATIONS + 1),
            rates: VecDeque::with_capacity(8),
            rate: 0.0,
            occupancy: 0.0,
            capacity: Windowed::max(cfg.capacity_horizon_s, 5),
            acc_sum: 0.0,
            acc_n: 0,
            acc_windows: 0,
            stall_s: 0.0,
            prev_inflight: 0,
            over: 0,
            over_s: 0.0,
            backlog_over: 0,
            backlog_enabled: true,
            pressure_over: 0,
            sticky_level: 0.0,
            episode: None,
            unmoved: None,
            pressure_cut: None,
            seen_limit: 0.0,
            hold_until: 0.0,
            drained: true,
            drain_min: f64::INFINITY,
            drain_stale_s: 0.0,
            eval_sum: 0.0,
            eval_n: 0,
            eval_completed: 0,
            eval_s: 0.0,
            eval_area: 0.0,
            eval_windows: 0,
            idle_windows: 0,
            cut: None,
            validated: false,
            strong: false,
            safe_limit: limit,
            episode_floor: 0.0,
            pressure: Pressure::none(),
            limit,
            phase,
            cfg,
        }
    }

    pub fn config(&self) -> &LimiterConfig {
        &self.cfg
    }

    pub fn is_unlimited(&self) -> bool {
        self.limit >= UNLIMITED
    }

    /// The limit as a whole number of units of work, `None` when unlimited.
    pub fn limit(&self) -> Option<u32> {
        if self.is_unlimited() {
            None
        } else {
            let floor = (self.cfg.min_limit.ceil() as u32).max(1);
            Some((self.limit.floor() as u32).max(floor))
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Starts from a limit learned earlier (for example before a restart), so a
    /// node that comes back under load is protected from its first request.
    pub fn restore(&mut self, limit: f64) {
        if limit.is_finite() && limit > 0.0 && limit < UNLIMITED {
            self.limit = limit.clamp(self.cfg.min_limit, self.cfg.max_limit);
            self.safe_limit = self.limit;
            self.phase = Phase::Steady;
        }
    }

    /// The service process died from resource exhaustion (out of memory, heap
    /// limit) with `inflight` units of work in flight. Feedback can be too slow
    /// for a cliff like that, but it does not have to fall off it twice: the
    /// limit drops to a fraction of what was in flight.
    pub fn on_crash(&mut self, inflight: u32) -> Decision {
        let target = (inflight as f64 * self.cfg.max_cut).clamp(self.cfg.min_limit, self.cfg.max_limit);
        if inflight == 0 || target >= self.limit {
            return self.hold();
        }
        let from = self.limit;
        self.limit = target;
        self.safe_limit = target;
        self.leave_congestion();
        Decision {
            limit: self.limit,
            action: Action::Cut { from, to: target, cause: format!("process died with {inflight} in flight") },
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            limit: (!self.is_unlimited()).then_some(self.limit),
            phase: self.phase,
            baseline_ms: self.baseline.get(),
            latency_ms: self.short.get(),
            threshold_ms: self.threshold_ms(),
            rate: self.rate,
            capacity: self.capacity.get(),
            pressure: self.pressure.value,
            pressure_source: self.pressure.source.clone(),
        }
    }

    /// Latency above which the pool is considered congested.
    fn threshold_ms(&self) -> Option<f64> {
        let relative = self.baseline.get().map(|r0| r0 * self.cfg.tolerance);
        match (relative, self.cfg.latency_target_ms) {
            (Some(r), Some(t)) => Some(r.min(t)),
            (Some(r), None) => Some(r),
            (None, t) => t,
        }
    }

    /// Concurrency actually in use: the base for any cut. When the limit is
    /// what holds in-flight down that is the limit itself; otherwise it is the
    /// mean in flight, which is steadier than the peak.
    fn effective(&self, w: &WindowSample) -> f64 {
        let seen = w.occupancy().max(1.0);
        if self.is_unlimited() {
            seen
        } else if w.max_inflight as f64 >= 0.95 * self.limit {
            self.limit
        } else {
            self.limit.min(seen)
        }
    }

    fn hold(&self) -> Decision {
        Decision { limit: self.limit, action: Action::Hold }
    }

    /// Feeds one control window. `now` is any monotonic clock in seconds.
    pub fn update(&mut self, now: f64, w: &WindowSample, pressure: &Pressure) -> Decision {
        let decision = self.step(now, w, pressure);
        self.prev_inflight = w.inflight;
        decision
    }

    /// Whether resource pressure calls for a cut right now.
    fn pressing(&self) -> bool {
        let p = &self.pressure;
        // A reading that stays high after a cut is not asking for another
        // one. One that climbed further is.
        p.value > OVER_TARGET && !(p.sticky && p.value < self.sticky_level + STICKY_STEP) && !self.ignoring()
    }

    /// The current pressure was found not to depend on the work in flight.
    fn ignoring(&self) -> bool {
        let p = &self.pressure;
        matches!(&self.unmoved, Some((source, level)) if *source == p.source && p.value < level + STICKY_STEP)
    }

    /// Pressure that the work in flight causes comes down when less work is
    /// in flight. If the cuts so far cost throughput in proportion and the
    /// reading is where it was, something else causes it (a neighbour, a
    /// background job, a collector that is busy whatever the load), and
    /// cutting further would starve the service for nothing.
    fn unmoved_by_cuts(&mut self) -> Option<Decision> {
        let e = self.episode.as_ref()?;
        let p = &self.pressure;
        if e.source != p.source || e.occupancy <= 0.0 || e.rate <= 0.0 {
            return None;
        }
        // Coming down: the cuts are working.
        if p.value < e.level - PRESSURE_RELIEF {
            return None;
        }
        // Not enough has been cut to tell.
        let share = self.occupancy / e.occupancy;
        if share > if p.full { JUDGEABLE_FULL_CUT } else { JUDGEABLE_CUT } {
            return None;
        }
        // Throughput held up: the node is saturated and the cuts cost nothing.
        let retained = (self.rate / e.rate - share) / (1.0 - share);
        if retained >= UNRESPONSIVE {
            return None;
        }
        let (source, pressure, restored) = (e.source.clone(), p.value, e.limit);
        self.unmoved = Some((source.clone(), pressure));
        self.episode = None;
        self.pressure_cut = None;
        self.limit = restored;
        self.leave_congestion();
        Some(Decision { limit: self.limit, action: Action::Unmoved { source, pressure, restored } })
    }

    fn step(&mut self, now: f64, w: &WindowSample, pressure: &Pressure) -> Decision {
        let dt = w.duration_s.max(1e-3);
        self.pressure = pressure.clone();
        if pressure.value <= 1.0 {
            self.sticky_level = 0.0;
            self.episode = None;
            self.unmoved = None;
            self.pressure_cut = None;
        }

        // What was allowed during this window, as a reading will show it.
        let allowed = if self.is_unlimited() { w.occupancy() } else { self.limit };
        self.seen_limit += (1.0 - (-dt / READING_LAG_S).exp()) * (allowed - self.seen_limit);

        // Throughput and capacity.
        self.rates.push_back((w.completed, dt, w.occupancy()));
        loop {
            let span: f64 = self.rates.iter().map(|r| r.1).sum();
            match self.rates.front() {
                Some(r) if self.rates.len() > 2 && span - r.1 >= RATE_SPAN_S => {
                    self.rates.pop_front();
                }
                _ => break,
            }
        }
        let (done, span, area) =
            self.rates.iter().fold((0u64, 0.0, 0.0), |acc, r| (acc.0 + r.0 as u64, acc.1 + r.1, acc.2 + r.2 * r.1));
        self.rate = done as f64 / span;
        self.occupancy = area / span;
        self.capacity.observe(now, self.rate);

        // Latency: merge thin windows until there is something worth trusting.
        if w.completed > 0 && w.latency_ms.is_finite() && w.latency_ms >= 0.0 {
            self.acc_sum += w.latency_ms * w.completed as f64;
            self.acc_n += w.completed;
        }
        self.acc_windows += 1;
        let mut fresh: Option<(f64, u32)> = None;
        if self.acc_n >= self.cfg.min_samples || (self.acc_windows >= MAX_ACC_WINDOWS && self.acc_n > 0) {
            fresh = Some((self.acc_sum / self.acc_n as f64, self.acc_n));
            self.acc_sum = 0.0;
            self.acc_n = 0;
            self.acc_windows = 0;
        } else if self.acc_n == 0 {
            self.acc_windows = 0;
        }

        // Nothing finishing while work is in flight is the worst latency of all.
        // The time stalled is a lower bound on what that work will take.
        if w.completed == 0 && w.inflight > 0 {
            self.stall_s += dt;
        } else {
            self.stall_s = 0.0;
        }
        let mut stalled = false;
        if fresh.is_none() {
            if let Some(thr) = self.threshold_ms() {
                let stall_ms = self.stall_s * 1000.0;
                if stall_ms > 4.0 * thr && self.stall_s >= 2.0 * dt {
                    fresh = Some((stall_ms, 1));
                    stalled = true;
                }
            }
        }

        let bound = !self.is_unlimited() && w.max_inflight as f64 >= BOUND_FRACTION * self.limit;
        let uncongested = self.phase != Phase::Congested && !bound;
        if w.completed > 0 && uncongested {
            self.age_clock += dt;
        }
        if let Some((latency, _)) = fresh {
            self.short.update(latency);
            if !stalled {
                self.observations += 1;
                // The first few observations are averaged so that one lucky
                // window does not become the baseline.
                let smoothed = if self.observations <= WARMUP_OBSERVATIONS {
                    let prev = self.mid.get().unwrap_or(latency);
                    let v = prev + (latency - prev) / self.observations as f64;
                    self.mid.reset(v);
                    v
                } else {
                    self.mid.update(latency)
                };
                if self.observations >= WARMUP_OBSERVATIONS {
                    self.baseline.observe(self.age_clock, smoothed);
                }
                if uncongested && !self.trusted {
                    self.recent.push_back(latency);
                    while self.recent.len() > STABLE_OBSERVATIONS {
                        self.recent.pop_front();
                    }
                    if self.recent.len() == STABLE_OBSERVATIONS {
                        let lo = self.recent.iter().cloned().fold(f64::INFINITY, f64::min);
                        let hi = self.recent.iter().cloned().fold(0.0, f64::max);
                        self.trusted = lo > 0.0 && hi / lo <= STABLE_SPREAD;
                    }
                }
            }
        } else {
            self.baseline.expire(self.age_clock);
        }

        let threshold = self.threshold_ms();
        let gradient = match (threshold, self.short.get()) {
            (Some(t), Some(s)) if s > 0.0 => t / s,
            _ => f64::INFINITY,
        };

        match self.phase {
            Phase::Open | Phase::Steady => {
                if fresh.is_some() {
                    self.over = if gradient < 1.0 { self.over + 1 } else { 0 };
                }
                self.over_s = if self.over > 0 { self.over_s + dt } else { 0.0 };
                self.backlog_over = if self.piling_up(w) { self.backlog_over + 1 } else { 0 };
                let pressing = self.pressing();
                self.pressure_over = if pressing { self.pressure_over + 1 } else { 0 };
                let settled = self.occupancy > 0.0 && (w.occupancy() - self.occupancy).abs() <= 0.2 * self.occupancy;
                let slow = self.over >= DEBOUNCE && (settled || self.over_s >= SETTLE_WAIT_S);
                let by_latency = slow || self.backlog_over >= DEBOUNCE;
                // Pressure this far over its target is not noise, and for
                // memory the cliff may be closer than another window.
                let urgent = pressing && pressure.value >= URGENT_PRESSURE;
                let by_pressure = (self.pressure_over >= DEBOUNCE || urgent) && w.max_inflight > 0;
                if by_latency || by_pressure {
                    self.safe_limit = self.limit;
                    self.validated = false;
                    self.strong = self.backlog_over >= DEBOUNCE;
                    self.episode_floor = self.effective(w) * self.depth();
                    // What the cut will be judged against. In steady state the
                    // one-second averages; while work is piling up only the
                    // windows that showed it, because conditions just changed.
                    let (occupancy_before, rate_before) =
                        if slow { (self.occupancy, self.rate) } else { self.recent(DEBOUNCE as usize) };
                    self.cut = Some(Cut { occupancy_before, rate_before, by_latency });
                    return self.apply_cut(now, w, by_latency, by_pressure, None);
                }
                self.maybe_grow(w, gradient, threshold, dt)
            }
            Phase::Congested => self.while_congested(now, w, fresh, dt),
        }
    }

    /// Mean in flight and completions per second over the last `n` windows.
    fn recent(&self, n: usize) -> (f64, f64) {
        let skip = self.rates.len().saturating_sub(n);
        let (done, span, area) = self
            .rates
            .iter()
            .skip(skip)
            .fold((0u64, 0.0, 0.0), |acc, r| (acc.0 + r.0 as u64, acc.1 + r.1, acc.2 + r.2 * r.1));
        if span > 0.0 {
            (area / span, done as f64 / span)
        } else {
            (self.occupancy, self.rate)
        }
    }

    /// Work is arriving faster than it finishes: in-flight is far above what
    /// throughput and latency account for (Little's law), and still climbing.
    /// This needs no baseline, so it protects a node that is flooded before it
    /// has learned anything.
    fn piling_up(&self, w: &WindowSample) -> bool {
        if !self.backlog_enabled || w.inflight <= self.prev_inflight {
            return false;
        }
        // The faster of the recent and the current rate: after an idle period
        // the recent average lags and would make a normal burst look like a
        // backlog.
        let rate = self.rate.max(w.completed as f64 / w.duration_s.max(1e-3));
        match self.short.get() {
            Some(latency) if rate > 0.0 => w.inflight as f64 > BACKLOG_FACTOR * rate * latency / 1000.0 + 4.0,
            _ => false,
        }
    }

    /// Deepest factor a single latency cut may apply right now.
    fn depth(&self) -> f64 {
        if self.strong {
            self.cfg.max_cut * self.cfg.max_cut
        } else {
            self.cfg.max_cut
        }
    }

    /// Lowers the limit. `forced` sets the latency target directly; it is used
    /// for a test cut whose only purpose is to be judged.
    fn apply_cut(
        &mut self,
        now: f64,
        w: &WindowSample,
        by_latency: bool,
        by_pressure: bool,
        forced: Option<f64>,
    ) -> Decision {
        let dt = w.duration_s.max(1e-3);
        let base = self.effective(w);
        let mut target = base;
        let mut cause = String::new();

        if by_latency {
            let floor = base * self.depth();
            // The model is only as good as the baseline. Without a trusted one,
            // cut by the allowed depth and let the verdict decide what follows.
            let ideal = match self.threshold_ms() {
                Some(thr) if self.trusted => {
                    let capacity = self.capacity.get().unwrap_or(self.rate);
                    Some(capacity * thr / 1000.0)
                }
                _ => None,
            };
            let wanted = match (forced, ideal) {
                (Some(forced), _) => forced,
                (None, Some(ideal)) if self.validated => ideal.min(base * DECISIVE_CUT),
                (None, Some(ideal)) => ideal.max(floor).max(self.episode_floor).min(base * DECISIVE_CUT),
                (None, None) if self.validated => floor,
                (None, None) => floor.max(self.episode_floor).min(base * DECISIVE_CUT),
            };
            target = target.min(wanted);
            cause = match (self.short.get(), self.threshold_ms(), self.baseline.get()) {
                (Some(s), Some(thr), Some(r0)) if s > thr => {
                    format!("latency {s:.1}ms over threshold {thr:.1}ms (baseline {r0:.1}ms)")
                }
                _ => format!("work piling up: {} in flight, {:.0}/s completing", w.inflight, self.rate),
            };
        }
        if by_pressure && self.pressure.value > 1.0 {
            if !by_latency && forced.is_none() {
                if let Some(decision) = self.unmoved_by_cuts() {
                    return decision;
                }
            }
            if self.pressure.sticky {
                self.sticky_level = self.pressure.value;
            }
            let mut factor = 1.0 / self.pressure.value;
            // A thread that is busy all of the time reads the same with a
            // tenth too much work as with ten times too much. Nudging the
            // limit down by what the reading says would take minutes to get
            // out of the second case, with the process unresponsive
            // meanwhile, so the cut is a decisive one, and twice as deep if
            // the last one left the thread as full as it was.
            if self.pressure.full {
                factor = factor.min(DECISIVE_CUT);
                if let Some((level, last)) = self.pressure_cut {
                    if self.pressure.value >= level - PRESSURE_RELIEF {
                        factor = factor.min(last * last);
                    }
                }
            }
            let factor = factor.clamp(self.cfg.max_cut, 0.99);
            if base * factor < target {
                target = base * factor;
                self.pressure_cut = Some((self.pressure.value, factor));
                cause = format!("{} pressure {:.2}", self.pressure.source, self.pressure.value);
                if self.episode.as_ref().is_none_or(|e| e.source != self.pressure.source) {
                    self.episode = Some(Episode {
                        source: self.pressure.source.clone(),
                        level: self.pressure.value,
                        limit: self.limit,
                        occupancy: self.occupancy,
                        rate: self.rate,
                    });
                }
            }
        }
        let target = target.clamp(self.cfg.min_limit, self.cfg.max_limit);

        // Resource readings are sampled about once a second and smoothed, so a
        // pressure cut needs a moment before the reading reflects it. Whether
        // a thread still has no idle time shows sooner, and matters more.
        // Latency cuts are timed by the drain and settle steps in
        // `while_congested`.
        let lag = match (by_pressure, self.pressure.full) {
            (true, true) => 1.0,
            (true, false) => 2.0,
            (false, _) => dt,
        };
        self.phase = Phase::Congested;
        self.hold_until = now + lag;
        self.over = 0;
        self.over_s = 0.0;
        self.backlog_over = 0;
        self.pressure_over = 0;
        self.drained = false;
        self.drain_min = f64::INFINITY;
        self.drain_stale_s = 0.0;
        self.eval_sum = 0.0;
        self.eval_n = 0;
        self.eval_completed = 0;
        self.eval_s = 0.0;
        self.eval_area = 0.0;
        self.eval_windows = 0;
        self.idle_windows = 0;

        let from = self.limit;
        if !self.is_unlimited() && target >= from * NOT_WORTH_CUTTING {
            return self.hold();
        }
        // A cut that follows one still waiting for its verdict is judged
        // together with it, against the state before the first of them.
        let pending = self.cut.take();
        self.cut = Some(match pending {
            Some(p) => Cut { by_latency: p.by_latency || by_latency, ..p },
            None => Cut { occupancy_before: self.occupancy, rate_before: self.rate, by_latency },
        });
        self.limit = target;
        Decision { limit: self.limit, action: Action::Cut { from, to: target, cause } }
    }

    fn while_congested(&mut self, now: f64, w: &WindowSample, fresh: Option<(f64, u32)>, dt: f64) -> Decision {
        // Step 1, drain: work admitted under the old limit has to leave before
        // anything measured says something about the new one.
        if !self.drained {
            if w.max_inflight as f64 > self.limit * 1.1 + 1.0 {
                let seen = w.max_inflight as f64;
                if seen < self.drain_min {
                    self.drain_min = seen;
                    self.drain_stale_s = 0.0;
                } else {
                    self.drain_stale_s += dt;
                }
                let patience = (3.0 * self.short.get().unwrap_or(0.0) / 1000.0).max(5.0);
                if self.drain_stale_s > patience {
                    return self.give_up();
                }
                return self.hold();
            }
            // Step 2, settle: what is in flight now is a mix of old and new
            // work. One turnover of the limit later it is all new.
            self.drained = true;
            let turnover = if self.rate > 0.0 { self.limit / self.rate } else { 10.0 };
            self.hold_until = self.hold_until.max(now + turnover.clamp(dt, 10.0));
        }
        if now < self.hold_until {
            return self.hold();
        }
        // Step 3, measure.
        let pressured = self.pressing();
        if let Some((latency, n)) = fresh {
            self.eval_sum += latency * n as f64;
            self.eval_n += n;
        }
        self.eval_completed += w.completed;
        self.eval_s += dt;
        self.eval_area += w.occupancy() * dt;
        self.eval_windows += 1;
        if w.inflight == 0 && w.completed == 0 {
            self.idle_windows += 1;
        } else {
            self.idle_windows = 0;
        }

        let (verdict, retained) = self.judge();
        let full = self.eval_s >= EVAL_MIN_S && (self.eval_completed >= EVAL_GOOD_SAMPLES || self.eval_s >= EVAL_MAX_S);
        // Throughput that did not fall at all cannot be explained by noise.
        let clear =
            matches!(verdict, Verdict::Justified { .. }) && retained >= 0.9 && self.eval_completed >= EVAL_SAMPLES;
        if !(self.eval_windows >= 2 && self.eval_n > 0 && (full || clear)) {
            // A latency cut that is waiting for its verdict is not interrupted:
            // the verdict is what tells real overload from an external slowdown.
            let awaiting_verdict = self.cut.as_ref().is_some_and(|c| c.by_latency);
            if pressured && !awaiting_verdict {
                return self.apply_cut(now, w, false, true, None);
            }
            if self.idle_windows >= MAX_ACC_WINDOWS {
                return self.recover(None);
            }
            return self.hold();
        }

        // Measured with the backlog drained and the limit held: a steady-state
        // reading at the new limit.
        let observed = self.eval_sum / self.eval_n as f64;
        self.short.reset(observed);
        let slow = self.threshold_ms().is_some_and(|t| observed > t);
        match verdict {
            // The node was not the bottleneck. With too little traffic to tell,
            // the benefit of the doubt goes to the service: no throttling on a
            // guess.
            Verdict::Unjustified | Verdict::Thin => self.rebase(observed),
            // The node was saturated: the cut was right.
            Verdict::Justified { strong } => {
                self.cut = None;
                self.validated = true;
                self.strong = strong;
                self.safe_limit = self.limit;
                if !self.trusted {
                    // No threshold to stop at: keep descending until a cut
                    // costs throughput. That cut gets undone, and the latency
                    // measured below the knee becomes the baseline.
                    return self.apply_cut(now, w, true, pressured, None);
                }
                self.baseline.observe(self.age_clock, observed);
                if slow || pressured {
                    self.apply_cut(now, w, slow, pressured, None)
                } else {
                    self.recover(Some(observed))
                }
            }
            // Measured at a held limit with the backlog gone, so this is a
            // steady-state reference. A test cut can be judged against it.
            Verdict::Shallow { occupancy, rate } => {
                if slow {
                    self.cut = Some(Cut { occupancy_before: occupancy, rate_before: rate, by_latency: true });
                    let test = (occupancy * self.cfg.max_cut).max(self.cfg.min_limit);
                    self.apply_cut(now, w, true, pressured, Some(test))
                } else if pressured {
                    self.apply_cut(now, w, false, true, None)
                } else {
                    self.recover(Some(observed))
                }
            }
            Verdict::NotApplicable => {
                if slow {
                    // Latency became a problem during a pressure episode.
                    self.cut = None;
                    self.safe_limit = self.limit;
                    self.validated = false;
                    self.strong = false;
                    self.episode_floor = self.effective(w) * self.depth();
                    self.apply_cut(now, w, true, pressured, None)
                } else if pressured {
                    self.apply_cut(now, w, false, true, None)
                } else {
                    self.recover(Some(observed))
                }
            }
        }
    }

    /// Did throughput hold up when concurrency was cut?
    ///
    /// Past the knee extra concurrency only queues, so removing it costs no
    /// throughput. Before the knee throughput is proportional to concurrency,
    /// so it falls by as much as was cut. Throughput is current, unlike latency
    /// samples, which describe work admitted a while ago.
    ///
    /// Returns the verdict and the share of throughput retained, on a scale
    /// where 0 is "fell in proportion" and 1 is "did not fall".
    fn judge(&self) -> (Verdict, f64) {
        let cut = match self.cut.as_ref() {
            Some(cut) if cut.by_latency && cut.occupancy_before > 0.0 => cut,
            _ => return (Verdict::NotApplicable, 0.0),
        };
        let seconds = self.eval_s.max(1e-9);
        let enough = EVAL_SAMPLES as f64 / 2.0;
        // A quiet service must not be mistaken for one that lost throughput:
        // judge only if completions were to be expected, or happened anyway.
        if cut.rate_before * seconds < enough && (self.eval_completed as f64) < enough {
            return (Verdict::Thin, 0.0);
        }
        // Measured, not assumed: if demand went away, in-flight is below the
        // limit and that is the concurrency throughput is compared against.
        let occupancy = self.eval_area / seconds;
        let rate = self.eval_completed as f64 / seconds;
        let share = occupancy / cut.occupancy_before;
        if share > JUDGEABLE_CUT {
            return (Verdict::Shallow { occupancy, rate }, 0.0);
        }
        if cut.rate_before <= 0.0 {
            return (Verdict::Justified { strong: true }, 1.0);
        }
        let retained = (rate / cut.rate_before - share) / (1.0 - share);
        let verdict = if retained < UNRESPONSIVE {
            Verdict::Unjustified
        } else {
            Verdict::Justified { strong: retained >= HELD }
        };
        (verdict, retained)
    }

    fn leave_congestion(&mut self) {
        self.phase = if self.is_unlimited() { Phase::Open } else { Phase::Steady };
        self.cut = None;
        self.validated = false;
        self.strong = false;
        self.over = 0;
        self.over_s = 0.0;
        self.backlog_over = 0;
        self.pressure_over = 0;
    }

    fn recover(&mut self, observed: Option<f64>) -> Decision {
        if let Some(latency) = observed {
            self.short.reset(latency);
        }
        self.leave_congestion();
        Decision { limit: self.limit, action: Action::Recovered }
    }

    fn rebase(&mut self, observed: f64) -> Decision {
        self.baseline.reset(self.age_clock, observed);
        self.mid.reset(observed);
        self.short.reset(observed);
        self.trusted = true;
        self.limit = self.safe_limit;
        self.leave_congestion();
        Decision { limit: self.limit, action: Action::Rebase { baseline_ms: observed, restored: self.limit } }
    }

    fn give_up(&mut self) -> Decision {
        // In-flight that does not drain does not obey Little's law, so the
        // backlog heuristic cannot be used for this pool.
        self.backlog_enabled = false;
        self.limit = self.safe_limit;
        self.leave_congestion();
        Decision { limit: self.limit, action: Action::GaveUp { restored: self.limit } }
    }

    fn maybe_grow(&mut self, w: &WindowSample, gradient: f64, threshold: Option<f64>, dt: f64) -> Decision {
        if self.is_unlimited() || self.limit >= self.cfg.max_limit {
            return self.hold();
        }
        let whole = self.limit.floor().max(1.0);
        let busy = w.rejected > 0 || w.max_inflight as f64 >= self.cfg.busy_fraction * whole;
        if !busy {
            return self.hold();
        }
        // Headroom is 1 at the baseline latency and 0 at the threshold.
        let by_latency = match (threshold, self.baseline.get()) {
            (Some(t), Some(r0)) if gradient.is_finite() && t > r0 => {
                ((gradient - 1.0) / (t / r0 - 1.0)).clamp(0.0, 1.0)
            }
            (Some(_), Some(_)) if gradient.is_finite() => {
                if gradient > 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
            _ => 1.0,
        };
        // Squared: resource readings trail the limit by a second or so, and
        // growth that only slows in proportion to the distance left closes
        // that distance faster than the reading can show it.
        let by_pressure =
            if self.ignoring() { 1.0 } else { ((GROWTH_CEILING - self.pressure.value) / 0.2).clamp(0.0, 1.0).powi(2) };
        let headroom = by_latency.min(by_pressure);
        if by_latency <= 0.05 || by_pressure <= 0.0 {
            return self.hold();
        }
        let from = self.limit;
        let step = (from * self.cfg.growth_per_s * dt).max(2.0 * dt) * headroom;
        // The reading belongs to the limit of a moment ago. Set against that
        // one, it says how much fits under the ceiling; set against the limit
        // growth has reached since, it would promise room that is already
        // taken, and growth would run through the line before the reading
        // caught up.
        let fits = if self.ignoring() || self.pressure.value <= 0.0 {
            f64::INFINITY
        } else {
            self.seen_limit * GROWTH_CEILING / self.pressure.value
        };
        let to = (from + step).min(self.cfg.max_limit).min(fits);
        if to <= from {
            return self.hold();
        }
        self.limit = to;
        Decision { limit: self.limit, action: Action::Grow { from, to } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(completed: u32, latency_ms: f64, inflight: u32) -> WindowSample {
        WindowSample {
            duration_s: 0.5,
            completed,
            latency_ms,
            inflight,
            avg_inflight: inflight as f64,
            max_inflight: inflight,
            rejected: 0,
        }
    }

    fn run(l: &mut Limiter, t: &mut f64, n: usize, w: WindowSample, p: &Pressure) -> Decision {
        let mut last = l.hold();
        for _ in 0..n {
            *t += w.duration_s;
            last = l.update(*t, &w, p);
        }
        last
    }

    #[test]
    fn starts_open_and_stays_open_while_healthy() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        run(&mut l, &mut t, 200, window(100, 20.0, 4), &Pressure::none());
        assert_eq!(l.phase(), Phase::Open);
        assert_eq!(l.limit(), None);
    }

    #[test]
    fn rising_latency_closes_the_limit() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        // 200 rps at 20 ms: about 4 in flight.
        run(&mut l, &mut t, 20, window(100, 20.0, 4), &Pressure::none());
        // Saturated: still 200 rps, but 40 in flight and 200 ms.
        run(&mut l, &mut t, 6, window(100, 200.0, 40), &Pressure::none());
        assert_eq!(l.phase(), Phase::Congested);
        let limit = l.limit().expect("limited");
        assert!((4..=20).contains(&limit), "limit {limit}");
    }

    #[test]
    fn pressure_cuts_without_any_latency_signal() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        run(&mut l, &mut t, 10, window(100, 20.0, 50), &Pressure::none());
        run(&mut l, &mut t, 3, window(100, 20.0, 50), &Pressure::new(1.5, "memory"));
        let limit = l.limit().expect("limited");
        assert!((30..=36).contains(&limit), "limit {limit}");
    }

    #[test]
    fn sticky_pressure_cuts_once_per_rise_and_never_starves() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        run(&mut l, &mut t, 10, window(100, 20.0, 50), &Pressure::none());
        // Memory crosses its target and then stays put, as it does when a
        // runtime keeps what it once used.
        let high = Pressure::sticky(1.3, "memory");
        run(&mut l, &mut t, 3, window(100, 20.0, 50), &high);
        let first = l.limit().expect("limited");
        assert!((36..=40).contains(&first), "limit {first}");
        // Five minutes at the same level, with traffic at the limit: no
        // further cut, and no growth while the pressure is there.
        for _ in 0..600 {
            let inflight = l.limit().unwrap();
            t += 0.5;
            l.update(t, &window(inflight * 25, 20.0, inflight), &high);
        }
        assert_eq!(l.limit(), Some(first));
        // It climbs: that is a reason to cut again.
        run(&mut l, &mut t, 6, window(first * 25, 20.0, first), &Pressure::sticky(1.5, "memory"));
        let second = l.limit().unwrap();
        assert!(second < first, "limit {second} after a further rise");
        // The reading goes away (no new high for a while): growth resumes.
        for _ in 0..10 {
            let inflight = l.limit().unwrap();
            t += 0.5;
            l.update(t, &window(inflight * 25, 20.0, inflight), &Pressure::none());
        }
        assert!(l.limit().unwrap() > first, "limit {:?} after the pressure cleared", l.limit());
    }

    #[test]
    fn pressure_that_cuts_do_not_move_is_ignored_and_the_limit_restored() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        // Healthy at any concurrency: 20 ms each, so throughput follows
        // in-flight. Demand is 50 at a time.
        let step = |l: &mut Limiter, t: &mut f64, p: &Pressure| {
            let inflight = l.limit().map_or(50, |limit| limit.min(50));
            *t += 0.5;
            l.update(*t, &window(inflight * 25, 20.0, inflight), p).action
        };
        for _ in 0..10 {
            step(&mut l, &mut t, &Pressure::none());
        }
        // CPU kept busy by something other than the work in flight (collector
        // threads, a background job): the reading does not care about load.
        let busy = Pressure::new(1.05, "cpu");
        let mut lowest = 50;
        let mut verdict = None;
        for _ in 0..120 {
            let action = step(&mut l, &mut t, &busy);
            lowest = lowest.min(l.limit().unwrap_or(50));
            if let Action::Unmoved { source, restored, .. } = action {
                verdict = Some((source, restored));
                break;
            }
        }
        let (source, restored) = verdict.expect("the cuts were found to be pointless");
        assert_eq!(source, "cpu");
        assert!(restored >= crate::UNLIMITED);
        assert_eq!(l.limit(), None);
        // It took cutting far enough to see throughput fall, and no further.
        assert!((25..=40).contains(&lowest), "lowest limit {lowest}");
        // The same reading is left alone from here on.
        for _ in 0..240 {
            step(&mut l, &mut t, &busy);
        }
        assert_eq!(l.limit(), None);
        // If it climbs, it is taken seriously again.
        for _ in 0..4 {
            step(&mut l, &mut t, &Pressure::new(1.12, "cpu"));
        }
        assert!(l.limit().is_some());
    }

    #[test]
    fn pressure_on_a_saturated_node_keeps_being_acted_on() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        // The node does 1000/s however much is in flight above 20; more than
        // that only queues, and keeps the CPU over its target.
        let mut unmoved = false;
        for i in 0..200 {
            let inflight = l.limit().map_or(50, |limit| limit.min(50));
            let rate = inflight.min(20) * 50;
            let latency = inflight as f64 * 1000.0 / rate as f64;
            let pressure =
                if i >= 10 && inflight > 20 { Pressure::new(1.05, "cpu") } else { Pressure::new(0.9, "cpu") };
            t += 0.5;
            unmoved |=
                matches!(l.update(t, &window(rate / 2, latency, inflight), &pressure).action, Action::Unmoved { .. });
        }
        assert!(!unmoved);
        let limit = l.limit().expect("limited");
        assert!((18..=24).contains(&limit), "limit {limit}");
    }

    #[test]
    fn a_thread_that_is_full_is_brought_down_in_a_few_cuts() {
        let mut l = Limiter::new(LimiterConfig::for_profile(Profile::Latency));
        let mut t = 0.0;
        // One thread, 1 ms of it per unit of work and 24 ms of waiting: 25
        // units fill it. The service starts 96 at once, so the thread is
        // busy all of the time and its reading (1 / 0.9) cannot say that the
        // load is nearly four times what it can carry.
        let mut cuts = 0;
        let mut seconds_full = 0.0;
        let mut lowest = 96;
        for _ in 0..80 {
            let inflight = l.limit().map_or(96, |limit| limit.min(96));
            let busy = (inflight as f64 / 25.0).min(1.0);
            let rate = busy * 1000.0;
            let latency = inflight as f64 * 1000.0 / rate;
            let pressure = if busy >= 0.99 {
                Pressure::full(busy / 0.9, "main_thread")
            } else {
                Pressure::new(busy / 0.9, "main_thread")
            };
            t += 0.25;
            if busy >= 0.99 {
                seconds_full += 0.25;
            }
            let decision = l.update(t, &window((rate * 0.25) as u32, latency, inflight), &pressure);
            if matches!(decision.action, Action::Cut { .. }) {
                cuts += 1;
            }
            lowest = lowest.min(l.limit().unwrap_or(96));
        }
        assert!(cuts <= 5, "{cuts} cuts");
        assert!(seconds_full <= 9.0, "full for {seconds_full} s");
        // Deep enough to free the thread, not so deep that it sits idle.
        assert!(lowest >= 10, "lowest limit {lowest}");
        let limit = l.limit().expect("limited");
        assert!((19..=24).contains(&limit), "limit {limit}");
    }

    /// One thread that every unit of work needs for a moment after waiting
    /// 24 ms, read the way the real one is: smoothed, so that the reading
    /// crosses its line before it reaches the top, and trails the limit.
    struct Thread {
        target: f64,
        reading: f64,
    }

    impl Thread {
        fn new(target: f64) -> Self {
            Self { target, reading: 0.0 }
        }

        /// A quarter of a second with `inflight` units, each needing the
        /// thread for `on_thread_ms`.
        fn window(&mut self, inflight: u32, on_thread_ms: f64) -> (WindowSample, Pressure) {
            let fill = (24.0 + on_thread_ms) / on_thread_ms;
            let busy = (inflight as f64 / fill).min(1.0);
            let rate = busy * 1000.0 / on_thread_ms;
            self.reading += 0.3 * (busy - self.reading);
            let pressure = if self.is_full() {
                Pressure::full(self.reading / self.target, "main_thread")
            } else {
                Pressure::new(self.reading / self.target, "main_thread")
            };
            let sample = WindowSample {
                duration_s: 0.25,
                ..window((rate * 0.25) as u32, inflight as f64 * 1000.0 / rate, inflight)
            };
            (sample, pressure)
        }

        fn is_full(&self) -> bool {
            self.reading >= 0.97
        }
    }

    #[test]
    fn growth_does_not_run_past_a_reading_that_trails_it() {
        // `balanced` accepts twice the usual latency, so latency stays out
        // of this and the thread's own reading has to do the work.
        let mut l = Limiter::new(LimiterConfig::for_profile(Profile::Balanced));
        let mut thread = Thread::new(0.95);
        let mut t = 0.0;
        let mut late_cuts = Vec::new();
        let mut seconds_full = 0.0;
        for step in 0..280 {
            // Half a millisecond of the thread per unit, then a whole one:
            // 49 units fill it at first, 25 after that.
            let heavier = step >= 120;
            let inflight = l.limit().map_or(96, |limit| limit.min(96));
            let (sample, pressure) = thread.window(inflight, if heavier { 1.0 } else { 0.5 });
            t += 0.25;
            if heavier && thread.is_full() {
                seconds_full += 0.25;
            }
            let decision = l.update(t, &sample, &pressure);
            if let (true, Action::Cut { from, to, .. }) = (step >= 150, &decision.action) {
                late_cuts.push(to / from);
            }
            if step == 119 {
                let limit = l.limit().expect("limited");
                assert!((40..=48).contains(&limit), "limit {limit} with the lighter work");
            }
        }
        // Once it has come down for the heavier work it stays: growing back
        // into a full thread, to be cut by a third again, is not holding it.
        assert!(late_cuts.iter().all(|share| *share > 0.9), "{late_cuts:?}");
        assert!(seconds_full <= 4.0, "full for {seconds_full} s");
        let limit = l.limit().expect("limited");
        assert!((20..=24).contains(&limit), "limit {limit}");
    }

    #[test]
    fn a_thread_that_stays_full_while_throughput_falls_is_still_cut() {
        let mut l = Limiter::new(LimiterConfig::for_profile(Profile::Balanced));
        let mut thread = Thread::new(0.95);
        let mut t = 0.0;
        let mut unmoved = 0;
        let mut seconds_full = 0.0;
        for step in 0..280 {
            // The work doubles, and three seconds later, while the limit is
            // on its way down, the machine gives the thread half a CPU. The
            // thread stays full through the first cuts and throughput halves,
            // which is what a reading that the work does not cause looks
            // like. It is the work all the same: 12 units now fill the thread.
            let on_thread_ms = match step {
                0..120 => 0.5,
                120..132 => 1.0,
                _ => 2.0,
            };
            let inflight = l.limit().map_or(96, |limit| limit.min(96));
            let (sample, pressure) = thread.window(inflight, on_thread_ms);
            t += 0.25;
            if step >= 132 && thread.is_full() {
                seconds_full += 0.25;
            }
            if matches!(l.update(t, &sample, &pressure).action, Action::Unmoved { .. }) {
                unmoved += 1;
            }
        }
        assert_eq!(unmoved, 0);
        assert!(seconds_full <= 5.0, "full for {seconds_full} s");
        let limit = l.limit().expect("limited");
        assert!((9..=12).contains(&limit), "limit {limit}");
    }

    #[test]
    fn a_thread_that_is_full_whatever_is_cut_is_left_alone_in_the_end() {
        let mut l = Limiter::new(LimiterConfig::for_profile(Profile::Balanced));
        let mut t = 0.0;
        // Something else in the process keeps the thread busy. The pool's
        // work gets through at the pace its concurrency allows.
        let full = Pressure::full(1.0 / 0.95, "main_thread");
        let mut restored = None;
        let mut lowest = 40;
        for _ in 0..80 {
            let inflight = l.limit().map_or(40, |limit| limit.min(40));
            t += 0.25;
            let sample = WindowSample { duration_s: 0.25, ..window(inflight * 10, 25.0, inflight) };
            if let Action::Unmoved { restored: to, .. } = l.update(t, &sample, &full).action {
                restored = Some(to);
            }
            lowest = lowest.min(l.limit().unwrap_or(40));
        }
        // It took a deep cut to find out, and the limit is back where it was.
        assert!(lowest <= 12, "lowest limit {lowest}");
        assert!(restored.is_some());
        assert!(l.limit().is_none_or(|limit| limit >= 40), "limit {:?}", l.limit());
    }

    #[test]
    fn a_node_whose_cpu_is_full_is_still_only_nudged() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        // Many threads, all busy: latency is what says how far over the node
        // is, and the CPU reading only trims the limit towards its target.
        let cpu = Pressure::new(1.05, "cpu");
        let mut limits = vec![200.0];
        for _ in 0..40 {
            let inflight = l.limit().map_or(200, |limit| limit.min(200));
            t += 0.25;
            if let Action::Cut { to, .. } = l.update(t, &window(250, inflight as f64, inflight), &cpu).action {
                limits.push(to);
            }
        }
        assert!(limits.len() >= 3, "{limits:?}");
        assert!(limits.windows(2).all(|w| w[1] / w[0] >= 0.94), "{limits:?}");
    }

    #[test]
    fn pressure_on_an_idle_pool_does_nothing() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        run(&mut l, &mut t, 10, window(0, 0.0, 0), &Pressure::new(1.8, "cpu"));
        assert_eq!(l.limit(), None);
    }

    #[test]
    fn grows_while_binding_and_healthy_then_stops_at_the_cap() {
        let mut cfg = LimiterConfig::default();
        cfg.initial_limit = Some(10.0);
        cfg.max_limit = 40.0;
        let mut l = Limiter::new(cfg);
        let mut t = 0.0;
        for _ in 0..200 {
            // Healthy at any concurrency: 20 ms each, so throughput follows
            // in-flight (Little's law).
            let inflight = l.limit().unwrap();
            t += 0.5;
            l.update(t, &window(inflight * 25, 20.0, inflight), &Pressure::none());
        }
        assert_eq!(l.limit(), Some(40));
    }

    #[test]
    fn does_not_grow_when_the_limit_is_not_binding() {
        let mut cfg = LimiterConfig::default();
        cfg.initial_limit = Some(100.0);
        let mut l = Limiter::new(cfg);
        let mut t = 0.0;
        run(&mut l, &mut t, 100, window(100, 20.0, 10), &Pressure::none());
        assert_eq!(l.limit(), Some(100));
    }

    #[test]
    fn respects_min_limit() {
        let mut cfg = LimiterConfig::default();
        cfg.min_limit = 3.0;
        let mut l = Limiter::new(cfg);
        let mut t = 0.0;
        run(&mut l, &mut t, 10, window(50, 10.0, 6), &Pressure::none());
        run(&mut l, &mut t, 60, window(50, 10.0, 6), &Pressure::new(5.0, "heap"));
        assert_eq!(l.limit(), Some(3));
    }

    #[test]
    fn absolute_latency_target_applies_without_a_baseline_breach() {
        let mut cfg = LimiterConfig::default();
        cfg.latency_target_ms = Some(50.0);
        let mut l = Limiter::new(cfg);
        let mut t = 0.0;
        // Baseline is 40 ms, so the relative threshold would be 80 ms.
        run(&mut l, &mut t, 20, window(100, 40.0, 8), &Pressure::none());
        run(&mut l, &mut t, 6, window(100, 70.0, 14), &Pressure::none());
        assert!(l.limit().is_some());
    }

    #[test]
    fn stall_is_treated_as_congestion() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        run(&mut l, &mut t, 20, window(100, 20.0, 4), &Pressure::none());
        // Nothing completes for 5 seconds while 30 requests sit in flight.
        run(&mut l, &mut t, 10, window(0, 0.0, 30), &Pressure::none());
        assert!(l.limit().is_some(), "a stall must close the limit");
    }

    #[test]
    fn a_crash_lowers_the_limit_below_what_was_in_flight() {
        let mut l = Limiter::new(LimiterConfig::default());
        let d = l.on_crash(300);
        assert_eq!(l.limit(), Some(150));
        assert!(matches!(d.action, Action::Cut { .. }));
        // A later crash with less in flight than the limit allows lowers it again.
        l.on_crash(100);
        assert_eq!(l.limit(), Some(50));
        // A crash with nothing in flight says nothing about load.
        l.on_crash(0);
        assert_eq!(l.limit(), Some(50));
    }

    #[test]
    fn a_latency_cut_is_decisive() {
        let mut l = Limiter::new(LimiterConfig::default());
        let mut t = 0.0;
        run(&mut l, &mut t, 20, window(100, 20.0, 4), &Pressure::none());
        // Slightly over the 40 ms threshold with 9 in flight at 200 rps.
        let d = run(&mut l, &mut t, 8, window(100, 45.0, 9), &Pressure::none());
        let limit = l.limit().expect("limited") as f64;
        assert!(limit <= 0.7 * 9.0 + 1e-9, "limit {limit} after {d:?}");
    }

    #[test]
    fn restore_starts_limited() {
        let mut l = Limiter::new(LimiterConfig::default());
        l.restore(64.0);
        assert_eq!(l.limit(), Some(64));
        assert_eq!(l.phase(), Phase::Steady);
    }

    #[test]
    fn priority_ceilings() {
        assert_eq!(Priority::Normal.ceiling(100), 100);
        assert_eq!(Priority::Low.ceiling(100), 80);
        assert_eq!(Priority::Critical.ceiling(100), 110);
        assert_eq!(Priority::Low.ceiling(1), 1);
        assert_eq!(Priority::Critical.ceiling(1), 2);
    }
}
