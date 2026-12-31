//! The local protocol SDKs speak: newline-delimited JSON over a Unix socket.
//!
//! The client enforces limits in its own process, so nothing here is on the
//! path of a request. Clients send a batch of observations a few times a
//! second; the agent answers with limits when they change. If the connection
//! drops the client keeps its last limit and carries on (see docs/PROTOCOL.md).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use loadline_core::{Priority, Profile};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

use crate::state::{Client, RuntimeReport, Shared};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Incoming {
    /// Identifies the client. Optional, but lets status show who is connected.
    Hello {
        #[serde(default)]
        pid: u32,
        #[serde(default)]
        runtime: String,
    },
    /// Declares a pool this client will report on and enforce.
    Pool {
        name: String,
        #[serde(default)]
        profile: Option<String>,
        #[serde(default)]
        priority: Option<String>,
        #[serde(default)]
        max: Option<u32>,
        #[serde(default)]
        min: Option<u32>,
    },
    /// What happened since the previous report.
    Report {
        #[serde(default)]
        pools: HashMap<String, PoolReport>,
        #[serde(default)]
        runtime: Option<RuntimeReport>,
        /// Informational gauges (queue depth and the like).
        #[serde(default)]
        gauges: HashMap<String, f64>,
        /// Application-defined pressure, normalised so 1.0 is the target.
        #[serde(default)]
        pressure: HashMap<String, f64>,
    },
}

#[derive(Deserialize, Default)]
struct PoolReport {
    #[serde(default)]
    done: u32,
    /// Work that found the pool full, whether it waited or was turned away.
    #[serde(default)]
    blocked: u32,
    /// Work that was turned away.
    #[serde(default)]
    rejected: u32,
    #[serde(default)]
    inflight: u32,
    #[serde(default)]
    max_inflight: u32,
    #[serde(default)]
    avg_inflight: Option<f64>,
    /// A sample of latencies in ms, at most a few hundred.
    #[serde(default)]
    lat: Vec<f64>,
}

/// Longest message a client may send. A report with a full window of
/// latency samples for many pools is a few tens of kilobytes.
const MAX_LINE: usize = 1 << 20;
/// Clients served at once, pools in total, and readings per client: far more
/// than a node has processes or kinds of work, and a bound on what a
/// misbehaving client can make loadline hold.
const MAX_CLIENTS: usize = 1024;
const MAX_POOLS: usize = 256;
const MAX_READINGS: usize = 64;
const MAX_NAME: usize = 64;

/// Pool and signal names end up in metric labels and file names.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/'))
}

pub async fn serve(shared: Arc<Shared>, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                if shared.clients.lock().unwrap().len() >= MAX_CLIENTS {
                    // Dropping the connection makes the client retry later.
                    continue;
                }
                tokio::spawn(connection(shared.clone(), stream));
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

async fn connection(shared: Arc<Shared>, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let id = shared.next_client.fetch_add(1, Ordering::Relaxed);
    shared.clients.lock().unwrap().insert(
        id,
        Client {
            pid: 0,
            runtime: String::new(),
            tx: tx.clone(),
            pools: HashSet::new(),
            sent: HashMap::new(),
            report: None,
            pressure: HashMap::new(),
        },
    );

    let mut writer = tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    let proxied: Vec<String> =
        shared.pools.read().unwrap().values().filter(|p| p.proxied).map(|p| p.name.clone()).collect();
    let _ = tx.send(
        json!({
            "t": "welcome",
            "v": PROTOCOL_VERSION,
            "report_ms": shared.cfg.window.as_millis() as u64,
            "proxied": proxied,
            "observe_only": shared.cfg.observe_only,
            "profile": shared.cfg.profile.as_str(),
        })
        .to_string(),
    );

    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let limited = (&mut reader).take(MAX_LINE as u64 + 1);
        tokio::pin!(limited);
        match limited.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.len() > MAX_LINE {
            // Not a client that speaks this protocol. There is no way to
            // find the start of its next message, so the connection ends.
            let _ = tx.send(json!({"t": "error", "message": "message too long"}).to_string());
            break;
        }
        let text = String::from_utf8_lossy(&line);
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Incoming>(&text) {
            Ok(msg) => handle(&shared, id, &tx, msg),
            Err(e) => {
                let _ = tx.send(json!({"t": "error", "message": e.to_string()}).to_string());
            }
        }
    }

    // The client is gone: its in-flight work no longer counts and its share
    // of each limit goes back to the others at the next control window.
    let gone = shared.clients.lock().unwrap().remove(&id);
    if let Some(client) = gone {
        for name in &client.pools {
            if let Some(pool) = shared.pool(name) {
                pool.forget_client(id);
            }
        }
    }
    // Let what is already queued for the client go out (the reason it is
    // being disconnected, for one), but do not wait on a client that is not
    // reading.
    drop(tx);
    if tokio::time::timeout(std::time::Duration::from_millis(200), &mut writer).await.is_err() {
        writer.abort();
    }
}

