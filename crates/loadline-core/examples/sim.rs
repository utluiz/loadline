//! Debugging aid: `cargo run --release --example sim -- <scenario> [profile] [every_s]`.
use loadline_core::sim::{run, scenario};
use loadline_core::Profile;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let name = args.get(1).map(String::as_str).unwrap_or("overload");
    let profile = args.get(2).and_then(|p| Profile::parse(p)).unwrap_or_default();
    let every: f64 = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(5.0);
    let mut s = scenario(name, profile).expect("unknown scenario");
    if let Some(seed) = args.iter().find_map(|a| a.strip_prefix("--seed=")) {
        s.cfg.seed = seed.parse().expect("seed");
    }
    if args.iter().any(|a| a == "--unprotected") {
        s.cfg = s.cfg.unprotected();
    }
    let o = run(&s);
    println!(
        "{:>7} {:>8} {:>8} {:>8} {:>9} {:>9} {:>8} {:>7}",
        "t", "offered", "good/s", "shed/s", "lat ms", "p99 ms", "inflight", "limit"
    );
    let end = o.ticks.last().unwrap().t;
    let mut t = 0.0;
    while t < end - 1e-6 {
        let sl = o.between(t, t + every);
        println!(
            "{:>7.0} {:>8.0} {:>8.0} {:>8.0} {:>9.1} {:>9.1} {:>8} {:>7}",
            t + every,
            sl.offered as f64 / every,
            sl.goodput(),
            sl.shed as f64 / every,
            sl.latency_ms,
            sl.worst_p99_ms,
            sl.max_inflight,
            sl.max_limit.map_or("-".to_string(), |l| l.to_string())
        );
        t += every;
    }
    println!("crashes: {}", o.crashes);
    for (t, e) in o.events.iter().take(60) {
        println!("  {t:7.1}s {e}");
    }
}
