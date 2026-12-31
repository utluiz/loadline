//! State shared by every part of the agent, and the control loop that ties
//! them together: readings in, one limit per pool out.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use loadline_core::pressure::{evaluate, Rising};
use loadline_core::{Action, Limiter, Pressure, Priority, Profile, Signals, Targets, UNLIMITED};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::config::Config;
use crate::pool::{shares, Pool};
use crate::sysmon::SysSample;

/// Runtime health an SDK reports about its own process.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RuntimeReport {
    /// Event-loop delay, 99th percentile over the report interval, ms.
    pub eld_p99_ms: Option<f64>,
    /// Event-loop utilization, `0..=1`.
    pub elu: Option<f64>,
    pub heap_used: Option<f64>,
    pub heap_limit: Option<f64>,
    pub rss: Option<f64>,
    /// CPUs in use by the process, in cores.
    pub cpu: Option<f64>,
    /// Share of wall time spent in garbage collection, `0..=1`.
    pub gc: Option<f64>,
}

/// A connected SDK.
pub struct Client {
    pub pid: u32,
    pub runtime: String,
    pub tx: mpsc::UnboundedSender<String>,
    pub pools: HashSet<String>,
    /// Limit last sent for each pool, to avoid repeating it.
    pub sent: HashMap<String, Option<u32>>,
    pub report: Option<(Instant, RuntimeReport)>,
    pub pressure: HashMap<String, f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerState {
    Starting,
    Ready,
    Draining,
    Stopped,
}

impl WorkerState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Draining => "draining",
            Self::Stopped => "stopped",
        }
    }
}

pub struct Worker {
    pub id: u32,
    pub port: u16,
    pub pid: AtomicU32,
    pub state: Mutex<WorkerState>,
    /// Requests the proxy currently has open against this worker.
    pub inflight: AtomicU32,
    pub restarts: AtomicU32,
    pub rss: AtomicU64,
    /// CPU in use, in thousandths of a core.
    pub cpu_milli: AtomicU32,
    /// CPU its main thread uses, in thousandths of a core. `u32::MAX` where
    /// the platform does not tell threads apart.
    pub main_cpu_milli: AtomicU32,
    /// Asks the worker's task to stop the process and not start it again.
    pub retire: tokio::sync::Notify,
    pub retired: AtomicBool,
}

impl Worker {
    pub fn state(&self) -> WorkerState {
        *self.state.lock().unwrap()
    }

    pub fn set_state(&self, s: WorkerState) {
        *self.state.lock().unwrap() = s;
    }
}

/// Runtime signals older than this are ignored: the process may be gone.
const STALE: Duration = Duration::from_secs(5);
/// Limits saved longer ago than this are not restored.
const STATE_MAX_AGE_S: u64 = 15 * 60;

pub struct Shared {
    pub cfg: Config,
    pub mode: &'static str,
    pub started: Instant,
    pub pools: RwLock<BTreeMap<String, Arc<Pool>>>,
    pub clients: Mutex<HashMap<u64, Client>>,
    pub next_client: AtomicU64,
    pub sys: Mutex<SysSample>,
    /// Informational gauges from SDKs, such as queue depth. Exported as metrics.
    pub gauges: Mutex<BTreeMap<String, f64>>,
    pub workers: RwLock<Vec<Arc<Worker>>>,
    pub events: Mutex<VecDeque<(u64, String)>>,
    pub draining: AtomicBool,
    pub pressure: Mutex<Pressure>,
    /// Tells memory that is climbing from memory that just sits high.
    memory_trend: Mutex<Rising>,
    restored: Mutex<HashMap<String, f64>>,
    last_trim_log: Mutex<HashMap<String, Instant>>,
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn show(limit: f64) -> String {
    if limit >= UNLIMITED {
        "unlimited".to_string()
    } else {
        format!("{limit:.0}")
    }
}

/// A metric name, its labels and its value.
pub type Metric = (&'static str, Vec<(&'static str, String)>, f64);

impl Shared {
    pub fn new(cfg: Config, mode: &'static str) -> Arc<Self> {
        let shared = Arc::new(Self {
            cfg,
            mode,
            started: Instant::now(),
            pools: RwLock::new(BTreeMap::new()),
            clients: Mutex::new(HashMap::new()),
            next_client: AtomicU64::new(1),
            sys: Mutex::new(SysSample::default()),
            gauges: Mutex::new(BTreeMap::new()),
            workers: RwLock::new(Vec::new()),
            events: Mutex::new(VecDeque::new()),
            draining: AtomicBool::new(false),
            pressure: Mutex::new(Pressure::none()),
            memory_trend: Mutex::new(Rising::new()),
            restored: Mutex::new(HashMap::new()),
            last_trim_log: Mutex::new(HashMap::new()),
        });
        shared.load_state();
        shared
    }

    pub fn log(&self, msg: &str) {
        if !self.cfg.quiet {
            crate::log::info(msg);
        }
    }

