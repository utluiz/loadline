//! A pool is one class of work with its own limit: the HTTP requests going
//! through the proxy, or the messages an SDK client pulls from one queue.
//!
//! For proxied work the pool is also the gate: it admits, queues briefly, or
//! turns requests away. For SDK work the gate lives in the client process and
//! the pool only collects what the clients report and hands them their share
//! of the limit.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use loadline_core::stats::{trimmed_mean, Reservoir};
use loadline_core::{Limiter, LimiterConfig, Priority, Profile, WindowSample};
use tokio::sync::oneshot;

/// Latency samples kept per control window.
const RESERVOIR: usize = 512;
/// Share of the slowest samples ignored when summarising a window.
const TRIM: f64 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shed {
    /// The queue of waiting requests is full.
    Full,
    /// Waited as long as allowed without getting a slot.
    Timeout,
}

struct Waiter {
    id: u64,
    priority: Priority,
    tx: oneshot::Sender<()>,
}

/// Own the receiver until the reservation is claimed or returned. A request
/// can disappear both while queued and after wake() has reserved its slot.
struct Pending<'a> {
    pool: &'a Pool,
    id: u64,
    rx: oneshot::Receiver<()>,
    settled: bool,
}

impl Pending<'_> {
    /// Returns true if the slot was already handed over.
    fn settle(&mut self) -> bool {
        self.settled = true;
        let mut g = self.pool.inner.lock().unwrap();
        if let Some(i) = g.waiters.iter().position(|w| w.id == self.id) {
            g.waiters.remove(i);
            return false;
        }
        true
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if !self.settled && self.settle() {
            self.pool.release(None);
        }
    }
}

/// A report that took longer than this to come covers a pause, not a rate:
/// its completions are counted over this long.
const MAX_REPORT_SPAN_S: f64 = 1.0;
/// Reports of one client waiting to be counted. More than this means the
/// control loop is not keeping up, and exactness stops mattering.
const MAX_PENDING: usize = 8;

/// What one SDK client last reported for a pool.
#[derive(Default)]
struct Remote {
    inflight: u32,
    max_inflight: u32,
    avg_inflight: f64,
    /// When the client last reported.
    reported: Option<Instant>,
    /// Completions reported and not counted yet, oldest first.
    pending: VecDeque<Batch>,
}

/// The completions of one report, to be counted at the rate they happened.
struct Batch {
    left: f64,
    per_s: f64,
}

impl Remote {
    /// The completions that fall into the next `dt` seconds.
    ///
    /// A client reports on its own timer, and the control loop closes its
    /// windows on another. Counting a report where it lands puts three, four
    /// or five reports into one second of windows, depending on how the two
    /// timers drift: a rate that is off by a quarter either way, which is more
    /// than the difference the limiter looks for when it judges a cut. So a
    /// report's completions are counted over as long as they took, one report
    /// after the other, which is the rate the work was really done at.
    fn release(&mut self, mut dt: f64) -> f64 {
        let mut released = 0.0;
        while dt > 0.0 {
            let Some(batch) = self.pending.front_mut() else { break };
            let take = (batch.per_s * dt).min(batch.left);
            released += take;
            batch.left -= take;
            dt -= take / batch.per_s;
            if batch.left > 1e-9 {
                break;
            }
            self.pending.pop_front();
        }
        released
    }

    fn pending(&self) -> f64 {
        self.pending.iter().map(|b| b.left).sum()
    }
}

struct Inner {
    limit: Option<u32>,
    inflight: u32,
    max_inflight: u32,
    /// Integral of in-flight over time since the window started.
    area: f64,
    since: Instant,
    waiters: VecDeque<Waiter>,
    next_waiter: u64,
    completed: u32,
    /// Part of a completion carried over to the next window.
    carry: f64,
    rejected: u32,
    latencies: Reservoir,
    remotes: HashMap<u64, Remote>,
}

impl Inner {
    fn admissible(&self, priority: Priority) -> bool {
        match self.limit {
            None => true,
            Some(limit) => self.inflight < priority.ceiling(limit),
        }
    }

