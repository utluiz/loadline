//! loadline keeps a service at the load it can carry.
//!
//! It finds out how much concurrent work a node handles before latency or
//! resources give way, holds the service at that line, turns the excess away
//! cheaply, and reports how full the node is so that autoscaling can act on a
//! number that means something.

mod admin;
mod config;
mod ipc;
mod log;
mod pool;
mod proxy;
mod simulate;
mod state;
mod supervisor;
mod sysmon;

use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use loadline_core::workers::{auto_workers, is_single_threaded_runtime};
use loadline_core::{Priority, Profile};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::signal::unix::{signal, SignalKind};

use crate::config::{
    parse_bytes, parse_cpus, parse_duration, parse_emit, parse_listen, parse_mode, parse_profile, Config, Emit,
};
use crate::proxy::Proxy;
use crate::state::{Shared, Worker, WorkerState};
use crate::supervisor::Supervisor;

/// Name of the pool of requests that go through the proxy.
pub const HTTP_POOL: &str = "http";

#[derive(Parser)]
#[command(
    name = "loadline",
    version,
    about = "Keeps a service at the load it can carry",
    long_about = "loadline finds out how much concurrent work a node can handle, holds the service at that \
                  line, turns the excess away before it does damage, and reports how full the node is.\n\n\
                  Every option can also be set through an environment variable named LOADLINE_<OPTION>."
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start a service under loadline: `loadline run --listen 8080 -- node server.js`
    Run(RunArgs),
    /// Run next to a service that is started some other way (sidecar)
    Agent(AgentArgs),
    /// Show what a running loadline is doing
    Status(StatusArgs),
    /// Replay an overload scenario with and without loadline
    Simulate(SimulateArgs),
}

#[derive(Args)]
struct Common {
    /// Name of the service in metrics. Defaults to the current directory's name
    #[arg(long, env = "LOADLINE_NAME")]
    name: Option<String>,
    /// What to favour: `latency` (APIs), `balanced`, or `throughput` (background workers)
    #[arg(long, short, env = "LOADLINE_PROFILE", default_value = "balanced", value_parser = parse_profile)]
    profile: Profile,
    /// Per-pool ceiling for normal work. Critical requests and per-client minimums may exceed it
    #[arg(long, env = "LOADLINE_MAX_CONCURRENCY")]
    max_concurrency: Option<u32>,
    /// Start limited to this much concurrent work instead of unlimited
    #[arg(long, env = "LOADLINE_INITIAL_CONCURRENCY")]
    initial_concurrency: Option<u32>,
    /// CPUs the service may use, such as `1` or `500m`. By default the container's CPU limit, or the whole machine
    #[arg(long, env = "LOADLINE_CPUS", value_parser = parse_cpus)]
    cpus: Option<f64>,
    /// Never limit below this much concurrent work
    #[arg(long, env = "LOADLINE_MIN_CONCURRENCY", default_value_t = 1)]
    min_concurrency: u32,
    /// Latency to stay under, such as `200ms`. By default it is learned from the service
    #[arg(long, env = "LOADLINE_LATENCY_TARGET", value_parser = parse_duration)]
    latency_target: Option<Duration>,
    /// How often the limit is reconsidered
    #[arg(long, env = "LOADLINE_WINDOW", default_value = "250ms", value_parser = parse_duration)]
    window: Duration,
    /// Measure and report what would be limited, without limiting anything
    #[arg(long, env = "LOADLINE_OBSERVE_ONLY")]
    observe_only: bool,
    /// Address for status, health and Prometheus metrics, or `off`
    #[arg(long, env = "LOADLINE_ADMIN", default_value = "127.0.0.1:9191")]
    admin: String,
    /// Unix socket that SDKs connect to
    #[arg(long, env = "LOADLINE_SOCKET")]
    socket: Option<PathBuf>,
    /// Where learned limits are kept across restarts, or `off`
    #[arg(long, env = "LOADLINE_STATE_FILE")]
    state_file: Option<String>,
    /// Push metrics somewhere: `emf` (CloudWatch, on stdout), `emf:PATH`, `statsd://HOST:PORT`
    #[arg(long, env = "LOADLINE_EMIT", value_parser = parse_emit, value_delimiter = ',')]
    emit: Vec<Emit>,
    /// How often metrics are pushed
    #[arg(long, env = "LOADLINE_EMIT_INTERVAL", default_value = "10s", value_parser = parse_duration)]
    emit_interval: Duration,
    /// Resource signal that must not influence the limit: cpu, main_thread, memory,
    /// cpu_stall, memory_stall, event_loop_delay, heap, or the name of a signal
    /// the service reports itself. Repeatable
    #[arg(long = "ignore-signal", env = "LOADLINE_IGNORE_SIGNAL", value_delimiter = ',')]
    ignore_signals: Vec<String>,
    /// Who may connect to the SDK socket, as file permissions (octal)
    #[arg(long, env = "LOADLINE_SOCKET_MODE", default_value = "600", value_parser = parse_mode)]
    socket_mode: u32,
    /// Log errors only
    #[arg(long, short, env = "LOADLINE_QUIET")]
    quiet: bool,
    /// Log lines as `text`, or as `json` for log collectors
    #[arg(long, env = "LOADLINE_LOG_FORMAT", default_value = "text", value_parser = ["text", "json"])]
    log_format: String,
}

