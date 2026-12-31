//! Readings of the resources this node may use.
//!
//! On Linux the readings respect the cgroup (v2) the agent runs in, so a
//! container with 2 CPUs and 1 GiB sees those as 100%, not the host's totals.
//! Without a cgroup limit they fall back to host figures. macOS is supported
//! for development with host-level figures.
//!
//! The parsers are plain functions over file contents so they can be tested
//! anywhere.

use std::time::Instant;

/// One reading. `None` means the figure is not available here.
#[derive(Clone, Debug, Default)]
pub struct SysSample {
    /// CPUs this process may use (fractional under a cgroup quota).
    pub cpus: f64,
    /// Share of those CPUs in use since the previous reading, `0..=1`.
    pub cpu: Option<f64>,
    /// The CPU reading covers only this service's cgroup. Otherwise it is
    /// the whole machine, other tenants included.
    pub cpu_scoped: bool,
    /// Share of the memory limit in use, `0..=1`.
    pub memory: Option<f64>,
    /// The memory reading covers only this service's cgroup.
    pub memory_scoped: bool,
    pub memory_limit: Option<u64>,
    pub memory_used: Option<u64>,
    /// Pressure stall information: share of time some task waited for CPU.
    pub cpu_stall: Option<f64>,
    /// Share of time some task waited for memory reclaim.
    pub memory_stall: Option<f64>,
}

/// CPU time and resident memory of one process.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcSample {
    pub cpu_s: f64,
    pub rss: u64,
    /// CPU time of the busiest main thread among the processes counted, where
    /// the platform tells threads apart (Linux).
    pub main_thread_s: Option<f64>,
}

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

/// First line of `/proc/stat` -> `(busy, total)` jiffies.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_proc_stat(s: &str) -> Option<(u64, u64)> {
    let line = s.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    let total: u64 = v.iter().take(8).sum();
    // idle + iowait
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((total.saturating_sub(idle), total))
}

/// `/proc/meminfo` -> `(total, available)` bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_meminfo(s: &str) -> Option<(u64, u64)> {
    let kb =
        |key: &str| -> Option<u64> { s.lines().find(|l| l.starts_with(key))?.split_whitespace().nth(1)?.parse().ok() };
    Some((kb("MemTotal:")? * 1024, kb("MemAvailable:")? * 1024))
}

/// cgroup v2 `cpu.max` -> CPUs allowed, or `None` when unlimited.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_cpu_max(s: &str) -> Option<f64> {
    let mut parts = s.split_whitespace();
    let quota: f64 = parts.next()?.parse().ok()?;
    let period: f64 = parts.next()?.parse().ok()?;
    (period > 0.0).then_some(quota / period)
}

/// A `key value` line from files such as `cpu.stat` and `memory.stat`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_keyed(s: &str, key: &str) -> Option<u64> {
    s.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        (parts.next()? == key).then(|| parts.next()?.parse().ok())?
    })
}

/// The `some avg10=` figure of a pressure file, as a fraction.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_psi(s: &str) -> Option<f64> {
    let line = s.lines().find(|l| l.starts_with("some"))?;
    let field = line.split_whitespace().find(|f| f.starts_with("avg10="))?;
    Some(field.trim_start_matches("avg10=").parse::<f64>().ok()? / 100.0)
}

/// The cgroup v2 path from `/proc/self/cgroup` (`0::/path`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_self_cgroup(s: &str) -> Option<String> {
    s.lines().find_map(|l| l.strip_prefix("0::")).map(|p| p.trim().to_string())
}

/// `/proc/<pid>/stat` -> `(utime, stime)` in clock ticks. The command name may
/// contain spaces and parentheses, so fields are counted after the last `)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_pid_stat(s: &str) -> Option<(u64, u64)> {
    let rest = &s[s.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the command: state is field 0, utime field 11, stime field 12.
    Some((fields.get(11)?.parse().ok()?, fields.get(12)?.parse().ok()?))
}

/// `/proc/<pid>/statm` -> resident pages.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_statm(s: &str) -> Option<u64> {
    s.split_whitespace().nth(1)?.parse().ok()
}

// ---------------------------------------------------------------------------
// Monitor
// ---------------------------------------------------------------------------

pub struct Monitor {
    last: Option<(Instant, Counters)>,
    #[cfg(target_os = "linux")]
    cgroup: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
enum Counters {
    /// Microseconds of CPU used by the cgroup.
    Cgroup(u64),
    /// `(busy, total)` ticks of the host.
    Host(u64, u64),
}

pub fn host_cpus() -> f64 {
    std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64)
}

