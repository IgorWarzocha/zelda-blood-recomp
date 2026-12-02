//! SDK admission lends the pinned backing; the graphics owner decides which
//! bytes are CPU-owned at the ordered alias cut.
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(in crate::graphics::guest_memory) struct DirectFlush {
    pool: Arc<Pool>,
    cpu: Range<u64>,
    physical: u64,
}

impl DirectFlush {
    pub(in crate::graphics::guest_memory) fn new(
        pool: &Arc<Pool>,
        start: u64,
        size: u64,
    ) -> Result<Self, BootFault> {
        let cpu = start..add(start, size)?;
        let physical = pool.cpu_slice(start, size)?.address();
        Ok(Self {
            pool: pool.clone(),
            cpu,
            physical,
        })
    }

    pub(super) fn apply(self, state: &State, aliases: &mut residency::Aliases) {
        // A delayed SDK flush cannot publish into a replacement pool.
        if !self.pool.is_live() {
            return;
        }
        let gaps = state.direct_flush_gaps(self.cpu.clone());
        if !gaps.is_empty() {
            aliases.apply_direct_cpu_seeds(gaps.into_iter().map(|gap| {
                self.physical + (gap.start - self.cpu.start)
                    ..self.physical + (gap.end - self.cpu.start)
            }));
        }
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory) struct PendingDirectFlushes(Arc<Inbox>);

#[derive(Default)]
struct Inbox {
    pending: AtomicBool,
    flushes: Mutex<Vec<DirectFlush>>,
}

impl PendingDirectFlushes {
    pub(in crate::graphics::guest_memory) fn push(&self, flush: DirectFlush) {
        let mut queue = self.0.flushes.lock().unwrap_or_else(|e| e.into_inner());
        queue.push(flush);
        self.0.pending.store(true, Ordering::Release);
    }

    pub(in crate::graphics::guest_memory) fn drain(
        &self,
        authority: &Authority,
        aliases: &mut residency::Aliases,
    ) {
        if !self.0.pending.load(Ordering::Acquire) {
            return;
        }
        let flushes = {
            let mut queue = self.0.flushes.lock().unwrap_or_else(|e| e.into_inner());
            self.0.pending.store(false, Ordering::Release);
            std::mem::take(&mut *queue)
        };
        // The existing owner hook cannot return an error. Stop on poisoned
        // authority rather than admitting a consumer with stale aliases.
        let state = authority
            .lock()
            .expect("NVN direct flush lost CPU authority");
        for flush in flushes {
            flush.apply(&state, aliases);
        }
    }
}
