//! Each source occurrence keeps its original timestamp slot interpretation.
//! Physical grouping owns all query leases through the consuming submission.
use super::Source;
use crate::{
    Error,
    timestamp::{Batch, Engine},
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
        let mut batches = Vec::new();
        for (index, source) in sources.enumerate() {
            if source.timestamp_count != 0 {
                let clock = clock.ok_or(Error::Invalid("NVN timestamp clock not installed"))?;
                batches.push((index, Batch::new(clock, source.timestamp_count)?));
            }
        }
        Ok(Self(batches.into()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn for_source(&self, index: usize) -> Option<&Batch> {
        self.0
            .binary_search_by_key(&index, |(source, _)| *source)
            .ok()
            .map(|at| &self.0[at].1)
    }

    pub fn begin(&self, cmd: vk::CommandBuffer) {
        for (_, batch) in self.0.iter() {
            batch.begin(cmd);
        }
    }
}
