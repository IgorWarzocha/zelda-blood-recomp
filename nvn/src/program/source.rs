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
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Metadata {
    pub publication: ordered::Publication,
    pub points: Vec<AccessPoint>,
    pub accesses: Vec<BufferAccess>,
    pub late_launches: Vec<usize>,
    pub has_scene: bool,
}

pub(super) struct Source {
    pub ops: Vec<Op>,
    pub mappings: Vec<Arc<Mapping>>,
    pub timestamp_count: u32,
    pub window_extent: Option<[u32; 2]>,
    pub uploads: Vec<Arc<super::shader_data::Receipt>>,
    uploads_ready: AtomicBool,
    metadata: OnceLock<Metadata>,
    raw: Mutex<Option<Arc<Rows>>>,
}

impl Source {
    pub fn detach(
        recording: Recording,
        window_extent: Option<[u32; 2]>,
    ) -> (Arc<Self>, Footprint, Arc<Context>, u64) {
        let source = Self {
            ops: recording.ops,
            mappings: recording.used.into_values().collect(),
            timestamp_count: recording.timestamp_count,
            window_extent,
            uploads_ready: AtomicBool::new(recording.uploads.is_empty()),
            uploads: recording.uploads,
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
        let metadata = Metadata {
            publication,
            points,
            accesses: footprint.seal(),
            late_launches,
            has_scene,
        };
        assert!(self.metadata.set(metadata).is_ok());
        self.raw.lock().unwrap().take();
    }

    pub fn can_group(&self) -> bool {
        !self.metadata().has_scene
            && self.window_extent.is_none()
            && self.ops.len() <= super::fusion::MAX_OPS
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
                        || point.materials.iter().any(|m| query.material(m))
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
