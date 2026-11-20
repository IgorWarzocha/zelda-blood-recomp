mod encode;
mod fusion;
mod ordered;
mod preparation;
pub(crate) mod probe;
mod raw;
pub(crate) mod storage;
mod stream;
pub(crate) mod window_trace;
use crate::surface::Surface;
use crate::{
    Error,
    commands::{Op, Recording},
    context::Context,
    map::{Mapping, Maps},
};
use ash::vk;
pub use fusion::{LinkedBatch, OrderedBatch};
pub use ordered::{AccessPoint, AliasTransfer, LaunchMaterials, PhysicalAccess};
pub(crate) use ordered::{Positioned, note};
pub use preparation::RecordingPool;
pub use raw::RawProducer;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use stream::Stream;

#[derive(Clone)]
pub struct Program(pub(crate) Arc<Compiled>);
impl Program {
    pub fn writes_raw(&self, start: u64, end: u64) -> bool {
        self.0.source.publication.raw_writers.overlaps(start, end)
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.0
            .source
            .mappings
            .iter()
            .any(|mapping| mapping.referred_by(query))
            || self
                .texture_import_candidates()
                .any(|image| query.surface(image))
            || self.access_points().iter().any(|point| {
                point
                    .physical
                    .iter()
                    .any(|access| query.physical(access.address, access.size))
                    || point
                        .materials
                        .iter()
                        .any(|material| query.material(material))
            })
    }

    pub fn texture_writes(&self) -> &[crate::TextureAccess] {
        &self.0.source.publication.writes
    }
    pub fn texture_surfaces(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.publication;
        publication
            .local
            .iter()
            .chain(publication.materials.iter().flat_map(|m| m.iter()))
    }
    /// Candidate inventory for pre-cut guarded input imports. Residency
    /// dependencies for ordered slots come from the linked material, not here.
    pub fn texture_import_candidates(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.publication;
        publication
            .local
            .iter()
            .chain(publication.import_materials.iter().flat_map(|m| m.iter()))
    }
    pub fn access_points(&self) -> &[AccessPoint] {
        &self.0.source.points
    }
    /// Retaining the weak owner prevents identity reuse without retaining the GPU resources.
    pub fn lifetime_key(&self) -> (u64, std::sync::Weak<dyn Send + Sync>) {
        (
            Arc::as_ptr(&self.0) as usize as u64,
            Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }
    pub fn buffer_accesses(&self) -> &[crate::BufferAccess] {
        &self.0.source.accesses
    }
    pub fn native_commands(&self) -> usize {
        self.0.source.ops.len()
    }

    pub fn needs_materials(&self) -> bool {
        matches!(self.0.product, Product::Material(_))
    }
}

struct Source {
    ops: Vec<Op>,
    publication: ordered::Publication,
    points: Vec<AccessPoint>,
    accesses: Vec<crate::BufferAccess>,
    mappings: Vec<Arc<Mapping>>,
    timestamp_count: u32,
    has_scene: bool,
    window_extent: Option<[u32; 2]>,
    late_launches: Vec<usize>,
}

pub(crate) struct Compiled {
    source: Arc<Source>,
    _bridges: Vec<(usize, Vec<Op>)>,
    _launches: Vec<Op>,
    tail: Box<[fusion::Fragment]>,
    product: Product,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
}

enum Product {
    Ready(Encoding),
    Material(Box<ordered::Encodings>),
    Recording(preparation::Completion),
}

pub(crate) struct Encoding {
    pub has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: Option<crate::timestamp::Batch>,
    slot: Option<storage::Slot>,
    pub cmd: vk::CommandBuffer,
    writes: Vec<Surface>,
    pub(crate) window_writes: window_trace::Writes,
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
        self.timestamps.is_some()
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
        for scene in &self.scene {
            scene.accepted(value);
        }
        for target in &self.writes {
            target.0.writer.store(value, Ordering::Release)
        }
    }
}

