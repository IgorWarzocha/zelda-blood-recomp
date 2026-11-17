//! Private GPU storage publishes canonical snapshots behind physical proof.
mod baseline;
mod batch;
mod canonical_input;
mod compacted_inputs;
mod completed;
mod content;
pub(in crate::native::replay) use content::{InputCopy, InputCopyReuse};
mod entry_inputs;
mod generations;
pub(in crate::native) use generations::{GpuGeneration, GpuGenerationFacts};
mod inheritance;
mod inputs;
mod packet_sources;
mod pages;
mod publication;
mod queued;
mod reclaim;
mod resident;
mod seed_batch;
mod seed_store;
mod transfer;
mod writer_batch;
mod writer_index;
mod writers;
use super::{Error, Runtime};
use crate::native::replay::comparison::Comparison;
use crate::native::{
    ReplayEpoch,
    virtual_pool::{BackingLease, Span},
};
use baseline::Bytes;
pub(in crate::native::replay) use queued::InputScope;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Writer {
    range: Range<usize>,
    recorded: vk::Recorded,
    epoch: ReplayEpoch,
    sealed: bool,
    submitted: bool,
    publication: Option<u64>,
}

struct Publication {
    range: Range<usize>,
    epoch: Option<ReplayEpoch>,
    recorded: vk::Recorded,
    submitted: bool,
    seeded_inputs: Vec<Seed>,
    output_versions: Vec<(Range<usize>, u64)>,
    output_copies: crate::native::range_versions::Versions,
    resident_overwrites: Vec<Range<usize>>,
}

#[derive(Clone)]
struct Seed {
    range: Range<usize>,
    bytes: Comparison,
    offset: usize,
    input_generation: u64,
    copy_version: u64,
    write_generation: u64,
    authority: SeedAuthority,
}

#[derive(Clone)]
enum SeedAuthority {
    QueuedCopy,
    ImageProducer(Arc<ProducerAuthority>),
}

struct ProducerAuthority {
    serial: u64,
    generation: u64,
    gpu_baseline: Comparison,
}

struct State {
    pages: BTreeMap<usize, Baseline>,
    // Exact geometric summaries of the page records, changed under this lock.
    // They grant no CPU visibility or GPU ownership and retain no proof values.
    page_index: pages::Index,
    // Recreated pages must not masquerade as a retained copy's original G.
    comparison_reclaims: u64,
    touched: Vec<Range<usize>>,
    entry_inputs: entry_inputs::Inputs,
    seeded_inputs: seed_store::Seeds,
    compacted_inputs: compacted_inputs::Cache,
    gpu_inputs: Vec<Range<usize>>,
    queued_inputs: queued::Protection,
    prepared_uploads: Vec<(vk::Recorded, u64, u64)>,
    input_generation: u64,
    write_generation: u64,
    // Latest actual write clock per byte, independent of writer retirement.
    // Seeds retain their original threshold; no version snapshots are needed.
    write_versions: crate::native::range_versions::Versions,
    writers: Vec<Writer>,
    writer_index: writer_index::Index,
    copies: content::Copies,
    packet_sources: packet_sources::Sources,
    publications: BTreeMap<u64, Publication>,
    completed: completed::Cache,
    resident: resident::Lineage,
    generations: Vec<std::sync::Weak<GpuGeneration>>,
    next_publication: u64,
    faulted: bool,
}

struct Baseline {
    canonical: Bytes,
    // This page owns both the complete C value and its original read witness.
    canonical_input: Option<canonical_input::Witness>,
    gpu: Bytes,
    proof: Option<::memory::CpuWriteStamp>,
    // Frozen across queued writers. A later input scan must not acknowledge
    // CPU same-value/ABA stores made while this page is GPU-owned.
    ownership_proof: Option<::memory::CpuWriteStamp>,
}

pub(in crate::native::replay) struct Shadow {
    pub span: Span,
    backing: BackingLease,
    state: Mutex<State>,
    faulted: Arc<std::sync::atomic::AtomicBool>,
    source_changes: Arc<std::sync::atomic::AtomicU64>,
}

pub(super) fn overlaps(a: &Span, b: &Span) -> bool {
    (a.serial == b.serial
        && a.offset < b.offset.saturating_add(b.size)
        && b.offset < a.offset.saturating_add(a.size))
        || a.cpu_address.zip(b.cpu_address).is_some_and(|(a0, b0)| {
            a0 < b0.saturating_add(b.size) && b0 < a0.saturating_add(a.size)
        })
}

pub(super) fn union(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut n = 0;
    for i in 0..ranges.len() {
        if n != 0 && ranges[i].start <= ranges[n - 1].end {
            ranges[n - 1].end = ranges[n - 1].end.max(ranges[i].end);
        } else {
            ranges.swap(n, i);
            n += 1;
        }
    }
    ranges.truncate(n);
}

impl Shadow {
    pub(super) fn ensure_healthy(&self) -> Result<(), Error> {
        if self.faulted.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(())
    }

