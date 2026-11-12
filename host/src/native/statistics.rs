use compiled_guest::CpuCounters;
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};

static COUNTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
static NEXT: AtomicU64 = AtomicU64::new(0);

pub(super) fn record(c: CpuCounters) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("ZELDA_CPU_STATS").is_ok_and(|v| v == "1")) {
        return;
    }
    let values = [
        c.requested,
        c.actual,
        c.lookup_hits,
        c.lookup_misses,
        c.ticks,
        c.tick_hz,
        c.pacga,
        c.host_calls,
        c.svc,
        c.spin,
    ];
    for (count, value) in COUNTS.iter().zip(values) {
        count.fetch_add(value, Relaxed);
    }
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let now = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64;
    let next = NEXT.load(Relaxed);
    if now < next
        || NEXT
            .compare_exchange(next, now + 2000, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let c = COUNTS.each_ref().map(|count| count.swap(0, Relaxed));
    eprintln!(
        "cpu-boundaries: checkpoint_requested={} actual={} lookup_hit={} miss={} ticks={} hz={} pacga={} host={} svc={} spin={} (deltas; not CPU busy time)",
        c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], c[9]
    );
}
