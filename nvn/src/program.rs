mod accesses;
mod cpu_projection;
pub use accesses::PhysicalAccesses;
pub use cpu_projection::{CpuAccess, CpuInputs, CpuRange};
mod buffers;
mod compare_batch;
pub(crate) use buffers::visit as visit_scene_buffer_uses;
mod build;
mod dependencies;
mod encode;
mod encodings;
mod fusion;
mod images;
pub(crate) mod launch_provenance;
mod observation;
mod ordered;
mod outputs;
mod predicate;
mod preparation;
pub(crate) mod probe;
mod raw;
mod rendering;
pub(crate) mod shader_data;
mod source;
pub(crate) mod storage;
mod stream;
pub(crate) mod tapes;
mod timestamps;
pub(crate) mod vertex_issue;
pub(crate) mod window_trace;
pub(crate) mod world_trace;
use crate::surface::Surface;
use crate::{
    Error,
    commands::{Op, Recording},
    context::Context,
    map::Maps,
};
use ash::vk;
pub use fusion::{BatchRecording, LinkedBatch, OrderedBatch};
pub(crate) use observation::{
    Effects as ObservationEffects, PointSupport, observation_supported, visit_buffers,
};
pub use ordered::{AccessPoint, AliasTransfer, LaunchMaterials, PhysicalAccess};
pub(crate) use ordered::{Positioned, note};
pub use predicate::{PredicateMetadata, PredicatePreparation, PredicateSource};
pub use preparation::{PreparedMetadata, RecordingPool};
pub use raw::RawProducer;
use source::Source;
use std::{
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use stream::Stream;

#[derive(Clone)]
pub struct Program(pub(crate) Arc<Compiled>);
/// Heavy current-source owners can be reclaimed later, but cannot be submitted again.
pub(crate) struct RetiredProgram {
    _program: Program,
}

impl Program {
    pub(crate) fn scene_lineage_operations(&self, mut visit: impl FnMut(u64, usize, &Op, bool)) {
        for stream in self.0.streams() {
            for (at, entry) in stream.positioned().enumerate() {
                visit(stream.source.identity, at, entry.op, entry.gate.is_some());
            }
        }
    }

    /// Called only after the accepted physical receipt has completed. Shared
    /// logical Programs keep their executable; an exclusive owner cannot escape
    /// the opaque retired wrapper and may return its private tape immediately.
    pub(crate) fn retire_physical(mut self, returns: &mut tapes::Returns) -> RetiredProgram {
        if let Some(compiled) = Arc::get_mut(&mut self.0)
            && let Product::Ready(encoding) = &mut compiled.product
        {
            for tape in &mut encoding._tapes {
                returns.collect(tape);
            }
        }
        RetiredProgram { _program: self }
    }

    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.0.streams().flat_map(|stream| {
            stream
                .source
                .mappings
                .iter()
                .cloned()
                .map(crate::MapWitness)
                .chain(
                    stream
                        .predicate_reads()
                        .flat_map(crate::PhysicalSlice::mapping_witnesses),
                )
        })
    }

    pub(crate) fn timestamp_destinations(&self) -> impl Iterator<Item = &crate::allocation::Span> {
        self.0.streams().flat_map(|stream| {
            let source = stream.source;
            source
                .metadata()
                .publication
                .timestamps
                .iter()
                .map(move |&at| {
                    let Op::Timestamp(report) = &source.ops[at] else {
                        unreachable!("sealed timestamp destination")
                    };
                    &report.dst
                })
        })
    }

    pub fn writes_raw(&self, start: u64, end: u64) -> bool {
        self.0
            .source
            .metadata()
            .publication
            .raw_writers
            .overlaps(start, end)
    }

    /// The sealed source's exact, coalesced may-write footprint.
    pub fn raw_write_ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.source.metadata().publication.raw_writers.ranges()
    }

    pub(crate) fn imported_readonly_storage(
        &self,
    ) -> impl Iterator<Item = &crate::PhysicalSlice> + '_ {
        self.0
            .ops()
            .filter_map(|op| match op {
                Op::Launch(launch) => Some(launch.imported_readonly_storage()),
                _ => None,
            })
            .flatten()
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.0.streams().any(|stream| {
            stream.source.refers_to(query)
                || stream
                    .predicate_reads()
                    .any(|slice| slice.referred_by(query))
        })
    }

    /// Explain an already rejected lifetime query from current source owners.
    pub fn resource_match(
        &self,
        query: &impl crate::ResourceQuery,
    ) -> Option<crate::ResourceMatch> {
        self.0.streams().enumerate().find_map(|(source, stream)| {
            let matched = stream.source.resource_match(query).or_else(|| {
                stream
                    .predicate_reads()
                    .any(|slice| slice.referred_by(query))
                    .then(|| {
                        crate::ResourceMatch::at(
                            "predicate_operand",
                            None,
                            None,
                            &stream.source.ops,
                        )
                    })
            });
            matched.map(|mut matched| {
                matched.source = source;
                matched
            })
        })
    }

    pub fn texture_writes(&self) -> &[crate::TextureAccess] {
        &self.0.source.metadata().publication.writes
    }
    pub fn texture_surfaces(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.metadata().publication;
        publication
            .local
            .iter()
            .chain(publication.materials.iter().flat_map(|m| m.iter()))
    }
    /// Candidate inventory for pre-cut guarded input imports. Residency
    /// dependencies for ordered slots come from the linked material, not here.
    pub fn texture_import_candidates(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.metadata().publication;
        publication
            .local
            .iter()
            .chain(publication.import_materials.iter().flat_map(|m| m.iter()))
    }
    pub fn access_points(&self) -> &[AccessPoint] {
        &self.0.source.metadata().points
    }
    /// Retaining the weak owner prevents identity reuse without retaining the GPU resources.
    pub fn lifetime_key(&self) -> (u64, std::sync::Weak<dyn Send + Sync>) {
        let owner = self.0.gate_original.as_ref().unwrap_or(self);
        (
            Arc::as_ptr(&owner.0) as usize as u64,
            Arc::downgrade(&owner.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }
    pub fn buffer_writer_count(&self) -> usize {
        self.0.source.metadata().buffer_writers
    }

    pub fn input_read_provenance(&self) -> (u64, &[crate::InputRead], bool) {
        let source = &self.0.source;
        let input = &source.metadata().input_reads;
        (source.identity, &input.rows, input.truncated)
    }

    /// Original sealed mapping owner at this sampled caller VA, not a relookup.
    pub fn input_mapping_identity(&self, caller: u64) -> Option<usize> {
        let rows = &self.0.source.mappings;
        let first = rows
            .partition_point(|row| row.start <= caller)
            .checked_sub(1)?;
        let row = &rows[first];
        row.contains(caller).then(|| Arc::as_ptr(row) as usize)
    }
    pub fn native_commands(&self) -> usize {
        self.0.source.ops.len()
    }

    pub fn needs_linking(&self) -> bool {
        matches!(self.0.product, Product::Linking(_))
    }

    pub fn has_ordered_launches(&self) -> bool {
        !self.0.source.metadata().late_launches.is_empty()
    }

    pub fn bound_launch_count(&self) -> usize {
        if self.0.owns_predicate_selection() {
            self.0._launches.len()
        } else {
            0
        }
    }

    pub fn predicate_read_ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0
            .gate
            .reads()
            .map(|slice| slice.address()..slice.address() + slice.size())
    }

    pub(crate) fn submission_diagnostics(&self, out: &mut Vec<crate::predicate::diagnostic::Item>) {
        use crate::{predicate::diagnostic::Item, readback::Release};
        for op in self.0.ops() {
            if let Op::Compare(comparison) = op
                && let Some(snapshot) = &comparison.diagnostic
            {
                out.push(Item::Predicate(snapshot.clone()));
            }
            if let Op::HostRead(Release::Arguments(snapshot)) = op {
                out.push(Item::Arguments(snapshot.clone()));
            }
            if let Op::HostRead(Release::Dispatch(snapshot)) = op {
                out.push(Item::Dispatch(snapshot.clone()));
            }
        }
    }

    /// Opted-in original shader identities retained by these sealed launches.
    /// An empty result is unavailable attribution, not an empty guest program.
    pub fn diagnostic_sources(&self) -> Vec<[u8; 32]> {
        let mut keys = Vec::new();
        for op in &self.0.source.ops {
            if let Op::Launch(launch) = op {
                for key in launch.diagnostic_sources() {
                    if !keys.contains(key) {
                        keys.push(*key);
                    }
                }
            }
        }
        keys
    }

    pub fn diagnostic_sources_at(&self, operation: usize) -> &[[u8; 32]] {
        match self.0.source.ops.get(operation) {
            Some(Op::Launch(launch)) => launch.diagnostic_sources(),
            _ => &[],
        }
    }

    pub fn predicates_image_writes(&self) -> bool {
        self.0.gate.is_some()
    }
    pub fn op_is_predicated(&self, op_index: usize) -> bool {
        self.0.gate.is_predicated(op_index)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RecordingMode {
    Immediate,
    Ordered,
}

/// A pre-bound gate and its physical recordings keep the same native ops.
enum LaunchOps {
    Ordered(Vec<Op>),
    Gate(Arc<[Op]>),
}

impl Default for LaunchOps {
    fn default() -> Self {
        Self::Ordered(Vec::new())
    }
}

impl LaunchOps {
    fn gate(ops: Vec<Op>) -> Self {
        if ops.is_empty() {
            Self::default()
        } else {
            Self::Gate(ops.into())
        }
    }

    fn lend_gate(&self) -> Result<Self, Error> {
        match self {
            Self::Gate(ops) => Ok(Self::Gate(ops.clone())),
            Self::Ordered(ops) if ops.is_empty() => Ok(Self::default()),
            _ => Err(Error::Invalid("conditional launch owner")),
        }
    }

    fn owned_bytes(&self) -> usize {
        match self {
            Self::Ordered(ops) => ops.capacity() * std::mem::size_of::<Op>(),
            Self::Gate(_) => 0,
        }
    }
}

impl Deref for LaunchOps {
    type Target = [Op];

    fn deref(&self) -> &[Op] {
        match self {
            Self::Ordered(ops) => ops,
            Self::Gate(ops) => ops,
        }
    }
}

pub(crate) struct Compiled {
    source: Arc<Source>,
    _bridges: Vec<(usize, Vec<Op>)>,
    _launches: LaunchOps,
    _report_cuts: Box<[observation::ReportSelection]>,
    gate: crate::predicate::Gates,
    gate_original: Option<Program>,
    tail: Box<[fusion::Fragment]>,
    product: Product,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
    observation: std::sync::OnceLock<observation::Effects>,
    pub(super) client_plan: std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>>,
}

enum Product {
    Ready(Encoding),
    // A gated invocation cannot reuse a source-only material selection.
    Linking(Option<Box<encodings::Encodings>>),
    Recording(preparation::Completion),
}

pub(crate) struct Encoding {
    pub(crate) samples: Arc<crate::samples::Effects>,
    _tapes: Vec<tapes::Lease>,
    pub(crate) tape_work: [u64; tapes::WORK],
    pub(crate) generated_work: [u64; 10],
    pub(crate) generated_refusals: [u64; 9],
    pub(crate) native_work: [u64; 10],
    last_generated_use: AtomicU64,
    pub(crate) rendering_work: [u64; rendering::WORK],
    pub(crate) rendering_cuts: rendering::Cuts,
    draw_commands_removed: [u64; 6],
    pub(crate) query_work: outputs::Work,
    pub(crate) report_work: [u64; 11],
    _reports: Vec<outputs::ReportBatch>,
    pub(crate) report_cuts: Vec<observation::ReportCut>,
    pub(crate) dependency_work: [u64; 12],
    pub(crate) copy_work: [u64; 5],
    pub(crate) detile_work: crate::tiling::DetileWork,
    depth_route_ids: Box<[u64]>,
    pub(crate) buffer_work: [u64; 4],
    pub has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: timestamps::Batches,
    slots: Vec<storage::Slot>,
    commands: Vec<vk::CommandBuffer>,
    generated_commands: Vec<vk::CommandBuffer>,
    writes: Vec<Surface>,
    pub(crate) seed_images: Vec<Surface>,
    pub(crate) window_writes: window_trace::Writes,
    pub(crate) image_publication: [u64; 2],
    linked_used: AtomicBool,
}
impl Drop for Compiled {
    fn drop(&mut self) {
        if let Product::Ready(encoding) = &mut self.product {
            // Return native structure before destroying the current source graph.
            encoding._tapes.clear();
            for slot in encoding.slots.drain(..) {
                self.ctx.retire_program_storage(slot);
            }
        }
    }
}
impl Encoding {
    pub(crate) fn commands(&self) -> impl Iterator<Item = vk::CommandBuffer> + '_ {
        self.commands.iter().copied()
    }

    pub(crate) fn command_count(&self) -> usize {
        self.commands.len()
    }

    pub(crate) fn generated_commands(&self) -> impl Iterator<Item = vk::CommandBuffer> + '_ {
        self.generated_commands.iter().copied()
    }

    fn first_linked_use(&self) -> bool {
        !self.linked_used.swap(true, Ordering::Relaxed)
    }

    pub fn has_timestamps(&self) -> bool {
        !self.timestamps.is_empty()
    }

    pub(crate) fn generated_use(&self) -> Option<u64> {
        (!self.generated_commands.is_empty())
            .then(|| self.last_generated_use.load(Ordering::Acquire))
    }

    pub fn has_scene(&self) -> bool {
        !self.scene.is_empty()
    }

    pub fn claim_scene(&self) -> Result<(), Error> {
        for scene in &self.scene {
            scene.claim()?;
        }
        Ok(())
    }

    pub fn accepted(&self, receipt: &crate::Submission) {
        let value = receipt.value();
        if !self.depth_route_ids.is_empty()
            && platform::frame_trace::event_enabled("nvn_tile_alias_window")
        {
            for id in &self.depth_route_ids {
                platform::frame_trace::event(
                    "nvn_tile_alias_window",
                    format_args!(
                        "stage=accepted route_id={id} timeline={} batch={value} accepted_ns={}",
                        receipt.timeline.trace_id, receipt.trace_accepted_ns
                    ),
                );
            }
        }
        if !self.generated_commands.is_empty() {
            self.last_generated_use.store(value, Ordering::Release);
        }
        for scene in &self.scene {
            scene.accepted(receipt);
        }
        for target in &self.writes {
            target.0.writer.store(value, Ordering::Release)
        }
    }
}

