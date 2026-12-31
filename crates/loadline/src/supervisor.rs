//! Runs the service as a set of worker processes and keeps them running.
//!
//! The service does not need to know how big its node is: loadline starts as
//! many processes as the node has room for, restarts the ones that die,
//! replaces the ones that grow too large, and gives a worker's memory back
//! when the node is short of it.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use loadline_core::workers::{desired_workers, WorkerInputs};
use loadline_core::Targets;
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

use crate::pool::Pool;
use crate::state::{Shared, Worker, WorkerState};

/// A worker that stays up this long is considered to have started properly.
const STABLE_AFTER: Duration = Duration::from_secs(30);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

pub struct Supervisor {
    shared: Arc<Shared>,
    command: Vec<String>,
    /// Workers listen on a port each and the proxy balances across them.
    with_ports: bool,
    /// Pool whose limit is lowered when a worker dies of resource exhaustion.
    pool: Option<Arc<Pool>>,
    pub min: u32,
    pub max: u32,
    /// Whether the worker count follows memory.
    pub elastic: bool,
    next_id: AtomicU32,
    /// Extra `NODE_OPTIONS` that loads the Node SDK into node workers.
    node_register: Option<PathBuf>,
    /// The service listens on this port whatever `PORT` says.
    fixed_port: Option<u16>,
    /// Held while the set of workers is being changed.
    busy: tokio::sync::Mutex<()>,
    spawned_once: AtomicBool,
}

fn signal_group(pid: u32, signal: libc::c_int) {
    if pid > 0 {
        // Negative pid: the whole process group, so that a worker started
        // through a wrapper (`npm start`) goes down with its children.
        unsafe {
            libc::kill(-(pid as i32), signal);
        }
    }
}

/// A free local port. There is a small window in which another process could
/// take it before the worker binds; the worker then fails to start and is
/// given a new one.
fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).ok()
}

fn is_node(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    matches!(name, "node" | "nodejs" | "npm" | "npx" | "yarn" | "pnpm" | "tsx" | "ts-node")
}

/// Where the Node SDK's preload script is, if the service has it installed.
fn find_node_register() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("LOADLINE_NODE_REGISTER") {
        let path = PathBuf::from(path);
        return path.exists().then_some(path);
    }
    let cwd = std::env::current_dir().ok()?;
    cwd.ancestors().map(|dir| dir.join("node_modules/@loadline/node/register.js")).find(|p| p.exists())
}

