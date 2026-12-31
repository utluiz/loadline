//! The front door: an HTTP/1.1 reverse proxy that admits a request, makes it
//! wait briefly, or turns it away before it reaches the service.
//!
//! Turning a request away here costs microseconds. Letting it into a service
//! that is already saturated costs the service memory and CPU it does not
//! have, and makes every other request slower. That asymmetry is the reason
//! for the proxy.
//!
//! A request holds its slot from admission until the service has produced
//! response headers, and that span is the latency the limiter sees. The time
//! the client takes to download the body is the client's, not the service's.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::header::{HeaderMap, HeaderName, HeaderValue, CONNECTION, UPGRADE, USER_AGENT};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Uri, Version};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use loadline_core::Priority;
use tokio::net::TcpListener;

use crate::pool::Pool;
use crate::state::{Shared, Worker, WorkerState};

/// Answered by loadline itself: is this node able to take traffic?
pub const HEALTH_PATH: &str = "/__loadline/health";
/// How long a client may take to send its request line and headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// Tells clients and tests why loadline, not the service, answered.
const REASON: &str = "x-loadline";
const PRIORITY_HEADER: &str = "x-loadline-priority";

type ResBody = BoxBody<Bytes, hyper::Error>;

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Removes headers that describe one connection and must not be forwarded.
fn strip_hop_by_hop(headers: &mut HeaderMap, keep_upgrade: bool) {
    // Headers named by `Connection` are hop-by-hop as well.
    let named: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for name in named {
        if !(keep_upgrade && name == UPGRADE) {
            headers.remove(name);
        }
    }
    for name in HOP_BY_HOP {
        if keep_upgrade && (name == "connection" || name == "upgrade") {
            continue;
        }
        headers.remove(name);
    }
}

fn wants_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(UPGRADE)
        && headers
            .get_all(CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("upgrade")))
}

fn text(status: StatusCode, reason: &'static str, body: &'static str) -> Response<ResBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain")
        .header(REASON, reason)
        .body(Full::new(Bytes::from_static(body.as_bytes())).map_err(|never| match never {}).boxed())
        .expect("static response")
}

/// Counts a request against its worker until the response body has been sent.
struct WorkerGuard(Arc<Worker>);