    fn event(&self, pool: &str, msg: String, notable: bool) {
        let line = format!("[{pool}] {msg}");
        {
            let mut events = self.events.lock().unwrap();
            events.push_back((unix_now(), line.clone()));
            while events.len() > 50 {
                events.pop_front();
            }
        }
        // Small adjustments happen all the time under load. They are kept for
        // `loadline status` but only logged every so often.
        let mut log = notable;
        if !notable {
            let mut last = self.last_trim_log.lock().unwrap();
            let due = last.get(pool).is_none_or(|t| t.elapsed() > Duration::from_secs(30));
            if due {
                last.insert(pool.to_string(), Instant::now());
                log = true;
            }
        }
        if log {
            self.log(&line);
        }
    }

    pub fn pool(&self, name: &str) -> Option<Arc<Pool>> {
        self.pools.read().unwrap().get(name).cloned()
    }

    /// Returns the pool, creating it on first use.
    pub fn ensure_pool(
        &self,
        name: &str,
        profile: Profile,
        priority: Priority,
        proxied: bool,
        max: Option<u32>,
        min: Option<u32>,
    ) -> Arc<Pool> {
        if let Some(p) = self.pool(name) {
            return p;
        }
        let mut pools = self.pools.write().unwrap();
        if let Some(p) = pools.get(name) {
            return p.clone();
        }
        let pool = Pool::new(name, profile, priority, proxied, self.cfg.limiter(profile, max, min));
        if proxied && self.cfg.observe_only {
            // Requests can arrive before the first control window.
            pool.set_limit(None);
        }
        if let Some(limit) = self.restored.lock().unwrap().remove(name) {
            if !self.cfg.observe_only {
                pool.limiter.lock().unwrap().restore(limit);
                let whole = pool.limiter.lock().unwrap().limit();
                if proxied {
                    pool.set_limit(whole);
                }
                self.log(&format!("[{name}] starting at limit {} learned before the restart", show(limit)));
            }
        }
        pools.insert(name.to_string(), pool.clone());
        pool
    }

    /// CPU (cores) and memory (bytes) used by the service's own processes,
    /// when that is known: the workers loadline started, or the processes
    /// whose SDK reports it. Whichever accounts for more is taken, since a
    /// worker started through a wrapper may not be the process doing the work.
    fn own_usage(&self) -> Option<(f64, f64)> {
        let (mut cpu, mut rss, mut known) = (0.0, 0.0, false);
        for w in self.workers.read().unwrap().iter() {
            if w.pid.load(Ordering::Relaxed) > 0 && w.state() != WorkerState::Stopped {
                cpu += w.cpu_milli.load(Ordering::Relaxed) as f64 / 1000.0;
                rss += w.rss.load(Ordering::Relaxed) as f64;
                known = true;
            }
        }
        let (mut sdk_cpu, mut sdk_rss, mut sdk_known) = (0.0, 0.0, false);
        for c in self.clients.lock().unwrap().values() {
            let Some((at, r)) = &c.report else { continue };
            if at.elapsed() > STALE {
                continue;
            }
            if let (Some(c), Some(m)) = (r.cpu, r.rss) {
                sdk_cpu += c;
                sdk_rss += m;
                sdk_known = true;
            }
        }
        (known || sdk_known).then_some((cpu.max(sdk_cpu), rss.max(sdk_rss)))
    }

