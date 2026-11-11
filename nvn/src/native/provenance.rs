//! Bounded immutable diagnostic facts; never guest-operation admission proofs.
// Fields are intentionally consumed only by fault-time Debug formatting.
#![allow(dead_code)]
use super::{ReplayEpoch, virtual_pool::Span};
use std::{
    collections::VecDeque,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct Command {
    pub queue: u64,
    pub submission: u64,
    pub cursor: usize,
    pub operation: &'static str,
    pub parameters: Option<(&'static str, [u64; 4])>,
}

#[derive(Debug)]
pub(in crate::native) struct Producer {
    pub command: Option<Command>,
    pub compute_key: Option<shader::CacheKey>,
    pub native_sources: Vec<(shader::native::Stage, [u8; 32])>,
    pub bound_programs: [Option<u64>; 8],
    pub epoch: Option<ReplayEpoch>,
    pub recorded: Option<vk::Recorded>,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct Invalidation {
    pub kind: &'static str,
    pub epoch: u64,
    pub ticket: Option<u64>,
    pub serial: u64,
    pub offset: u64,
    pub size: u64,
    pub producer: Option<Arc<Producer>>,
    pub producer_metadata_retired: bool,
}

pub(in crate::native) struct Mutation {
    pub epoch: u64,
    pub ticket: u64,
    pub serial: u64,
    pub offset: u64,
    pub size: u64,
    pub kind: &'static str,
    pub producer: Option<Weak<Producer>>,
}

impl Mutation {
    pub fn facts(&self) -> Invalidation {
        let producer = self.producer.as_ref().and_then(Weak::upgrade);
        Invalidation {
            kind: self.kind,
            epoch: self.epoch,
            ticket: (self.ticket != u64::MAX).then_some(self.ticket),
            serial: self.serial,
            offset: self.offset,
            size: self.size,
            producer_metadata_retired: self.producer.is_some() && producer.is_none(),
            producer,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::native) struct Inputs {
    pub packet_ticket_epoch_cpu_epoch: Option<(u64, u64, u64)>,
    pub captures: Vec<Capture>,
    pub omitted_captures: usize,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct Capture {
    pub serial: u64,
    pub offset: u64,
    pub canonical_version_observed: u64,
    pub source_identity: usize,
    pub requested_bytes: u64,
    pub valid_bytes: u64,
    pub cpu_delta_claim_bytes: u64,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct Writer {
    pub kind: &'static str,
    pub span: Span,
    pub image_views: Vec<crate::record::AttachedTexture>,
    pub omitted_image_views: usize,
    pub producer: Arc<Producer>,
    pub inputs_before_write: Inputs,
}

#[derive(Default)]
pub(in crate::native) struct Writers {
    pub records: VecDeque<Writer>,
    pub omitted: u64,
}

#[derive(Clone, Debug, Default)]
pub(in crate::native) struct RangeFacts {
    pub queued_inputs: Inputs,
    pub invalidations: Vec<(u64, u64, Option<Invalidation>, Option<Invalidation>)>,
    pub writers: Vec<Writer>,
    pub omitted_writers: u64,
}