impl WorkerGuard {
    fn new(worker: Arc<Worker>) -> Self {
        worker.inflight.fetch_add(1, Ordering::Relaxed);
        Self(worker)
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.inflight.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A response body that keeps its worker marked busy while it streams.
struct Tracked {
    inner: Incoming,
    _guard: WorkerGuard,
}

impl Body for Tracked {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

pub struct Proxy {
    shared: Arc<Shared>,
    pool: Arc<Pool>,
    client: Client<HttpConnector, Incoming>,
    next: AtomicUsize,
}

impl Proxy {
    pub fn new(shared: Arc<Shared>, pool: Arc<Pool>) -> Arc<Self> {
        let mut connector = HttpConnector::new();
        connector.set_nodelay(true);
        connector.set_connect_timeout(Some(Duration::from_secs(2)));
        let client = Client::builder(TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(1024)
            .build(connector);
        Arc::new(Self { shared, pool, client, next: AtomicUsize::new(0) })
    }

    /// The ready worker with the least work, rotating among equals.
    fn pick(&self) -> Option<Arc<Worker>> {
        let workers = self.shared.workers.read().unwrap();
        let n = workers.len();
        let start = self.next.fetch_add(1, Ordering::Relaxed);
        (0..n)
            .map(|i| &workers[(start + i) % n])
            .filter(|w| w.state() == WorkerState::Ready)
            .min_by_key(|w| w.inflight.load(Ordering::Relaxed))
            .cloned()
    }

    /// Waits a moment for a worker when none is ready, as during a restart.
    async fn worker(&self) -> Option<Arc<Worker>> {
        let deadline = Instant::now() + self.shared.cfg.queue_timeout.max(Duration::from_millis(250));
        loop {
            if let Some(w) = self.pick() {
                return Some(w);
            }
            if Instant::now() >= deadline || self.shared.draining.load(Ordering::Relaxed) {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn priority(&self, req: &Request<Incoming>) -> Priority {
        if self.shared.cfg.trust_priority_header {
            if let Some(p) = req.headers().get(PRIORITY_HEADER).and_then(|v| v.to_str().ok()).and_then(Priority::parse)
            {
                return p;
            }
        }
        // A load balancer that cannot get its health check answered takes the
        // node out of rotation, which moves its traffic to the other nodes
        // exactly when they are busy too. Health checks go to the front.
        let agent = req.headers().get(USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
        let paths = &self.shared.cfg.health_paths;
        let probe = if paths.is_empty() {
            ["ELB-HealthChecker", "kube-probe", "GoogleHC"].iter().any(|p| agent.starts_with(p))
        } else {
            paths.iter().any(|p| p == req.uri().path())
        };
        if probe {
            Priority::Critical
        } else {
            Priority::Normal
        }
    }

    fn health(&self) -> Response<ResBody> {
        if self.shared.draining.load(Ordering::Relaxed) {
            // Whoever keeps this connection open is told to stop using it:
            // the next one it opens reaches a node that is staying.
            let mut res = text(StatusCode::SERVICE_UNAVAILABLE, "draining", "draining\n");
            res.headers_mut().insert(CONNECTION, HeaderValue::from_static("close"));
            res.headers_mut().insert("retry-after", HeaderValue::from_static("1"));
            res
        } else if self.shared.ready_workers() == 0 {
            text(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "no worker is ready\n")
        } else {
            text(StatusCode::OK, "ok", "ok\n")
        }
    }

    fn unavailable(&self) -> Response<ResBody> {
        let mut res = text(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "no worker is ready\n");
        res.headers_mut().insert("retry-after", HeaderValue::from_static("1"));
        res
    }

    fn shed(&self) -> Response<ResBody> {
        let status = StatusCode::from_u16(self.shared.cfg.shed_status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
        let mut res = text(status, "shed", "overloaded, retry shortly\n");
        res.headers_mut().insert("retry-after", HeaderValue::from_static("1"));
        res
    }

    async fn handle(&self, mut req: Request<Incoming>, peer: SocketAddr) -> Response<ResBody> {
        if req.uri().path() == HEALTH_PATH {
            return self.health();
        }
        if req.method() == Method::CONNECT {
            return text(StatusCode::METHOD_NOT_ALLOWED, "unsupported", "CONNECT is not supported\n");
        }
        // Stopping waits for the work in flight and then stops the workers.
        // A request let in now, on a connection opened before, could arrive
        // just as they go.
        if self.shared.draining.load(Ordering::Relaxed) {
            return self.health();
        }
        if self.worker().await.is_none() {
            return self.unavailable();
        };
        let Ok(permit) = self.pool.acquire(self.priority(&req), self.shared.cfg.queue_timeout).await else {
            return self.shed();
        };
        // The wait for a slot may have outlasted the worker picked before it.
        let Some(worker) = self.pick() else {
            return self.unavailable();
        };
        let guard = WorkerGuard::new(worker);

        let target =
            format!("http://127.0.0.1:{}{}", guard.0.port, req.uri().path_and_query().map_or("/", |p| p.as_str()));
        let Ok(uri) = target.parse::<Uri>() else {
            return text(StatusCode::BAD_REQUEST, "bad-request", "invalid request target\n");
        };
        *req.uri_mut() = uri;
        *req.version_mut() = Version::HTTP_11;

        let upgrade = wants_upgrade(req.headers());
        let client_side = upgrade.then(|| hyper::upgrade::on(&mut req));
        strip_hop_by_hop(req.headers_mut(), upgrade);
        let ip = peer.ip().to_string();
        let forwarded = match req.headers().get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            Some(before) => format!("{before}, {ip}"),
            None => ip,
        };
        if let Ok(v) = HeaderValue::from_str(&forwarded) {
            req.headers_mut().insert("x-forwarded-for", v);
        }
        if !req.headers().contains_key("x-forwarded-proto") {
            req.headers_mut().insert("x-forwarded-proto", HeaderValue::from_static("http"));
        }

        let mut res = match self.client.request(req).await {
            Ok(res) => res,
            // The slot is given back without a latency sample: a failure to
            // reach the worker says nothing about how long work takes.
            Err(_) => return text(StatusCode::BAD_GATEWAY, "upstream-error", "the service did not answer\n"),
        };
        permit.finish();

        if res.status() == StatusCode::SWITCHING_PROTOCOLS {
            let upstream_side = hyper::upgrade::on(&mut res);
            if let Some(client_side) = client_side {
                tokio::spawn(async move {
                    if let (Ok(client), Ok(upstream)) = tokio::join!(client_side, upstream_side) {
                        let (mut client, mut upstream) = (TokioIo::new(client), TokioIo::new(upstream));
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    }
                    drop(guard);
                });
            }
            let (mut parts, _) = res.into_parts();
            strip_hop_by_hop(&mut parts.headers, true);
            return Response::from_parts(parts, Empty::new().map_err(|never| match never {}).boxed());
        }

        let (mut parts, body) = res.into_parts();
        strip_hop_by_hop(&mut parts.headers, false);
        if self.shared.cfg.load_header {
            // Open Request Cost Aggregation: lets a load balancer that
            // understands it weigh this node by how full it really is.
            let load = format!("TEXT application_utilization={:.3}", self.shared.load_factor());
            if let Ok(v) = HeaderValue::from_str(&load) {
                parts.headers.insert("endpoint-load-metrics", v);
            }
        }
        if self.shared.draining.load(Ordering::Relaxed) {
            parts.headers.insert(CONNECTION, HeaderValue::from_static("close"));
        }
        Response::from_parts(parts, Tracked { inner: body, _guard: guard }.boxed())
    }
}

pub async fn serve(proxy: Arc<Proxy>, listener: TcpListener) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            // Usually out of file descriptors. Give connections time to close.
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let proxy = proxy.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req: Request<Incoming>| {
                let proxy = proxy.clone();
                async move { Ok::<_, Infallible>(proxy.handle(req, peer).await) }
            });
            // A client that opens a connection and never finishes its request
            // must not hold it open forever.
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades()
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use loadline_core::Profile;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    /// A service that answers after `delay` with the request line and the
    /// forwarding headers it saw.
    async fn upstream(delay: Duration) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let service = service_fn(move |req: Request<Incoming>| async move {
                        let seen = format!(
                            "{} {} xff={} connection={}",
                            req.method(),
                            req.uri(),
                            req.headers().get("x-forwarded-for").map_or("", |v| v.to_str().unwrap()),
                            req.headers().get("connection").map_or("", |v| v.to_str().unwrap()),
                        );
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        tokio::time::sleep(delay).await;
                        let reply = format!("{seen} body={}", String::from_utf8_lossy(&body));
                        Ok::<_, Infallible>(
                            Response::builder()
                                .header("x-from", "service")
                                .header("keep-alive", "timeout=5")
                                .body(Full::new(Bytes::from(reply)))
                                .unwrap(),
                        )
                    });
                    let _ = http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
                });
            }
        });
        port
    }