impl Monitor {
    pub fn new() -> Self {
        Self {
            last: None,
            #[cfg(target_os = "linux")]
            cgroup: linux::cgroup_dir(),
        }
    }

    /// CPUs available, without taking a full reading.
    pub fn cpus(&self) -> f64 {
        #[cfg(target_os = "linux")]
        {
            if let Some(q) =
                self.cgroup.as_ref().and_then(|d| linux::read(d.join("cpu.max"))).and_then(|s| parse_cpu_max(&s))
            {
                return q.min(host_cpus()).max(0.01);
            }
        }
        host_cpus()
    }

    pub fn sample(&mut self) -> SysSample {
        let now = Instant::now();
        let cpus = self.cpus();
        let mut out = SysSample { cpus, ..Default::default() };

        let counters = self.counters();
        if let (Some((then, before)), Some(after)) = (self.last, counters) {
            let dt = now.duration_since(then).as_secs_f64();
            out.cpu = match (before, after) {
                (Counters::Cgroup(a), Counters::Cgroup(b)) if dt > 0.0 => {
                    Some((b.saturating_sub(a) as f64 / 1e6 / dt / cpus).clamp(0.0, 1.0))
                }
                (Counters::Host(b0, t0), Counters::Host(b1, t1)) if t1 > t0 => {
                    Some((b1.saturating_sub(b0) as f64 / (t1 - t0) as f64).clamp(0.0, 1.0))
                }
                _ => None,
            };
        }
        if let Some(c) = counters {
            out.cpu_scoped = matches!(c, Counters::Cgroup(_));
            self.last = Some((now, c));
        }

        if let Some((used, limit, scoped)) = self.memory() {
            out.memory_scoped = scoped;
            out.memory_used = Some(used);
            out.memory_limit = Some(limit);
            if limit > 0 {
                out.memory = Some((used as f64 / limit as f64).clamp(0.0, 1.0));
            }
        }
        (out.cpu_stall, out.memory_stall) = self.stalls();
        out
    }

    #[cfg(target_os = "linux")]
    fn counters(&self) -> Option<Counters> {
        if let Some(dir) = &self.cgroup {
            let limited = linux::read(dir.join("cpu.max")).and_then(|s| parse_cpu_max(&s)).is_some();
            if limited {
                if let Some(usage) = linux::read(dir.join("cpu.stat")).and_then(|s| parse_keyed(&s, "usage_usec")) {
                    return Some(Counters::Cgroup(usage));
                }
            }
        }
        let (busy, total) = parse_proc_stat(&linux::read("/proc/stat")?)?;
        Some(Counters::Host(busy, total))
    }

    /// `(used, limit, scoped to this cgroup)`.
    #[cfg(target_os = "linux")]
    fn memory(&self) -> Option<(u64, u64, bool)> {
        if let Some(dir) = &self.cgroup {
            let limit = linux::read(dir.join("memory.max")).and_then(|s| s.trim().parse::<u64>().ok());
            let current = linux::read(dir.join("memory.current")).and_then(|s| s.trim().parse::<u64>().ok());
            if let (Some(limit), Some(current)) = (limit, current) {
                // Page cache that can be dropped at no cost is not pressure.
                let cache =
                    linux::read(dir.join("memory.stat")).and_then(|s| parse_keyed(&s, "inactive_file")).unwrap_or(0);
                return Some((current.saturating_sub(cache), limit, true));
            }
        }
        let (total, available) = parse_meminfo(&linux::read("/proc/meminfo")?)?;
        Some((total.saturating_sub(available), total, false))
    }

    /// Only from the service's own cgroup. Stalls of the whole machine
    /// (`/proc/pressure`) say that somebody is short of CPU, not that this
    /// service is, and throttling it would not relieve them.
    #[cfg(target_os = "linux")]
    fn stalls(&self) -> (Option<f64>, Option<f64>) {
        let read = |name: &str| {
            self.cgroup
                .as_ref()
                .and_then(|d| linux::read(d.join(format!("{name}.pressure"))))
                .and_then(|s| parse_psi(&s))
        };
        (read("cpu"), read("memory"))
    }

    #[cfg(target_os = "macos")]
    fn counters(&self) -> Option<Counters> {
        mac::cpu_ticks().map(|(busy, total)| Counters::Host(busy, total))
    }

