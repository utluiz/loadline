//! Settings shared by the agent's subsystems, and parsers for the human
//! formats accepted on the command line.

use std::path::PathBuf;
use std::time::Duration;

use loadline_core::{LimiterConfig, Profile, UNLIMITED};

/// Parses `250ms`, `2s`, `1m`, `1.5s`. A bare number is seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (number, unit) = match s.find(|c: char| !(c.is_ascii_digit() || c == '.')) {
        Some(i) => (&s[..i], s[i..].trim()),
        None => (s, "s"),
    };
    let value: f64 = number.parse().map_err(|_| format!("invalid duration `{s}`"))?;
    let seconds = match unit {
        "ms" => value / 1000.0,
        "s" | "sec" => value,
        "m" | "min" => value * 60.0,
        "h" => value * 3600.0,
        _ => return Err(format!("unknown duration unit `{unit}` in `{s}`")),
    };
    Duration::try_from_secs_f64(seconds).map_err(|_| format!("duration out of range `{s}`"))
}

/// File permissions in octal, as `chmod` takes them: `600`, `660`.
pub fn parse_mode(s: &str) -> Result<u32, String> {
    match u32::from_str_radix(s.trim(), 8) {
        Ok(mode) if mode <= 0o777 => Ok(mode),
        _ => Err(format!("`{s}` is not a file mode such as 600 or 660")),
    }
}

/// Parses a number of CPUs: `1`, `0.5`, or `500m` as Kubernetes writes it.
pub fn parse_cpus(s: &str) -> Result<f64, String> {
    let s = s.trim();
    let value = match s.strip_suffix('m') {
        Some(milli) => milli.parse::<f64>().map(|v| v / 1000.0),
        None => s.parse::<f64>(),
    }
    .map_err(|_| format!("invalid number of CPUs `{s}`"))?;
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(format!("the number of CPUs must be above zero, not `{s}`"))
    }
}

/// Parses `512MiB`, `1GiB`, `500MB`, `2g`, or a plain number of bytes.
pub fn parse_bytes(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (number, unit) = match s.find(|c: char| !(c.is_ascii_digit() || c == '.')) {
        Some(i) => (&s[..i], s[i..].trim().to_ascii_lowercase()),
        None => (s, String::new()),
    };
    let value: f64 = number.parse().map_err(|_| format!("invalid size `{s}`"))?;
    let scale: f64 = match unit.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        _ => return Err(format!("unknown size unit `{unit}` in `{s}`")),
    };
    Ok((value * scale) as u64)
}

pub fn parse_profile(s: &str) -> Result<Profile, String> {
    Profile::parse(s).ok_or_else(|| format!("unknown profile `{s}` (latency, balanced, throughput)"))
}

/// `8080` means every interface; `host:port` is taken as is.
pub fn parse_listen(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.parse::<u16>().is_ok() {
        Ok(format!("0.0.0.0:{s}"))
    } else if s.contains(':') {
        Ok(s.to_string())
    } else {
        Err(format!("invalid listen address `{s}` (expected PORT or HOST:PORT)"))
    }
}

/// Where periodic metrics go, besides the Prometheus endpoint.
#[derive(Clone, Debug, PartialEq)]
pub enum Emit {
    /// CloudWatch Embedded Metric Format lines on stdout.
    EmfStdout,
    /// CloudWatch Embedded Metric Format lines appended to a file.
    EmfFile(PathBuf),
    /// StatsD gauges over UDP.
    Statsd(String),
}