    fn worker(port: u16) -> Arc<Worker> {
        Arc::new(Worker {
            id: 0,
            port,
            pid: AtomicU32::new(0),
            state: Mutex::new(WorkerState::Ready),
            inflight: AtomicU32::new(0),
            restarts: AtomicU32::new(0),
            rss: AtomicU64::new(0),
            cpu_milli: AtomicU32::new(0),
            main_cpu_milli: AtomicU32::new(u32::MAX),
            retire: tokio::sync::Notify::new(),
            retired: AtomicBool::new(false),
        })
    }

    /// Starts a proxy in front of `ports` and returns its address.
    async fn proxy(cfg: Config, ports: &[u16]) -> (Arc<Shared>, SocketAddr) {
        let shared = Shared::new(cfg, "run");
        for &port in ports {
            shared.workers.write().unwrap().push(worker(port));
        }
        let pool = shared.ensure_pool("http", Profile::Balanced, Priority::Normal, true, None, None);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(Proxy::new(shared.clone(), pool), listener));
        (shared, addr)
    }

    /// One request on its own connection: `(status, headers, body)`.
    async fn send(addr: SocketAddr, request: impl Into<String>) -> (u16, String, String) {
        let request: String = request.into();
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        (status, head.to_ascii_lowercase(), body.to_string())
    }

    fn get(path: &str) -> String {
        format!("GET {path} HTTP/1.1\r\nhost: example\r\nconnection: close\r\n\r\n")
    }

    #[tokio::test]
    async fn forwards_requests_and_responses() {
        let port = upstream(Duration::ZERO).await;
        let (shared, addr) = proxy(Config::for_tests(), &[port]).await;
        let request = "POST /orders?id=7 HTTP/1.1\r\nhost: example\r\nconnection: close\r\nx-forwarded-for: 10.0.0.1\r\ncontent-length: 5\r\n\r\nhello";
        let (status, head, body) = send(addr, request).await;
        assert_eq!(status, 200);
        assert!(head.contains("x-from: service"), "{head}");
        // Hop-by-hop headers stay on their own hop, in both directions.
        assert!(!head.contains("keep-alive"), "{head}");
        assert_eq!(body, "POST /orders?id=7 xff=10.0.0.1, 127.0.0.1 connection= body=hello");
        let pool = shared.pool("http").unwrap();
        assert_eq!(pool.totals.completed.load(Ordering::Relaxed), 1);
        assert_eq!(pool.inflight(), 0);
        assert_eq!(shared.workers.read().unwrap()[0].inflight.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn turns_requests_away_beyond_the_limit() {
        let port = upstream(Duration::from_millis(300)).await;
        let mut cfg = Config::for_tests();
        cfg.initial_concurrency = Some(2);
        cfg.max_concurrency = Some(2);
        cfg.queue_timeout = Duration::ZERO;
        let (shared, addr) = proxy(cfg, &[port]).await;
        let results = futures(8, |_| send(addr, get("/"))).await;
        let ok = results.iter().filter(|r| r.0 == 200).count();
        let shed: Vec<_> = results.iter().filter(|r| r.0 == 503).collect();
        assert_eq!((ok, shed.len()), (2, 6));
        assert!(shed[0].1.contains("x-loadline: shed") && shed[0].1.contains("retry-after: 1"), "{}", shed[0].1);
        assert_eq!(shared.pool("http").unwrap().totals.shed.load(Ordering::Relaxed), 6);
    }

    async fn futures<F, Fut, T>(n: usize, f: F) -> Vec<T>
    where
        F: Fn(usize) -> Fut,
        Fut: std::future::Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let tasks: Vec<_> = (0..n).map(|i| tokio::spawn(f(i))).collect();
        let mut out = Vec::new();
        for t in tasks {
            out.push(t.await.unwrap());
        }
        out
    }

    #[tokio::test]
    async fn a_short_queue_rides_out_a_burst() {
        let port = upstream(Duration::from_millis(50)).await;
        let mut cfg = Config::for_tests();
        cfg.initial_concurrency = Some(4);
        cfg.max_concurrency = Some(4);
        cfg.queue_timeout = Duration::from_secs(2);
        let (_shared, addr) = proxy(cfg, &[port]).await;
        // Four run, two wait for a slot instead of failing.
        let results = futures(6, |_| send(addr, get("/"))).await;
        assert!(results.iter().all(|r| r.0 == 200), "{:?}", results.iter().map(|r| r.0).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn health_checks_are_let_through_when_full() {
        let port = upstream(Duration::from_millis(300)).await;
        let mut cfg = Config::for_tests();
        cfg.initial_concurrency = Some(2);
        cfg.max_concurrency = Some(2);
        cfg.queue_timeout = Duration::ZERO;
        cfg.health_paths = vec!["/healthz".into()];
        let (shared, addr) = proxy(cfg, &[port]).await;
        let pool = shared.pool("http").unwrap();
        let _a = pool.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        let _b = pool.acquire(Priority::Normal, Duration::ZERO).await.unwrap();
        assert_eq!(send(addr, get("/")).await.0, 503);
        let probe =
            "GET /anything HTTP/1.1\r\nhost: x\r\nuser-agent: ELB-HealthChecker/2.0\r\nconnection: close\r\n\r\n";
        assert_eq!(send(addr, probe).await.0, 503);
        assert_eq!(send(addr, get("/healthz")).await.0, 200);
    }

    #[tokio::test]
    async fn answers_its_own_health_endpoint() {
        let port = upstream(Duration::ZERO).await;
        let (shared, addr) = proxy(Config::for_tests(), &[port]).await;
        assert_eq!(send(addr, get(HEALTH_PATH)).await.0, 200);
        shared.workers.read().unwrap()[0].set_state(WorkerState::Starting);
        assert_eq!(send(addr, get(HEALTH_PATH)).await.0, 503);
        let (status, head, _) = send(addr, get("/")).await;
        assert_eq!(status, 503);
        assert!(head.contains("x-loadline: unavailable"), "{head}");
        shared.workers.read().unwrap()[0].set_state(WorkerState::Ready);
        shared.draining.store(true, Ordering::Relaxed);
        assert_eq!(send(addr, get(HEALTH_PATH)).await.0, 503);
        // Nothing new is taken on, and a caller that would have kept the
        // connection is told to open another: the read ends because it is closed.
        let kept = "GET / HTTP/1.1\r\nhost: example\r\n\r\n";
        let (status, head, _) =
            tokio::time::timeout(Duration::from_secs(5), send(addr, kept)).await.expect("the connection is closed");
        assert_eq!(status, 503);
        for header in ["x-loadline: draining", "connection: close", "retry-after: 1"] {
            assert!(head.contains(header), "{header} in {head}");
        }
    }

    #[tokio::test]
    async fn reports_a_service_that_does_not_answer() {
        // A port nothing listens on.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let (shared, addr) = proxy(Config::for_tests(), &[port]).await;
        let (status, head, _) = send(addr, get("/")).await;
        assert_eq!(status, 502);
        assert!(head.contains("x-loadline: upstream-error"), "{head}");
        let pool = shared.pool("http").unwrap();
        assert_eq!(pool.inflight(), 0);
        assert_eq!(pool.totals.completed.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn spreads_work_across_workers() {
        let a = upstream(Duration::from_millis(100)).await;
        let b = upstream(Duration::from_millis(100)).await;
        let (shared, addr) = proxy(Config::for_tests(), &[a, b]).await;
        let busy = tokio::spawn(futures(10, move |_| send(addr, get("/"))));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let load: Vec<u32> =
            shared.workers.read().unwrap().iter().map(|w| w.inflight.load(Ordering::Relaxed)).collect();
        assert_eq!(load, vec![5, 5]);
        busy.await.unwrap();
    }

    #[tokio::test]
    async fn tunnels_protocol_upgrades() {
        // A service that switches protocols and then echoes bytes.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 1024];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).await.unwrap();
                seen.extend_from_slice(&buf[..n]);
            }
            assert!(String::from_utf8_lossy(&seen).to_ascii_lowercase().contains("upgrade: echo"));
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: echo\r\n\r\n")
                .await
                .unwrap();
            loop {
                let n = stream.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                stream.write_all(&buf[..n]).await.unwrap();
            }
        });
        let (shared, addr) = proxy(Config::for_tests(), &[port]).await;
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /socket HTTP/1.1\r\nhost: x\r\nconnection: Upgrade\r\nupgrade: echo\r\n\r\n")
            .await
            .unwrap();
        let mut head = Vec::new();
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0, "connection closed before the upgrade");
            head.extend_from_slice(&buf[..n]);
        }
        assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 101"));
        stream.write_all(b"ping").await.unwrap();
        let mut echoed = [0u8; 4];
        stream.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"ping");
        // The upgraded connection does not hold a concurrency slot.
        assert_eq!(shared.pool("http").unwrap().inflight(), 0);
        assert_eq!(shared.workers.read().unwrap()[0].inflight.load(Ordering::Relaxed), 1);
    }
}