    /// Everything known about the node right now, as limiter input.
    ///
    /// A resource reading is used only to the extent that this service is the
    /// one using the resource. Holding work back relieves CPU and memory that
    /// the work consumes; it does nothing about a neighbour's, and a limiter
    /// that reacts to those throttles its own service for no gain.
    pub fn signals(&self) -> Signals {
        let sys = self.sys.lock().unwrap().clone();
        let own = self.own_usage();
        // What this service uses, out of what it could have: its own use plus
        // what is still free. Discounted when other programs use more of the
        // machine than the service does, because the reading is then mostly
        // about them.
        let share = |ours: f64, used: f64, capacity: f64| {
            let free = (capacity - used).max(0.0);
            let others = (used - ours).max(0.0);
            (ours + free > 0.0).then(|| {
                let dominance = if others > ours { ours / others } else { 1.0 };
                (ours / (ours + free)).clamp(0.0, 1.0) * dominance
            })
        };
        let cpu = match (self.cfg.cpus, sys.cpu, sys.cpu_scoped, own) {
            // The service was given an allowance of its own (`--cpus`): what
            // its processes use out of that, whatever else the machine does.
            // Nothing enforces it, so the reading can pass 1.
            (Some(allowed), _, _, Some((ours, _))) => Some((ours / allowed).clamp(0.0, 2.0)),
            (Some(_), ..) => None,
            (None, Some(cpu), true, _) => Some(cpu),
            (None, Some(cpu), false, Some((ours, _))) => share(ours, sys.cpus * cpu, sys.cpus),
            _ => None,
        };
        let memory = match (sys.memory, sys.memory_scoped, own) {
            (Some(memory), true, _) => Some(memory),
            (Some(_), false, Some((_, ours))) => match (sys.memory_limit, sys.memory_used) {
                (Some(limit), Some(used)) => share(ours, used as f64, limit as f64),
                _ => None,
            },
            _ => None,
        };
        let memory =
            memory.and_then(|m| self.memory_trend.lock().unwrap().observe(self.started.elapsed().as_secs_f64(), m));
        let mut s =
            Signals { cpu, memory, cpu_stall: sys.cpu_stall, memory_stall: sys.memory_stall, ..Default::default() };
        let clients = self.clients.lock().unwrap();
        let (mut eld, mut elu, mut n) = (0.0, 0.0, 0.0);
        let (mut busy, mut busy_n) = (0.0, 0.0);
        let mut custom: BTreeMap<String, f64> = BTreeMap::new();
        for c in clients.values() {
            for (name, v) in &c.pressure {
                let e = custom.entry(name.clone()).or_insert(0.0);
                *e = e.max(*v);
            }
            let Some((at, r)) = &c.report else { continue };
            if at.elapsed() > STALE {
                continue;
            }
            if let Some(v) = r.elu {
                // What the loop spends on work. Collector time is taken out:
                // V8 fills an idle loop with it, which says nothing about how
                // much more work the loop could take.
                let work = (v - r.gc.unwrap_or(0.0)).clamp(0.0, 1.0);
                let weight = work.clamp(0.01, 1.0);
                busy += work * weight;
                busy_n += weight;
            }
            if let Some(v) = r.eld_p99_ms {
                // Weighted by how busy each loop is: an idle helper process
                // (a package manager wrapping the service, say) must not
                // water down the reading of the processes doing the work.
                let weight = r.elu.unwrap_or(1.0).clamp(0.01, 1.0);
                eld += v * weight;
                elu += r.elu.unwrap_or(0.0) * weight;
                n += weight;
            }
            // Memory limits bite per process, so the worst process counts.
            if let (Some(used), Some(limit)) = (r.heap_used, r.heap_limit) {
                if limit > 0.0 {
                    s.heap = Some(s.heap.unwrap_or(0.0).max(used / limit));
                }
            }
            if let Some(gc) = r.gc {
                s.gc = Some(s.gc.unwrap_or(0.0).max(gc));
            }
        }
        // Work is spread across processes, so the average loop delay over the
        // busy ones is what a unit of work can expect.
        if n > 0.0 {
            s.event_loop_delay_ms = Some(eld / n);
            s.event_loop_util = Some(elu / n);
        }
        drop(clients);
        if busy_n == 0.0 && self.cfg.single_threaded {
            // No SDK in the workers: the operating system's reading of each
            // worker's main thread, where it has one.
            for w in self.workers.read().unwrap().iter() {
                let milli = w.main_cpu_milli.load(Ordering::Relaxed);
                if milli != u32::MAX && w.state() != WorkerState::Stopped {
                    let work = (milli as f64 / 1000.0).clamp(0.0, 1.0);
                    let weight = work.clamp(0.01, 1.0);
                    busy += work * weight;
                    busy_n += weight;
                }
            }
        }
        // The same weighting as the delay: the processes doing the work are
        // the ones whose reading counts.
        if busy_n > 0.0 {
            s.main_thread = Some(busy / busy_n);
        }
        s.custom = custom.into_iter().collect();
        for name in &self.cfg.ignore_signals {
            match name.as_str() {
                "cpu" => s.cpu = None,
                "main_thread" => s.main_thread = None,
                "memory" => s.memory = None,
                "cpu_stall" => s.cpu_stall = None,
                "memory_stall" => s.memory_stall = None,
                "event_loop_delay" => s.event_loop_delay_ms = None,
                "heap" => s.heap = None,
                other => s.custom.retain(|(n, _)| n != other),
            }
        }
        s
    }

