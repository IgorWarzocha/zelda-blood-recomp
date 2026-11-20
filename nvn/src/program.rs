mod encode;
mod ordered;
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
pub use ordered::{AccessPoint, AliasTransfer, LaunchMaterials, PhysicalAccess};
pub(crate) use ordered::{Positioned, note};
pub use raw::RawProducer;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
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
        self.0.encoding.is_none()
    }
}

struct Source {
    ops: Vec<Op>,
    publication: ordered::Publication,
    points: Vec<AccessPoint>,
    accesses: Vec<crate::BufferAccess>,
    mappings: Vec<Arc<Mapping>>,
    timestamp_count: u32,
    window_extent: Option<[u32; 2]>,
    late_launches: Vec<usize>,
}

pub(crate) struct Compiled {
    source: Arc<Source>,
    _bridges: Vec<(usize, Vec<Op>)>,
    _launches: Vec<Op>,
    late: Option<Box<ordered::Encodings>>,
    encoding: Option<Encoding>,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
}

pub(crate) struct Encoding {
    pub has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: Option<crate::timestamp::Batch>,
    slot: Option<storage::Slot>,
    pub cmd: vk::CommandBuffer,
    writes: Vec<Surface>,
    pub(crate) window_writes: window_trace::Writes,
}
impl Drop for Compiled {
    fn drop(&mut self) {
        if let Some(slot) = self.encoding.as_mut().and_then(|e| e.slot.take()) {
            self.ctx.retire_program_storage(slot);
        }
    }
}
impl Encoding {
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
        self.encoding
            .as_ref()
            .ok_or(Error::Invalid("native program has unresolved materials"))
    }

    pub fn validate(&self, maps: &Maps) -> Result<(), Error> {
        if self.checked.load(Ordering::Relaxed) != maps.revision {
            if self.source.mappings.iter().any(|m| !maps.current(m)) {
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
        let (points, publication, late_launches) = ordered::collect(&r.ops, r.physical);
        let source = Arc::new(Source {
            ops: r.ops,
            publication,
            points,
            accesses: r.footprint.seal(),
            mappings: r.used.into_values().collect(),
            timestamp_count: r.timestamp_count,
            window_extent,
            late_launches,
        });
        if !source.late_launches.is_empty() {
            return Ok(Program(Arc::new(Self {
                source,
                _bridges: Vec::new(),
                _launches: Vec::new(),
                late: Some(Box::default()),
                encoding: None,
                ctx: r.ctx,
                checked: AtomicU64::new(r.revision),
            })));
        }
        Self::build(&r.ctx, source, Vec::new(), Vec::new(), r.revision, clock)
    }

    fn build(
        ctx: &Arc<Context>,
        source: Arc<Source>,
        bridges: Vec<(usize, Vec<Op>)>,
        replacements: Vec<Op>,
        revision: u64,
        clock: Option<&crate::timestamp::Clock>,
    ) -> Result<Program, Error> {
        let timestamps = if source.timestamp_count == 0 {
            None
        } else {
            let clock = clock.ok_or(Error::Invalid("NVN timestamp clock not installed"))?;
            Some(crate::timestamp::Batch::new(
                &clock.engine,
                source.timestamp_count,
            )?)
        };
        let slot = ctx.program_storage()?;
        let stream = Stream {
            ctx,
            source: &source,
            bridges: &bridges,
            launches: &replacements,
        };
        let recorded = match slot.record(|cmd| stream.record(cmd, timestamps.as_ref(), None)) {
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
            late: None,
            encoding: Some(Encoding {
                has_shaders: recorded.has_shaders || !recorded.scene.is_empty(),
                scene: recorded.scene,
                timestamps,
                cmd: slot.command(),
                slot: Some(slot),
                writes: recorded.writes,
                window_writes: recorded.window_writes,
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
        })))
    }
}
