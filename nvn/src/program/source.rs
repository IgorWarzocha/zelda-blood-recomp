//! Detached recordings retain their admitted mappings and typed operands.
//! The sealing worker derives the issue-time metadata from these same owners.
use super::{AccessPoint, accesses::Rows, ordered};
use crate::{
    BufferAccess, ResourceQuery,
    commands::{Op, Recording},
    context::Context,
    footprint::Footprint,
    map::Mapping,
};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(super) struct Metadata {
    pub publication: ordered::Publication,
    pub points: Vec<AccessPoint>,
    pub accesses: Vec<BufferAccess>,
    pub cpu: super::cpu_projection::Projection,
    pub input_reads: crate::footprint::InputReads,
    pub late_launches: Vec<usize>,
    pub has_scene: bool,
}

pub(super) struct Source {
    pub identity: u64,
    pub ops: Vec<Op>,
    pub mappings: Vec<Arc<Mapping>>,
    pub timestamp_count: u32,
    pub window_extent: Option<[u32; 2]>,
    pub uploads: Vec<Arc<super::shader_data::Receipt>>,
    uploads_ready: AtomicBool,
    pub predicate_shape: OnceLock<Result<(), &'static str>>,
    metadata: OnceLock<Metadata>,
    raw: Mutex<Option<Arc<Rows>>>,
}

impl Source {
    pub fn detach(
        recording: Recording,
        window_extent: Option<[u32; 2]>,
    ) -> (Arc<Self>, Footprint, Arc<Context>, u64) {
        let source = Self {
            // A retired native tape may remember the identity, never Source's
            // resource graph. IDs never have a recycled-pointer collision.
            identity: next_identity(),
            ops: recording.ops,
            mappings: recording.used.into_values().collect(),
            timestamp_count: recording.timestamp_count,
            window_extent,
            uploads_ready: AtomicBool::new(recording.uploads.is_empty()),
            uploads: recording.uploads,
            predicate_shape: OnceLock::new(),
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

    pub fn seal(&self, footprint: Footprint) {
        let raw = self.raw.lock().unwrap().as_ref().unwrap().clone();
        let (points, publication, late_launches, has_scene) = ordered::collect(&self.ops, &raw);
        let (accesses, input_reads) = footprint.seal();
        let cpu = super::cpu_projection::Projection::new(&accesses, &self.mappings);
        let metadata = Metadata {
            cpu,
            publication,
            points,
            accesses,
            input_reads,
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
                            .images
                            .iter()
                            .flat_map(|effects| effects.accesses())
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
                        .materials
                        .iter()
                        .flatten()
                        .position(|material| {
                            material
                                .import_surfaces()
                                .any(|group| Arc::ptr_eq(group, images))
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
                    .materials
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
                        || point.materials.iter().flatten().any(|m| query.material(m))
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
}

fn next_identity() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("sealed native source identities exhausted")
}
