//! Physical grouping of already linked fragments within one issue cut.
use super::{Compiled, Product, Source, stream::Stream};
use crate::{
    Device, Error, PhysicalSlice, Program, Readback, Submission, commands::Op, context::Context,
};
use std::{borrow::Cow, sync::Arc};

const MAX_FRAGMENTS: usize = 32;
const MAX_OPS: usize = 128;

pub(super) struct Fragment {
    pub source: Arc<Source>,
    pub bridges: Vec<(usize, Vec<Op>)>,
    pub launches: Vec<Op>,
}

impl Fragment {
    pub fn stream<'a>(&'a self, ctx: &'a Context) -> Stream<'a> {
        Stream {
            ctx,
            source: &self.source,
            bridges: &self.bridges,
            launches: &self.launches,
        }
    }

    fn op_count(&self) -> usize {
        self.source.ops.len() + self.bridges.iter().map(|(_, ops)| ops.len()).sum::<usize>()
    }

    fn can_group(&self) -> bool {
        self.source.timestamp_count == 0
            && !self.source.has_scene
            && self.source.window_extent.is_none()
    }
}

pub(super) enum Linked {
    Cached(Program),
    New(Fragment, Option<Vec<usize>>),
}

/// Build in logical order, preserving any existing physical encodings.
/// A pending run has no Vulkan allocation yet.
pub struct OrderedBatch<'a> {
    original: &'a [Program],
    selected: Vec<Program>,
    next: usize,
    pending: Vec<Fragment>,
    first: usize,
    first_key: Option<Vec<usize>>,
    pending_ops: usize,
    linked: usize,
    reused: usize,
    recorded: usize,
    fused: usize,
}

impl<'a> OrderedBatch<'a> {
    pub fn new(original: &'a [Program]) -> Self {
        Self {
            original,
            selected: Vec::new(),
            next: 0,
            pending: Vec::new(),
            first: 0,
            first_key: None,
            pending_ops: 0,
            linked: 0,
            reused: 0,
            recorded: 0,
            fused: 0,
        }
    }

    pub fn link(
        &mut self,
        device: &Device,
        index: usize,
        transfers: &[super::AliasTransfer<'_>],
        launches: &[super::LaunchMaterials],
    ) -> Result<bool, Error> {
        let original = self
            .original
            .get(index)
            .filter(|_| index >= self.next)
            .ok_or(Error::Invalid("ordered batch index"))?;
        if self.next != index {
            self.flush(device)?;
            self.selected
                .extend_from_slice(&self.original[self.next..index]);
        }
        self.next = index + 1;
        self.linked += 1;
        match device.link_ordered(original, transfers, launches)? {
            Linked::Cached(program) => {
                self.flush(device)?;
                self.selected.push(program);
                self.reused += 1;
                Ok(true)
            }
            Linked::New(fragment, key) => {
                let count = fragment.op_count();
                let standalone = !fragment.can_group() || count > MAX_OPS;
                if standalone
                    || self.pending.len() == MAX_FRAGMENTS
                    || self.pending_ops + count > MAX_OPS
                {
                    self.flush(device)?;
                }
                if self.pending.is_empty() {
                    self.first = index;
                    self.first_key = key;
                }
                self.pending_ops += count;
                self.pending.push(fragment);
                if standalone {
                    self.flush(device)?;
                }
                Ok(false)
            }
        }
    }

    fn flush(&mut self, device: &Device) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let first = self.pending.remove(0);
        let tail = if self.pending.is_empty() {
            Box::default()
        } else {
            self.fused += self.pending.len() + 1;
            self.pending.drain(..).collect()
        };
        let fused = !tail.is_empty();
        let program = Compiled::build_streams(
            device.context(),
            first.source,
            first.bridges,
            first.launches,
            tail,
            device.maps.revision,
            device.timestamps.as_ref().map(|clock| &clock.engine),
        )?;
        if let Some(key) = self.first_key.take()
            && !fused
            && let Product::Material(cache) = &self.original[self.first].0.product
        {
            cache.insert(key, &program)?;
        }
        self.recorded += 1;
        self.pending_ops = 0;
        self.selected.push(program);
        Ok(())
    }

    pub fn finish(mut self, device: &Device) -> Result<LinkedBatch<'a>, Error> {
        let programs = if self.next == 0 {
            Cow::Borrowed(self.original)
        } else {
            self.flush(device)?;
            self.selected.extend_from_slice(&self.original[self.next..]);
            platform::frame_trace::event(
                "nvn_ordered_batch",
                format_args!(
                    "logical={} physical={} linked={} reused={} recorded={} fused_members={}",
                    self.original.len(),
                    self.selected.len(),
                    self.linked,
                    self.reused,
                    self.recorded,
                    self.fused,
                ),
            );
            Cow::Owned(self.selected)
        };
        Ok(LinkedBatch(programs))
    }
}

/// The linked product cannot escape as a guest-addressable logical program.
pub struct LinkedBatch<'a>(Cow<'a, [Program]>);

impl LinkedBatch<'_> {
    pub fn submit(&self, device: &mut Device) -> Result<Submission, Error> {
        device.submit(&self.0)
    }

    pub fn submit_observed(
        &mut self,
        device: &mut Device,
        seed: Option<Program>,
        sources: &[&[PhysicalSlice]],
        host_writes: &[PhysicalSlice],
    ) -> Result<(Submission, Vec<Readback>), Error> {
        if let Some(seed) = seed {
            self.0.to_mut().insert(0, seed);
        }
        device.submit_observed(&self.0, sources, host_writes)
    }
}