    fn advance(&mut self) {
        let now = Instant::now();
        self.area += self.inflight as f64 * now.duration_since(self.since).as_secs_f64();
        self.since = now;
    }

    fn enter(&mut self) {
        self.advance();
        self.inflight += 1;
        self.max_inflight = self.max_inflight.max(self.inflight);
    }

    /// Hands free slots to waiting requests. Not strictly first come first
    /// served: a waiter whose priority cannot be admitted yet does not hold up
    /// the ones behind it.
    fn wake(&mut self) {
        let mut i = 0;
        while i < self.waiters.len() {
            if self.admissible(self.waiters[i].priority) {
                let waiter = self.waiters.remove(i).expect("index checked");
                // The receiver is gone if the caller stopped waiting.
                if waiter.tx.send(()).is_ok() {
                    self.enter();
                }
            } else {
                i += 1;
            }
        }
    }
}

#[derive(Default)]
pub struct Totals {
    pub admitted: AtomicU64,
    pub shed: AtomicU64,
    pub completed: AtomicU64,
}

/// Values derived once per control window, kept for status and metrics.
#[derive(Clone, Debug, Default)]
pub struct Gauges {
    pub inflight: u32,
    /// Smoothed demand over measured capacity: the autoscaling signal.
    pub load_factor: f64,
    /// Smoothed share of the limit in use. Zero while unlimited.
    pub utilization: f64,
    /// Requests turned away per second, smoothed.
    pub shed_rate: f64,
    /// Completions per second when the pool last crossed its line while it
    /// was only being watched: the capacity that nothing is enforcing.
    pub observed_capacity: Option<f64>,
    /// Work arriving per second, let in or not, over the last few seconds.
    arrival_rate: f64,
    /// Work finished per second over the last few seconds.
    completion_rate: f64,
    admitted_seen: u64,
    shed_seen: u64,
}

pub struct Pool {
    pub name: String,
    pub profile: Profile,
    pub priority: Priority,
    /// Enforced by the proxy in this process. SDK clients must not limit it too.
    pub proxied: bool,
    inner: Mutex<Inner>,
    pub limiter: Mutex<Limiter>,
    pub totals: Totals,
    pub gauges: Mutex<Gauges>,
}

impl Pool {
    pub fn new(name: &str, profile: Profile, priority: Priority, proxied: bool, cfg: LimiterConfig) -> Arc<Self> {
        let limiter = Limiter::new(cfg);
        Arc::new(Self {
            name: name.to_string(),
            profile,
            priority,
            proxied,
            inner: Mutex::new(Inner {
                limit: limiter.limit(),
                inflight: 0,
                max_inflight: 0,
                area: 0.0,
                since: Instant::now(),
                waiters: VecDeque::new(),
                next_waiter: 0,
                completed: 0,
                carry: 0.0,
                rejected: 0,
                latencies: Reservoir::new(RESERVOIR),
                remotes: HashMap::new(),
            }),
            limiter: Mutex::new(limiter),
            totals: Totals::default(),
            gauges: Mutex::new(Gauges::default()),
        })
    }

    /// Asks for a slot, waiting up to `max_wait` if the pool is at its limit.
    pub async fn acquire(self: &Arc<Self>, priority: Priority, max_wait: Duration) -> Result<Permit, Shed> {
        let mut pending = {
            let mut g = self.inner.lock().unwrap();
            if g.admissible(priority) {
                g.enter();
                return Ok(self.permit());
            }
            g.rejected += 1;
            // Queueing is for riding out bursts, so the queue is sized relative
            // to the limit. A long queue only converts overload into latency.
            let room = g.limit.map_or(0, |l| (l as usize / 2).max(4));
            if max_wait.is_zero() || g.waiters.len() >= room {
                drop(g);
                self.totals.shed.fetch_add(1, Ordering::Relaxed);
                return Err(Shed::Full);
            }
            let (tx, rx) = oneshot::channel();
            let id = g.next_waiter;
            g.next_waiter += 1;
            g.waiters.push_back(Waiter { id, priority, tx });
            Pending { pool: self, id, rx, settled: false }
        };
        if matches!(tokio::time::timeout(max_wait, &mut pending.rx).await, Ok(Ok(()))) {
            pending.settled = true;
        } else if !pending.settle() {
            self.totals.shed.fetch_add(1, Ordering::Relaxed);
            return Err(Shed::Timeout);
        }
        // A simultaneous timeout and handoff still grants the slot.
        Ok(self.permit())
    }

