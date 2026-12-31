//! The operator's view: status, health and metrics over HTTP, plus periodic
//! emission in formats that need no client library on the receiving side.

use std::collections::HashSet;
use std::convert::Infallible;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::Full;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::config::Emit;
use crate::state::Shared;

pub async fn serve(shared: Arc<Shared>, listener: TcpListener) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        let shared = shared.clone();
        tokio::spawn(async move {
            let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                let shared = shared.clone();
                async move { Ok::<_, Infallible>(route(&shared, req.uri().path())) }
            });
            let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
        });
    }
}

fn respond(status: StatusCode, content_type: &str, body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(Full::new(Bytes::from(body)))
        .expect("static response")
}

fn route(shared: &Shared, path: &str) -> Response<Full<Bytes>> {
    match path {
        "/status" => respond(StatusCode::OK, "application/json", shared.status().to_string()),
        "/metrics" => respond(StatusCode::OK, "text/plain; version=0.0.4", prometheus(shared)),
        "/health" | "/healthz" => {
            if shared.draining.load(Ordering::Relaxed) {
                respond(StatusCode::SERVICE_UNAVAILABLE, "text/plain", "draining\n".into())
            } else {
                respond(StatusCode::OK, "text/plain", "ok\n".into())
            }
        }
        _ => respond(StatusCode::NOT_FOUND, "text/plain", "loadline admin: /status, /metrics, /health\n".into()),
    }
}

/// Prometheus text exposition.
pub fn prometheus(shared: &Shared) -> String {
    let mut out = String::new();
    let mut typed: HashSet<&str> = HashSet::new();
    for (name, labels, value) in shared.metrics() {
        if typed.insert(name) {
            let kind = if name.ends_with("_total") { "counter" } else { "gauge" };
            out.push_str(&format!("# TYPE loadline_{name} {kind}\n"));
        }
        out.push_str("loadline_");
        out.push_str(name);
        if !labels.is_empty() {
            let rendered: Vec<String> = labels
                .iter()
                .map(|(k, v)| format!("{k}=\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")))
                .collect();
            out.push_str(&format!("{{{}}}", rendered.join(",")));
        }
        out.push_str(&format!(" {value}\n"));
    }
    out
}

fn pascal(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut c = part.chars();
            c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
        })
        .collect()
}

/// CloudWatch Embedded Metric Format: one JSON line per set of dimensions.
/// Written to a log stream that CloudWatch reads, these become metrics with no
/// AWS SDK and no credentials in this process.
pub fn emf(shared: &Shared) -> Vec<String> {
    let timestamp =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut node: Vec<(String, f64)> = Vec::new();
    let mut pools: Vec<(String, Vec<(String, f64)>)> = Vec::new();
    for (name, labels, value) in shared.metrics() {
        // Counters are not useful as CloudWatch gauges; rates are emitted instead.
        if name.ends_with("_total") || name == "gauge" || !value.is_finite() {
            continue;
        }
        match labels.first() {
            Some(("pool", pool)) => match pools.iter_mut().find(|(p, _)| p == pool) {
                Some((_, metrics)) => metrics.push((pascal(name), value)),
                None => pools.push((pool.clone(), vec![(pascal(name), value)])),
            },
            _ => node.push((pascal(name), value)),
        }
    }
    let line = |dimensions: Vec<(&str, String)>, metrics: &[(String, f64)]| -> String {
        let mut doc = serde_json::Map::new();
        let names: Vec<Value> = metrics.iter().map(|(n, _)| json!({"Name": n})).collect();
        let dims: Vec<&str> = dimensions.iter().map(|(k, _)| *k).collect();
        doc.insert(
            "_aws".into(),
            json!({
                "Timestamp": timestamp,
                "CloudWatchMetrics": [{"Namespace": "Loadline", "Dimensions": [dims], "Metrics": names}],
            }),
        );
        for (k, v) in dimensions {
            doc.insert(k.to_string(), Value::String(v));
        }
        for (n, v) in metrics {
            doc.insert(n.clone(), json!(v));
        }
        Value::Object(doc).to_string()
    };
    let service = shared.cfg.name.clone();
    let mut out = vec![line(vec![("Service", service.clone())], &node)];
    for (pool, metrics) in &pools {
        out.push(line(vec![("Service", service.clone()), ("Pool", pool.clone())], metrics));
    }
    out
}

/// StatsD gauges with DogStatsD-style tags.
pub fn statsd(shared: &Shared) -> Vec<String> {
    shared
        .metrics()
        .into_iter()
        .filter(|(name, _, value)| !name.ends_with("_total") && value.is_finite())
        .map(|(name, labels, value)| {
            let mut tags = vec![format!("service:{}", shared.cfg.name)];
            tags.extend(labels.iter().map(|(k, v)| format!("{k}:{v}")));
            format!("loadline.{name}:{value}|g|#{}", tags.join(","))
        })
        .collect()
}

