//! Small statistics helpers. Everything here is allocation-light and clock-free:
//! callers pass time in, which keeps the control loop deterministic and testable.

use std::collections::VecDeque;

/// Exponentially weighted moving average.
#[derive(Debug, Clone)]
pub struct Ewma {
    alpha: f64,
    value: Option<f64>,
}

impl Ewma {
    pub fn new(alpha: f64) -> Self {
        Self { alpha, value: None }
    }

    pub fn update(&mut self, x: f64) -> f64 {
        let v = match self.value {
            Some(v) => v + self.alpha * (x - v),
            None => x,
        };
        self.value = Some(v);
        v
    }

    pub fn get(&self) -> Option<f64> {
        self.value
    }

    pub fn reset(&mut self, x: f64) {
        self.value = Some(x);
    }

    pub fn clear(&mut self) {
        self.value = None;
    }
}

/// Mean of the samples after dropping the slowest `trim_top` fraction.
///
/// This is the latency statistic the limiter works with. A plain mean lets one
/// 30-second request dominate a window; a median flips between modes when the
/// request mix is bimodal. Trimming only the top keeps the statistic smooth as
/// the mix shifts while ignoring outliers. Sorts `samples` in place.
pub fn trimmed_mean(samples: &mut [f64], trim_top: f64) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable_by(|a, b| a.total_cmp(b));
    let keep = ((samples.len() as f64) * (1.0 - trim_top)).ceil() as usize;
    let keep = keep.clamp(1, samples.len());
    Some(samples[..keep].iter().sum::<f64>() / keep as f64)
}

/// Nearest-rank percentile of an already sorted slice. `q` is in `[0, 1]`.
pub fn percentile_sorted(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((sorted.len() as f64 - 1.0) * q.clamp(0.0, 1.0)).round() as usize;
    Some(sorted[idx])
}

/// Minimum or maximum over a sliding horizon, kept in a handful of buckets.
///
/// The horizon is measured on whatever clock the caller passes to `observe`,
/// which lets the limiter age its latency baseline only while the service is
/// uncongested (see `Limiter`).
#[derive(Debug, Clone)]
pub struct Windowed {
    span: f64,
    buckets: usize,
    pick_max: bool,
    data: VecDeque<(i64, f64)>,
}

impl Windowed {
    pub fn min(horizon: f64, buckets: usize) -> Self {
        Self::new(horizon, buckets, false)
    }

    pub fn max(horizon: f64, buckets: usize) -> Self {
        Self::new(horizon, buckets, true)
    }

    fn new(horizon: f64, buckets: usize, pick_max: bool) -> Self {
        let buckets = buckets.max(1);
        Self {
            span: (horizon / buckets as f64).max(1e-9),
            buckets,
            pick_max,
            data: VecDeque::with_capacity(buckets + 1),
        }
    }

    fn better(&self, a: f64, b: f64) -> f64 {
        if self.pick_max {
            a.max(b)
        } else {
            a.min(b)
        }
    }