impl Supervisor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        shared: Arc<Shared>,
        command: Vec<String>,
        pool: Option<Arc<Pool>>,
        min: u32,
        max: u32,
        elastic: bool,
        inject: bool,
        fixed_port: Option<u16>,
    ) -> Arc<Self> {
        let node_register = (inject && is_node(&command[0])).then(find_node_register).flatten();
        if let Some(path) = &node_register {
            shared.log(&format!("node service detected: loading the SDK from {}", path.display()));
        }
        Arc::new(Self {
            with_ports: pool.is_some(),
            shared,
            command,
            pool,
            min,
            max,
            elastic,
            next_id: AtomicU32::new(0),
            node_register,
            fixed_port,
            busy: tokio::sync::Mutex::new(()),
            spawned_once: AtomicBool::new(false),
        })
    }

    fn active(&self) -> Vec<Arc<Worker>> {
        self.shared
            .workers
            .read()
            .unwrap()
            .iter()
            .filter(|w| matches!(w.state(), WorkerState::Starting | WorkerState::Ready))
            .cloned()
            .collect()
    }

    /// Starts one more worker.
    pub fn add_worker(self: &Arc<Self>) -> Option<Arc<Worker>> {
        let port = match (self.with_ports, self.fixed_port) {
            (false, _) => 0,
            (true, Some(port)) => port,
            (true, None) => free_port()?,
        };
        let worker = Arc::new(Worker {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            port,
            pid: AtomicU32::new(0),
            state: Mutex::new(WorkerState::Starting),
            inflight: AtomicU32::new(0),
            restarts: AtomicU32::new(0),
            rss: AtomicU64::new(0),
            cpu_milli: AtomicU32::new(0),
            main_cpu_milli: AtomicU32::new(u32::MAX),
            retire: tokio::sync::Notify::new(),
            retired: AtomicBool::new(false),
        });
        self.shared.workers.write().unwrap().push(worker.clone());
        tokio::spawn(self.clone().run(worker.clone()));
        Some(worker)
    }

    fn spawn(&self, w: &Worker) -> std::io::Result<Child> {
        let port = w.port.to_string();
        let mut cmd = Command::new(&self.command[0]);
        cmd.args(self.command[1..].iter().map(|a| a.replace("{port}", &port)))
            .env("LOADLINE_SOCKET", &self.shared.cfg.socket)
            .env("LOADLINE_WORKER", w.id.to_string())
            .stdin(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        // A worker must not outlive a loadline that was killed outright.
        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        if self.with_ports {
            cmd.env(&self.shared.cfg.port_env, &port);
        }
        if let Some(register) = &self.node_register {
            let existing = std::env::var("NODE_OPTIONS").unwrap_or_default();
            cmd.env("NODE_OPTIONS", format!("{existing} --require {}", register.display()).trim());
        }
        cmd.spawn()
    }

    /// Stops a worker's process: asks first, insists after the grace period.
    async fn stop(&self, child: &mut Child, pid: u32) {
        signal_group(pid, libc::SIGTERM);
        if tokio::time::timeout(self.shared.cfg.grace, child.wait()).await.is_err() {
            signal_group(pid, libc::SIGKILL);
            let _ = child.wait().await;
        }
    }

    async fn wait_ready(port: u16) {
        loop {
            if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The life of one worker slot: start, watch, restart, until retired.
    async fn run(self: Arc<Self>, w: Arc<Worker>) {
        let mut backoff = Duration::from_millis(100);
        while !w.retired.load(Ordering::Relaxed) {
            let mut child = match self.spawn(&w) {
                Ok(child) => child,
                Err(e) => {
                    // A command that cannot be executed will not start working
                    // by being retried.
                    crate::log::error(&format!("cannot start `{}`: {e}", self.command[0]));
                    if !self.spawned_once.load(Ordering::Relaxed) {
                        std::process::exit(127);
                    }
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    continue;
                }
            };
            self.spawned_once.store(true, Ordering::Relaxed);
            let pid = child.id().unwrap_or(0);
            w.pid.store(pid, Ordering::Relaxed);
            w.set_state(WorkerState::Starting);
            let started = Instant::now();

            let ready = async {
                if self.with_ports {
                    Self::wait_ready(w.port).await;
                }
            };
            tokio::pin!(ready);
            let deadline = tokio::time::sleep(self.shared.cfg.startup_timeout);
            tokio::pin!(deadline);
            let mut is_ready = false;

            let status = loop {
                tokio::select! {
                    status = child.wait() => break status.ok(),
                    _ = &mut ready, if !is_ready => {
                        is_ready = true;
                        // A worker being retired while it starts stays out of rotation.
                        if w.state() == WorkerState::Starting {
                            w.set_state(WorkerState::Ready);
                        }
                    }
                    _ = &mut deadline, if !is_ready => {
                        self.shared.log(&format!(
                            "worker {} (pid {pid}) is not accepting connections on port {} after {:?}: restarting it. \
                             The service must listen on the port in ${} (or pass --port)",
                            w.id, w.port, self.shared.cfg.startup_timeout, self.shared.cfg.port_env
                        ));
                        self.stop(&mut child, pid).await;
                        break None;
                    }
                    _ = w.retire.notified() => {
                        self.stop(&mut child, pid).await;
                        self.forget(&w);
                        return;
                    }
                }
            };

            if w.retired.load(Ordering::Relaxed) || self.shared.draining.load(Ordering::Relaxed) {
                break;
            }
            w.set_state(WorkerState::Starting);
            w.restarts.fetch_add(1, Ordering::Relaxed);
            let uptime = started.elapsed();
            if let Some(status) = status {
                use std::os::unix::process::ExitStatusExt;
                // Killed by the kernel's OOM killer (SIGKILL) or aborted by its
                // runtime for running out of heap (SIGABRT): the work in flight
                // was more than the process could hold.
                let exhausted = matches!(status.signal(), Some(libc::SIGKILL) | Some(libc::SIGABRT))
                    || matches!(status.code(), Some(134) | Some(137));
                self.shared.log(&format!(
                    "worker {} (pid {pid}) exited ({status}) after {:.1}s{}",
                    w.id,
                    uptime.as_secs_f64(),
                    if exhausted { ", likely out of memory" } else { "" }
                ));
                if exhausted {
                    // Without a proxy the work is whatever the SDKs in the
                    // worker were doing, in every pool.
                    let pools: Vec<Arc<Pool>> = match &self.pool {
                        Some(pool) => vec![pool.clone()],
                        None => self.shared.pools.read().unwrap().values().cloned().collect(),
                    };
                    for pool in pools {
                        let inflight = pool.inflight().max(pool.gauges.lock().unwrap().inflight);
                        self.shared.on_crash(&pool, inflight);
                    }
                }
            }
            if uptime > STABLE_AFTER {
                backoff = Duration::from_millis(100);
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = w.retire.notified() => break,
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
        self.forget(&w);
    }

    fn forget(&self, w: &Arc<Worker>) {
        w.set_state(WorkerState::Stopped);
        self.shared.workers.write().unwrap().retain(|other| !Arc::ptr_eq(other, w));
    }

    /// Takes a worker out of rotation, lets its requests finish, stops it.
    pub async fn retire(&self, w: &Arc<Worker>) {
        w.set_state(WorkerState::Draining);
        let deadline = Instant::now() + self.shared.cfg.grace;
        while w.inflight.load(Ordering::Relaxed) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        w.retired.store(true, Ordering::Relaxed);
        w.retire.notify_one();
    }

    /// Stops a worker and starts another in its place, in that order.
    ///
    /// On a port fixed in the service the two cannot listen together, and a
    /// replacement started early would look ready the moment the old worker
    /// answered for it. Its requests finish, it stops, and until the new
    /// process listens the proxy answers 503.
    async fn restart(self: &Arc<Self>, old: &Arc<Worker>, why: &str) {
        self.shared.log(&format!(
            "restarting worker {} ({why}): its port is fixed, so nothing is served until it listens again",
            old.id
        ));
        self.retire(old).await;
        // Retiring asks; the port is free once the process has gone.
        let deadline = Instant::now() + self.shared.cfg.grace + Duration::from_secs(2);
        while old.state() != WorkerState::Stopped && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if !self.shared.draining.load(Ordering::Relaxed) {
            self.add_worker();
        }
    }

    /// Starts a replacement, waits for it to take traffic, retires the old one.
    async fn replace(self: &Arc<Self>, old: &Arc<Worker>, why: &str) {
        if self.with_ports && self.fixed_port.is_some() {
            return self.restart(old, why).await;
        }
        self.shared.log(&format!("replacing worker {} ({why})", old.id));
        let Some(new) = self.add_worker() else { return };
        let deadline = Instant::now() + self.shared.cfg.startup_timeout;
        while new.state() != WorkerState::Ready && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if new.state() == WorkerState::Ready {
            self.retire(old).await;
        } else {
            // Never trade a working process for one that did not come up.
            self.shared.log(&format!("replacement for worker {} did not become ready; keeping it", old.id));
            self.retire(&new).await;
        }
    }

    /// Replaces every worker, one at a time, without dropping capacity.
    pub async fn rolling_restart(self: &Arc<Self>) {
        let _changing = self.busy.lock().await;
        for w in self.active() {
            self.replace(&w, "reload requested").await;
        }
    }

    /// Adjusts the worker count to memory and replaces workers that outgrew
    /// their allowance.
    pub async fn manage(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.tick().await;
        loop {
            tick.tick().await;
            if self.shared.draining.load(Ordering::Relaxed) {
                return;
            }
            let Ok(_changing) = self.busy.try_lock() else { continue };
            let active = self.active();
            if active.iter().any(|w| w.state() == WorkerState::Starting) {
                continue;
            }

            if let Some(max) = self.shared.cfg.worker_max_memory {
                if let Some(big) = active.iter().find(|w| w.rss.load(Ordering::Relaxed) > max) {
                    let why = format!(
                        "{} MiB resident, over the {} MiB allowance",
                        big.rss.load(Ordering::Relaxed) >> 20,
                        max >> 20
                    );
                    self.replace(big, &why).await;
                    continue;
                }
            }

            if !self.elastic {
                continue;
            }
            let sys = self.shared.sys.lock().unwrap().clone();
            let per_worker = match (sys.memory_limit, active.len()) {
                (Some(limit), n) if limit > 0 && n > 0 => {
                    let total: u64 = active.iter().map(|w| w.rss.load(Ordering::Relaxed)).sum();
                    Some(total as f64 / n as f64 / limit as f64)
                }
                _ => None,
            };
            let current = active.len() as u32;
            let desired = desired_workers(&WorkerInputs {
                current,
                min: self.min,
                max: self.max,
                memory: sys.memory,
                memory_target: Targets::for_profile(self.shared.cfg.profile).memory,
                worker_memory: per_worker,
            });
            if desired < current {
                if let Some(biggest) = active.iter().max_by_key(|w| w.rss.load(Ordering::Relaxed)) {
                    self.shared.log(&format!(
                        "memory at {:.0}%: stopping worker {} to give its memory back ({} -> {} workers)",
                        sys.memory.unwrap_or(0.0) * 100.0,
                        biggest.id,
                        current,
                        desired
                    ));
                    let biggest = biggest.clone();
                    self.retire(&biggest).await;
                }
            } else if desired > current {
                self.shared.log(&format!("memory has room: starting a worker ({current} -> {desired} workers)"));
                self.add_worker();
            }
        }
    }

    /// Stops every worker and waits for them to exit.
    pub async fn stop_all(&self) {
        let workers: Vec<Arc<Worker>> = self.shared.workers.read().unwrap().clone();
        for w in &workers {
            w.retired.store(true, Ordering::Relaxed);
            w.retire.notify_one();
        }
        let deadline = Instant::now() + self.shared.cfg.grace + Duration::from_secs(2);
        while Instant::now() < deadline && workers.iter().any(|w| w.state() != WorkerState::Stopped) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use loadline_core::{Priority, Profile};

    fn supervisor(command: &[&str]) -> (Arc<Shared>, Arc<Supervisor>) {
        let mut cfg = Config::for_tests();
        cfg.grace = Duration::from_millis(500);
        let shared = Shared::new(cfg, "run");
        let sup = Supervisor::new(
            shared.clone(),
            command.iter().map(|s| s.to_string()).collect(),
            None,
            1,
            4,
            false,
            false,
            None,
        );
        (shared, sup)
    }

    async fn until(what: impl Fn() -> bool) -> bool {
        for _ in 0..200 {
            if what() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }

    #[tokio::test]
    async fn restarts_a_worker_that_exits_and_stops_on_request() {
        // Exits almost at once: the supervisor has to keep restarting it.
        let (_shared, sup) = supervisor(&["sh", "-c", "sleep 0.05"]);
        let w = sup.add_worker().unwrap();
        assert!(until(|| w.restarts.load(Ordering::Relaxed) >= 2).await, "restarted");
        sup.stop_all().await;
        assert_eq!(w.state(), WorkerState::Stopped);
        let restarts = w.restarts.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(w.restarts.load(Ordering::Relaxed), restarts, "no restarts after stopping");
    }

    #[tokio::test]
    async fn stops_the_whole_process_group() {
        // The worker is a shell whose child would outlive it if only the
        // shell were signalled.
        let (_shared, sup) = supervisor(&["sh", "-c", "sleep 300 & wait"]);
        let w = sup.add_worker().unwrap();
        assert!(until(|| w.state() == WorkerState::Ready).await);
        let pid = w.pid.load(Ordering::Relaxed);
        assert!(pid > 0);
        sup.stop_all().await;
        assert_eq!(w.state(), WorkerState::Stopped);
        // Nothing is left in the group to signal.
        let alive = unsafe { libc::kill(-(pid as i32), 0) } == 0;
        assert!(!alive, "process group {pid} still has members");
    }

    #[tokio::test]
    async fn passes_the_worker_its_environment() {
        let dir = std::env::temp_dir().join(format!("ll-sup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("env.txt");
        let script = format!("echo \"$LOADLINE_WORKER $LOADLINE_SOCKET {{port}}\" > {}; sleep 30", out.display());
        let (_shared, sup) = supervisor(&["sh", "-c", &script]);
        let w = sup.add_worker().unwrap();
        assert!(until(|| out.exists() && !std::fs::read_to_string(&out).unwrap().is_empty()).await);
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.trim(), format!("{} /nonexistent/loadline-test.sock 0", w.id));
        sup.stop_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_worker_on_a_fixed_port_is_stopped_before_its_replacement_starts() {
        // Stands in for the port the service listens on. Whatever holds it
        // answers a readiness check, which is how a replacement started
        // beside the old worker would look ready before it had bound anything.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let dir = std::env::temp_dir().join(format!("ll-sup-fixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("order.txt");
        let script = format!(
            "trap 'echo \"stop $LOADLINE_WORKER\" >> {out}; exit 0' TERM; \
             echo \"start $LOADLINE_WORKER\" >> {out}; \
             sleep 300 & wait",
            out = out.display()
        );
        let mut cfg = Config::for_tests();
        cfg.grace = Duration::from_millis(500);
        let shared = Shared::new(cfg, "run");
        let pool = shared.ensure_pool("http", Profile::Balanced, Priority::Normal, true, None, None);
        let command = vec!["sh".to_string(), "-c".to_string(), script];
        let sup = Supervisor::new(shared.clone(), command, Some(pool), 1, 1, false, false, Some(port));

        let events = || std::fs::read_to_string(&out).unwrap_or_default();
        let old = sup.add_worker().unwrap();
        assert!(until(|| old.state() == WorkerState::Ready).await);
        // Ready is the listener above answering; the process is running once
        // it has said so.
        assert!(until(|| events().lines().count() == 1).await, "the first worker started");
        sup.rolling_restart().await;

        assert_eq!(old.state(), WorkerState::Stopped);
        let workers = shared.workers.read().unwrap().clone();
        assert_eq!(workers.len(), 1, "one worker, as before");
        let new = workers[0].clone();
        assert_ne!(new.id, old.id);
        assert!(until(|| new.state() == WorkerState::Ready).await, "the new worker came up");
        assert!(until(|| events().lines().count() >= 3).await, "three events, not {:?}", events());
        let text = events();
        let order: Vec<&str> = text.lines().collect();
        let expected = [format!("start {}", old.id), format!("stop {}", old.id), format!("start {}", new.id)];
        assert_eq!(order, expected, "the old worker had gone before the new one started");

        sup.stop_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recognises_node_commands() {
        assert!(is_node("node"));
        assert!(is_node("/usr/local/bin/node"));
        assert!(is_node("npm"));
        assert!(!is_node("java"));
        assert!(!is_node("./server"));
    }
}