    fn permit(self: &Arc<Self>) -> Permit {
        self.totals.admitted.fetch_add(1, Ordering::Relaxed);
        Permit { pool: self.clone(), start: Instant::now(), released: false }
    }

    fn release(&self, latency: Option<Duration>) {
        let mut g = self.inner.lock().unwrap();
        g.advance();
        g.inflight = g.inflight.saturating_sub(1);
        if let Some(latency) = latency {
            g.completed += 1;
            g.latencies.push(latency.as_secs_f64() * 1000.0);
            self.totals.completed.fetch_add(1, Ordering::Relaxed);
        }
        g.wake();
    }

    /// Applies a new limit to the gate. `None` removes it.
    pub fn set_limit(&self, limit: Option<u32>) {
        let mut g = self.inner.lock().unwrap();
        g.limit = limit;
        g.wake();
    }

    pub fn inflight(&self) -> u32 {
        let g = self.inner.lock().unwrap();
        g.inflight + g.remotes.values().map(|r| r.inflight).sum::<u32>()
    }

    /// Records what an SDK client did since its last report. `blocked` is
    /// work that found the pool full, whether it then waited or was turned
    /// away; `rejected` is the part that was turned away.
    #[allow(clippy::too_many_arguments)]
    pub fn report(
        &self,
        client: u64,
        done: u32,
        blocked: u32,
        rejected: u32,
        inflight: u32,
        max_inflight: u32,
        avg_inflight: Option<f64>,
        latencies: &[f64],
    ) {
        self.report_at(Instant::now(), client, done, blocked, rejected, inflight, max_inflight, avg_inflight, latencies)
    }

    #[allow(clippy::too_many_arguments)]
    fn report_at(
        &self,
        now: Instant,
        client: u64,
        done: u32,
        blocked: u32,
        rejected: u32,
        inflight: u32,
        max_inflight: u32,
        avg_inflight: Option<f64>,
        latencies: &[f64],
    ) {
        let mut g = self.inner.lock().unwrap();
        g.rejected += blocked.max(rejected);
        for &l in latencies {
            if l.is_finite() && l >= 0.0 {
                g.latencies.push(l);
            }
        }
        let remote = g.remotes.entry(client).or_default();
        remote.inflight = inflight;
        remote.max_inflight = remote.max_inflight.max(max_inflight).max(inflight);
        remote.avg_inflight = avg_inflight.unwrap_or((inflight as f64 + max_inflight as f64) / 2.0);
        // How long these completions took: the time since the report before.
        let span = remote.reported.map(|at| now.saturating_duration_since(at).as_secs_f64());
        remote.reported = Some(now);
        let mut at_once = 0.0;
        match span {
            Some(span) if done > 0 => {
                let span = span.clamp(1e-3, MAX_REPORT_SPAN_S);
                remote.pending.push_back(Batch { left: done as f64, per_s: done as f64 / span });
                if remote.pending.len() > MAX_PENDING {
                    at_once = remote.pending();
                    remote.pending.clear();
                }
            }
            // A first report has nothing to be measured against.
            _ => at_once = done as f64,
        }
        g.carry += at_once;
        drop(g);
        self.totals.completed.fetch_add(done as u64, Ordering::Relaxed);
        self.totals.admitted.fetch_add(done as u64, Ordering::Relaxed);
        self.totals.shed.fetch_add(rejected as u64, Ordering::Relaxed);
    }