impl Compiled {
    fn owns_predicate_selection(&self) -> bool {
        self.gate_original.is_some() || self.gate.is_some()
    }

    pub fn uploads_ready(&self) -> Result<bool, Error> {
        if !self.source.uploads_ready()? {
            return Ok(false);
        }
        for fragment in &self.tail {
            if !fragment.source.uploads_ready()? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn encoding(&self) -> Result<&Encoding, Error> {
        match &self.product {
            Product::Ready(encoding) => Ok(encoding),
            Product::Linking(_) => Err(Error::Invalid("native program has not been linked")),
            Product::Recording(_) => {
                Err(Error::Invalid("native program has not finished recording"))
            }
        }
    }

    pub fn validate(&self, maps: &Maps) -> Result<(), Error> {
        let revision = maps.revision();
        if self.checked.load(Ordering::Relaxed) != revision {
            if self.streams().any(|stream| {
                stream.source.mappings.iter().any(|m| !maps.current(m))
                    || stream
                        .predicate_reads()
                        .any(|slice| !slice.mappings_current())
            }) {
                return Err(Error::StaleMapping);
            }
            self.checked.store(revision, Ordering::Relaxed);
        }
        Ok(())
    }
    fn streams(&self) -> impl Iterator<Item = Stream<'_>> + Clone {
        std::iter::once(Stream {
            source: &self.source,
            bridges: &self._bridges,
            launches: &self._launches,
            gate: &self.gate,
            report_cuts: &self._report_cuts,
        })
        .chain(self.tail.iter().map(|fragment| fragment.stream()))
    }

    pub(crate) fn ops(&self) -> impl Iterator<Item = &Op> {
        self.streams().flat_map(Stream::ops)
    }
}
