//! Original-order static runs survive scalar-bound rows in the same stage.
use super::*;
use crate::native::asynchronous::NativeRoot;
mod capture;
mod execute;
const ACCESS_MASK: u32 = n::ACCESS_READ | n::ACCESS_WRITE;

pub(in crate::native) struct PreparedMixedGlobals {
    source: [u8; 32],
    pointers: Box<[u64]>,
    failures: StorageFailures,
    mapping: u64,
    groups: Option<[u32; 3]>,
    steps: Box<[Step]>,
    runs: Box<[Run]>,
    dynamic: Box<[NativeRoot]>,
    static_rows: u64,
}

enum Step {
    Static(usize),
    Dynamic(usize),
}

struct Run {
    // READ and WRITE are the only unresolved access bits. Each incoming mask
    // selects the original row-order transition, including skipped narrowing.
    outcomes: [Outcome; 4],
    hints: hints::Updates,
}

struct Outcome {
    facts: Facts,
    mapped: Arc<Mapped>,
}

struct Mapped {
    bindings: Vec<bindings::Binding>,
    parts: u64,
    mapping: u64,
}

impl PreparedMixedGlobals {
    pub(in crate::native) fn retained_bytes(&self) -> usize {
        let mut owners = std::collections::HashSet::new();
        std::mem::size_of::<Self>()
            + std::mem::size_of_val(&*self.pointers)
            + std::mem::size_of_val(&*self.steps)
            + std::mem::size_of_val(&*self.runs)
            + std::mem::size_of_val(&*self.dynamic)
            + self
                .runs
                .iter()
                .map(|run| {
                    run.hints.retained_bytes()
                        + run
                            .outcomes
                            .iter()
                            .filter_map(|outcome| {
                                owners.insert(Arc::as_ptr(&outcome.mapped)).then(|| {
                                    std::mem::size_of::<Mapped>()
                                        + 2 * std::mem::size_of::<usize>()
                                        + outcome.mapped.bindings.capacity()
                                            * std::mem::size_of::<bindings::Binding>()
                                })
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
    }
}

fn record(static_rows: u64, dynamic_rows: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static PLANS: AtomicU64 = AtomicU64::new(0);
    static STATIC: AtomicU64 = AtomicU64::new(0);
    static DYNAMIC: AtomicU64 = AtomicU64::new(0);
    STATIC.fetch_add(static_rows, Relaxed);
    DYNAMIC.fetch_add(dynamic_rows, Relaxed);
    let plans = PLANS.fetch_add(1, Relaxed) + 1;
    if plans.is_power_of_two() {
        eprintln!(
            "nvn: mixed global preparation plans={plans} static_rows_reused={} dynamic_rows_rebuilt={}; original-order unresolved masks and hint conflicts, closing mapping proof and live admission retained",
            STATIC.load(Relaxed),
            DYNAMIC.load(Relaxed),
        );
    }
}
