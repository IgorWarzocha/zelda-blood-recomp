//! Bounded backend evidence; neither guest memory nor resource-manager lifetime.

use std::fmt;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

const LIMIT: u64 = 65_536;
static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    let enabled = std::env::var_os("ZELDA_ROMFS_TRACE").is_some_and(|v| v == "1");
    if enabled {
        eprintln!("romfs.trace start scope=backend clock=CLOCK_MONOTONIC limit={LIMIT}");
    }
    enabled
});
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
pub(super) struct Event {
    pub(super) id: u64,
    start_ns: u64,
}

impl Event {
    pub(super) fn begin() -> Option<Self> {
        if !*ENABLED {
            return None;
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        if id > LIMIT {
            if id == LIMIT + 1 {
                eprintln!("romfs.trace truncated limit={LIMIT}");
            }
            return None;
        }
        Some(Self {
            id,
            start_ns: now_ns(),
        })
    }

    pub(super) fn finish(self, detail: fmt::Arguments<'_>) {
        eprintln!(
            "romfs.trace seq={} start_ns={} end_ns={} {detail}",
            self.id,
            self.start_ns,
            now_ns(),
        );
    }
}

fn now_ns() -> u64 {
    platform::time::now_ns().unwrap_or(0)
}
