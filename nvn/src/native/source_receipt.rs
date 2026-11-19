//! Mutation owners expire one shared verdict instead of readers polling journals.
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub(in crate::native) struct Receipt(pub(in crate::native) Arc<AtomicBool>);

impl Default for Receipt {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

impl Receipt {
    pub(in crate::native) fn current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub(in crate::native) fn invalidate(&self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub(in crate::native) struct Owner(pub(in crate::native) Receipt);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.invalidate();
    }
}

struct Entry {
    start: u64,
    end: u64,
    prefix_end: u64,
    valid: Weak<AtomicBool>,
}

#[derive(Default)]
pub(in crate::native) struct Subscribers(Vec<Entry>);

impl Subscribers {
    pub(in crate::native) fn prune(&mut self) -> bool {
        self.0.retain(|entry| {
            entry
                .valid
                .upgrade()
                .is_some_and(|v| v.load(Ordering::Acquire))
        });
        let mut end = 0;
        for entry in &mut self.0 {
            end = end.max(entry.end);
            entry.prefix_end = end;
        }
        !self.0.is_empty()
    }
    pub(in crate::native) fn subscribe(&mut self, start: u64, size: u64, receipt: &Receipt) {
        if size == 0 {
            return;
        }
        self.0.retain(|entry| {
            entry
                .valid
                .upgrade()
                .is_some_and(|v| v.load(Ordering::Acquire))
        });
        let at = self.0.partition_point(|entry| entry.start < start);
        self.0.insert(
            at,
            Entry {
                start,
                end: start.saturating_add(size),
                prefix_end: 0,
                valid: Arc::downgrade(&receipt.0),
            },
        );
        let mut end = 0;
        for entry in &mut self.0 {
            end = end.max(entry.end);
            entry.prefix_end = end;
        }
    }

    pub(in crate::native) fn invalidate(&self, start: u64, size: u64) {
        if size == 0 {
            return;
        }
        let end = start.saturating_add(size);
        let at = self.0.partition_point(|entry| entry.start < end);
        for entry in self.0[..at]
            .iter()
            .rev()
            .take_while(|entry| entry.prefix_end > start)
        {
            if entry.end > start
                && let Some(valid) = entry.valid.upgrade()
            {
                valid.store(false, Ordering::Release);
            }
        }
    }

    pub(in crate::native) fn clear(&mut self) {
        for entry in self.0.drain(..) {
            if let Some(valid) = entry.valid.upgrade() {
                valid.store(false, Ordering::Release);
            }
        }
    }
}

impl Drop for Subscribers {
    fn drop(&mut self) {
        self.clear();
    }
}

#[derive(Default)]
pub(in crate::native) struct Backings {
    physical: crate::native::fast_map::FastMap<u64, Subscribers>,
    cpu: Subscribers,
    registrations: u16,
}

impl Backings {
    pub(in crate::native) fn subscribe(
        &mut self,
        span: super::virtual_pool::Span,
        receipt: &Receipt,
    ) {
        self.registrations += 1;
        if self.registrations == 256 {
            // Cold maintenance bounds historical serial metadata. Mutation
            // queries only touch their original backing and CPU intervals.
            self.registrations = 0;
            self.physical.retain(|_, readers| readers.prune());
        }
        self.physical
            .entry(span.serial)
            .or_default()
            .subscribe(span.offset, span.size, receipt);
        if let Some(address) = span.cpu_address {
            self.cpu.subscribe(address, span.size, receipt);
        }
    }
    pub(in crate::native) fn invalidate(&self, span: super::virtual_pool::Span) {
        if let Some(readers) = self.physical.get(&span.serial) {
            readers.invalidate(span.offset, span.size);
        }
        if let Some(address) = span.cpu_address {
            self.cpu.invalidate(address, span.size);
        }
    }
    pub(in crate::native) fn invalidate_cpu(&self, start: u64, size: u64) {
        self.cpu.invalidate(start, size);
    }
}
