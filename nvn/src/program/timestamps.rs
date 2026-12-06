//! Each source occurrence keeps its original timestamp slot interpretation.
//! Physical grouping owns all query leases through the consuming submission.
use super::Source;
use crate::{
    Error,
    timestamp::{Batch, Engine, POOLED_SLOTS},
};
use ash::vk;
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct Batches(Arc<[(usize, Batch)]>);

impl Batches {
    pub fn new<'a>(
        sources: impl Iterator<Item = &'a Source>,
        clock: Option<&Arc<Engine>>,
    ) -> Result<Self, Error> {
        Self::from_counts(sources.map(|source| source.timestamp_count), clock)
    }

    pub fn from_counts(
        sources: impl Iterator<Item = u32>,
        clock: Option<&Arc<Engine>>,
    ) -> Result<Self, Error> {
        let mut batches = Vec::new();
        let mut sources = sources
            .enumerate()
            .filter(|(_, count)| *count != 0)
            .peekable();
        let mut group = Vec::new();
        while let Some(first) = sources.next() {
            let clock = clock.ok_or(Error::Invalid("NVN timestamp clock not installed"))?;
            let mut count = first.1;
            group.push(first);
            // A larger original source gets one exact unpooled lease.
            while let Some(next) =
                sources.next_if(|(_, len)| *len <= POOLED_SLOTS.saturating_sub(count))
            {
                count += next.1;
                group.push(next);
            }
            let owner = Batch::new(clock, count)?;
            let mut offset = 0;
            for (index, len) in group.drain(..) {
                batches.push((index, owner.view(offset, len)));
                offset += len;
            }
        }
        Ok(Self(batches.into()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn retained_bytes(&self) -> u64 {
        // Count the private raw query words without charging the whole page
        // to every disjoint tape lease. Driver-side query state is opaque.
        std::mem::size_of_val(self.0.as_ref()) as u64
            + self
                .0
                .iter()
                .map(|(_, batch)| u64::from(batch.slots().2) * 8)
                .sum::<u64>()
    }

    pub fn for_source(&self, index: usize) -> Option<&Batch> {
        self.0
            .binary_search_by_key(&index, |(source, _)| *source)
            .ok()
            .map(|at| &self.0[at].1)
    }

    pub fn begin(&self, cmd: vk::CommandBuffer) {
        if self
            .0
            .first()
            .is_some_and(|(_, b)| b.host_reset_supported())
        {
            return;
        }
        // Fallback for devices without Vulkan 1.2 hostQueryReset.
        let mut batches = self.0.iter().map(|(_, batch)| batch).peekable();
        while let Some(batch) = batches.next() {
            let (pool, first, mut count) = batch.slots();
            while let Some(next) = batches.peek() {
                let (next_pool, next_first, next_count) = next.slots();
                if (next_pool, next_first) != (pool, first + count) {
                    break;
                }
                count += next_count;
                batches.next();
            }
            batch.reset_run(cmd, count);
        }
    }

    /// Host-reset all timestamp slots owned by a physically retired retained tape.
    pub fn host_reset(&self) {
        if !self
            .0
            .first()
            .is_some_and(|(_, b)| b.host_reset_supported())
        {
            return;
        }
        let mut batches = self.0.iter().map(|(_, batch)| batch).peekable();
        while let Some(batch) = batches.next() {
            let (pool, first, mut count) = batch.slots();
            while let Some(next) = batches.peek() {
                let (next_pool, next_first, next_count) = next.slots();
                if (next_pool, next_first) != (pool, first + count) {
                    break;
                }
                count += next_count;
                batches.next();
            }
            batch.host_reset_run(count);
        }
    }
}
