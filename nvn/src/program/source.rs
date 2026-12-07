//! Detached recordings retain their admitted mappings and typed operands.
//! The sealing worker derives the issue-time metadata from these same owners.
use super::{AccessPoint, accesses::Rows, ordered};
use crate::{
    ResourceQuery,
    commands::{Op, Recording},
    context::Context,
    footprint::Footprint,
    map::Mapping,
};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};

pub(super) struct Metadata {
    pub publication: ordered::Publication,
    pub points: Vec<AccessPoint>,
    pub buffer_writers: usize,
    pub cpu: crate::CpuInputs,
    pub late_launches: Vec<usize>,
    pub has_scene: bool,
}

pub(super) struct Source {
    pub identity: u64,
    pub ops: Vec<Op>,
    pub predicate_pieces: crate::commands::PredicatePieces,
    pub mappings: Vec<Arc<Mapping>>,
    pub timestamp_count: u32,
    pub window_extent: Option<[u32; 2]>,
    pub uploads: Vec<Arc<super::shader_data::Receipt>>,
    pub pending: Vec<crate::Pipeline>,
    pipelines_ready: AtomicBool,
    admission_error: Option<crate::Error>,
    demanded_pipeline: AtomicUsize,
    uploads_ready: AtomicBool,
    pub predicate_shape: OnceLock<Result<(), &'static str>>,
    pub client_plan: OnceLock<Arc<dyn std::any::Any + Send + Sync>>,
    metadata: OnceLock<Metadata>,
    raw: Mutex<Option<Arc<Rows>>>,
}

impl Source {
    pub fn empty() -> Arc<Self> {
        let source = Self {
            identity: next_identity(),
            ops: Vec::new(),
            predicate_pieces: Default::default(),
            mappings: Vec::new(),
            timestamp_count: 0,
            window_extent: None,
            uploads: Vec::new(),
            pending: Vec::new(),
            pipelines_ready: AtomicBool::new(true),
            admission_error: None,
            demanded_pipeline: AtomicUsize::new(0),
            uploads_ready: AtomicBool::new(true),
            predicate_shape: OnceLock::new(),
            client_plan: OnceLock::new(),
            metadata: OnceLock::new(),
            raw: Mutex::new(Some(Arc::new(Rows::new(Vec::new())))),
        };
        source.seal(Footprint::default());
        Arc::new(source)
    }

    pub fn detach(
        mut recording: Recording,
        window_extent: Option<[u32; 2]>,
        pipelines_ready: bool,
        admission_error: Option<crate::Error>,
    ) -> (Arc<Self>, Footprint, Arc<Context>, u64) {
        let mut mappings: Vec<Arc<Mapping>> = recording.used.drain().map(|(_, m)| m).collect();
        crate::preparation::recycle_used_map(recording.used);
        mappings.sort_unstable_by_key(|m| m.start);
        let source = Self {
            // A retired native tape may remember the identity, never Source's
            // resource graph. IDs never have a recycled-pointer collision.
            identity: next_identity(),
            ops: recording.ops,
            predicate_pieces: recording.predicate_pieces,
            mappings,
            timestamp_count: recording.timestamp_count,
            window_extent,
            uploads_ready: AtomicBool::new(recording.uploads.is_empty()),
            uploads: recording.uploads,
            pipelines_ready: AtomicBool::new(pipelines_ready),
            pending: recording.pending,
            admission_error,
            demanded_pipeline: AtomicUsize::new(0),
            predicate_shape: OnceLock::new(),
            client_plan: OnceLock::new(),
            metadata: OnceLock::new(),
            raw: Mutex::new(Some(Arc::new(Rows::new(recording.physical)))),
        };
        (
            Arc::new(source),
            recording.footprint,
            recording.ctx,
            recording.revision,
        )
    }

    pub fn metadata(&self) -> &Metadata {
        self.metadata.get().expect("prepared native source")
    }

    pub(super) fn sealed_metadata(&self) -> Option<&Metadata> {
        self.metadata.get()
    }

