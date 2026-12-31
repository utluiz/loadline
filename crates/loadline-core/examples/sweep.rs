//! Robustness sweep: every scenario, several seeds, one line each.
//! `cargo run --release --example sweep -- [profile] [seeds]`
use loadline_core::sim::{run, scenarios};
use loadline_core::Profile;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let profile = args.get(1).and_then(|p| Profile::parse(p)).unwrap_or_default();
    let seeds: u64 = args.get(2).and_then(|p| p.parse().ok()).unwrap_or(20);
    // (scenario, stress window start, end, capacity during it)
    let windows = [
        ("overload", 40.0, 90.0, 800.0),
        ("retry-storm", 60.0, 120.0, 560.0),
        ("cold-start", 20.0, 60.0, 800.0),
        ("memory", 55.0, 90.0, 800.0),
        ("capacity-drop", 50.0, 100.0, 300.0),
        ("slow-dependency", 40.0, 100.0, 300.0),
        ("light-load", 0.0, 120.0, 300.0),
        ("sustained", 60.0, 1800.0, 800.0),
    ];
    println!(
        "{:<16} {:>9} {:>9} {:>9} {:>9} {:>9} {:>8}",
        "scenario", "good min", "good med", "% of max", "lat max", "shed max", "crashes"
    );
    for (name, from, to, capacity) in windows {
        let (mut good, mut lat, mut shed, mut crashes) = (vec![], vec![], vec![], 0);
        for seed in 1..=seeds {
            let mut s = scenarios(profile).into_iter().find(|s| s.name == name).unwrap();
            if name == "sustained" && seed > 4 {
                continue;
            }
            s.cfg.seed = seed;
            let o = run(&s);
            let sl = o.between(from, to);
            good.push(sl.goodput());
            lat.push(sl.latency_ms);
            shed.push(sl.shed_share());
            crashes += o.crashes;
        }
        good.sort_by(|a, b| a.total_cmp(b));
        let max = |v: &Vec<f64>| v.iter().cloned().fold(0.0, f64::max);
        println!(
            "{:<16} {:>9.0} {:>9.0} {:>8.0}% {:>9.1} {:>8.1}% {:>8}",
            name,
            good[0],
            good[good.len() / 2],
            good[good.len() / 2] / capacity * 100.0,
            max(&lat),
            max(&shed) * 100.0,
            crashes
        );
    }
}
