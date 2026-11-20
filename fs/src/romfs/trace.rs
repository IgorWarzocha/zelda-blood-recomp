//! Bounded backend evidence; neither guest memory nor resource-manager lifetime.

use std::fmt;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

const LIMIT: u64 = 65_536;
static SELECTOR: LazyLock<Option<String>> = LazyLock::new(|| {
    let selector = std::env::var("ZELDA_ROMFS_TRACE")
        .ok()
        .filter(|v| !v.is_empty() && v != "0");
    if let Some(selector) = &selector {
        eprintln!(
            "romfs.trace start scope=backend clock=CLOCK_MONOTONIC limit={LIMIT} selector={selector:?}"
        );
    }
    selector
});
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
pub(super) struct Event {
    pub(super) id: u64,
    start_ns: u64,
}

impl Event {
    pub(super) fn for_path(path: &str) -> Option<Self> {
        let selector = SELECTOR.as_ref()?;
        let selected = selector == "1"
            || selector
                .split(',')
                .any(|term| !term.is_empty() && path.contains(term));
        selected.then(Self::next).flatten()
    }

    pub(super) fn for_open(open_id: u64) -> Option<Self> {
        (open_id != 0).then(Self::next).flatten()
    }

    pub(super) fn for_unresolved_handle() -> Option<Self> {
        SELECTOR.as_ref().and_then(|_| Self::next())
    }

    fn next() -> Option<Self> {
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
