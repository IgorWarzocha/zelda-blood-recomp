mod accesses;
pub use accesses::PhysicalAccesses;
mod buffers;
mod dependencies;
mod encode;
mod fusion;
mod images;
mod ordered;
mod outputs;
mod predicate;
mod preparation;
pub(crate) mod probe;
mod raw;
mod regions;
mod rendering;
pub(crate) mod shader_data;
mod source;
pub(crate) mod storage;
mod stream;
mod timestamps;
pub(crate) mod window_trace;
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
pub use preparation::{PreparedBatch, RecordingPool};
pub use raw::RawProducer;
use source::Source;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use stream::Stream;

#[derive(Clone)]
pub struct Program(pub(crate) Arc<Compiled>);
impl Program {
    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        std::iter::once(&*self.0.source)
            .chain(self.0.tail.iter().map(|fragment| &*fragment.source))
            .flat_map(|source| &source.mappings)
            .map(|mapping| crate::MapWitness(Arc::clone(mapping)))
    }

    pub fn writes_raw(&self, start: u64, end: u64) -> bool {
        self.0
            .source
            .metadata()
            .publication
            .raw_writers
            .overlaps(start, end)
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        std::iter::once(&*self.0.source)
            .chain(self.0.tail.iter().map(|fragment| &*fragment.source))
            .any(|source| source.refers_to(query))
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

    pub(crate) fn predicate_diagnostics(
        &self,
        out: &mut Vec<Arc<crate::predicate::diagnostic::Snapshot>>,
    ) {
        for op in self.0.ops() {
            if let Op::Compare(comparison) = op
                && let Some(snapshot) = &comparison.diagnostic
            {
                out.push(snapshot.clone());
            }
        }
    }

    pub(crate) fn diagnostic_sources(&self) -> Vec<[u8; 32]> {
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
    gate: Option<Arc<crate::predicate::Gate>>,
    gate_original: Option<Program>,
    tail: Box<[fusion::Fragment]>,
    product: Product,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
}

enum Product {
    Ready(Encoding),
    Linking(Box<ordered::Encodings>),
    Recording(preparation::Completion),
}

pub(crate) struct Encoding {
    pub(crate) samples: crate::samples::Effects,
    generated: Vec<Arc<crate::generated::Run>>,
    pub(crate) generated_work: [u64; 10],
    pub(crate) generated_refusals: [u64; 7],
    last_generated_use: AtomicU64,
    pub(crate) rendering_work: [u64; 9],
    pub(crate) rendering_cuts: [u64; 7],
    draw_commands_removed: [u64; 6],
    pub(crate) query_work: [u64; 5],
    pub(crate) report_work: [u64; 7],
    _reports: Vec<outputs::ReportBatch>,
    pub(crate) dependency_work: [u64; 12],
    pub(crate) copy_work: [u64; 5],
    pub(crate) detile_work: [u64; 2],
    pub(crate) buffer_work: [u64; 4],
    pub has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: timestamps::Batches,
    slot: Option<storage::Slot>,
    pub cmd: vk::CommandBuffer,
    writes: Vec<Surface>,
    pub(crate) window_writes: window_trace::Writes,
    pub(crate) image_publication: [u64; 2],
    linked_used: AtomicBool,
}
impl Drop for Compiled {
    fn drop(&mut self) {
        if let Product::Ready(encoding) = &mut self.product
            && let Some(slot) = encoding.slot.take()
        {
            self.ctx.retire_program_storage(slot);
        }
    }
}
impl Encoding {
    fn first_linked_use(&self) -> bool {
        !self.linked_used.swap(true, Ordering::Relaxed)
    }

    pub fn has_timestamps(&self) -> bool {
        !self.timestamps.is_empty()
    }

    pub(crate) fn generated_use(&self) -> Option<u64> {
        (!self.generated.is_empty()).then(|| self.last_generated_use.load(Ordering::Acquire))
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
        if !self.generated.is_empty() {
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
    pub fn finish(
        r: Recording,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        window_extent: Option<[u32; 2]>,
        mode: RecordingMode,
    ) -> Result<Program, Error> {
        let (source, footprint, ctx, revision) = Source::detach(r, window_extent);
        Self::prepare(source, footprint, &ctx, revision, clock, mode)
    }

    fn prepare(
        source: Arc<Source>,
        footprint: crate::footprint::Footprint,
        ctx: &Arc<Context>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        mode: RecordingMode,
    ) -> Result<Program, Error> {
        source.seal(footprint);
        if !source.metadata().late_launches.is_empty()
            || matches!(mode, RecordingMode::Ordered) && source.can_group()
        {
            return Ok(Self::unencoded(
                source,
                ctx.clone(),
                revision,
                Product::Linking(Box::default()),
            ));
        }
        Self::build(ctx, source, Vec::new(), Vec::new(), revision, clock)
    }

    fn unencoded(
        source: Arc<Source>,
        ctx: Arc<Context>,
        revision: u64,
        product: Product,
    ) -> Program {
        Program(Arc::new(Self {
            source,
            _bridges: Vec::new(),
            _launches: Vec::new(),
            gate: None,
            gate_original: None,
            tail: Box::default(),
            product,
            ctx,
            checked: AtomicU64::new(revision),
        }))
    }

    fn build(
        ctx: &Arc<Context>,
        source: Arc<Source>,
        bridges: Vec<(usize, Vec<Op>)>,
        replacements: Vec<Op>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
    ) -> Result<Program, Error> {
        Self::build_streams(
            ctx,
            fusion::Fragment {
                source,
                bridges,
                launches: replacements,
                gate: None,
            },
            Box::default(),
            revision,
            clock,
            false,
        )
    }

    fn build_streams(
        ctx: &Arc<Context>,
        first: fusion::Fragment,
        tail: Box<[fusion::Fragment]>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
        allow_generated: bool,
    ) -> Result<Program, Error> {
        let fusion::Fragment {
            source,
            bridges,
            launches: replacements,
            gate,
        } = first;
        let timestamps = timestamps::Batches::new(
            std::iter::once(&*source).chain(tail.iter().map(|fragment| &*fragment.source)),
            clock,
        )?;
        let slot = ctx.program_storage()?;
        let stream = Stream {
            source: &source,
            bridges: &bridges,
            launches: &replacements,
            gate: gate.as_deref(),
        };
        let streams = std::iter::once(stream).chain(tail.iter().map(|f| f.stream()));
        let recorded = match slot.record(|cmd| {
            stream::record(ctx, streams, cmd, &timestamps, None, None, allow_generated)
        }) {
            Ok(body) => body,
            Err(e) => {
                ctx.retire_program_storage(slot);
                return Err(e);
            }
        };
        Ok(Program(Arc::new(Self {
            source,
            _bridges: bridges,
            _launches: replacements,
            gate,
            gate_original: None,
            tail,
            product: Product::Ready(Encoding {
                samples: recorded.samples,
                generated: recorded.generated,
                generated_work: recorded.generated_work,
                generated_refusals: recorded.generated_refusals,
                last_generated_use: AtomicU64::new(0),
                rendering_work: recorded.rendering_work,
                rendering_cuts: recorded.rendering_cuts,
                draw_commands_removed: recorded.draw_commands_removed,
                query_work: recorded.query_work,
                report_work: recorded.report_work,
                _reports: recorded.reports,
                dependency_work: recorded.dependency_work,
                copy_work: recorded.copy_work,
                detile_work: recorded.detile_work,
                buffer_work: recorded.buffer_work,
                has_shaders: recorded.has_shaders || !recorded.scene.is_empty(),
                scene: recorded.scene,
                timestamps,
                cmd: slot.command(),
                slot: Some(slot),
                writes: recorded.writes,
                window_writes: recorded.window_writes,
                image_publication: [recorded.published_reads, recorded.reader_releases],
                linked_used: AtomicBool::new(false),
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
        })))
    }

    fn streams(&self) -> impl Iterator<Item = Stream<'_>> + Clone {
        std::iter::once(Stream {
            source: &self.source,
            bridges: &self._bridges,
            launches: &self._launches,
            gate: self.gate.as_deref(),
        })
        .chain(self.tail.iter().map(|fragment| fragment.stream()))
    }

    fn ops(&self) -> impl Iterator<Item = &Op> {
        self.streams().flat_map(Stream::ops)
    }
}