impl Compiled {
    pub fn encoding(&self) -> Result<&Encoding, Error> {
        match &self.product {
            Product::Ready(encoding) => Ok(encoding),
            Product::Material(_) => Err(Error::Invalid("native program has unresolved materials")),
            Product::Recording(_) => {
                Err(Error::Invalid("native program has not finished recording"))
            }
        }
    }

    pub fn validate(&self, maps: &Maps) -> Result<(), Error> {
        if self.checked.load(Ordering::Relaxed) != maps.revision {
            if std::iter::once(&*self.source)
                .chain(self.tail.iter().map(|f| &*f.source))
                .flat_map(|source| &source.mappings)
                .any(|m| !maps.current(m))
            {
                return Err(Error::StaleMapping);
            }
            self.checked.store(maps.revision, Ordering::Relaxed);
        }
        Ok(())
    }
    pub fn finish(
        r: Recording,
        clock: Option<&crate::timestamp::Clock>,
        window_extent: Option<[u32; 2]>,
    ) -> Result<Program, Error> {
        let (source, ctx, revision) = Self::seal(r, window_extent);
        if !source.late_launches.is_empty() {
            return Ok(Self::unencoded(
                source,
                ctx,
                revision,
                Product::Material(Box::default()),
            ));
        }
        Self::build(
            &ctx,
            source,
            Vec::new(),
            Vec::new(),
            revision,
            clock.map(|clock| &clock.engine),
        )
    }

    fn seal(r: Recording, window_extent: Option<[u32; 2]>) -> (Arc<Source>, Arc<Context>, u64) {
        let (points, publication, late_launches) = ordered::collect(&r.ops, r.physical);
        let has_scene = r.ops.iter().any(|op| matches!(op, Op::Scene(_)));
        let source = Arc::new(Source {
            ops: r.ops,
            publication,
            points,
            accesses: r.footprint.seal(),
            mappings: r.used.into_values().collect(),
            timestamp_count: r.timestamp_count,
            has_scene,
            window_extent,
            late_launches,
        });
        (source, r.ctx, r.revision)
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
            source,
            bridges,
            replacements,
            Box::default(),
            revision,
            clock,
        )
    }

    fn build_streams(
        ctx: &Arc<Context>,
        source: Arc<Source>,
        bridges: Vec<(usize, Vec<Op>)>,
        replacements: Vec<Op>,
        tail: Box<[fusion::Fragment]>,
        revision: u64,
        clock: Option<&Arc<crate::timestamp::Engine>>,
    ) -> Result<Program, Error> {
        let timestamps = if source.timestamp_count == 0 {
            None
        } else {
            let clock = clock.ok_or(Error::Invalid("NVN timestamp clock not installed"))?;
            Some(crate::timestamp::Batch::new(clock, source.timestamp_count)?)
        };
        let slot = ctx.program_storage()?;
        let stream = Stream {
            ctx,
            source: &source,
            bridges: &bridges,
            launches: &replacements,
        };
        let streams = std::iter::once(stream).chain(tail.iter().map(|f| f.stream(ctx)));
        let recorded =
            match slot.record(|cmd| stream::record(ctx, streams, cmd, timestamps.as_ref(), None)) {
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
            tail,
            product: Product::Ready(Encoding {
                has_shaders: recorded.has_shaders || !recorded.scene.is_empty(),
                scene: recorded.scene,
                timestamps,
                cmd: slot.command(),
                slot: Some(slot),
                writes: recorded.writes,
                window_writes: recorded.window_writes,
                linked_used: AtomicBool::new(false),
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
        })))
    }

    fn streams(&self) -> impl Iterator<Item = Stream<'_>> + Clone {
        std::iter::once(Stream {
            ctx: &self.ctx,
            source: &self.source,
            bridges: &self._bridges,
            launches: &self._launches,
        })
        .chain(self.tail.iter().map(|fragment| fragment.stream(&self.ctx)))
    }

    fn ops(&self) -> impl Iterator<Item = &Op> {
        self.streams().flat_map(Stream::ops)
    }
}