#[derive(Args)]
struct ProxyArgs {
    /// Accept HTTP here (PORT or HOST:PORT) and pass it on to the service
    #[arg(long, short, env = "LOADLINE_LISTEN", value_parser = parse_listen)]
    listen: Option<String>,
    /// How long a request may wait for a free slot before it is turned away.
    /// Defaults to 100ms, 500ms or 5s depending on the profile
    #[arg(long, env = "LOADLINE_QUEUE_TIMEOUT", value_parser = parse_duration)]
    queue_timeout: Option<Duration>,
    /// HTTP status for requests that are turned away
    #[arg(long, env = "LOADLINE_SHED_STATUS", default_value_t = 503)]
    shed_status: u16,
    /// Honour the `x-loadline-priority` request header (critical, normal, low).
    /// Only for services whose callers are trusted
    #[arg(long, env = "LOADLINE_TRUST_PRIORITY_HEADER")]
    trust_priority_header: bool,
    /// Prioritize these health paths instead of detecting probes by User-Agent. Repeatable
    #[arg(long = "health-path", env = "LOADLINE_HEALTH_PATH", value_delimiter = ',')]
    health_paths: Vec<String>,
    /// Add an `endpoint-load-metrics` response header (ORCA) with the node's load
    #[arg(long, env = "LOADLINE_LOAD_HEADER")]
    load_header: bool,
}

#[derive(Args)]
struct RunArgs {
    #[command(flatten)]
    common: Common,
    #[command(flatten)]
    proxy: ProxyArgs,
    /// Number of worker processes, or `auto`: one per CPU for single-threaded
    /// runtimes such as Node, Python and Ruby when proxying, otherwise one
    #[arg(long, short, env = "LOADLINE_WORKERS", default_value = "auto")]
    workers: String,
    /// Fewest workers to keep when memory runs short
    #[arg(long, env = "LOADLINE_MIN_WORKERS")]
    min_workers: Option<u32>,
    /// Most workers to run when memory has room
    #[arg(long, env = "LOADLINE_MAX_WORKERS")]
    max_workers: Option<u32>,
    /// The service listens on this fixed port instead of the one in $PORT (one worker)
    #[arg(long, env = "LOADLINE_PORT")]
    port: Option<u16>,
    /// Environment variable that tells a worker which port to listen on
    #[arg(long, env = "LOADLINE_PORT_ENV", default_value = "PORT")]
    port_env: String,
    /// Time a worker gets to finish its work when it is stopped
    #[arg(long, env = "LOADLINE_GRACE", default_value = "10s", value_parser = parse_duration)]
    grace: Duration,
    /// Time a worker gets to start accepting connections
    #[arg(long, env = "LOADLINE_STARTUP_TIMEOUT", default_value = "60s", value_parser = parse_duration)]
    startup_timeout: Duration,
    /// Replace a worker whose memory grows beyond this, such as `1GiB`
    #[arg(long, env = "LOADLINE_WORKER_MAX_MEMORY", value_parser = parse_bytes)]
    worker_max_memory: Option<u64>,
    /// Do not load the loadline SDK into the service automatically
    #[arg(long, env = "LOADLINE_NO_INJECT")]
    no_inject: bool,
    /// The service's command line, after `--`
    #[arg(last = true, required = true, value_name = "COMMAND")]
    command: Vec<String>,
}

