//! Resource pressure: turns raw readings (CPU, memory, runtime health) into one
//! number the limiter can act on. `1.0` means "at the target"; above it the
//! limiter backs off, below it there is room to grow.
//!
//! Latency tells us about queueing relative to a learned baseline. These
//! signals are absolute, so they anchor the limiter when the baseline is not
//! trustworthy yet and they catch failure modes latency cannot see coming, such
//! as a heap that is about to run out.

use crate::limiter::Profile;

/// Raw readings. `None` means "not available on this platform or not reported".
#[derive(Clone, Debug, Default)]
pub struct Signals {
    /// Share of the CPU this node or cgroup may use that is in use, `0..=1`.
    pub cpu: Option<f64>,
    /// Share of the memory limit in use, `0..=1`.
    pub memory: Option<f64>,
    /// Linux PSI `some avg10` for CPU as a fraction: time runnable tasks spent waiting.
    pub cpu_stall: Option<f64>,
    /// Linux PSI `some avg10` for memory as a fraction: time lost to reclaim.
    pub memory_stall: Option<f64>,
    /// Event-loop delay (p99, ms) reported by single-threaded runtimes.
    pub event_loop_delay_ms: Option<f64>,
    /// Event-loop utilization, `0..=1`.
    pub event_loop_util: Option<f64>,
    /// Share of the time the one thread that all of a process's work passes
    /// through is busy with that work: the event loop of a single-threaded
    /// runtime, with garbage collection taken out. `0..=1`.
    pub main_thread: Option<f64>,
    /// Share of the runtime's own heap limit in use (V8 heap, JVM heap), `0..=1`.
    pub heap: Option<f64>,
    /// Share of wall time spent in garbage collection, `0..=1`.
    pub gc: Option<f64>,
    /// Application-defined signals, already normalised so `1.0` is the target.
    pub custom: Vec<(String, f64)>,
}

/// Where each signal reaches pressure `1.0`.
#[derive(Clone, Debug)]
pub struct Targets {
    pub cpu: f64,
    pub memory: f64,
    pub cpu_stall: f64,
    pub memory_stall: f64,
    pub event_loop_delay_ms: f64,
    pub main_thread: f64,
    pub heap: f64,
}

impl Targets {
    pub fn for_profile(profile: Profile) -> Self {
        match profile {
            Profile::Latency => Self {
                cpu: 0.90,
                memory: 0.85,
                cpu_stall: 0.25,
                memory_stall: 0.10,
                event_loop_delay_ms: 75.0,
                main_thread: 0.90,
                heap: 0.85,
            },
            Profile::Balanced => Self {
                cpu: 0.95,
                memory: 0.85,
                cpu_stall: 0.40,
                memory_stall: 0.15,
                event_loop_delay_ms: 150.0,
                main_thread: 0.95,
                heap: 0.85,
            },
            // Workers are allowed to pin the CPU: utilization can never exceed
            // a target of 1.0, so only stalls, memory and latency restrain them.
            Profile::Throughput => Self {
                cpu: 1.0,
                memory: 0.88,
                cpu_stall: 0.60,
                memory_stall: 0.20,
                event_loop_delay_ms: 500.0,
                main_thread: 1.0,
                heap: 0.88,
            },
        }
    }
}

/// The most constraining signal and how far it is from its target.
#[derive(Clone, Debug, PartialEq)]
pub struct Pressure {
    pub value: f64,
    pub source: String,
    /// The reading does not come back down when load does (memory that a
    /// runtime keeps once it has it). Cutting again because it is still high
    /// would throttle the service for nothing; only a further rise counts.
    pub sticky: bool,
    /// The one thread that all of a process's work passes through had no
    /// idle time left. Such a reading is at the top of its range: it says
    /// that the process is over, not by how much, so the cut it calls for is
    /// a decisive one.
    pub full: bool,
}

impl Pressure {
    pub fn none() -> Self {
        Self { value: 0.0, source: String::new(), sticky: false, full: false }
    }

    pub fn new(value: f64, source: &str) -> Self {
        Self { value, source: source.to_string(), sticky: false, full: false }
    }

    pub fn sticky(value: f64, source: &str) -> Self {
        Self { value, source: source.to_string(), sticky: true, full: false }
    }

    /// The reading of a thread with no idle time left.
    pub fn full(value: f64, source: &str) -> Self {
        Self { value, source: source.to_string(), sticky: false, full: true }
    }
}

/// Share of the time a thread is busy from which it counts as having no idle
/// time left. Readings are smoothed over about a second, so they approach 1
/// and take a while to get there.
const FULL: f64 = 0.97;

/// Tells growth from level, for a reading that stays where load once pushed
/// it.
///
/// Most runtimes keep memory they have used: a JVM does not shrink its heap,
/// Python and Go give pages back late or never. Such a process can sit at 90%
/// of its memory limit all day and be perfectly healthy, so the level alone is
/// no reason to hold work back. Memory that is climbing is: the limit is
/// getting closer, and how much work is in flight is what drives it.
///
/// `observe` passes the level on while it is at a new high, and for a while
/// after, so that the limiter does not grow straight back into the climb it
/// just stopped. Otherwise it returns `None`: nothing to act on.
#[derive(Clone, Debug, Default)]
pub struct Rising {
    /// `(time, level)`, at most one every `SAMPLE_S`.
    history: std::collections::VecDeque<(f64, f64)>,
    active_until: f64,
}