    pub fn forget_client(&self, client: u64) {
        let mut g = self.inner.lock().unwrap();
        if let Some(remote) = g.remotes.remove(&client) {
            // What it had reported still happened.
            g.carry += remote.pending();
        }
    }

    /// Closes the current control window and returns its summary.
    pub fn take_window(&self, dt: f64) -> WindowSample {
        let mut g = self.inner.lock().unwrap();
        g.advance();
        let counted = g.carry + g.remotes.values_mut().map(|r| r.release(dt)).sum::<f64>();
        g.carry = counted.fract();
        g.completed += counted.trunc() as u32;
        let remote_now: u32 = g.remotes.values().map(|r| r.inflight).sum();
        let remote_max: u32 = g.remotes.values().map(|r| r.max_inflight).sum();
        let remote_avg: f64 = g.remotes.values().map(|r| r.avg_inflight).sum();
        // The reservoir may hold fewer samples than there were completions
        // (remote clients send a sample, not everything).
        let latency = trimmed_mean(g.latencies.samples_mut(), TRIM).unwrap_or(f64::NAN);
        let sample = WindowSample {
            duration_s: dt,
            completed: g.completed,
            latency_ms: latency,
            inflight: g.inflight + remote_now,
            avg_inflight: g.area / dt.max(1e-6) + remote_avg,
            max_inflight: g.max_inflight + remote_max,
            rejected: g.rejected,
        };
        g.completed = 0;
        g.rejected = 0;
        g.latencies.clear();
        g.area = 0.0;
        g.max_inflight = g.inflight;
        for r in g.remotes.values_mut() {
            r.max_inflight = r.inflight;
        }
        sample
    }

    /// Watching only: the pool crossed its line while completing `rate` units
    /// of work per second. That rate is what demand is compared with from now
    /// on, since no limit is.
    pub fn observe_capacity(&self, rate: f64) {
        if rate.is_finite() && rate > 0.0 {
            let mut g = self.gauges.lock().unwrap();
            // Half way to the new reading: one noisy window does not redefine the node.
            g.observed_capacity = Some(g.observed_capacity.map_or(rate, |seen| (seen + rate) / 2.0));
        }
    }

    /// Updates the derived gauges after a control window.
    pub fn refresh_gauges(&self, sample: &WindowSample, limit: Option<u32>, pressure: f64, dt: f64) {
        let admitted = self.totals.admitted.load(Ordering::Relaxed);
        let shed = self.totals.shed.load(Ordering::Relaxed);
        let mut g = self.gauges.lock().unwrap();
        let admitted_now = admitted.saturating_sub(g.admitted_seen) as f64;
        let shed_now = shed.saturating_sub(g.shed_seen) as f64;
        g.admitted_seen = admitted;
        g.shed_seen = shed;
        g.inflight = sample.inflight;

        let per_second = |count: f64| count / dt.max(1e-6);
        // Rates over a few seconds, not one window: a window in which little
        // happened to finish says nothing by itself.
        let recent = (dt / 3.0).clamp(0.0, 1.0);
        g.arrival_rate += recent * (per_second(admitted_now + shed_now) - g.arrival_rate);
        g.completion_rate += recent * (per_second(sample.completed as f64) - g.completion_rate);
        let alpha = (dt / 5.0).clamp(0.0, 1.0);
        g.shed_rate += alpha * (per_second(shed_now) - g.shed_rate);

        let utilization = limit.map_or(0.0, |l| sample.occupancy() / l.max(1) as f64);
        // Demand over what gets done: above 1 only while work is being turned
        // away. Measured against completions, not admissions, because while a
        // backlog drains little is admitted and the work still gets done.
        let shedding = g.shed_rate > 0.005 * g.arrival_rate;
        let demand = if shedding { (g.arrival_rate / g.completion_rate.max(1e-9)).clamp(1.0, 10.0) } else { 1.0 };
        // Work let in before there was a limit can exceed it for a while. That
        // is a backlog too: the pool is full, no more.
        let mut load = utilization.min(1.0) * demand;
        if limit.is_none() {
            if let Some(capacity) = g.observed_capacity {
                // Watching only: everything is let in, so arrivals are the
                // demand, measured against the rate seen at the line.
                load = g.arrival_rate / capacity;
            }
        }
        // While nothing has ever been limited, capacity is unknown and the
        // best statement about load is how close the resources are to their
        // targets.
        let load = load.max(pressure);
        g.load_factor += alpha * (load - g.load_factor);
        g.utilization += alpha * (utilization - g.utilization);
    }
}