#[derive(Args)]
struct AgentArgs {
    #[command(flatten)]
    common: Common,
    #[command(flatten)]
    proxy: ProxyArgs,
    /// With --listen: local port of the service to pass requests on to
    #[arg(long, env = "LOADLINE_UPSTREAM", requires = "listen")]
    upstream: Option<u16>,
    /// Stop when the process that started this agent is gone. Used by SDKs
    /// that start their own agent
    #[arg(long)]
    exit_with_parent: bool,
}

#[derive(Args)]
struct StatusArgs {
    /// Admin address of the loadline to ask
    #[arg(long, env = "LOADLINE_ADMIN", default_value = "127.0.0.1:9191")]
    admin: String,
    /// Print the raw status document
    #[arg(long)]
    json: bool,
    /// Refresh every second
    #[arg(long, short)]
    watch: bool,
}

#[derive(Args)]
struct SimulateArgs {
    /// Scenario to replay. Without one, the scenarios are listed
    scenario: Option<String>,
    #[arg(long, short, default_value = "balanced", value_parser = parse_profile)]
    profile: Profile,
    /// Random seed, to see another run of the same scenario
    #[arg(long)]
    seed: Option<u64>,
    /// Seconds per row of the timeline
    #[arg(long, default_value_t = 10.0)]
    every: f64,
}

/// What loadline starts or fronts.
enum Launch {
    /// SDKs connect; nothing is started.
    Nothing,
    /// A service that something else runs, on a local port.
    Upstream(u16),
    Command {
        command: Vec<String>,
        count: u32,
        min: u32,
        max: u32,
        inject: bool,
        port: Option<u16>,
    },
}

fn default_name() -> String {
    let name = std::env::current_dir()
        .ok()
        .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let clean: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
    if clean.trim_matches('-').is_empty() {
        "service".to_string()
    } else {
        clean
    }
}

fn config(common: Common, proxy: ProxyArgs, default_socket: PathBuf) -> Config {
    log::init(common.log_format == "json", common.quiet);
    let name = common.name.unwrap_or_else(default_name);
    let state_file = match common.state_file.as_deref() {
        Some("off") | Some("none") => None,
        Some(path) => Some(PathBuf::from(path)),
        None => Some(std::env::temp_dir().join(format!("loadline-{name}.state.json"))),
    };
    Config {
        profile: common.profile,
        min_concurrency: common.min_concurrency,
        max_concurrency: common.max_concurrency,
        initial_concurrency: common.initial_concurrency,
        cpus: common.cpus,
        single_threaded: false,
        latency_target: common.latency_target,
        window: common.window.max(Duration::from_millis(20)),
        observe_only: common.observe_only,
        admin: (common.admin != "off" && common.admin != "none").then_some(common.admin),
        socket: common.socket.unwrap_or(default_socket),
        state_file,
        emit: common.emit,
        emit_interval: common.emit_interval.max(Duration::from_secs(1)),
        quiet: common.quiet,
        socket_mode: common.socket_mode,
        ignore_signals: common.ignore_signals,
        listen: proxy.listen,
        queue_timeout: proxy.queue_timeout.unwrap_or_else(|| Config::default_queue_timeout(common.profile)),
        shed_status: proxy.shed_status,
        trust_priority_header: proxy.trust_priority_header,
        health_paths: proxy.health_paths,
        load_header: proxy.load_header,
        grace: Duration::from_secs(10),
        port_env: "PORT".to_string(),
        worker_max_memory: None,
        startup_timeout: Duration::from_secs(60),
        name,
    }
}

fn fail(message: &str) -> ! {
    log::error(message);
    std::process::exit(2);
}

fn runtime() -> tokio::runtime::Runtime {
    // The agent does little work per request. A few threads keep it out of
    // the way of the service it shares the node with.
    let threads = std::env::var("LOADLINE_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 4));
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads.max(1))
        .thread_name("loadline")
        .enable_all()
        .build()
        .unwrap_or_else(|e| fail(&format!("cannot start: {e}")))
}

