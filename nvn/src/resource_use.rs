//! Inspect retained input owners on a guest storage lifetime transition.
mod diagnostic {
    //! Explain a failed resource-lifetime guard without instrumenting normal admission.
    use super::*;

    #[derive(Debug)]
    pub struct ResourceMatch {
        pub source: usize,
        pub operation: Option<usize>,
        pub material: Option<usize>,
        pub kind: &'static str,
        pub shader_sources: Vec<String>,
    }

    impl ResourceMatch {
        pub(crate) fn at(
            kind: &'static str,
            operation: Option<usize>,
            material: Option<usize>,
            ops: &[Op],
        ) -> Self {
            use std::fmt::Write;
            let shader_sources = operation
                .and_then(|i| ops.get(i))
                .into_iter()
                .filter_map(|op| match op {
                    Op::Launch(launch) => Some(launch.diagnostic_sources()),
                    _ => None,
                })
                .flatten()
                .take(6)
                .map(|hash| {
                    let mut value = String::with_capacity(64);
                    for byte in hash {
                        write!(&mut value, "{byte:02x}").unwrap();
                    }
                    value
                })
                .collect();
            Self {
                source: 0,
                operation,
                material,
                kind,
                shader_sources,
            }
        }
    }

    pub(crate) fn ops_match(ops: &[Op], query: &impl ResourceQuery) -> Option<ResourceMatch> {
        for (index, op) in ops.iter().enumerate() {
            if let Op::Launch(launch) = op {
                if launch
                    .physical_accesses()
                    .iter()
                    .any(|r| query.physical(r.address, r.size))
                {
                    return Some(ResourceMatch::at("physical_access", Some(index), None, ops));
                }
                if let Some((material, owner)) = launch
                    .materials()
                    .iter()
                    .flatten()
                    .enumerate()
                    .find(|(_, m)| query.material(m))
                {
                    return Some(ResourceMatch::at(
                        owner.resource_role(query),
                        Some(index),
                        Some(material),
                        ops,
                    ));
                }
            }
            let mut images = ImageFootprint::default();
            images.op(op);
            if images.finish().iter().any(|a| query.surface(&a.surface)) {
                return Some(ResourceMatch::at("operation_image", Some(index), None, ops));
            }
        }
        None
    }
}
pub use diagnostic::ResourceMatch;
pub(crate) use diagnostic::ops_match;

use crate::{
    DescriptorMaterial, Draw, ShaderPacket, Surface, commands::Op, image_footprint::ImageFootprint,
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