impl Rising {
    /// How far back a high is remembered.
    const HORIZON_S: f64 = 60.0;
    /// Highs more recent than this are part of the climb being judged.
    const LAG_S: f64 = 5.0;
    /// Smallest rise that counts, as a share of the limit.
    const STEP: f64 = 0.005;
    /// How long after the last new high the level still counts.
    const HOLD_S: f64 = 60.0;
    const SAMPLE_S: f64 = 0.5;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, now: f64, level: f64) -> Option<f64> {
        while self.history.front().is_some_and(|(t, _)| now - t > Self::HORIZON_S) {
            self.history.pop_front();
        }
        let settled = self
            .history
            .iter()
            .filter(|(t, _)| now - t >= Self::LAG_S)
            .map(|(_, l)| *l)
            .fold(f64::NEG_INFINITY, f64::max);
        // Too young to have a settled past: compare with where it started.
        let reference = if settled.is_finite() { Some(settled) } else { self.history.front().map(|(_, l)| *l) };
        if reference.is_some_and(|r| level > r + Self::STEP) {
            self.active_until = now + Self::HOLD_S;
        }
        if self.history.back().is_none_or(|(t, _)| now - t >= Self::SAMPLE_S) {
            self.history.push_back((now, level));
        }
        (now < self.active_until).then_some(level)
    }
}

/// Simple ratio: fine for signals that degrade gradually.
fn ratio(value: f64, target: f64) -> f64 {
    if target <= 0.0 {
        0.0
    } else {
        value / target
    }
}

/// For signals with a cliff at 1.0 (memory, heap): pressure is `value / target`
/// up to the target, then climbs linearly so that the hard limit maps to 2.0,
/// which makes the limiter halve concurrency as the cliff gets close.
fn cliff(value: f64, target: f64) -> f64 {
    if value <= target || target >= 1.0 {
        ratio(value, target)
    } else {
        1.0 + (value - target) / (1.0 - target)
    }
}

