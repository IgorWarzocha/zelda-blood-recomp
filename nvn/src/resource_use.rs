//! Inspect retained input owners on a guest storage lifetime transition.
mod diagnostic;
pub use diagnostic::ResourceMatch;
pub(crate) use diagnostic::ops_match;

use crate::{
    DescriptorMaterial, Draw, Recording, ShaderPacket, Surface, commands::Op,
    image_footprint::ImageFootprint,
};

#[derive(Clone, Copy)]
pub struct ImageStorage {
    pub pool: u64,
    pub address: u64,
    pub bytes: u64,
}

pub trait ResourceQuery {
    fn surface(&self, image: &Surface) -> bool;
    fn physical(&self, address: u64, bytes: u64) -> bool;
    fn logical(&self, address: u64, bytes: u64) -> bool;
    fn storage(&self, image: ImageStorage) -> bool;
    fn material(&self, material: &DescriptorMaterial) -> bool
    where
        Self: Sized,
    {
        material.refers_to(self)
    }
}

impl Recording {
    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        if self.used.values().any(|mapping| mapping.referred_by(query)) {
            return true;
        }
        if self
            .physical
            .iter()
            .any(|op| query.physical(op.access.address, op.access.size))
        {
            return true;
        }
        ops_refer(&self.ops, query)
    }
}

pub(crate) fn ops_refer(ops: &[Op], query: &impl ResourceQuery) -> bool {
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
                    .any(|material| query.material(material)))
        {
            return true;
        }
        let mut images = ImageFootprint::default();
        images.op(op);
        images
            .finish()
            .iter()
            .any(|image| query.surface(&image.surface))
    })
}

impl ShaderPacket {
    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        self.materials
            .iter()
            .flatten()
            .any(|material| query.material(material))
            || self
                .uses
                .iter()
                .any(|access| access.range.referred_by(query))
    }
}

impl Draw {
    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        self.targets().any(|view| query.surface(view.surface()))
            || self.inputs().any(|range| range.referred_by(query))
            || self
                .rate
                .as_ref()
                .is_some_and(|rate| query.surface(rate.source().surface()))
    }
}
