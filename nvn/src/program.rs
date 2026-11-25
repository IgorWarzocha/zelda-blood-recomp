mod accesses;
mod cpu_projection;
pub use accesses::PhysicalAccesses;
pub use cpu_projection::CpuAccess;
mod buffers;
mod compare_batch;
pub(crate) use buffers::visit as visit_scene_buffer_uses;
mod build;
mod dependencies;
mod encode;
mod fusion;
mod images;
mod observation;
mod ordered;
mod outputs;
mod predicate;
mod preparation;
pub(crate) mod probe;
mod raw;
mod regions;
mod rendering;
mod seed_images;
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
pub use fusion::{LinkedBatch, OrderedBatch};
pub use ordered::{AccessPoint, AliasTransfer, LaunchMaterials, PhysicalAccess};
pub(crate) use ordered::{Positioned, note};
pub use preparation::{PreparedMetadata, RecordingPool};
pub use raw::RawProducer;
use source::Source;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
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
            let (source, gated) = (stream.source.identity, stream.gate.is_some());
            for (op, command) in stream.ops().enumerate() {
                visit(source, op, command, gated);
            }
        }
    }

    /// Called only after the accepted physical receipt has completed. Shared
    /// logical Programs keep their executable; an exclusive owner cannot escape
    /// the opaque retired wrapper and may return its private tape immediately.
    pub(crate) fn retire_physical(mut self) -> RetiredProgram {
        if let Some(compiled) = Arc::get_mut(&mut self.0)
            && let Product::Ready(encoding) = &mut compiled.product
            && let Some(mut tape) = encoding._tape.take()
        {
            tape.mark_physical_retirement();
            drop(tape);
        }
        RetiredProgram { _program: self }
    }

    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        std::iter::once(&*self.0.source)
            .chain(self.0.tail.iter().map(|fragment| &*fragment.source))
            .flat_map(|source| &source.mappings)
            .map(|mapping| crate::MapWitness(Arc::clone(mapping)))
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
        std::iter::once(&*self.0.source)
            .chain(self.0.tail.iter().map(|fragment| &*fragment.source))
            .any(|source| source.refers_to(query))
    }

    /// Explain an already rejected lifetime query from current source owners.
    pub fn resource_match(
        &self,
        query: &impl crate::ResourceQuery,
    ) -> Option<crate::ResourceMatch> {
        std::iter::once(&*self.0.source)
            .chain(self.0.tail.iter().map(|fragment| &*fragment.source))
            .enumerate()
            .find_map(|(source, owner)| {
                owner.resource_match(query).map(|mut matched| {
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
    pub fn buffer_accesses(&self) -> &[crate::BufferAccess] {
        &self.0.source.metadata().accesses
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

    pub fn predicate_draw(
        &self,
        device: &crate::Device,
    ) -> Result<crate::PredicateDraw, &'static str> {
        predicate::admit(self, device)?;
        Ok(crate::PredicateDraw(self.clone()))
    }

    /// Qualify the original draw using its exact ordered material selection.
    /// The returned body retains those native bindings through physical issue.
    pub fn predicate_draw_selected(
        &self,
        device: &crate::Device,
        launches: &[crate::LaunchMaterials],
    ) -> Result<crate::PredicateDraw, &'static str> {
        predicate::selected(self, device, launches)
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

    pub fn predicates_image_writes(&self) -> bool {
        self.0.gate.is_some()
    }

    pub(crate) fn with_gpu_gate(&self, gate: Arc<crate::predicate::Gate>) -> Self {
        if platform::frame_trace::event_enabled("nvn_predicate_private_setup")
            && matches!(
                self.0.source.ops.first(),
                Some(Op::Copy {
                    origin: crate::commands::CopyOrigin::DrawOperand,
                    ..
                })
            )
        {
            platform::frame_trace::event(
                "nvn_predicate_private_setup",
                format_args!(
                    "body={:x} copies={}",
                    self.lifetime_key().0,
                    self.0.source.ops.len() - 1,
                ),
            );
        }
        let mut gated = Compiled::unencoded(
            self.0.source.clone(),
            self.0.ctx.clone(),
            self.0.checked.load(Ordering::Relaxed),
            Product::Linking(Box::default()),
        );
        let product = Arc::get_mut(&mut gated.0).unwrap();
        product._launches = predicate::lend_launches(&self.0._launches);
        product.gate = Some(gate);
        product.gate_original = Some(self.0.gate_original.as_ref().unwrap_or(self).clone());
        gated
    }
}

#[derive(Clone, Copy)]
pub(crate) enum RecordingMode {
    Immediate,
    Ordered,
}

pub(crate) struct Compiled {
    source: Arc<Source>,
    _bridges: Vec<(usize, Vec<Op>)>,
    _launches: Vec<Op>,
    _report_cuts: Box<[observation::ReportSelection]>,
    gate: Option<Arc<crate::predicate::Gate>>,
    gate_original: Option<Program>,
    tail: Box<[fusion::Fragment]>,
    product: Product,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
    observation: std::sync::OnceLock<observation::Effects>,
}

enum Product {
    Ready(Encoding),
    Linking(Box<ordered::Encodings>),
    Recording(preparation::Completion),
}

pub(crate) struct Encoding {
    pub(crate) samples: Arc<crate::samples::Effects>,
    _generated: Vec<Arc<crate::generated::Run>>,
    _tape: Option<tapes::Lease>,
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
    _compare_tables: Vec<crate::allocation::Span>,
    pub(crate) dependency_work: [u64; 12],
    pub(crate) copy_work: [u64; 5],
    pub(crate) detile_work: [u64; 2],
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
            drop(encoding._tape.take());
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

    pub fn accepted(&self, value: u64) {
        if !self.generated_commands.is_empty() {
            self.last_generated_use.store(value, Ordering::Release);
        }
        for scene in &self.scene {
            scene.accepted(value);
        }
        for target in &self.writes {
            target.0.writer.store(value, Ordering::Release)
        }
    }
}

impl Compiled {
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
            if std::iter::once(&*self.source)
                .chain(self.tail.iter().map(|f| &*f.source))
                .flat_map(|source| &source.mappings)
                .any(|m| !maps.current(m))
            {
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
            gate: self.gate.as_deref(),
            report_cuts: &self._report_cuts,
        })
        .chain(self.tail.iter().map(|fragment| fragment.stream()))
    }

    fn ops(&self) -> impl Iterator<Item = &Op> {
        self.streams().flat_map(Stream::ops)
    }
}