/// Combines the readings into the single most constraining pressure.
pub fn evaluate(s: &Signals, t: &Targets) -> Pressure {
    let mut best = Pressure::none();
    let mut consider = |value: Option<f64>, name: &str, f: &dyn Fn(f64) -> f64| {
        if let Some(v) = value.filter(|v| v.is_finite()) {
            let p = f(v);
            if p > best.value {
                best = Pressure::new(p, name);
                best.sticky = name == "memory";
            }
        }
    };
    // Utilization cannot exceed 1, so these top out just above 1.0 and only
    // nudge the limit down. For a service with many threads that is enough:
    // how far past saturation the node is shows up in latency and in the
    // stall signals, which do the heavy lifting.
    consider(s.cpu, "cpu", &|v| ratio(v, t.cpu));
    consider(s.memory, "memory", &|v| cliff(v, t.memory));
    consider(s.cpu_stall, "cpu_stall", &|v| ratio(v, t.cpu_stall));
    consider(s.memory_stall, "memory_stall", &|v| ratio(v, t.memory_stall));
    consider(s.event_loop_delay_ms, "event_loop_delay", &|v| ratio(v, t.event_loop_delay_ms));
    // A process whose work all passes through one thread is full when that
    // thread is, however many CPUs the machine has: the node-wide reading
    // above never shows it. The raw event loop utilization is not used for
    // this, and neither is time spent collecting garbage: V8 fills idle loop
    // time with collector work when a process allocates heavily, and such a
    // loop reads 100% busy at half its real capacity. The reading here has
    // collector time taken out.
    consider(s.main_thread, "main_thread", &|v| ratio(v, t.main_thread));
    consider(s.heap, "heap", &|v| cliff(v, t.heap));
    for (name, v) in &s.custom {
        consider(Some(*v), name, &|v| v);
    }
    // A process whose work passes through one thread has nothing else to
    // show how far over it is: once that thread has no idle time left,
    // everything queues behind it and the reading stays at its ceiling.
    // Judged with collector time left in: a loop with no idle time has none,
    // whatever filled it.
    let over = s.main_thread.is_some_and(|v| ratio(v, t.main_thread) > 1.0);
    best.full = over && s.event_loop_util.or(s.main_thread).is_some_and(|v| v >= FULL);
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_that_sits_high_is_not_pressure_but_memory_that_climbs_is() {
        let mut r = Rising::new();
        let mut t = 0.0;
        // A runtime that took its memory long ago: 92%, flat, for ten minutes.
        while t < 600.0 {
            assert_eq!(r.observe(t, 0.92), None, "flat at t={t}");
            t += 1.0;
        }
        // It starts to climb: that counts at once, and for a while after it stops.
        assert_eq!(r.observe(t, 0.93), Some(0.93));
        for _ in 0..30 {
            t += 1.0;
            assert_eq!(r.observe(t, 0.93), Some(0.93));
        }
        // No new high for a minute: it is the new normal.
        t += 60.0;
        assert_eq!(r.observe(t, 0.93), None);
        // Falling back and wobbling below the old high is not a climb.
        t += 1.0;
        assert_eq!(r.observe(t, 0.90), None);
        t += 1.0;
        assert_eq!(r.observe(t, 0.925), None);
    }

    #[test]
    fn a_reading_at_its_ceiling_is_marked_as_such() {
        let t = Targets::for_profile(Profile::Latency);
        let busy = Signals { main_thread: Some(0.95), event_loop_util: Some(0.96), ..Default::default() };
        let p = evaluate(&busy, &t);
        assert_eq!((p.source.as_str(), p.full), ("main_thread", false));
        // No idle time left, part of it spent collecting garbage.
        let full = Signals { main_thread: Some(0.93), event_loop_util: Some(1.0), ..Default::default() };
        let p = evaluate(&full, &t);
        assert_eq!((p.source.as_str(), p.full), ("main_thread", true));
        // Without a runtime's own reading, the thread's CPU time says it.
        let thread = Signals { main_thread: Some(1.0), ..Default::default() };
        assert!(evaluate(&thread, &t).full);
        // It holds whichever reading happens to be the highest.
        let both = Signals { cpu: Some(1.02), main_thread: Some(1.0), ..Default::default() };
        let p = evaluate(&both, &t);
        assert_eq!((p.source.as_str(), p.full), ("cpu", true));
        // A node's CPU at its ceiling is not the same thing: with many
        // threads, latency shows how far over the node is.
        let cpu = Signals { cpu: Some(1.0), ..Default::default() };
        assert!(!evaluate(&cpu, &t).full);
        // Where a full thread is accepted, it calls for nothing.
        let worker = Targets::for_profile(Profile::Throughput);
        assert!(!evaluate(&thread, &worker).full);
    }

    #[test]
    fn a_climb_right_after_start_counts() {
        let mut r = Rising::new();
        assert_eq!(r.observe(0.0, 0.30), None);
        assert_eq!(r.observe(0.25, 0.50), Some(0.50));
        assert_eq!(r.observe(0.50, 0.95), Some(0.95));
    }

    #[test]
    fn only_memory_is_sticky() {
        let t = Targets::for_profile(Profile::Balanced);
        let memory = evaluate(&Signals { memory: Some(0.95), ..Default::default() }, &t);
        assert!(memory.sticky && memory.source == "memory");
        let heap = evaluate(&Signals { memory: Some(0.5), heap: Some(0.95), ..Default::default() }, &t);
        assert!(!heap.sticky && heap.source == "heap");
    }

    #[test]
    fn a_full_main_thread_is_pressure_however_idle_the_machine_is() {
        // One event loop at 97% on a machine that is 8% busy.
        let s = Signals { cpu: Some(0.08), main_thread: Some(0.97), ..Default::default() };
        let p = evaluate(&s, &Targets::for_profile(Profile::Latency));
        assert_eq!(p.source, "main_thread");
        assert!((p.value - 0.97 / 0.90).abs() < 1e-9);
        // Under the line there is nothing to act on.
        let calm = Signals { main_thread: Some(0.80), ..Default::default() };
        assert!(evaluate(&calm, &Targets::for_profile(Profile::Latency)).value < 1.0);
        // Background workers may keep their thread busy all the time.
        assert!(evaluate(&s, &Targets::for_profile(Profile::Throughput)).value <= 1.0);
    }

    #[test]
    fn no_signals_means_no_pressure() {
        let p = evaluate(&Signals::default(), &Targets::for_profile(Profile::Balanced));
        assert_eq!(p.value, 0.0);
    }

    #[test]
    fn picks_the_most_constraining_signal() {
        let t = Targets::for_profile(Profile::Latency);
        let s = Signals { cpu: Some(0.45), memory: Some(0.80), event_loop_delay_ms: Some(150.0), ..Default::default() };
        let p = evaluate(&s, &t);
        assert_eq!(p.source, "event_loop_delay");
        assert!((p.value - 2.0).abs() < 1e-9);
    }

    #[test]
    fn memory_ramps_to_two_at_the_limit() {
        let t = Targets::for_profile(Profile::Balanced);
        let at = |m: f64| evaluate(&Signals { memory: Some(m), ..Default::default() }, &t).value;
        assert!(at(0.50) < 1.0);
        assert!((at(0.85) - 1.0).abs() < 1e-9);
        assert!((at(0.925) - 1.5).abs() < 1e-9);
        assert!((at(1.0) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn throughput_profile_tolerates_a_pinned_cpu() {
        let t = Targets::for_profile(Profile::Throughput);
        let p = evaluate(&Signals { cpu: Some(1.0), ..Default::default() }, &t);
        assert!(p.value <= 1.0);
    }

    #[test]
    fn custom_signals_participate() {
        let t = Targets::for_profile(Profile::Balanced);
        let s = Signals { cpu: Some(0.2), custom: vec![("db_pool".into(), 1.3)], ..Default::default() };
        let p = evaluate(&s, &t);
        assert_eq!(p.source, "db_pool");
    }
}