    #[cfg(target_os = "macos")]
    fn memory(&self) -> Option<(u64, u64, bool)> {
        mac::memory().map(|(used, total)| (used, total, false))
    }

    #[cfg(target_os = "macos")]
    fn stalls(&self) -> (Option<f64>, Option<f64>) {
        (None, None)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn counters(&self) -> Option<Counters> {
        None
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn memory(&self) -> Option<(u64, u64, bool)> {
        None
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn stalls(&self) -> (Option<f64>, Option<f64>) {
        (None, None)
    }
}

/// CPU time and memory of a process and, on Linux, its descendants (a worker
/// started through a wrapper such as `npm start` is the grandchild).
pub fn process(pid: u32) -> Option<ProcSample> {
    #[cfg(target_os = "linux")]
    {
        linux::process_tree(pid)
    }
    #[cfg(target_os = "macos")]
    {
        mac::process(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::path::{Path, PathBuf};

    pub fn read(path: impl AsRef<Path>) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    pub fn cgroup_dir() -> Option<PathBuf> {
        let root = Path::new("/sys/fs/cgroup");
        if !root.join("cgroup.controllers").exists() {
            return None;
        }
        let path = parse_self_cgroup(&read("/proc/self/cgroup")?)?;
        let dir = root.join(path.trim_start_matches('/'));
        // Limits may be set on an ancestor; the closest directory that has the
        // files is used, and under a cgroup namespace that is the root.
        if dir.join("cpu.max").exists() || dir.join("memory.max").exists() {
            Some(dir)
        } else {
            Some(root.to_path_buf())
        }
    }

    fn one(pid: u32) -> Option<ProcSample> {
        let (utime, stime) = parse_pid_stat(&read(format!("/proc/{pid}/stat"))?)?;
        let pages = read(format!("/proc/{pid}/statm")).and_then(|s| parse_statm(&s)).unwrap_or(0);
        let (ticks, page) = unsafe {
            (libc::sysconf(libc::_SC_CLK_TCK).max(1) as f64, libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64)
        };
        // A thread's file has the layout of the process's, with its own times.
        let main_thread_s = read(format!("/proc/{pid}/task/{pid}/stat"))
            .and_then(|s| parse_pid_stat(&s))
            .map(|(utime, stime)| (utime + stime) as f64 / ticks);
        Some(ProcSample { cpu_s: (utime + stime) as f64 / ticks, rss: pages * page, main_thread_s })
    }

    pub fn process_tree(pid: u32) -> Option<ProcSample> {
        let mut total = one(pid)?;
        let mut pending = vec![pid];
        let mut seen = 0;
        while let Some(p) = pending.pop() {
            let children = read(format!("/proc/{p}/task/{p}/children")).unwrap_or_default();
            for child in children.split_whitespace().filter_map(|c| c.parse::<u32>().ok()) {
                seen += 1;
                if seen > 256 {
                    return Some(total);
                }
                if let Some(s) = one(child) {
                    total.cpu_s += s.cpu_s;
                    total.rss += s.rss;
                    // Behind a wrapper the worker is the busy one.
                    total.main_thread_s = match (total.main_thread_s, s.main_thread_s) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                }
                pending.push(child);
            }
        }
        Some(total)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::ProcSample;

    pub fn cpu_ticks() -> Option<(u64, u64)> {
        unsafe {
            let mut info: libc::host_cpu_load_info = std::mem::zeroed();
            let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
            #[allow(deprecated)]
            let host = libc::mach_host_self();
            let kr = libc::host_statistics(
                host,
                libc::HOST_CPU_LOAD_INFO,
                &mut info as *mut _ as libc::host_info_t,
                &mut count,
            );
            if kr != libc::KERN_SUCCESS {
                return None;
            }
            let ticks = info.cpu_ticks;
            let idle = ticks[libc::CPU_STATE_IDLE as usize] as u64;
            let total: u64 = ticks.iter().map(|&t| t as u64).sum();
            Some((total - idle, total))
        }
    }

    pub fn memory() -> Option<(u64, u64)> {
        unsafe {
            let mut total: u64 = 0;
            let mut len = std::mem::size_of::<u64>();
            let name = b"hw.memsize\0";
            if libc::sysctlbyname(
                name.as_ptr() as *const libc::c_char,
                &mut total as *mut _ as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            ) != 0
            {
                return None;
            }
            let mut vm: libc::vm_statistics64 = std::mem::zeroed();
            let mut count = libc::HOST_VM_INFO64_COUNT;
            #[allow(deprecated)]
            let host = libc::mach_host_self();
            let kr = libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                &mut vm as *mut _ as libc::host_info64_t,
                &mut count,
            );
            if kr != libc::KERN_SUCCESS {
                return None;
            }
            let page = libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64;
            // What cannot be reclaimed for free: in use by applications, wired
            // by the kernel, or held by the compressor.
            let used = (vm.active_count as u64 + vm.wire_count as u64 + vm.compressor_page_count as u64) * page;
            Some((used.min(total), total))
        }
    }

    // libc points at the `mach2` crate for the timebase call. One call is not
    // worth another dependency.
    #[allow(deprecated)]
    pub fn process(pid: u32) -> Option<ProcSample> {
        unsafe {
            let mut info: libc::rusage_info_v2 = std::mem::zeroed();
            let rc = libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V2,
                &mut info as *mut _ as *mut libc::rusage_info_t,
            );
            if rc != 0 {
                return None;
            }
            // Times are in Mach absolute time units, which are not nanoseconds
            // on Apple silicon.
            let mut tb: libc::mach_timebase_info = std::mem::zeroed();
            libc::mach_timebase_info(&mut tb);
            let scale = if tb.denom == 0 { 1.0 } else { tb.numer as f64 / tb.denom as f64 };
            Some(ProcSample {
                cpu_s: (info.ri_user_time + info.ri_system_time) as f64 * scale / 1e9,
                rss: info.ri_resident_size,
                main_thread_s: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat() {
        let s = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8 9 10\n";
        assert_eq!(parse_proc_stat(s), Some((150, 1000)));
        assert_eq!(parse_proc_stat("garbage"), None);
    }

    #[test]
    fn meminfo() {
        let s = "MemTotal:       16000000 kB\nMemFree:          100000 kB\nMemAvailable:    4000000 kB\n";
        assert_eq!(parse_meminfo(s), Some((16_000_000 * 1024, 4_000_000 * 1024)));
    }

    #[test]
    fn cgroup_cpu_quota() {
        assert_eq!(parse_cpu_max("200000 100000\n"), Some(2.0));
        assert_eq!(parse_cpu_max("50000 100000"), Some(0.5));
        assert_eq!(parse_cpu_max("max 100000\n"), None);
    }

    #[test]
    fn keyed_files() {
        let s = "usage_usec 123456\nuser_usec 100000\nnr_throttled 3\n";
        assert_eq!(parse_keyed(s, "usage_usec"), Some(123456));
        assert_eq!(parse_keyed(s, "nr_throttled"), Some(3));
        assert_eq!(parse_keyed(s, "usage"), None);
    }

    #[test]
    fn pressure_stall() {
        let s = "some avg10=12.50 avg60=3.00 avg300=1.00 total=123\nfull avg10=1.00 avg60=0.5 avg300=0.1 total=4\n";
        assert_eq!(parse_psi(s), Some(0.125));
        assert_eq!(parse_psi(""), None);
    }

    #[test]
    fn own_cgroup() {
        assert_eq!(parse_self_cgroup("0::/system.slice/app.service\n").as_deref(), Some("/system.slice/app.service"));
        assert_eq!(parse_self_cgroup("0::/\n").as_deref(), Some("/"));
        assert_eq!(parse_self_cgroup("12:cpu,cpuacct:/docker/abc\n"), None);
    }

    #[test]
    fn pid_stat_with_awkward_command_name() {
        let s = "1234 (my (odd) app) S 1 1234 1234 0 -1 4194304 500 0 0 0 250 75 0 0 20 0 8 0 100 1000000 2000 18446744073709551615";
        assert_eq!(parse_pid_stat(s), Some((250, 75)));
        assert_eq!(parse_statm("5000 1200 300 1 0 800 0"), Some(1200));
    }

    #[test]
    fn reads_this_machine() {
        let mut m = Monitor::new();
        assert!(m.cpus() >= 0.01);
        let first = m.sample();
        assert!(first.cpus > 0.0);
        // The host's tick counters advance in steps, so a reading may need
        // more than one short interval.
        let mut second = first;
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            second = m.sample();
            if second.cpu.is_some() {
                break;
            }
        }
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            let cpu = second.cpu.expect("cpu reading");
            assert!((0.0..=1.0).contains(&cpu));
            let mem = second.memory.expect("memory reading");
            assert!(mem > 0.0 && mem <= 1.0);
            let me = process(std::process::id()).expect("own process");
            assert!(me.rss > 0);
        }
    }
}