pub async fn emit_loop(shared: Arc<Shared>) {
    if shared.cfg.emit.is_empty() {
        return;
    }
    // A socket only if something is sent over it.
    let statsd_wanted = shared.cfg.emit.iter().any(|target| matches!(target, Emit::Statsd(_)));
    let udp = statsd_wanted.then(|| std::net::UdpSocket::bind("0.0.0.0:0").ok()).flatten();
    let mut tick = tokio::time::interval(shared.cfg.emit_interval);
    tick.tick().await;
    loop {
        tick.tick().await;
        for target in &shared.cfg.emit {
            match target {
                Emit::EmfStdout => {
                    let mut out = std::io::stdout().lock();
                    for line in emf(&shared) {
                        let _ = writeln!(out, "{line}");
                    }
                }
                Emit::EmfFile(path) => {
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                        for line in emf(&shared) {
                            let _ = writeln!(f, "{line}");
                        }
                    }
                }
                Emit::Statsd(addr) => {
                    if let Some(sock) = &udp {
                        // One datagram per metric keeps each well under the MTU.
                        for line in statsd(&shared) {
                            let _ = sock.send_to(line.as_bytes(), addr);
                        }
                    }
                }
            }
        }
    }
}

/// Fetches `/status` from a running agent. Plain HTTP/1.0 over a socket keeps
/// the status command free of an HTTP client.
pub fn fetch_status(addr: &str) -> Result<Value, String> {
    use std::io::Read;
    let mut stream =
        std::net::TcpStream::connect(addr).map_err(|e| format!("cannot reach a loadline agent at {addr}: {e}"))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3))).ok();
    stream.write_all(b"GET /status HTTP/1.0\r\nHost: loadline\r\n\r\n").map_err(|e| e.to_string())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).map_err(|e| e.to_string())?;
    let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    serde_json::from_str(body).map_err(|e| format!("unexpected reply from {addr}: {e}"))
}

fn pct(v: &Value) -> String {
    v.as_f64().map_or("-".into(), |f| format!("{:.0}%", f * 100.0))
}

fn num(v: &Value, unit: &str) -> String {
    v.as_f64().map_or("-".into(), |f| if f >= 100.0 { format!("{f:.0}{unit}") } else { format!("{f:.1}{unit}") })
}

fn bytes(v: &Value) -> String {
    v.as_u64().map_or("-".into(), |b| {
        if b >= 1 << 30 {
            format!("{:.1}GiB", b as f64 / (1u64 << 30) as f64)
        } else {
            format!("{:.0}MiB", b as f64 / (1u64 << 20) as f64)
        }
    })
}