    pub(in crate::native::replay) fn native_guarded(&self) -> Result<bool, Error> {
        match &self.backing {
            BackingLease::Guest { memory, .. } => Ok(memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_guard()
                .is_some_and(|g| g.is_active())),
            _ => Ok(false),
        }
    }

    pub(super) fn new(
        runtime: &Runtime,
        span: Span,
        faulted: Arc<std::sync::atomic::AtomicBool>,
        source_changes: Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<Arc<Self>, Error> {
        let span = runtime
            .pool_catalog()?
            .storage_span(span.serial, 0, span.storage_size)?;
        let backing = runtime.lease_pool_storage(span)?;
        usize::try_from(span.size).map_err(|_| Error::Argument)?;
        let shadow = Arc::new(Self {
            span,
            backing,
            faulted,
            source_changes,
            state: Mutex::new(State {
                pages: BTreeMap::new(),
                page_index: Default::default(),
                comparison_reclaims: 0,
                touched: Vec::new(),
                entry_inputs: Default::default(),
                seeded_inputs: Default::default(),
                compacted_inputs: Default::default(),
                gpu_inputs: Vec::new(),
                queued_inputs: Default::default(),
                prepared_uploads: Vec::new(),
                input_generation: 0,
                write_generation: 0,
                write_versions: Default::default(),
                writers: Vec::new(),
                writer_index: Default::default(),
                copies: Default::default(),
                packet_sources: Default::default(),
                publications: BTreeMap::new(),
                completed: completed::Cache::default(),
                resident: Default::default(),
                generations: Vec::new(),
                next_publication: 0,
                faulted: false,
            }),
        });
        runtime.register_buffer_owner(super::BufferOwner::new(&shadow))?;
        Ok(shadow)
    }

    fn range(&self, offset: u64, size: u64) -> Result<Range<usize>, Error> {
        let end = offset
            .checked_add(size)
            .filter(|end| *end <= self.span.size)
            .ok_or(Error::Argument)?;
        Ok(usize::try_from(offset).map_err(|_| Error::Argument)?
            ..usize::try_from(end).map_err(|_| Error::Argument)?)
    }

    pub(super) fn record_writer(
        &self,
        offset: u64,
        size: u64,
        recorded: vk::Recorded,
        epoch: ReplayEpoch,
    ) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.write_generation = state
            .write_generation
            .checked_add(1)
            .ok_or(Error::Argument)?;
        let generation = state.write_generation;
        state.write_versions.write(offset, size, generation)?;
        Self::invalidate_resident(&mut state, std::slice::from_ref(&range));
        state.writers.push(Writer {
            range,
            recorded,
            epoch,
            sealed: false,
            submitted: false,
            publication: None,
        });
        // Existing writer ordinals and ranges remain an indexable prefix.
        self.note_source_change()?;
        Ok(())
    }

    pub(in crate::native::replay) fn pending_epoch(
        &self,
        spans: &[Span],
    ) -> Result<Option<ReplayEpoch>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(self
            .matching_writers(&mut state, spans)
            .into_iter()
            .map(|index| state.writers[index].epoch)
            .max_by_key(|epoch| epoch.0))
    }

    /// A capture can postdate recording yet still contain stale canonical GPU
    /// output. Exclude only the actual owned bytes, including frozen releases.
    pub(in crate::native::replay) fn owned_capture_ranges(
        &self,
        spans: &[Span],
    ) -> Result<Vec<std::ops::Range<u64>>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut base = 0u64;
        let mut ranges = Vec::new();
        let matches = self.matching_writers(&mut state, spans);
        for span in spans {
            for &index in &matches {
                let writer = &state.writers[index];
                let (source, target) = if span.serial == self.span.serial {
                    (writer.range.start as u64, span.offset)
                } else if let Some((source, target)) = self.span.cpu_address.zip(span.cpu_address) {
                    (source + writer.range.start as u64, target)
                } else {
                    continue;
                };
                let lo = source.max(target);
                let hi = (source + writer.range.len() as u64).min(target + span.size);
                if lo < hi {
                    ranges.push(base + lo - target..base + hi - target);
                }
            }
            base += span.size;
        }
        Ok(ranges)
    }

    pub(super) fn has_writers(&self) -> Result<bool, Error> {
        Ok(!self
            .state
            .lock()
            .map_err(|_| Error::Argument)?
            .writers
            .is_empty())
    }

    pub(super) fn input_overlaps(&self, spans: &[Span]) -> Result<bool, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(state.touched.iter().any(|range| {
            let mut input = self.span;
            input.offset = range.start as u64;
            input.size = range.len() as u64;
            input.cpu_address = input.cpu_address.map(|base| base + input.offset);
            spans.iter().any(|span| overlaps(span, &input))
        }))
    }

    fn page_start(&self, offset: usize) -> usize {
        offset.saturating_sub(
            (self.span.cpu_address.unwrap_or(0) as usize + offset) % ::memory::PAGE_SIZE as usize,
        )
    }
}