    pub fn seal(&self, footprint: Footprint) {
        let raw = self.raw.lock().unwrap().as_ref().unwrap().clone();
        let (points, publication, late_launches, has_scene) = ordered::collect(&self.ops, &raw);
        let (cpu, buffer_writers) = footprint.seal(&self.mappings);
        let metadata = Metadata {
            cpu,
            publication,
            points,
            buffer_writers,
            late_launches,
            has_scene,
        };
        assert!(self.metadata.set(metadata).is_ok());
        self.raw.lock().unwrap().take();
    }

    /// Group size bounds retained work, not immutable recording readiness.
    /// Scene and window companions still use the ordered host state.
    pub fn can_record_independently(&self) -> bool {
        !self.metadata().has_scene && self.window_extent.is_none()
    }

    pub fn can_group(&self) -> bool {
        // The original EventSignal owns its own timeline and fault point.
        self.can_record_independently() && !matches!(self.ops.first(), Some(Op::EventSignal(_)))
    }

    pub fn uploads_ready(&self) -> Result<bool, crate::Error> {
        if self.uploads_ready.load(Ordering::Acquire) {
            return Ok(true);
        }
        let ready = super::shader_data::ready(&self.uploads)?;
        if ready {
            self.uploads_ready.store(true, Ordering::Release);
        }
        Ok(ready)
    }

    pub fn executables_admitted(&self) -> bool {
        self.pipelines_ready.load(Ordering::Acquire)
    }

    pub fn pipelines_ready(&self, demand: Option<&dyn Fn(usize)>) -> Result<bool, crate::Error> {
        if self.executables_admitted() {
            return Ok(true);
        }
        for pipeline in &self.pending {
            if pipeline.executable()?.is_none() {
                let pso = pipeline.identity();
                if let Some(demand) = demand
                    && self.demanded_pipeline.swap(pso, Ordering::AcqRel) != pso
                {
                    demand(pso);
                    platform::frame_trace::event(
                        "nvn_graphics_pso",
                        format_args!("phase=issue_blocked cut={} pso={pso}", self.identity),
                    );
                }
                return Ok(false);
            }
        }
        if let Some(error) = &self.admission_error {
            return Err(error.clone());
        }
        // Cold recordings formerly validated only after their executable
        // arrived. Requalify the same mapping owners before metadata results.
        if self.mappings.iter().any(|mapping| !mapping.current()) {
            return Err(crate::Error::StaleMapping);
        }
        self.pipelines_ready.store(true, Ordering::Release);
        Ok(true)
    }

