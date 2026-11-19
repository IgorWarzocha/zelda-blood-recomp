//! Physical gates shared only by one uninterrupted source preflight traversal.
use super::*;
use crate::native::DeviceSession;
use std::{collections::HashMap, sync::Arc};

type Physical = (u64, u64, u64, u64, Option<u64>);

#[derive(Default)]
pub(super) struct PhysicalSource {
    pub(super) canonical: Option<bool>,
    pub(super) gpu: Option<Arc<gpu::Boundary>>,
}

#[derive(Default)]
pub(in crate::native::replay::textures) struct Cohort {
    period: Option<(u64, u64)>,
    sources: HashMap<Physical, PhysicalSource>,
}

impl Cohort {
    pub(in crate::native::replay::textures) fn work(&self) -> (usize, usize) {
        (
            self.sources.len(),
            self.sources
                .values()
                .filter(|source| source.gpu.is_some())
                .count(),
        )
    }

    pub(super) fn source(
        &mut self,
        runtime: &DeviceSession,
        revision: u64,
        backing: Span,
    ) -> &mut PhysicalSource {
        let period = (runtime.source_publication_epoch(), revision);
        if self.period != Some(period) {
            self.sources.clear();
            self.period = Some(period);
        }
        self.sources
            .entry((
                backing.serial,
                backing.offset,
                backing.size,
                backing.storage_size,
                backing.cpu_address,
            ))
            .or_default()
    }
}
