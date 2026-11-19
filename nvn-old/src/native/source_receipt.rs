//! Mutation owners expire one shared verdict instead of readers polling journals.
use std::sync::{
    Arc,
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

#[derive(Default)]
pub(in crate::native) struct Subscribers(range_watch::Readers);

impl Subscribers {
    pub(in crate::native) fn subscribe(&mut self, start: u64, size: u64, receipt: &Receipt) {
        self.0.subscribe(start, size, &receipt.0);
    }
    pub(in crate::native) fn prune(&mut self) -> bool {
        self.0.prune()
    }
    pub(in crate::native) fn invalidate(&self, start: u64, size: u64) {
        self.0.invalidate(start, size);
    }
}

#[derive(Default)]
pub(in crate::native) struct Backings {
    physical: crate::native::fast_map::FastMap<u64, Subscribers>,
    cpu: Subscribers,
    registrations: usize,
    collect_at: usize,
}

impl Backings {
    pub(in crate::native) fn subscribe(
        &mut self,
        span: super::virtual_pool::Span,
        receipt: &Receipt,
    ) {
        self.registrations += 1;
        if self.registrations >= self.collect_at.max(1024) {
            // Cold maintenance bounds historical serial metadata. Mutation
            // queries only touch their original backing and CPU intervals.
            self.registrations = 0;
            self.physical.retain(|_, readers| readers.prune());
            self.collect_at = self
                .physical
                .values()
                .map(|readers| readers.0.live_after_prune())
                .sum();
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
