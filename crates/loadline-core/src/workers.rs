//! How many worker processes a node should run.
//!
//! The service should not have to know how big its node is. Single-threaded
//! runtimes get one process per CPU; runtimes that use every core themselves
//! get one process. Memory is the constraint that can change at run time, so
//! the count shrinks when memory gets close to its limit and grows back when
//! there is room for another worker.

/// Whether `program` (argv[0] of the service) is a runtime that executes
/// application code on a single thread and therefore needs one process per CPU.
pub fn is_single_threaded_runtime(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    matches!(
        base,
        "node"
            | "nodejs"
            | "bun"
            | "deno"
            | "tsx"
            | "ts-node"
            | "python"
            | "pypy"
            | "ruby"
            | "php"
            | "npm"
            | "npx"
            | "yarn"
            | "pnpm"
    )
}

/// Worker count to start with when the user asked for `auto`.
pub fn auto_workers(cpus: f64, single_threaded: bool) -> u32 {
    if single_threaded {
        (cpus.floor() as u32).max(1)
    } else {
        1
    }
}

#[derive(Clone, Debug)]
pub struct WorkerInputs {
    pub current: u32,
    pub min: u32,
    pub max: u32,
    /// Share of the memory limit in use, `0..=1`.
    pub memory: Option<f64>,
    /// Memory share at which pressure reaches 1.0 (see `pressure::Targets`).
    pub memory_target: f64,
    /// Average share of the memory limit used by one worker.
    pub worker_memory: Option<f64>,
}

/// Next worker count. Moves by at most one so that each step can be observed
/// before the next.
pub fn desired_workers(i: &WorkerInputs) -> u32 {
    let (min, max) = (i.min.max(1), i.max.max(i.min.max(1)));
    let current = i.current.clamp(min, max);
    let Some(memory) = i.memory else {
        return current;
    };
    // Halfway between the target and the hard limit: throttling work has not
    // been enough, so give a whole worker's memory back.
    let danger = i.memory_target + (1.0 - i.memory_target) / 2.0;
    if memory >= danger && current > min {
        return current - 1;
    }
    if current < max {
        if let Some(per_worker) = i.worker_memory {
            // Room for one more with a margin, measured against the target so
            // the new worker does not immediately create pressure.
            if memory + 1.25 * per_worker < i.memory_target {
                return current + 1;
            }
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_single_threaded_runtimes() {
        assert!(is_single_threaded_runtime("node"));
        assert!(is_single_threaded_runtime("/usr/local/bin/node"));
        assert!(is_single_threaded_runtime("python3.12"));
        assert!(is_single_threaded_runtime("ruby"));
        assert!(!is_single_threaded_runtime("java"));
        assert!(!is_single_threaded_runtime("./my-go-service"));
    }

    #[test]
    fn auto_uses_every_cpu_for_single_threaded_runtimes_only() {
        assert_eq!(auto_workers(8.0, true), 8);
        assert_eq!(auto_workers(0.5, true), 1);
        assert_eq!(auto_workers(2.9, true), 2);
        assert_eq!(auto_workers(64.0, false), 1);
    }

    fn inputs(current: u32, memory: f64, per_worker: f64) -> WorkerInputs {
        WorkerInputs {
            current,
            min: 1,
            max: 8,
            memory: Some(memory),
            memory_target: 0.85,
            worker_memory: Some(per_worker),
        }
    }

    #[test]
    fn sheds_a_worker_when_memory_is_in_the_danger_zone() {
        assert_eq!(desired_workers(&inputs(8, 0.95, 0.1)), 7);
        assert_eq!(desired_workers(&inputs(1, 0.99, 0.5)), 1);
    }

    #[test]
    fn adds_a_worker_only_when_it_fits() {
        assert_eq!(desired_workers(&inputs(4, 0.40, 0.10)), 5);
        assert_eq!(desired_workers(&inputs(4, 0.75, 0.10)), 4);
        assert_eq!(desired_workers(&inputs(8, 0.20, 0.02)), 8);
    }

    #[test]
    fn holds_between_the_thresholds_and_without_readings() {
        assert_eq!(desired_workers(&inputs(4, 0.88, 0.1)), 4);
        let mut i = inputs(4, 0.0, 0.1);
        i.memory = None;
        assert_eq!(desired_workers(&i), 4);
    }
}