fn main() {
    let code = match Cli::parse().command {
        Cmd::Run(args) => run(args),
        Cmd::Agent(args) => agent(args),
        Cmd::Status(args) => status(args),
        Cmd::Simulate(args) => simulate(args),
    };
    std::process::exit(code);
}

/// Apply explicit bounds before starting any workers, including on large hosts.
fn worker_bounds(
    initial: u32,
    fixed: bool,
    min: Option<u32>,
    max: Option<u32>,
) -> Result<(u32, u32, u32), &'static str> {
    let min = min.unwrap_or(if fixed { initial } else { 1 });
    let max = max.unwrap_or(initial.max(min));
    if min == 0 || min > max {
        return Err("worker bounds require 1 <= --min-workers <= --max-workers");
    }
    if fixed && !(min..=max).contains(&initial) {
        return Err("--workers must be within the configured worker bounds");
    }
    Ok((initial.clamp(min, max), min, max))
}

fn run(args: RunArgs) -> i32 {
    let socket = std::env::temp_dir().join(format!("loadline-{}.sock", std::process::id()));
    let mut cfg = config(args.common, args.proxy, socket);
    cfg.grace = args.grace;
    cfg.port_env = args.port_env;
    cfg.worker_max_memory = args.worker_max_memory;
    cfg.startup_timeout = args.startup_timeout;
    cfg.single_threaded = is_single_threaded_runtime(&args.command[0]);

    let fixed = match args.workers.as_str() {
        "auto" => None,
        n => Some(
            n.parse::<u32>()
                .ok()
                .filter(|n| *n >= 1)
                .unwrap_or_else(|| fail(&format!("invalid --workers `{n}` (a number, or `auto`)"))),
        ),
    };
    if args.port.is_some() && cfg.listen.is_none() {
        fail("--port needs --listen: it names the port the proxy passes requests on to");
    }
    if args.port.is_some() && [fixed, args.min_workers, args.max_workers].into_iter().flatten().any(|n| n > 1) {
        fail("--port means every worker would listen on the same port; use $PORT with several workers");
    }
    let count = match fixed {
        Some(n) => n,
        None if args.port.is_some() || cfg.listen.is_none() => 1,
        None => auto_workers(cfg.cpus.unwrap_or_else(|| sysmon::Monitor::new().cpus()), cfg.single_threaded),
    };
    // A count the user chose is kept. A count loadline chose may shrink when
    // memory runs short and grow back afterwards.
    let (count, min, max) = worker_bounds(count, fixed.is_some(), args.min_workers, args.max_workers)
        .unwrap_or_else(|message| fail(message));
    let launch = Launch::Command { command: args.command, count, min, max, inject: !args.no_inject, port: args.port };
    runtime().block_on(serve(cfg, "run", launch, false))
}

fn agent(args: AgentArgs) -> i32 {
    let cfg = config(args.common, args.proxy, PathBuf::from("/tmp/loadline.sock"));
    let launch = match (cfg.listen.is_some(), args.upstream) {
        (true, Some(port)) => Launch::Upstream(port),
        (true, None) => fail("--listen needs --upstream PORT: the local port of the service to pass requests on to"),
        _ => Launch::Nothing,
    };
    runtime().block_on(serve(cfg, "agent", launch, args.exit_with_parent))
}

fn status(args: StatusArgs) -> i32 {
    loop {
        match admin::fetch_status(&args.admin) {
            Ok(doc) => {
                if args.watch {
                    // Clear the screen and go to the top left corner.
                    print!("\x1b[2J\x1b[H");
                }
                if args.json {
                    println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
                } else {
                    println!("{}", admin::render_status(&doc));
                }
            }
            Err(e) => {
                log::error(&e.to_string());
                if !args.watch {
                    return 1;
                }
            }
        }
        if !args.watch {
            return 0;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn simulate(args: SimulateArgs) -> i32 {
    let Some(name) = args.scenario else {
        print!("{}", simulate::list(args.profile));
        println!("\nReplay one with: loadline simulate <scenario> [--profile latency|balanced|throughput]");
        return 0;
    };
    match simulate::compare(&name, args.profile, args.seed, args.every) {
        Ok(out) => {
            print!("{out}");
            0
        }
        Err(e) => {
            log::error(&e.to_string());
            2
        }
    }
}

fn remove_socket(path: &Path, identity: (u64, u64)) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || (meta.dev(), meta.ino()) != identity {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "SDK path changed"));
    }
    std::fs::remove_file(path)
}