    /// One control window: measure every pool, decide, apply.
    pub fn step(&self, now: f64, dt: f64) {
        let signals = self.signals();
        *self.pressure.lock().unwrap() = evaluate(&signals, &Targets::for_profile(self.cfg.profile));
        let pools: Vec<Arc<Pool>> = self.pools.read().unwrap().values().cloned().collect();
        for pool in pools {
            let mut pressure = evaluate(&signals, &Targets::for_profile(pool.profile));
            // Priority decides who backs off first when the node is under
            // pressure: low-priority pools react early, critical ones late.
            pressure.value *= match pool.priority {
                Priority::Low => 1.15,
                Priority::Normal => 1.0,
                Priority::Critical => 0.9,
            };
            let sample = pool.take_window(dt);
            let (decision, limit) = {
                let mut limiter = pool.limiter.lock().unwrap();
                let decision = limiter.update(now, &sample, &pressure);
                if self.cfg.observe_only && !matches!(decision.action, Action::Hold | Action::Grow { .. }) {
                    if matches!(decision.action, Action::Cut { .. }) {
                        // The rate work was completed at when the pool crossed
                        // its line is the capacity to measure demand against.
                        let seen = limiter.snapshot();
                        pool.observe_capacity(seen.capacity.unwrap_or(seen.rate));
                    }
                    // Nothing is enforced, so the limiter's view of the world
                    // would drift from reality. Report and start over.
                    *limiter = Limiter::new(limiter.config().clone());
                }
                (decision, limiter.limit())
            };
            let name = &pool.name;
            match &decision.action {
                Action::Cut { from, to, cause } if self.cfg.observe_only => {
                    self.event(name, format!("would limit {} -> {}: {cause}", show(*from), show(*to)), true)
                }
                Action::Cut { from, to, cause } => {
                    let notable = *from >= UNLIMITED || *to < from * 0.85;
                    self.event(name, format!("limit {} -> {}: {cause}", show(*from), show(*to)), notable)
                }
                Action::Rebase { baseline_ms, restored } if !self.cfg.observe_only => self.event(
                    name,
                    format!(
                        "throughput fell with the limit, so this node is not the bottleneck: baseline now {baseline_ms:.0}ms, limit back to {}",
                        show(*restored)
                    ),
                    true,
                ),
                Action::Unmoved { source, pressure, restored } if !self.cfg.observe_only => self.event(
                    name,
                    format!(
                        "{source} pressure {pressure:.2} stayed where it was while throughput fell with the limit, so the work in flight is not its cause: ignoring it until it rises, limit back to {}",
                        show(*restored)
                    ),
                    true,
                ),
                Action::GaveUp { restored } if !self.cfg.observe_only => self.event(
                    name,
                    format!("work in flight did not drain, cannot judge the limit: back to {}", show(*restored)),
                    true,
                ),
                _ => {}
            }
            let enforced = if self.cfg.observe_only { None } else { limit };
            if pool.proxied {
                pool.set_limit(enforced);
            } else {
                self.push_limit(&pool, enforced);
            }
            pool.refresh_gauges(&sample, enforced, pressure.value, dt);
        }
    }

    /// Sends each SDK client its share of a pool's limit when it changed.
    fn push_limit(&self, pool: &Pool, limit: Option<u32>) {
        let mut clients = self.clients.lock().unwrap();
        let members: Vec<u64> =
            clients.iter().filter(|(_, c)| c.pools.contains(&pool.name)).map(|(&id, _)| id).collect();
        for (id, share) in shares(limit, &members) {
            let Some(client) = clients.get_mut(&id) else { continue };
            if client.sent.get(&pool.name) == Some(&share) {
                continue;
            }
            client.sent.insert(pool.name.clone(), share);
            let msg = json!({"t": "limits", "pools": {pool.name.clone(): {"limit": share}}});
            let _ = client.tx.send(msg.to_string());
        }
    }

    /// A worker process died of resource exhaustion.
    pub fn on_crash(&self, pool: &Pool, inflight: u32) {
        if self.cfg.observe_only {
            return;
        }
        let decision = pool.limiter.lock().unwrap().on_crash(inflight);
        if let Action::Cut { from, to, cause } = decision.action {
            self.event(&pool.name, format!("limit {} -> {}: {cause}", show(from), show(to)), true);
            if pool.proxied {
                pool.set_limit(pool.limiter.lock().unwrap().limit());
            }
        }
    }

    /// Demand over measured capacity for the node: the number to scale on.
    /// Below 1 there is headroom, above 1 work is being turned away.
    pub fn load_factor(&self) -> f64 {
        self.pools.read().unwrap().values().map(|p| p.gauges.lock().unwrap().load_factor).fold(0.0, f64::max)
    }

    pub fn ready_workers(&self) -> usize {
        self.workers.read().unwrap().iter().filter(|w| w.state() == WorkerState::Ready).count()
    }

    // -- persistence --------------------------------------------------------