    pub fn issue_ready(&self, program: usize) {
        if self.pending.is_empty() || self.demanded_pipeline.load(Ordering::Acquire) == 0 {
            return;
        }
        let pso = self.demanded_pipeline.swap(0, Ordering::AcqRel);
        if pso != 0 {
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!(
                    "phase=issue_ready cut={} pso={pso} program={program}",
                    self.identity
                ),
            );
        }
    }

    /// A bounded failure receipt for the same current operands as `refers_to`.
    pub fn resource_match(&self, query: &impl ResourceQuery) -> Option<crate::ResourceMatch> {
        use crate::ResourceMatch;
        if self
            .mappings
            .iter()
            .any(|mapping| mapping.referred_by(query))
        {
            return Some(ResourceMatch::at("mapping", None, None, &self.ops));
        }
        let published = || {
            let metadata = self.metadata();
            let p = &metadata.publication;
            if let Some(image) = p.local.iter().find(|image| query.surface(image)) {
                let operation = metadata
                    .points
                    .iter()
                    .find(|point| {
                        point
                            .images()
                            .into_iter()
                            .flat_map(|effects| effects.iter())
                            .any(|a| a.surface.identity() == image.identity())
                    })
                    .map(|point| point.index);
                return Some(ResourceMatch::at("local_image", operation, None, &self.ops));
            }
            if let Some(images) = p
                .import_materials
                .iter()
                .find(|images| images.iter().any(|image| query.surface(image)))
            {
                let owner = metadata.points.iter().find_map(|point| {
                    point
                        .materials()
                        .iter()
                        .flatten()
                        .position(|material| {
                            material
                                .import_surfaces()
                                .any(|group| group.dedup_key() == images.dedup_key())
                        })
                        .map(|material| (point.index, material))
                });
                return Some(ResourceMatch::at(
                    "import_candidate",
                    owner.map(|(op, _)| op),
                    owner.map(|(_, m)| m),
                    &self.ops,
                ));
            }
            for point in &metadata.points {
                if point
                    .physical
                    .iter()
                    .any(|r| query.physical(r.address, r.size))
                {
                    return Some(ResourceMatch::at(
                        "physical_access",
                        Some(point.index),
                        None,
                        &self.ops,
                    ));
                }
                if let Some((material, owner)) = point
                    .materials()
                    .iter()
                    .flatten()
                    .enumerate()
                    .find(|(_, m)| query.material(m))
                {
                    return Some(ResourceMatch::at(
                        owner.resource_role(query),
                        Some(point.index),
                        Some(material),
                        &self.ops,
                    ));
                }
            }
            None
        };
        if self.metadata.get().is_some() {
            return published();
        }
        let raw = self.raw.lock().unwrap().clone();
        raw.map_or_else(published, |raw| {
            if let Some(row) = raw
                .iter()
                .find(|r| query.physical(r.access.address, r.access.size))
            {
                return Some(ResourceMatch::at(
                    "physical_access",
                    Some(row.index),
                    None,
                    &self.ops,
                ));
            }
            crate::resource_use::ops_match(&self.ops, query)
        })
    }

    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        if self
            .mappings
            .iter()
            .any(|mapping| mapping.referred_by(query))
        {
            return true;
        }
        let published = || {
            let metadata = self.metadata();
            let p = &metadata.publication;
            p.local
                .iter()
                .chain(p.import_materials.iter().flat_map(|m| m.iter()))
                .any(|image| query.surface(image))
                || metadata.points.iter().any(|point| {
                    point
                        .physical
                        .iter()
                        .any(|r| query.physical(r.address, r.size))
                        || point
                            .materials()
                            .iter()
                            .flatten()
                            .any(|m| query.material(m))
                })
        };
        if self.metadata.get().is_some() {
            return published();
        }
        // Retirement during sealing may use the original immutable operands.
        // Don't await the encoder or mistake a pending product for no users.
        let raw = self.raw.lock().unwrap().clone();
        raw.map_or_else(published, |raw| {
            raw.iter()
                .any(|r| query.physical(r.access.address, r.access.size))
                || crate::resource_use::ops_refer(&self.ops, query)
        })
    }

    /// Mandatory-only dependency query for new-submission closing-pool checks:
    /// checks mappings, local/mandatory surfaces, physical accesses, and
    /// mandatory material dependencies while excluding unproven bindless
    /// ordered-slot alternatives.
    pub fn refers_to_mandatory(&self, query: &impl ResourceQuery) -> bool {
        if self
            .mappings
            .iter()
            .any(|mapping| mapping.referred_by(query))
        {
            return true;
        }
        let published = || {
            let metadata = self.metadata();
            let p = &metadata.publication;
            p.local
                .iter()
                .chain(p.materials.iter().flat_map(|m| m.iter()))
                .any(|image| query.surface(image))
                || metadata.points.iter().any(|point| {
                    point
                        .physical
                        .iter()
                        .any(|r| query.physical(r.address, r.size))
                        || point
                            .materials()
                            .iter()
                            .flatten()
                            .any(|m| m.refers_to_mandatory(query))
                })
        };
        if self.metadata.get().is_some() {
            return published();
        }
        let raw = self.raw.lock().unwrap().clone();
        raw.map_or_else(published, |raw| {
            raw.iter()
                .any(|r| query.physical(r.access.address, r.access.size))
                || ops_refer_mandatory(&self.ops, query)
        })
    }
}

fn ops_refer_mandatory(ops: &[Op], query: &impl ResourceQuery) -> bool {
    ops.iter().any(|op| {
        if let Op::Launch(launch) = op
            && (launch
                .physical_accesses()
                .iter()
                .any(|r| query.physical(r.address, r.size))
                || launch
                    .materials()
                    .iter()
                    .flatten()
                    .any(|material| material.refers_to_mandatory(query)))
        {
            return true;
        }
        let mut images = crate::image_footprint::ImageFootprint::default();
        images.op(op);
        images
            .finish()
            .iter()
            .any(|image| query.surface(&image.surface))
    })
}

fn next_identity() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("sealed native source identities exhausted")
}