    /// Drops buckets that fell out of the horizon as of time `t`.
    pub fn expire(&mut self, t: f64) {
        let idx = (t / self.span).floor() as i64;
        while let Some(&(i, _)) = self.data.front() {
            if i <= idx - self.buckets as i64 {
                self.data.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn observe(&mut self, t: f64, v: f64) {
        let idx = (t / self.span).floor() as i64;
        self.expire(t);
        match self.data.back_mut() {
            Some((i, cur)) if *i == idx => {
                *cur = if self.pick_max { cur.max(v) } else { cur.min(v) };
            }
            _ => self.data.push_back((idx, v)),
        }
    }

    pub fn get(&self) -> Option<f64> {
        self.data.iter().map(|&(_, v)| v).reduce(|a, b| self.better(a, b))
    }

    /// Forgets history and restarts from a single value.
    pub fn reset(&mut self, t: f64, v: f64) {
        self.data.clear();
        self.observe(t, v);
    }

    pub fn clear(&mut self) {
        self.data.clear();
    }
}

/// xorshift64* generator. Used for reservoir sampling and by the simulator, so
/// that neither needs an external crate and simulations are reproducible.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `(0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }

    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }

    pub fn exp(&mut self, mean: f64) -> f64 {
        -mean * self.next_f64().ln()
    }

    pub fn normal(&mut self) -> f64 {
        let (u1, u2) = (self.next_f64(), self.next_f64());
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    /// Log-normal with the given mean and coefficient of variation.
    pub fn lognormal(&mut self, mean: f64, cv: f64) -> f64 {
        if cv <= 0.0 {
            return mean;
        }
        let sigma2 = (1.0 + cv * cv).ln();
        let mu = mean.ln() - sigma2 / 2.0;
        (mu + sigma2.sqrt() * self.normal()).exp()
    }

    pub fn poisson(&mut self, lambda: f64) -> u32 {
        if lambda <= 0.0 {
            return 0;
        }
        if lambda > 30.0 {
            return (lambda + lambda.sqrt() * self.normal()).round().max(0.0) as u32;
        }
        let limit = (-lambda).exp();
        let (mut k, mut p) = (0u32, 1.0);
        loop {
            p *= self.next_f64();
            if p <= limit {
                return k;
            }
            k += 1;
        }
    }
}

/// Fixed-size uniform sample of a stream (Algorithm R). Bounds the memory and
/// sorting cost of a control window no matter how many requests it saw.
#[derive(Debug, Clone)]
pub struct Reservoir {
    cap: usize,
    seen: u64,
    rng: Rng,
    samples: Vec<f64>,
}

impl Reservoir {
    pub fn new(cap: usize) -> Self {
        Self { cap: cap.max(1), seen: 0, rng: Rng::new(0x10AD_11E5), samples: Vec::with_capacity(cap.max(1)) }
    }

    pub fn push(&mut self, v: f64) {
        self.seen += 1;
        if self.samples.len() < self.cap {
            self.samples.push(v);
        } else {
            let j = self.rng.below(self.seen) as usize;
            if j < self.cap {
                self.samples[j] = v;
            }
        }
    }

    pub fn seen(&self) -> u64 {
        self.seen
    }

    pub fn samples_mut(&mut self) -> &mut [f64] {
        &mut self.samples
    }

    pub fn clear(&mut self) {
        self.seen = 0;
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trimmed_mean_ignores_the_slow_tail() {
        let mut v: Vec<f64> = vec![10.0; 9];
        v.push(30_000.0);
        assert_eq!(trimmed_mean(&mut v, 0.1), Some(10.0));
        assert_eq!(trimmed_mean(&mut [], 0.1), None);
        assert_eq!(trimmed_mean(&mut [7.0], 0.1), Some(7.0));
    }

    #[test]
    fn windowed_min_forgets_after_the_horizon() {
        let mut w = Windowed::min(10.0, 5);
        w.observe(0.0, 5.0);
        w.observe(3.0, 8.0);
        assert_eq!(w.get(), Some(5.0));
        w.observe(9.9, 9.0);
        assert_eq!(w.get(), Some(5.0));
        w.observe(10.5, 9.0);
        assert_eq!(w.get(), Some(8.0));
        w.observe(30.0, 20.0);
        assert_eq!(w.get(), Some(20.0));
    }

    #[test]
    fn windowed_max_tracks_peak() {
        let mut w = Windowed::max(4.0, 4);
        w.observe(0.0, 100.0);
        w.observe(1.0, 400.0);
        w.observe(2.0, 50.0);
        assert_eq!(w.get(), Some(400.0));
        w.observe(5.5, 60.0);
        assert_eq!(w.get(), Some(60.0));
    }

    #[test]
    fn reservoir_is_bounded_and_representative() {
        let mut r = Reservoir::new(64);
        for i in 0..10_000 {
            r.push(i as f64);
        }
        assert_eq!(r.samples_mut().len(), 64);
        let mean = r.samples_mut().iter().sum::<f64>() / 64.0;
        assert!((2_500.0..7_500.0).contains(&mean), "mean {mean}");
    }

    #[test]
    fn rng_distributions_have_the_right_mean() {
        let mut r = Rng::new(42);
        let n = 20_000;
        let exp: f64 = (0..n).map(|_| r.exp(10.0)).sum::<f64>() / n as f64;
        let logn: f64 = (0..n).map(|_| r.lognormal(10.0, 0.5)).sum::<f64>() / n as f64;
        let pois: f64 = (0..n).map(|_| r.poisson(3.0) as f64).sum::<f64>() / n as f64;
        assert!((exp - 10.0).abs() < 0.5, "exp {exp}");
        assert!((logn - 10.0).abs() < 0.5, "lognormal {logn}");
        assert!((pois - 3.0).abs() < 0.2, "poisson {pois}");
    }
}