async fn bind_socket(path: &Path, mode: u32) -> std::io::Result<(UnixListener, (u64, u64))> {
    use std::io::{Error, ErrorKind};
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(Error::new(ErrorKind::AlreadyExists, "SDK path is not a socket"));
            }
            match UnixStream::connect(path).await {
                Ok(_) => return Err(Error::new(ErrorKind::AddrInUse, "another loadline is serving it")),
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
                Err(e) => return Err(e),
            }
            // Only a stale listener may be replaced.
            remove_socket(path, (meta.dev(), meta.ino()))?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let listener = UnixListener::bind(path)?;
    // Whoever can connect can report work and so move the limit. By default
    // that is the user loadline runs as, which is also who runs the service.
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    let meta = std::fs::symlink_metadata(path)?;
    Ok((listener, (meta.dev(), meta.ino())))
}

/// Keeps a service that loadline did not start marked ready while it answers.
async fn watch_upstream(worker: Arc<Worker>) {
    loop {
        let connect = TcpStream::connect(("127.0.0.1", worker.port));
        let up = matches!(tokio::time::timeout(Duration::from_secs(1), connect).await, Ok(Ok(_)));
        worker.set_state(if up { WorkerState::Ready } else { WorkerState::Starting });
        tokio::time::sleep(Duration::from_millis(if up { 1000 } else { 200 })).await;
    }
}

/// Resolves when the process that started this one is gone.
async fn orphaned(watch: bool) {
    if !watch {
        return std::future::pending().await;
    }
    let parent = unsafe { libc::getppid() };
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if unsafe { libc::getppid() } != parent {
            return;
        }
    }
}