fn table(rows: &[Vec<String>]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> =
        (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|s| s.chars().count()).max().unwrap_or(0)).collect();
    rows.iter()
        .map(|r| {
            r.iter()
                .enumerate()
                .map(|(i, cell)| format!("{cell:<w$}", w = widths[i]))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Human-readable rendering of a `/status` document.
pub fn render_status(s: &Value) -> String {
    let mut out = String::new();
    let uptime = s["uptime_s"].as_u64().unwrap_or(0);
    out.push_str(&format!(
        "{} ({} mode, {} profile{})  up {}m{:02}s  load factor {}\n",
        s["name"].as_str().unwrap_or("loadline"),
        s["mode"].as_str().unwrap_or("?"),
        s["profile"].as_str().unwrap_or("?"),
        if s["observe_only"].as_bool().unwrap_or(false) { ", observe only" } else { "" },
        uptime / 60,
        uptime % 60,
        num(&s["load_factor"], ""),
    ));
    if s["draining"].as_bool() == Some(true) {
        out.push_str("DRAINING  New proxy requests are no longer accepted.\n");
    }
    let node = &s["node"];
    out.push_str(&format!(
        "node: {} cpus, cpu {}, memory {}",
        num(&node["cpus"], ""),
        pct(&node["cpu"]),
        pct(&node["memory"])
    ));
    let pressure = &s["pressure"];
    if pressure["value"].as_f64().unwrap_or(0.0) > 0.0 {
        out.push_str(&format!(
            "  pressure {} ({})",
            num(&pressure["value"], ""),
            pressure["source"].as_str().unwrap_or("")
        ));
    }
    out.push_str("\n\n");

    let mut rows = vec![vec![
        "POOL",
        "LIMIT",
        "IN FLIGHT",
        "USED",
        "PHASE",
        "LATENCY",
        "BASELINE",
        "RATE/s",
        "PEAK/s",
        "SHED/s",
        "BY",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>()];
    for p in s["pools"].as_array().into_iter().flatten() {
        rows.push(vec![
            p["name"].as_str().unwrap_or("?").to_string(),
            p["limit"].as_f64().map_or("none".into(), |l| format!("{l:.0}")),
            p["inflight"].to_string(),
            if p["limit"].is_null() { "-".into() } else { pct(&p["utilization"]) },
            p["phase"].as_str().unwrap_or("?").to_string(),
            num(&p["latency_ms"], "ms"),
            num(&p["baseline_ms"], "ms"),
            num(&p["rate"], ""),
            num(&p["capacity"], ""),
            num(&p["shed_rate"], ""),
            p["enforced_by"].as_str().unwrap_or("?").to_string(),
        ]);
    }
    if rows.len() > 1 {
        out.push_str(&table(&rows));
        out.push('\n');
    } else {
        out.push_str("no pools yet (no traffic and no SDK connected)\n");
    }

    let workers = s["workers"].as_array().cloned().unwrap_or_default();
    if !workers.is_empty() {
        let mut rows = vec![vec!["WORKER", "PID", "PORT", "STATE", "IN FLIGHT", "CPU", "MEMORY", "RESTARTS"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()];
        for w in &workers {
            rows.push(vec![
                w["id"].to_string(),
                w["pid"].to_string(),
                w["port"].to_string(),
                w["state"].as_str().unwrap_or("?").to_string(),
                w["inflight"].to_string(),
                num(&w["cpu"], ""),
                bytes(&w["rss_bytes"]),
                w["restarts"].to_string(),
            ]);
        }
        out.push('\n');
        out.push_str(&table(&rows));
        out.push('\n');
    }

    let clients = s["clients"].as_array().cloned().unwrap_or_default();
    if !clients.is_empty() {
        let mut rows = vec![vec!["SDK", "PID", "POOLS", "LOOP DELAY", "LOOP BUSY", "CPU", "HEAP", "GC", "MEMORY"]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()];
        for c in &clients {
            let pools: Vec<&str> = c["pools"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            rows.push(vec![
                c["runtime"].as_str().filter(|r| !r.is_empty()).unwrap_or("?").to_string(),
                c["pid"].to_string(),
                if pools.is_empty() { "-".into() } else { pools.join(",") },
                num(&c["event_loop_delay_ms"], "ms"),
                pct(&c["event_loop_utilization"]),
                num(&c["cpu"], ""),
                pct(&c["heap"]),
                pct(&c["gc"]),
                bytes(&c["rss_bytes"]),
            ]);
        }
        out.push('\n');
        out.push_str(&table(&rows));
        out.push('\n');
    }

    let events = s["events"].as_array().cloned().unwrap_or_default();
    if !events.is_empty() {
        out.push_str("\nrecent decisions\n");
        let now = crate::state::unix_now();
        for e in events.iter().rev().take(8).rev() {
            let ago = now.saturating_sub(e["at"].as_u64().unwrap_or(now));
            out.push_str(&format!("  {:>4}s ago  {}\n", ago, e["event"].as_str().unwrap_or("")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use loadline_core::{Priority, Profile};

    fn shared() -> Arc<Shared> {
        let shared = Shared::new(Config::for_tests(), "run");
        shared.ensure_pool("http", Profile::Balanced, Priority::Normal, true, None, None);
        shared.gauges.lock().unwrap().insert("queue.depth".into(), 7.0);
        shared
    }

    #[test]
    fn prometheus_output_is_well_formed() {
        let text = prometheus(&shared());
        assert!(text.contains("# TYPE loadline_load_factor gauge\n"));
        assert!(text.contains("# TYPE loadline_shed_total counter\n"));
        assert!(text.contains("loadline_limit{pool=\"http\"} -1\n"));
        assert!(text.contains("loadline_gauge{name=\"queue.depth\"} 7\n"));
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let value = line.rsplit(' ').next().unwrap();
            assert!(value.parse::<f64>().is_ok(), "bad sample line: {line}");
        }
    }

    #[test]
    fn emf_lines_declare_every_metric_they_carry() {
        let lines = emf(&shared());
        assert_eq!(lines.len(), 2);
        for line in lines {
            let doc: Value = serde_json::from_str(&line).unwrap();
            let spec = &doc["_aws"]["CloudWatchMetrics"][0];
            assert_eq!(spec["Namespace"], "Loadline");
            for dim in spec["Dimensions"][0].as_array().unwrap() {
                assert!(doc[dim.as_str().unwrap()].is_string());
            }
            for m in spec["Metrics"].as_array().unwrap() {
                assert!(doc[m["Name"].as_str().unwrap()].is_number(), "{line}");
            }
        }
    }

    #[test]
    fn statsd_lines_are_tagged_gauges() {
        let lines = statsd(&shared());
        assert!(lines.iter().any(|l| l.starts_with("loadline.load_factor:") && l.ends_with("|g|#service:test")));
        assert!(lines.iter().any(|l| l.contains("loadline.limit:-1|g|#service:test,pool:http")));
    }

    #[test]
    fn status_renders_without_traffic() {
        let text = render_status(&shared().status());
        assert!(text.contains("test (run mode, balanced profile)"));
        assert!(text.contains("http"));
        assert!(text.contains("none"));
    }

    #[test]
    fn routes() {
        let s = shared();
        assert_eq!(route(&s, "/health").status(), StatusCode::OK);
        assert_eq!(route(&s, "/metrics").status(), StatusCode::OK);
        assert_eq!(route(&s, "/nope").status(), StatusCode::NOT_FOUND);
        s.draining.store(true, Ordering::Relaxed);
        assert!(render_status(&s.status()).contains("DRAINING"));
        assert_eq!(route(&s, "/health").status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