fn handle(shared: &Arc<Shared>, id: u64, tx: &mpsc::UnboundedSender<String>, msg: Incoming) {
    match msg {
        Incoming::Hello { pid, runtime } => {
            if let Some(c) = shared.clients.lock().unwrap().get_mut(&id) {
                c.pid = pid;
                c.runtime = runtime;
            }
        }
        Incoming::Pool { name, profile, priority, max, min } => {
            let refuse = |why: String| {
                let _ = tx.send(json!({"t": "error", "message": why}).to_string());
            };
            if !valid_name(&name) {
                return refuse(format!(
                    "pool name must be 1 to {MAX_NAME} characters out of letters, digits and -_.:/"
                ));
            }
            if shared.pool(&name).is_none() && shared.pools.read().unwrap().len() >= MAX_POOLS {
                return refuse(format!("too many pools (limit {MAX_POOLS}): `{name}` is not limited"));
            }
            let profile = profile.as_deref().and_then(Profile::parse).unwrap_or(shared.cfg.profile);
            let priority = priority.as_deref().and_then(Priority::parse).unwrap_or_default();
            let pool = shared.ensure_pool(&name, profile, priority, false, max, min);
            if pool.proxied {
                // The proxy in front already limits this work. Limiting it
                // again in the client would count every request twice.
                let _ = tx
                    .send(json!({"t": "limits", "pools": {name: {"limit": null, "enforced_by": "proxy"}}}).to_string());
            } else if let Some(c) = shared.clients.lock().unwrap().get_mut(&id) {
                c.pools.insert(name);
            }
        }
        Incoming::Report { pools, runtime, gauges, pressure } => {
            for (name, r) in pools {
                // Only declared pools are tracked for cleanup at disconnect.
                // Proxy pools are never registered on a client.
                let declared = shared.clients.lock().unwrap().get(&id).is_some_and(|c| c.pools.contains(&name));
                if !declared {
                    continue;
                }
                let Some(pool) = shared.pool(&name) else { continue };
                pool.report(id, r.done, r.blocked, r.rejected, r.inflight, r.max_inflight, r.avg_inflight, &r.lat);
            }
            if !gauges.is_empty() {
                let mut all = shared.gauges.lock().unwrap();
                for (k, v) in gauges {
                    let room = all.len() < MAX_POOLS || all.contains_key(&k);
                    if v.is_finite() && valid_name(&k) && room {
                        all.insert(k, v);
                    }
                }
            }
            if let Some(c) = shared.clients.lock().unwrap().get_mut(&id) {
                if let Some(mut r) = runtime {
                    // One long garbage collection or one slow synchronous call
                    // is not overload. These readings count once they persist.
                    if let Some((_, before)) = &c.report {
                        r.eld_p99_ms = smooth(before.eld_p99_ms, r.eld_p99_ms);
                        r.elu = smooth(before.elu, r.elu);
                        r.gc = smooth(before.gc, r.gc);
                        // A runtime's helper threads work in bursts: a
                        // quarter of a second in which the collector ran on
                        // three cores is not what the process uses.
                        r.cpu = smooth(before.cpu, r.cpu);
                    }
                    c.report = Some((Instant::now(), r));
                }
                c.pressure = pressure
                    .into_iter()
                    .filter(|(name, v)| v.is_finite() && valid_name(name))
                    .take(MAX_READINGS)
                    .collect();
            }
        }
    }
}