async fn serve(cfg: Config, mode: &'static str, launch: Launch, exit_with_parent: bool) -> i32 {
    let shared = Shared::new(cfg, mode);
    let cfg = &shared.cfg;

    let socket_bound = match bind_socket(&cfg.socket, cfg.socket_mode).await {
        Ok((listener, identity)) => {
            tokio::spawn(ipc::serve(shared.clone(), listener));
            Some(identity)
        }
        // The service can run without its SDK reaching loadline, so this is
        // not a reason to keep it from starting.
        Err(e) => {
            log::error(&format!("SDKs cannot connect, {} is unusable: {e}", cfg.socket.display()));
            None
        }
    };
    let cleanup = |shared: &Shared| {
        if let Some(identity) = socket_bound {
            let _ = remove_socket(&shared.cfg.socket, identity);
        }
    };

    let mut accepting = None;
    let mut pool = None;
    if let Some(addr) = &cfg.listen {
        let listener = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(e) => {
                log::error(&format!("cannot listen on {addr}: {e}"));
                cleanup(&shared);
                return 1;
            }
        };
        let http = shared.ensure_pool(HTTP_POOL, cfg.profile, Priority::Normal, true, None, None);
        accepting = Some(tokio::spawn(proxy::serve(Proxy::new(shared.clone(), http.clone()), listener)));
        pool = Some(http);
    }

    let mut supervisor = None;
    let serving = match launch {
        Launch::Nothing => "waiting for SDKs".to_string(),
        Launch::Upstream(port) => {
            let worker = Arc::new(Worker {
                id: 0,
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
            shared.workers.write().unwrap().push(worker.clone());
            tokio::spawn(watch_upstream(worker));
            format!("in front of 127.0.0.1:{port}")
        }
        Launch::Command { command, count, min, max, inject, port } => {
            let line = command[0].clone();
            let sup = Supervisor::new(shared.clone(), command, pool.clone(), min, max, max > min, inject, port);
            for _ in 0..count {
                sup.add_worker();
            }
            tokio::spawn(sup.clone().manage());
            supervisor = Some(sup);
            match count {
                1 => format!("running `{line}`"),
                n => format!("running {n} x `{line}`"),
            }
        }
    };

    if let Some(addr) = &cfg.admin {
        match TcpListener::bind(addr).await {
            Ok(listener) => {
                tokio::spawn(admin::serve(shared.clone(), listener));
            }
            Err(e) => log::error(&format!("no status endpoint, cannot listen on {addr}: {e}")),
        }
    }
    tokio::spawn(state::control_loop(shared.clone()));
    tokio::spawn(state::monitor_loop(shared.clone()));
    if !cfg.emit.is_empty() {
        tokio::spawn(admin::emit_loop(shared.clone()));
    }

    shared.log(&format!(
        "{serving}{}, {} profile{}{}",
        cfg.listen.as_ref().map_or(String::new(), |a| format!(" behind {a}")),
        cfg.profile.as_str(),
        if cfg.observe_only { ", observing only" } else { "" },
        cfg.admin.as_ref().map_or(String::new(), |a| format!(", status at http://{a}/status")),
    ));

    let (Ok(mut term), Ok(mut int), Ok(mut hup)) =
        (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup()))
    else {
        log::error("cannot install signal handlers");
        cleanup(&shared);
        return 1;
    };
    let orphan = orphaned(exit_with_parent);
    tokio::pin!(orphan);
    loop {
        tokio::select! {
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = &mut orphan => break,
            _ = hup.recv() => {
                if let Some(sup) = &supervisor {
                    shared.log("reload requested: replacing workers one at a time");
                    let sup = sup.clone();
                    tokio::spawn(async move { sup.rolling_restart().await });
                }
            }
        }
    }

    // Stop taking work, let what is in flight finish, then stop the workers.
    shared.log("stopping: letting work in flight finish");
    shared.draining.store(true, Ordering::Relaxed);
    if let Some(task) = accepting {
        task.abort();
    }
    let deadline = Instant::now() + cfg.grace;
    loop {
        let busy = pool.as_ref().map_or(0, |p| p.inflight())
            + shared.workers.read().unwrap().iter().map(|w| w.inflight.load(Ordering::Relaxed)).sum::<u32>();
        if busy == 0 || Instant::now() >= deadline {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
            // Asked twice: stop waiting.
            _ = term.recv() => break,
            _ = int.recv() => break,
        }
    }
    if let Some(sup) = &supervisor {
        sup.stop_all().await;
    }
    shared.save_state();
    cleanup(&shared);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn the_sdk_socket_is_private_and_a_stale_one_is_replaced() {
        let dir = std::env::temp_dir().join(format!("ll-main-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let _ = std::fs::remove_file(&path);

        let listener = bind_socket(&path, 0o600).await.unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // While it is served, a second loadline must not take it over.
        let err = bind_socket(&path, 0o600).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);

        // Left behind by a process that is gone: replaced, with the mode asked for.
        drop(listener);
        let _listener = bind_socket(&path, 0o660).await.unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o660);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn socket_setup_preserves_existing_files() {
        let dir = std::env::temp_dir().join(format!("ll-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config");
        std::fs::write(&path, "preserve").unwrap();
        assert!(bind_socket(&path, 0o600).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "preserve");
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(bind_socket(&link, 0o600).await.is_err());
        assert!(link.is_symlink());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn worker_bounds_apply_before_launch() {
        assert_eq!(worker_bounds(16, false, None, Some(2)), Ok((2, 1, 2)));
        assert_eq!(worker_bounds(1, false, Some(2), None), Ok((2, 2, 2)));
        assert_eq!(worker_bounds(3, true, None, None), Ok((3, 3, 3)));
        assert!(worker_bounds(3, true, None, Some(2)).is_err());
        assert!(worker_bounds(3, false, Some(4), Some(2)).is_err());
        assert!(worker_bounds(3, false, None, Some(0)).is_err());
    }

    #[test]
    fn socket_modes_are_octal() {
        assert_eq!(parse_mode("600"), Ok(0o600));
        assert_eq!(parse_mode("0660"), Ok(0o660));
        assert!(parse_mode("rw").is_err());
        assert!(parse_mode("1777").is_err());
    }
}
