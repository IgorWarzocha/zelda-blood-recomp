//! Bound retained plan ownership independently of active invocation leases.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

static HOST: AtomicU64 = AtomicU64::new(0);
static HEAP: AtomicU64 = AtomicU64::new(0);
static ENTRIES: AtomicU64 = AtomicU64::new(0);
const HOST_LIMIT: u64 = 64 * 1024 * 1024;
const HEAP_LIMIT: u64 = 256 * 1024 * 1024;
const ENTRY_LIMIT: u64 = 32768;
const VARIANTS: usize = 4;

pub(super) struct Entry<T> {
    pub value: Arc<T>,
    pub charge: Charge,
    _links: Vec<super::lifetime::Lease>,
}

pub(super) struct Charge {
    host: u64,
    heap: u64,
}

fn take(counter: &AtomicU64, amount: u64, limit: u64) -> bool {
    counter
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(amount).filter(|&n| n <= limit)
        })
        .is_ok()
}

impl Charge {
    fn new(host: usize, heap: u64) -> Option<Self> {
        if !take(&ENTRIES, 1, ENTRY_LIMIT) {
            return None;
        }
        if !take(&HOST, host as u64, HOST_LIMIT) {
            ENTRIES.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        if !take(&HEAP, heap, HEAP_LIMIT) {
            HOST.fetch_sub(host as u64, Ordering::Relaxed);
            ENTRIES.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Self {
            host: host as u64,
            heap,
        })
    }

    fn add_metadata(&mut self, bytes: usize) -> bool {
        if !take(&HOST, bytes as u64, HOST_LIMIT) {
            return false;
        }
        self.host += bytes as u64;
        true
    }

    pub fn bytes(&self) -> (usize, u64) {
        (self.host as usize, self.heap)
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        HOST.fetch_sub(self.host, Ordering::Relaxed);
        HEAP.fetch_sub(self.heap, Ordering::Relaxed);
        ENTRIES.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) fn retain<T>(
    entries: &mut VecDeque<Entry<T>>,
    value: Arc<T>,
    host: usize,
    heap: u64,
    watch: impl FnOnce() -> Option<Vec<super::lifetime::Lease>>,
) {
    if entries.len() == VARIANTS {
        entries.pop_front();
        stats::evicted();
    }
    // Reserve the product before walking resource owners. A refused cache
    // admission must not construct and immediately destroy revocation links.
    let Some(mut charge) = Charge::new(host, heap) else {
        stats::unretained();
        return;
    };
    let Some(links) = watch() else {
        stats::unretained();
        return;
    };
    if !charge.add_metadata(links.capacity() * std::mem::size_of::<super::lifetime::Lease>()) {
        stats::unretained();
        return;
    }
    entries.push_back(Entry {
        value,
        charge,
        _links: links,
    });
}

pub(super) fn totals() -> (u64, u64, u64) {
    (
        ENTRIES.load(Ordering::Relaxed),
        HOST.load(Ordering::Relaxed),
        HEAP.load(Ordering::Relaxed),
    )
}