/// Exponential smoothing across reports: about a second to follow a change
/// at the default report interval.
fn smooth(before: Option<f64>, now: Option<f64>) -> Option<f64> {
    match (before, now) {
        (Some(b), Some(n)) if b.is_finite() && n.is_finite() => Some(b + 0.3 * (n - b)),
        _ => now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::time::Duration;

    #[test]
    fn a_single_spike_is_damped_and_a_lasting_change_gets_through() {
        assert_eq!(smooth(None, Some(200.0)), Some(200.0));
        assert_eq!(smooth(Some(10.0), Some(210.0)), Some(70.0));
        let mut v = Some(10.0);
        for _ in 0..8 {
            v = smooth(v, Some(210.0));
        }
        assert!(v.unwrap() > 190.0);
    }

    async fn read_json(lines: &mut tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>) -> serde_json::Value {
        let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
            .await
            .expect("timely reply")
            .unwrap()
            .expect("a line");
        serde_json::from_str(&line).unwrap()
    }

    #[tokio::test]
    async fn a_client_declares_a_pool_reports_and_receives_its_limit() {
        let dir = std::env::temp_dir().join(format!("ll-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.sock");
        let _ = std::fs::remove_file(&path);
        let mut cfg = Config::for_tests();
        cfg.socket = path.clone();
        cfg.initial_concurrency = Some(10);
        let shared = Shared::new(cfg, "agent");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(serve(shared.clone(), listener));

        let stream = UnixStream::connect(&path).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let welcome = read_json(&mut lines).await;
        assert_eq!(welcome["t"], "welcome");
        assert_eq!(welcome["v"], 1);

        write
            .write_all(b"{\"t\":\"hello\",\"pid\":42,\"runtime\":\"test\"}\n{\"t\":\"pool\",\"name\":\"jobs\",\"profile\":\"throughput\"}\n")
            .await
            .unwrap();
        write
            .write_all(b"{\"t\":\"report\",\"pools\":{\"jobs\":{\"done\":3,\"inflight\":2,\"max_inflight\":4,\"lat\":[5,6,7]}},\"runtime\":{\"eld_p99_ms\":12.5,\"elu\":0.4,\"heap_used\":50,\"heap_limit\":100},\"gauges\":{\"queue.depth\":120},\"pressure\":{\"db\":0.5}}\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let pool = shared.pool("jobs").expect("pool created on declaration");
        assert_eq!(pool.profile, Profile::Throughput);
        assert_eq!(pool.inflight(), 2);
        let signals = shared.signals();
        assert_eq!(signals.event_loop_delay_ms, Some(12.5));
        assert_eq!(signals.heap, Some(0.5));
        assert_eq!(signals.custom, vec![("db".to_string(), 0.5)]);
        assert_eq!(shared.gauges.lock().unwrap().get("queue.depth"), Some(&120.0));

        // The next control window hands the client its share of the limit.
        shared.step(1.0, 0.05);
        let limits = read_json(&mut lines).await;
        assert_eq!(limits["t"], "limits");
        assert_eq!(limits["pools"]["jobs"]["limit"], 10);

        // A second client splits the limit.
        let second = UnixStream::connect(&path).await.unwrap();
        let (read2, mut write2) = second.into_split();
        let mut lines2 = BufReader::new(read2).lines();
        read_json(&mut lines2).await;
        // Another client already declared jobs. A report before this
        // connection's declaration must not leave work behind in that pool.
        write2.write_all(b"{\"t\":\"report\",\"pools\":{\"jobs\":{\"inflight\":3}}}\ninvalid\n").await.unwrap();
        assert_eq!(read_json(&mut lines2).await["t"], "error");
        assert_eq!(pool.inflight(), 2);
        write2.write_all(b"{\"t\":\"pool\",\"name\":\"jobs\"}\n").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        shared.step(1.1, 0.05);
        assert_eq!(read_json(&mut lines).await["pools"]["jobs"]["limit"], 5);
        assert_eq!(read_json(&mut lines2).await["pools"]["jobs"]["limit"], 5);

        // When it leaves, the first client gets everything back.
        drop(write2);
        drop(lines2);
        tokio::time::sleep(Duration::from_millis(50)).await;
        shared.step(1.2, 0.05);
        assert_eq!(read_json(&mut lines).await["pools"]["jobs"]["limit"], 10);
        assert_eq!(pool.inflight(), 2);

        // Malformed input gets an error, not a dropped connection.
        write.write_all(b"not json\n").await.unwrap();
        assert_eq!(read_json(&mut lines).await["t"], "error");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_client_cannot_make_loadline_hold_unbounded_state() {
        let dir = std::env::temp_dir().join(format!("ll-ipc-bounds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("b.sock");
        let _ = std::fs::remove_file(&path);
        let mut cfg = Config::for_tests();
        cfg.socket = path.clone();
        let shared = Shared::new(cfg, "agent");
        tokio::spawn(serve(shared.clone(), UnixListener::bind(&path).unwrap()));

        let stream = UnixStream::connect(&path).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        read_json(&mut lines).await;

        // Names that would break metric labels or grow without bound.
        for name in ["", "has space", "quote\\\"d", &"x".repeat(MAX_NAME + 1)] {
            let msg = format!("{{\"t\":\"pool\",\"name\":\"{name}\"}}\n");
            write.write_all(msg.as_bytes()).await.unwrap();
            let reply = read_json(&mut lines).await;
            assert_eq!(reply["t"], "error", "name {name:?}");
        }
        assert!(shared.pools.read().unwrap().is_empty());

        // No more pools than the bound, however many are declared.
        for i in 0..MAX_POOLS + 5 {
            let msg = format!("{{\"t\":\"pool\",\"name\":\"p{i}\"}}\n");
            write.write_all(msg.as_bytes()).await.unwrap();
        }
        for _ in 0..5 {
            assert_eq!(read_json(&mut lines).await["t"], "error");
        }
        assert_eq!(shared.pools.read().unwrap().len(), MAX_POOLS);

        // A message with no end is cut off, and the connection with it.
        let flood = vec![b'x'; MAX_LINE + 4096];
        let _ = write.write_all(&flood).await;
        let reply = read_json(&mut lines).await;
        assert_eq!(reply["message"], "message too long");
        let closed =
            tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await.expect("the connection closes");
        assert!(matches!(closed, Ok(None) | Err(_)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(shared.clients.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