    fn load_state(&self) {
        let Some(path) = &self.cfg.state_file else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return };
        let saved = v["saved_at"].as_u64().unwrap_or(0);
        if unix_now().saturating_sub(saved) > STATE_MAX_AGE_S {
            return;
        }
        let mut restored = self.restored.lock().unwrap();
        if let Some(pools) = v["pools"].as_object() {
            for (name, p) in pools {
                if let Some(limit) = p["limit"].as_f64() {
                    restored.insert(name.clone(), limit);
                }
            }
        }
    }

    /// Saves learned limits so that a restart under load starts protected.
    pub fn save_state(&self) {
        if self.cfg.observe_only {
            return;
        }
        let Some(path) = &self.cfg.state_file else { return };
        let mut pools = serde_json::Map::new();
        for (name, pool) in self.pools.read().unwrap().iter() {
            if let Some(limit) = pool.limiter.lock().unwrap().snapshot().limit {
                pools.insert(name.clone(), json!({ "limit": limit }));
            }
        }
        let doc = json!({"saved_at": unix_now(), "pools": pools});
        // The default location is the temp directory, which other users of
        // the machine may be able to write to. `create_new` refuses to write
        // through anything that is already there, a planted symlink included.
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut file| file.write_all(doc.to_string().as_bytes()));
        if written.is_ok() {
            let _ = std::fs::rename(&tmp, path);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    // -- reporting ----------------------------------------------------------

    pub fn status(&self) -> Value {
        let sys = self.sys.lock().unwrap().clone();
        let pressure = self.pressure.lock().unwrap().clone();
        let pools: Vec<Value> = self
            .pools
            .read()
            .unwrap()
            .values()
            .map(|p| {
                let snap = p.limiter.lock().unwrap().snapshot();
                let g = p.gauges.lock().unwrap().clone();
                let clients = self.clients.lock().unwrap().values().filter(|c| c.pools.contains(&p.name)).count();
                json!({
                    "name": p.name,
                    "profile": p.profile.as_str(),
                    "enforced_by": if p.proxied { "proxy" } else { "sdk" },
                    "limit": snap.limit.filter(|_| !self.cfg.observe_only).map(|l| l.floor()),
                    "phase": snap.phase.as_str(),
                    "inflight": g.inflight,
                    "utilization": round(g.utilization),
                    "load_factor": round(g.load_factor),
                    "latency_ms": snap.latency_ms.map(round),
                    "baseline_ms": snap.baseline_ms.map(round),
                    "threshold_ms": snap.threshold_ms.map(round),
                    "rate": round(snap.rate),
                    "capacity": snap.capacity.map(round),
                    "shed_rate": round(g.shed_rate),
                    "admitted_total": p.totals.admitted.load(Ordering::Relaxed),
                    "completed_total": p.totals.completed.load(Ordering::Relaxed),
                    "shed_total": p.totals.shed.load(Ordering::Relaxed),
                    "pressure": round(snap.pressure),
                    "pressure_source": snap.pressure_source,
                    "clients": clients,
                })
            })
            .collect();
        let workers: Vec<Value> = self
            .workers
            .read()
            .unwrap()
            .iter()
            .filter(|w| w.state() != WorkerState::Stopped)
            .map(|w| {
                json!({
                    "id": w.id,
                    "pid": w.pid.load(Ordering::Relaxed),
                    "port": w.port,
                    "state": w.state().as_str(),
                    "inflight": w.inflight.load(Ordering::Relaxed),
                    "restarts": w.restarts.load(Ordering::Relaxed),
                    "rss_bytes": w.rss.load(Ordering::Relaxed),
                    "cpu": w.cpu_milli.load(Ordering::Relaxed) as f64 / 1000.0,
                })
            })
            .collect();
        let events: Vec<Value> =
            self.events.lock().unwrap().iter().map(|(at, e)| json!({"at": at, "event": e})).collect();
        let clients: Vec<Value> = self
            .clients
            .lock()
            .unwrap()
            .values()
            .map(|c| {
                let mut pools: Vec<&String> = c.pools.iter().collect();
                pools.sort();
                let report = c.report.as_ref().filter(|(at, _)| at.elapsed() <= STALE).map(|(_, r)| r);
                json!({
                    "pid": c.pid,
                    "runtime": c.runtime,
                    "pools": pools,
                    "event_loop_delay_ms": report.and_then(|r| r.eld_p99_ms).map(round),
                    "event_loop_utilization": report.and_then(|r| r.elu).map(round),
                    "heap": report.and_then(|r| Some(r.heap_used? / r.heap_limit.filter(|l| *l > 0.0)?)).map(round),
                    "gc": report.and_then(|r| r.gc).map(round),
                    "rss_bytes": report.and_then(|r| r.rss).map(|v| v as u64),
                    "cpu": report.and_then(|r| r.cpu).map(round),
                })
            })
            .collect();
        json!({
            "name": self.cfg.name,
            "version": env!("CARGO_PKG_VERSION"),
            "mode": self.mode,
            "profile": self.cfg.profile.as_str(),
            "observe_only": self.cfg.observe_only,
            "draining": self.draining.load(Ordering::Relaxed),
            "uptime_s": self.started.elapsed().as_secs(),
            "load_factor": round(self.load_factor()),
            "node": {
                "cpus": self.cfg.cpus.unwrap_or(sys.cpus),
                "cpu": match self.cfg.cpus {
                    Some(allowed) => self.own_usage().map(|(ours, _)| round(ours / allowed)),
                    None => sys.cpu.map(round),
                },
                "memory": sys.memory.map(round),
                "memory_limit_bytes": sys.memory_limit,
                // Whose usage the readings describe: this service's own
                // cgroup, or the whole machine it shares with others.
                "cpu_scope": if self.cfg.cpus.is_some() {
                    "allowance"
                } else if sys.cpu_scoped {
                    "cgroup"
                } else {
                    "host"
                },
                "memory_scope": if sys.memory_scoped { "cgroup" } else { "host" },
                "cpu_stall": sys.cpu_stall.map(round),
                "memory_stall": sys.memory_stall.map(round),
            },
            "pressure": {"value": round(pressure.value), "source": pressure.source},
            "pools": pools,
            "workers": workers,
            "clients": clients,
            "gauges": *self.gauges.lock().unwrap(),
            "events": events,
        })
    }

    /// Flat list of `(metric, labels, value)` used by every metrics format.
    pub fn metrics(&self) -> Vec<Metric> {
        let mut out = Vec::new();
        let sys = self.sys.lock().unwrap().clone();
        out.push(("load_factor", vec![], self.load_factor()));
        out.push(("pressure", vec![], self.pressure.lock().unwrap().value));
        if let Some(v) = sys.cpu {
            out.push(("cpu_utilization", vec![], v));
        }
        if let Some(v) = sys.memory {
            out.push(("memory_utilization", vec![], v));
        }
        let workers = self.workers.read().unwrap();
        if !workers.is_empty() {
            out.push(("workers", vec![], self.ready_workers() as f64));
        }
        drop(workers);
        for p in self.pools.read().unwrap().values() {
            let snap = p.limiter.lock().unwrap().snapshot();
            let g = p.gauges.lock().unwrap().clone();
            let l = || vec![("pool", p.name.clone())];
            // -1 stands for "no limit" so the series is continuous.
            out.push(("limit", l(), snap.limit.filter(|_| !self.cfg.observe_only).map_or(-1.0, |v| v.floor())));
            out.push(("inflight", l(), g.inflight as f64));
            out.push(("utilization", l(), g.utilization));
            out.push(("pool_load_factor", l(), g.load_factor));
            out.push(("shed_rate", l(), g.shed_rate));
            out.push(("throughput", l(), snap.rate));
            if let Some(v) = snap.capacity {
                out.push(("capacity", l(), v));
            }
            if let Some(v) = snap.latency_ms {
                out.push(("latency_ms", l(), v));
            }
            if let Some(v) = snap.baseline_ms {
                out.push(("baseline_ms", l(), v));
            }
            out.push(("admitted_total", l(), p.totals.admitted.load(Ordering::Relaxed) as f64));
            out.push(("completed_total", l(), p.totals.completed.load(Ordering::Relaxed) as f64));
            out.push(("shed_total", l(), p.totals.shed.load(Ordering::Relaxed) as f64));
        }
        for (name, v) in self.gauges.lock().unwrap().iter() {
            out.push(("gauge", vec![("name", name.clone())], *v));
        }
        out
    }
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Runs the control loop until the process exits.
pub async fn control_loop(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(shared.cfg.window);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let start = Instant::now();
    let mut last = start;
    let mut saved = start;
    loop {
        tick.tick().await;
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f64();
        last = now;
        if dt <= 0.0 {
            continue;
        }
        shared.step(now.duration_since(start).as_secs_f64(), dt);
        if now.duration_since(saved) > Duration::from_secs(30) {
            saved = now;
            shared.save_state();
        }
    }
}

/// Refreshes resource readings once a second.
pub async fn monitor_loop(shared: Arc<Shared>) {
    let mut monitor = crate::sysmon::Monitor::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut cpu_before: HashMap<u32, (Instant, f64, Option<f64>)> = HashMap::new();
    loop {
        tick.tick().await;
        let mut sample = monitor.sample();
        // Two readings a second apart are jumpy. Blend with the previous one.
        {
            let mut sys = shared.sys.lock().unwrap();
            if let (Some(prev), Some(now)) = (sys.cpu, sample.cpu) {
                sample.cpu = Some(0.5 * prev + 0.5 * now);
            }
            *sys = sample;
        }
        for w in shared.workers.read().unwrap().iter() {
            let pid = w.pid.load(Ordering::Relaxed);
            if pid == 0 || w.state() == WorkerState::Stopped {
                continue;
            }
            let Some(p) = crate::sysmon::process(pid) else { continue };
            w.rss.store(p.rss, Ordering::Relaxed);
            let now = Instant::now();
            if let Some((then, cpu, main)) = cpu_before.insert(pid, (now, p.cpu_s, p.main_thread_s)) {
                let dt = now.duration_since(then).as_secs_f64();
                if dt > 0.0 {
                    w.cpu_milli.store(((p.cpu_s - cpu).max(0.0) / dt * 1000.0) as u32, Ordering::Relaxed);
                    if let (Some(before), Some(after)) = (main, p.main_thread_s) {
                        w.main_cpu_milli.store(((after - before).max(0.0) / dt * 1000.0) as u32, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worker(cpu_milli: u32, rss: u64) -> Arc<Worker> {
        Arc::new(Worker {
            id: 0,
            port: 0,
            pid: AtomicU32::new(4242),
            state: Mutex::new(WorkerState::Ready),
            inflight: AtomicU32::new(0),
            restarts: AtomicU32::new(0),
            rss: AtomicU64::new(rss),
            cpu_milli: AtomicU32::new(cpu_milli),
            main_cpu_milli: AtomicU32::new(u32::MAX),
            retire: tokio::sync::Notify::new(),
            retired: AtomicBool::new(false),
        })
    }

    fn busy_machine() -> SysSample {
        SysSample {
            cpus: 12.0,
            cpu: Some(0.95),
            memory: Some(0.90),
            memory_limit: Some(32 << 30),
            memory_used: Some(30 << 30),
            ..Default::default()
        }
    }

    #[test]
    fn a_busy_machine_is_not_pressure_when_the_service_is_not_what_keeps_it_busy() {
        let shared = Shared::new(Config::for_tests(), "run");
        *shared.sys.lock().unwrap() = busy_machine();
        // Nothing is known about the service's own usage: no claim is made.
        let s = shared.signals();
        assert_eq!((s.cpu, s.memory), (None, None));

        // Two workers using two of twelve cores, on a machine that other
        // programs keep at 95%. Holding work back would not relieve it.
        shared.workers.write().unwrap().push(worker(1000, 1 << 30));
        shared.workers.write().unwrap().push(worker(1000, 1 << 30));
        let s = shared.signals();
        assert!(s.cpu.unwrap() < 0.2, "cpu {:?}", s.cpu);
        assert!(evaluate(&s, &Targets::for_profile(Profile::Latency)).value < 1.0);

        // The same machine when the service is what keeps it busy: eight of
        // the 8.6 cores it could have.
        for w in shared.workers.read().unwrap().iter() {
            w.cpu_milli.store(4000, Ordering::Relaxed);
        }
        let s = shared.signals();
        assert!((s.cpu.unwrap() - 8.0 / 8.6).abs() < 1e-9, "cpu {:?}", s.cpu);
        let pressure = evaluate(&s, &Targets::for_profile(Profile::Latency));
        assert!(pressure.value > 1.0 && pressure.source == "cpu", "pressure {pressure:?}");

        // A reading from the service's own cgroup is all its own.
        shared.sys.lock().unwrap().cpu_scoped = true;
        assert_eq!(shared.signals().cpu, Some(0.95));
    }

    fn sdk(elu: f64, gc: f64) -> Client {
        let (tx, _rx) = mpsc::unbounded_channel();
        Client {
            pid: 1,
            runtime: "node".into(),
            tx,
            pools: HashSet::new(),
            sent: HashMap::new(),
            report: Some((Instant::now(), RuntimeReport { elu: Some(elu), gc: Some(gc), ..Default::default() })),
            pressure: HashMap::new(),
        }
    }

    #[test]
    fn a_single_threaded_process_is_measured_by_its_own_thread() {
        // Twelve CPUs, one event loop: the machine reads idle while the
        // process has nothing left.
        let shared = Shared::new(Config::for_tests(), "agent");
        *shared.sys.lock().unwrap() = SysSample { cpus: 12.0, cpu: Some(0.08), ..Default::default() };
        shared.clients.lock().unwrap().insert(1, sdk(0.98, 0.01));
        let s = shared.signals();
        assert!((s.main_thread.unwrap() - 0.97).abs() < 1e-9, "main thread {:?}", s.main_thread);
        let pressure = evaluate(&s, &Targets::for_profile(Profile::Latency));
        assert!(pressure.value > 1.0 && pressure.source == "main_thread", "pressure {pressure:?}");

        // A loop that the collector keeps busy has room for more work.
        shared.clients.lock().unwrap().insert(1, sdk(1.0, 0.45));
        let s = shared.signals();
        assert!((s.main_thread.unwrap() - 0.55).abs() < 1e-9, "main thread {:?}", s.main_thread);
        assert!(evaluate(&s, &Targets::for_profile(Profile::Latency)).value < 1.0);

        // An idle helper process next to a busy one does not water it down.
        shared.clients.lock().unwrap().insert(1, sdk(0.96, 0.0));
        shared.clients.lock().unwrap().insert(2, sdk(0.0, 0.0));
        assert!(shared.signals().main_thread.unwrap() > 0.94);
    }

    #[test]
    fn workers_without_an_sdk_are_measured_by_what_the_system_says_of_their_main_thread() {
        let mut cfg = Config::for_tests();
        cfg.single_threaded = true;
        let shared = Shared::new(cfg, "run");
        let w = worker(1300, 1 << 30);
        shared.workers.write().unwrap().push(w.clone());
        // Where the platform does not tell threads apart, no claim is made.
        assert_eq!(shared.signals().main_thread, None);
        // 1.3 cores in all (the thread pool is busy too), 0.96 of one on the main thread.
        w.main_cpu_milli.store(960, Ordering::Relaxed);
        assert!((shared.signals().main_thread.unwrap() - 0.96).abs() < 1e-9);

        // A runtime with many threads of its own is not judged by one of them.
        let mut cfg = Config::for_tests();
        cfg.single_threaded = false;
        let threaded = Shared::new(cfg, "run");
        threaded.workers.write().unwrap().push(w);
        assert_eq!(threaded.signals().main_thread, None);
    }

    #[test]
    fn a_cpu_allowance_is_what_the_service_is_measured_against() {
        // One process told to stay within one CPU of a twelve-CPU machine
        // that is otherwise idle: without the allowance it looks 8% busy.
        let mut cfg = Config::for_tests();
        cfg.cpus = Some(1.0);
        let shared = Shared::new(cfg, "agent");
        *shared.sys.lock().unwrap() = SysSample { cpus: 12.0, cpu: Some(0.08), ..Default::default() };
        assert_eq!(shared.signals().cpu, None, "nothing is known about the service's own usage yet");

        shared.workers.write().unwrap().push(worker(970, 1 << 30));
        let s = shared.signals();
        assert!((s.cpu.unwrap() - 0.97).abs() < 1e-9, "cpu {:?}", s.cpu);
        let pressure = evaluate(&s, &Targets::for_profile(Profile::Latency));
        assert!(pressure.value > 1.0 && pressure.source == "cpu", "pressure {pressure:?}");
        assert_eq!(shared.status()["node"]["cpus"], 1.0);
        assert_eq!(shared.status()["node"]["cpu_scope"], "allowance");

        // Within the allowance there is nothing to act on.
        shared.workers.read().unwrap()[0].cpu_milli.store(600, Ordering::Relaxed);
        assert!(evaluate(&shared.signals(), &Targets::for_profile(Profile::Latency)).value < 1.0);
    }

    #[test]
    fn memory_counts_while_the_service_makes_it_climb() {
        let shared = Shared::new(Config::for_tests(), "run");
        let mut sys = busy_machine();
        sys.memory_used = Some(20 << 30);
        *shared.sys.lock().unwrap() = sys;
        shared.workers.write().unwrap().push(worker(1000, 12 << 30));
        // 12 GiB used by the service, 12 GiB free: half of what it could
        // have. Not climbing, so nothing to act on.
        assert_eq!(shared.signals().memory, None);
        // The service grows into the free memory.
        shared.workers.read().unwrap()[0].rss.store(22 << 30, Ordering::Relaxed);
        shared.sys.lock().unwrap().memory_used = Some(30 << 30);
        let s = shared.signals();
        assert!((s.memory.unwrap() - 22.0 / 24.0).abs() < 1e-9, "memory {:?}", s.memory);
        assert!(evaluate(&s, &Targets::for_profile(Profile::Balanced)).sticky);

        // A small process on a machine that others have filled says nothing.
        let shared = Shared::new(Config::for_tests(), "run");
        *shared.sys.lock().unwrap() = busy_machine();
        shared.workers.write().unwrap().push(worker(1000, 1 << 30));
        assert_eq!(shared.signals().memory, None);
        shared.sys.lock().unwrap().memory_used = Some(32 << 30);
        assert!(shared.signals().memory.unwrap_or(0.0) < 0.1);
    }

    #[test]
    fn learned_limits_survive_a_restart_and_are_not_written_through_a_planted_link() {
        let dir = std::env::temp_dir().join(format!("ll-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("svc.state.json");
        let victim = dir.join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        // Someone else got to the temp directory first.
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();

        let mut cfg = Config::for_tests();
        cfg.state_file = Some(path.clone());
        cfg.initial_concurrency = Some(12);
        let shared = Shared::new(cfg.clone(), "run");
        shared.ensure_pool("http", Profile::Balanced, Priority::Normal, true, None, None);
        shared.save_state();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);

        // The next start begins where this one left off.
        cfg.initial_concurrency = None;
        let again = Shared::new(cfg, "run");
        let pool = again.ensure_pool("http", Profile::Balanced, Priority::Normal, true, None, None);
        assert_eq!(pool.limiter.lock().unwrap().limit(), Some(12));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn observing_neither_enforces_a_startup_cap_nor_overwrites_learned_state() {
        let mut cfg = Config::for_tests();
        cfg.observe_only = true;
        cfg.max_concurrency = Some(1);
        let path = std::env::temp_dir().join(format!("ll-observe-{}.json", std::process::id()));
        cfg.state_file = Some(path.clone());
        std::fs::write(&path, "saved").unwrap();
        let shared = Shared::new(cfg, "run");
        let pool = shared.ensure_pool("http", Profile::Balanced, Priority::Normal, true, None, None);
        let _first = pool.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let _second = pool.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        assert!(shared.status()["pools"][0]["limit"].is_null());
        assert!(shared.metrics().iter().any(|(key, _, value)| *key == "limit" && *value == -1.0));
        shared.save_state();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "saved");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn signals_can_be_ignored_by_name() {
        let mut cfg = Config::for_tests();
        cfg.ignore_signals = vec!["cpu".into()];
        let shared = Shared::new(cfg, "run");
        let mut sys = busy_machine();
        sys.cpu_scoped = true;
        *shared.sys.lock().unwrap() = sys;
        assert_eq!(shared.signals().cpu, None);
    }
}