/// A slot in a pool. Dropping it frees the slot; `finish` also records how
/// long the work took.
pub struct Permit {
    pool: Arc<Pool>,
    start: Instant,
    released: bool,
}

impl Permit {
    /// The work completed: free the slot and count its latency.
    pub fn finish(mut self) {
        self.released = true;
        self.pool.release(Some(self.start.elapsed()));
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        // Abandoned work (client went away, upstream failed) frees its slot
        // but says nothing about how long the service takes.
        if !self.released {
            self.pool.release(None);
        }
    }
}

/// Splits a pool's limit among the SDK clients enforcing it. Every client gets
/// at least one slot, so a limit smaller than the number of clients is
/// exceeded rather than starving a process.
pub fn shares(limit: Option<u32>, clients: &[u64]) -> Vec<(u64, Option<u32>)> {
    let n = clients.len() as u32;
    match limit {
        None => clients.iter().map(|&c| (c, None)).collect(),
        Some(_) if n == 0 => Vec::new(),
        Some(limit) => {
            let (base, extra) = (limit / n, limit % n);
            let mut sorted = clients.to_vec();
            sorted.sort_unstable();
            sorted
                .into_iter()
                .enumerate()
                .map(|(i, c)| (c, Some((base + u32::from((i as u32) < extra)).max(1))))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(limit: u32) -> Arc<Pool> {
        let mut cfg = LimiterConfig::default();
        cfg.initial_limit = Some(limit as f64);
        Pool::new("test", Profile::Balanced, Priority::Normal, true, cfg)
    }

    #[tokio::test]
    async fn cancelled_waits_return_queue_space_and_reserved_slots() {
        use std::future::Future;
        use std::task::Context;
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let p = pool(1);
        let held = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let wait = || p.acquire(Priority::Normal, Duration::from_secs(60));
        let mut queued = Box::pin(wait());
        assert!(queued.as_mut().poll(&mut cx).is_pending());
        drop(queued);
        assert!(p.inner.lock().unwrap().waiters.is_empty());

        let mut granted = Box::pin(wait());
        assert!(granted.as_mut().poll(&mut cx).is_pending());
        drop(held);
        assert_eq!(p.inflight(), 1);
        drop(granted);
        assert_eq!(p.inflight(), 0);
        assert!(p.acquire(Priority::Normal, Duration::ZERO).await.is_ok());
        assert_eq!(p.totals.shed.load(Ordering::Relaxed), 0);
        assert_eq!(p.totals.completed.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn admits_up_to_the_limit_then_sheds() {
        let p = pool(2);
        let a = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let _b = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        assert_eq!(p.acquire(Priority::Normal, Duration::ZERO).await.err(), Some(Shed::Full));
        a.finish();
        assert!(p.acquire(Priority::Normal, Duration::ZERO).await.is_ok());
        assert_eq!(p.totals.shed.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_waiter_gets_the_slot_that_frees_up() {
        let p = pool(1);
        let first = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let p2 = p.clone();
        let waiting = tokio::spawn(async move { p2.acquire(Priority::Normal, Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(p.inflight(), 1);
        first.finish();
        let second = waiting.await.unwrap().expect("admitted after the slot freed");
        assert_eq!(p.inflight(), 1);
        drop(second);
        assert_eq!(p.inflight(), 0);
    }

    #[tokio::test]
    async fn waiting_times_out() {
        let p = pool(1);
        let _held = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let r = p.acquire(Priority::Normal, Duration::from_millis(20)).await;
        assert_eq!(r.err(), Some(Shed::Timeout));
        assert_eq!(p.inflight(), 1);
    }

    #[tokio::test]
    async fn a_caller_that_stops_waiting_does_not_leak_a_slot() {
        let p = pool(1);
        let held = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let p2 = p.clone();
        let waiting = tokio::spawn(async move { p2.acquire(Priority::Normal, Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        waiting.abort();
        let _ = waiting.await;
        held.finish();
        assert_eq!(p.inflight(), 0);
        assert!(p.acquire(Priority::Normal, Duration::ZERO).await.is_ok());
    }

    #[tokio::test]
    async fn priorities_are_turned_away_in_order() {
        let p = pool(10);
        let mut held = Vec::new();
        for _ in 0..8 {
            held.push(p.acquire(Priority::Normal, Duration::ZERO).await.unwrap());
        }
        // 8 of 10 in use: low priority work is refused, normal still fits.
        assert!(p.acquire(Priority::Low, Duration::ZERO).await.is_err());
        held.push(p.acquire(Priority::Normal, Duration::ZERO).await.unwrap());
        held.push(p.acquire(Priority::Normal, Duration::ZERO).await.unwrap());
        assert!(p.acquire(Priority::Normal, Duration::ZERO).await.is_err());
        // Critical work may exceed the limit slightly.
        assert!(p.acquire(Priority::Critical, Duration::ZERO).await.is_ok());
    }

    #[tokio::test]
    async fn raising_the_limit_wakes_waiters() {
        let p = pool(1);
        let _held = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let p2 = p.clone();
        let waiting = tokio::spawn(async move { p2.acquire(Priority::Normal, Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        p.set_limit(Some(2));
        let second = waiting.await.unwrap();
        assert!(second.is_ok());
        assert_eq!(p.inflight(), 2);
    }

    #[tokio::test]
    async fn window_summarises_and_resets() {
        let p = pool(10);
        let a = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let b = p.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        a.finish();
        let w = p.take_window(0.25);
        assert_eq!((w.completed, w.inflight, w.max_inflight), (1, 1, 2));
        assert!(w.latency_ms >= 10.0);
        assert!(w.avg_inflight > 0.0);
        drop(b);
        let w = p.take_window(0.25);
        assert_eq!((w.completed, w.inflight, w.max_inflight), (0, 0, 1));
    }

    #[test]
    fn remote_reports_are_summed_with_local_work() {
        let p = pool(10);
        p.report(1, 5, 0, 0, 3, 4, Some(3.5), &[10.0, 12.0, 11.0]);
        p.report(2, 2, 1, 1, 2, 2, None, &[20.0]);
        assert_eq!(p.totals.shed.load(Ordering::Relaxed), 1);
        // Work that waited for a slot shows demand without counting as shed.
        p.report(2, 0, 3, 0, 2, 2, None, &[]);
        assert_eq!(p.totals.shed.load(Ordering::Relaxed), 1);
        assert_eq!(p.inflight(), 5);
        let w = p.take_window(0.25);
        assert_eq!((w.completed, w.inflight, w.max_inflight, w.rejected), (7, 5, 6, 4));
        assert!((w.avg_inflight - 5.5).abs() < 1e-9);
        p.forget_client(1);
        assert_eq!(p.inflight(), 2);
    }

    #[test]
    fn completions_count_at_the_rate_they_happened_not_where_reports_land() {
        let p = pool(100);
        let start = Instant::now();
        // A client that finishes 400 units of work a second and reports about
        // every 250 ms. Its timer and the control loop's are not the same
        // one, so some windows see two reports and some none.
        let arrivals: Vec<u64> =
            (0..=40).map(|i| i * 250 + [0, 35, 90, 140, 60, 10, 120, 180, 30][i as usize % 9]).collect();
        let mut next = 0;
        let mut seen = vec![];
        for tick in 1..=40u64 {
            let closes = tick * 250 + 105;
            while next < arrivals.len() && arrivals[next] <= closes {
                let took = if next == 0 { 0 } else { arrivals[next] - arrivals[next - 1] };
                let done = (took * 400 / 1000) as u32;
                p.report_at(start + Duration::from_millis(arrivals[next]), 7, done, 0, 0, 10, 10, None, &[25.0]);
                next += 1;
            }
            seen.push(p.take_window(0.25).completed);
        }
        // Any second of windows, once a report is always waiting to be
        // counted: 400, give or take a few. Counted where they land, it would
        // be 300 to 500.
        for second in seen[8..].windows(4) {
            let total: u32 = second.iter().sum();
            assert!((395..=405).contains(&total), "{total} in {second:?} of {seen:?}");
        }
        // Nothing is lost or made up along the way.
        let reported: u64 = p.totals.completed.load(Ordering::Relaxed);
        let counted: u64 = seen.iter().map(|c| *c as u64).sum();
        assert!(reported - counted <= 200, "{counted} of {reported}");
        // A client that goes away is not owed anything.
        p.forget_client(7);
        let rest = p.take_window(0.25).completed as u64 + p.take_window(0.25).completed as u64;
        assert!(reported.abs_diff(counted + rest) <= 1, "{} of {reported}", counted + rest);
    }

    fn window(inflight: u32, completed: u32) -> WindowSample {
        WindowSample {
            duration_s: 10.0,
            completed,
            latency_ms: 0.0,
            inflight,
            avg_inflight: inflight as f64,
            max_inflight: inflight,
            rejected: 0,
        }
    }

    #[test]
    fn a_backlog_from_before_the_limit_does_not_inflate_the_load_factor() {
        let p = pool(20);
        // 300 requests were let in while there was no limit. Now there is one
        // of 20: while the backlog drains almost nothing is let in, and the
        // service keeps completing 400 a second out of 800 arriving.
        p.totals.admitted.store(100, Ordering::Relaxed);
        p.totals.shed.store(7900, Ordering::Relaxed);
        p.refresh_gauges(&window(300, 4000), Some(20), 0.2, 10.0);
        let g = p.gauges.lock().unwrap().clone();
        assert!((g.load_factor - 2.0).abs() < 1e-9, "twice the capacity is asked for, got {}", g.load_factor);
        assert!(g.utilization > 10.0, "the backlog still shows as utilization: {}", g.utilization);
    }

    #[test]
    fn watching_only_the_load_factor_is_demand_over_the_capacity_seen_at_the_line() {
        let p = pool(20);
        // Never over its line: all that can be said is how pressed the node is.
        p.totals.admitted.store(1500, Ordering::Relaxed);
        p.refresh_gauges(&window(4, 1500), None, 0.3, 10.0);
        assert!((p.gauges.lock().unwrap().load_factor - 0.3).abs() < 1e-9);
        // It crossed the line at 400/s. 800/s arriving is twice that...
        p.observe_capacity(400.0);
        p.totals.admitted.store(1500 + 8000, Ordering::Relaxed);
        p.refresh_gauges(&window(300, 4000), None, 0.3, 10.0);
        assert!((p.gauges.lock().unwrap().load_factor - 2.0).abs() < 1e-9);
        // ...and 150/s leaves room, which now has a number too.
        p.totals.admitted.store(1500 + 8000 + 1500, Ordering::Relaxed);
        p.refresh_gauges(&window(4, 1500), None, 0.3, 10.0);
        assert!((p.gauges.lock().unwrap().load_factor - 0.375).abs() < 1e-9);
    }

    #[test]
    fn limit_is_split_evenly_with_a_floor_of_one() {
        assert_eq!(shares(Some(10), &[7, 3, 5]), vec![(3, Some(4)), (5, Some(3)), (7, Some(3))]);
        assert_eq!(shares(Some(2), &[1, 2, 3]), vec![(1, Some(1)), (2, Some(1)), (3, Some(1))]);
        assert_eq!(shares(None, &[1, 2]), vec![(1, None), (2, None)]);
        assert!(shares(Some(5), &[]).is_empty());
    }
}