pub fn parse_emit(s: &str) -> Result<Emit, String> {
    let s = s.trim();
    if s == "emf" {
        Ok(Emit::EmfStdout)
    } else if let Some(path) = s.strip_prefix("emf:") {
        Ok(Emit::EmfFile(PathBuf::from(path)))
    } else if let Some(addr) = s.strip_prefix("statsd://") {
        Ok(Emit::Statsd(addr.to_string()))
    } else {
        Err(format!("unknown emitter `{s}` (emf, emf:PATH, statsd://HOST:PORT)"))
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    /// Name of the service, used in metrics and in the default state file.
    pub name: String,
    pub profile: Profile,
    pub min_concurrency: u32,
    pub max_concurrency: Option<u32>,
    pub initial_concurrency: Option<u32>,
    /// CPUs the service may use, when that is not what the cgroup or the
    /// machine says.
    pub cpus: Option<f64>,
    /// The workers run a runtime whose work passes through one thread
    /// (Node, Python, Ruby): each is full when that thread is.
    pub single_threaded: bool,
    pub latency_target: Option<Duration>,
    pub window: Duration,
    /// Measure and report, never throttle.
    pub observe_only: bool,
    pub admin: Option<String>,
    pub socket: PathBuf,
    pub state_file: Option<PathBuf>,
    pub emit: Vec<Emit>,
    pub emit_interval: Duration,
    pub quiet: bool,
    /// File permissions of the SDK socket.
    pub socket_mode: u32,
    /// Resource signals that must not influence the limit.
    pub ignore_signals: Vec<String>,

    // Proxy.
    pub listen: Option<String>,
    /// How long a request may wait for a slot before it is turned away.
    pub queue_timeout: Duration,
    pub shed_status: u16,
    pub trust_priority_header: bool,
    pub health_paths: Vec<String>,
    pub load_header: bool,

    // Workers.
    pub grace: Duration,
    pub port_env: String,
    pub worker_max_memory: Option<u64>,
    pub startup_timeout: Duration,
}

impl Config {
    /// Limiter settings for a pool. `overrides` come from an SDK that declared
    /// the pool with its own profile or bounds.
    pub fn limiter(&self, profile: Profile, max: Option<u32>, min: Option<u32>) -> LimiterConfig {
        let mut cfg = LimiterConfig::for_profile(profile);
        cfg.min_limit = min.unwrap_or(self.min_concurrency).max(1) as f64;
        cfg.max_limit = max.or(self.max_concurrency).map_or(UNLIMITED, |m| (m as f64).max(cfg.min_limit));
        cfg.initial_limit = self.initial_concurrency.map(|v| v as f64);
        cfg.latency_target_ms = self.latency_target.map(|d| d.as_secs_f64() * 1000.0);
        cfg
    }

    pub fn default_queue_timeout(profile: Profile) -> Duration {
        match profile {
            Profile::Latency => Duration::from_millis(100),
            Profile::Balanced => Duration::from_millis(500),
            Profile::Throughput => Duration::from_secs(5),
        }
    }
}

#[cfg(test)]
impl Config {
    pub fn for_tests() -> Self {
        Self {
            name: "test".into(),
            profile: Profile::Balanced,
            min_concurrency: 1,
            max_concurrency: None,
            initial_concurrency: None,
            cpus: None,
            single_threaded: false,
            latency_target: None,
            window: Duration::from_millis(50),
            observe_only: false,
            admin: None,
            socket: PathBuf::from("/nonexistent/loadline-test.sock"),
            state_file: None,
            emit: vec![],
            emit_interval: Duration::from_secs(10),
            quiet: true,
            socket_mode: 0o600,
            ignore_signals: vec![],
            listen: None,
            queue_timeout: Duration::from_millis(100),
            shed_status: 503,
            trust_priority_header: false,
            health_paths: vec![],
            load_header: false,
            grace: Duration::from_secs(1),
            port_env: "PORT".into(),
            worker_max_memory: None,
            startup_timeout: Duration::from_secs(5),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("250ms").unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration("2s").unwrap(), Duration::from_secs(2));
        assert_eq!(parse_duration("1.5s").unwrap(), Duration::from_millis(1500));
        assert_eq!(parse_duration("3").unwrap(), Duration::from_secs(3));
        assert_eq!(parse_duration("1m").unwrap(), Duration::from_secs(60));
        assert!(parse_duration("999999999999999999999999h").is_err());
        assert!(parse_duration("fast").is_err());
        assert!(parse_duration("3 parsecs").is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_bytes("512MiB").unwrap(), 512 * 1024 * 1024);
        assert_eq!(parse_bytes("1GiB").unwrap(), 1024 * 1024 * 1024);
        assert_eq!(parse_bytes("500MB").unwrap(), 500_000_000);
        assert_eq!(parse_bytes("4096").unwrap(), 4096);
        assert!(parse_bytes("lots").is_err());
    }

    #[test]
    fn listen_addresses() {
        assert_eq!(parse_listen("8080").unwrap(), "0.0.0.0:8080");
        assert_eq!(parse_listen("127.0.0.1:80").unwrap(), "127.0.0.1:80");
        assert!(parse_listen("localhost").is_err());
    }

    #[test]
    fn emitters() {
        assert_eq!(parse_emit("emf").unwrap(), Emit::EmfStdout);
        assert_eq!(parse_emit("emf:/var/log/m.log").unwrap(), Emit::EmfFile("/var/log/m.log".into()));
        assert_eq!(parse_emit("statsd://127.0.0.1:8125").unwrap(), Emit::Statsd("127.0.0.1:8125".into()));
        assert!(parse_emit("carrier-pigeon").is_err());
    }
}
