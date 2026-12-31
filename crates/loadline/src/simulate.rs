//! `loadline simulate`: the same load against the same service, with and
//! without loadline, so the effect can be seen without deploying anything.

use loadline_core::sim::{run, scenario, scenarios, Outcome};
use loadline_core::Profile;

pub fn list(profile: Profile) -> String {
    let mut out = String::from("Scenarios:\n");
    for s in scenarios(profile) {
        out.push_str(&format!("  {:<16} {}\n", s.name, s.about));
    }
    out
}

fn limit(outcome: &Outcome, from: f64, to: f64) -> String {
    let slice = outcome.between(from, to);
    match (slice.min_limit, slice.max_limit) {
        (Some(lo), Some(hi)) if lo == hi => lo.to_string(),
        (Some(lo), Some(hi)) => format!("{lo}-{hi}"),
        _ => "none".to_string(),
    }
}

/// Runs one scenario both ways and renders the comparison.
pub fn compare(name: &str, profile: Profile, seed: Option<u64>, every: f64) -> Result<String, String> {
    let mut protected =
        scenario(name, profile).ok_or_else(|| format!("unknown scenario `{name}`\n\n{}", list(profile)))?;
    let mut bare = scenario(name, profile).expect("same scenario");
    if let Some(seed) = seed {
        protected.cfg.seed = seed;
        bare.cfg.seed = seed;
    }
    bare.cfg = bare.cfg.unprotected();
    let with = run(&protected);
    let without = run(&bare);

    let mut out = format!(
        "{name}: {}\nService: 8 CPUs, 10 ms of CPU and 40 ms of dependency time per request; it peaks near 800 requests/s.\n\n",
        protected.about
    );
    out.push_str(&format!(
        "{:>5} {:>8} | {:>26} | {:>44}\n",
        "",
        "",
        "without loadline",
        format!("with loadline ({} profile)", profile.as_str())
    ));
    out.push_str(&format!(
        "{:>5} {:>8} | {:>8} {:>8} {:>8} | {:>8} {:>8} {:>8} {:>8} {:>8}\n",
        "t", "offered", "good/s", "lat ms", "inflight", "good/s", "shed/s", "lat ms", "inflight", "limit"
    ));
    let end = with.ticks.last().map_or(0.0, |t| t.t);
    let every = every.max(protected.cfg.window_s);
    let mut t = 0.0;
    while t < end - 1e-6 {
        let to = (t + every).min(end);
        let (a, b) = (without.between(t, to), with.between(t, to));
        out.push_str(&format!(
            "{:>4.0}s {:>8.0} | {:>8.0} {:>8.0} {:>8} | {:>8.0} {:>8.0} {:>8.0} {:>8} {:>8}\n",
            to,
            b.offered as f64 / b.seconds,
            a.goodput(),
            a.latency_ms,
            a.max_inflight,
            b.goodput(),
            b.shed as f64 / b.seconds,
            b.latency_ms,
            b.max_inflight,
            limit(&with, t, to),
        ));
        t = to;
    }

    let (a, b) = (without.total(), with.total());
    out.push_str(&format!("\nRequests answered in time: {} without loadline, {} with it.", a.good, b.good));
    out.push_str(&format!(
        "\nProcess crashes:           {} without loadline, {} with it.\n",
        without.crashes, with.crashes
    ));
    if !with.events.is_empty() {
        out.push_str("\nWhat loadline did:\n");
        for (t, e) in with.events.iter().take(12) {
            out.push_str(&format!("  {t:>6.1}s  {e}\n"));
        }
        if with.events.len() > 12 {
            out.push_str(&format!("  ... and {} more adjustments\n", with.events.len() - 12));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_row_uses_the_duration_actually_simulated() {
        let full = compare("overload", Profile::Balanced, None, 120.0).unwrap();
        let oversize = compare("overload", Profile::Balanced, None, 150.0).unwrap();
        assert_eq!(full, oversize);
    }

    #[test]
    fn renders_a_comparison() {
        let out = compare("overload", Profile::Balanced, None, 10.0).unwrap();
        assert!(out.contains("without loadline") && out.contains("What loadline did"), "{out}");
        assert!(compare("nope", Profile::Balanced, None, 10.0).unwrap_err().contains("Scenarios:"));
    }
}
