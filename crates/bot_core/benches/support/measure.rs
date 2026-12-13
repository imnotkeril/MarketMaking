//! Runs one case through criterion (mean, regression check) and through a per-call timer (p50 / p99).

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::Criterion;

/// Calls timed for the percentiles, after [`TAIL_WARMUP`] untimed ones.
const TAIL_CALLS: usize = 100_000;
const TAIL_WARMUP: usize = 5_000;

/// One timed operation. Only `run` is on the clock; its output is dropped off the clock.
pub trait Case {
    type In;
    type Out;
    fn setup(&mut self) -> Self::In;
    fn run(&mut self, input: Self::In) -> Self::Out;
}

fn timed<C: Case>(case: &mut C) -> Duration {
    let input = black_box(case.setup());
    let start = Instant::now();
    let out = black_box(case.run(input));
    let took = start.elapsed();
    drop(out);
    took
}

/// Nearest-rank percentile of sorted nanoseconds; `per_mille` 990 = p99.
fn percentile(sorted: &[u128], per_mille: usize) -> u128 {
    let rank = (sorted.len() * per_mille).div_ceil(1000);
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Times `case` as `name`. Prints one `tail` line unless a criterion filter skipped the case. Both numbers include one
/// clock read; the `control/clock` case shows how much that is.
pub fn measure<C: Case>(c: &mut Criterion, name: &str, mut case: C) {
    let mut selected = false;
    c.bench_function(name, |b| {
        selected = true;
        b.iter_custom(|iters| (0..iters).map(|_| timed(&mut case)).sum());
    });
    if !selected {
        return;
    }
    for _ in 0..TAIL_WARMUP {
        timed(&mut case);
    }
    let mut ns: Vec<u128> = (0..TAIL_CALLS).map(|_| timed(&mut case).as_nanos()).collect();
    ns.sort_unstable();
    println!(
        "tail {name} p50_ns={} p90_ns={} p99_ns={} p999_ns={} max_ns={}",
        percentile(&ns, 500),
        percentile(&ns, 900),
        percentile(&ns, 990),
        percentile(&ns, 999),
        ns[ns.len() - 1]
    );
}
