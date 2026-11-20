//! Immutable resource receipts shared by every pipeline using this material.
use super::{Descriptor, DescriptorValue};
use crate::{PhysicalUse, Surface, TextureAccess, image_footprint::ImageFootprint};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone)]
pub struct DescriptorMaterial(Arc<Material>);

struct Material {
    descriptors: Box<[Descriptor]>,
    textures: Vec<TextureAccess>,
    texture_writers: Vec<usize>,
    surfaces: Arc<[Surface]>,
    first_writer: usize,
    buffers: Vec<PhysicalUse>,
}

impl DescriptorMaterial {
    pub fn new(descriptors: Vec<Descriptor>) -> Self {
        let mut textures = ImageFootprint::default();
        let mut surfaces = HashMap::new();
        let mut buffers = Vec::new();
        for d in &descriptors {
            match &d.value {
                DescriptorValue::Texture(view) | DescriptorValue::Combined(view, _) => {
                    textures.view(view, None, u32::MAX, view.info().aspects, d.write, false);
                    surfaces
                        .entry(view.surface().identity())
                        .and_modify(|(_, w): &mut (_, bool)| *w |= d.write)
                        .or_insert_with(|| (view.surface().clone(), d.write));
                }
                DescriptorValue::Buffer(range) => buffers.push(PhysicalUse {
                    range: range.clone(),
                    write: d.write,
                }),
                _ => {}
            }
        }
        let mut surfaces: Vec<_> = surfaces.into_values().collect();
        surfaces.sort_unstable_by_key(|(_, w)| *w);
        let first_writer = surfaces.partition_point(|(_, w)| !w);
        let textures = textures.finish();
        let texture_writers = textures
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.write.then_some(i))
            .collect();
        Self(Arc::new(Material {
            descriptors: descriptors.into_boxed_slice(),
            textures,
            texture_writers,
            surfaces: surfaces.into_iter().map(|(surface, _)| surface).collect(),
            first_writer,
            buffers,
        }))
    }

    pub fn descriptors(&self) -> &[Descriptor] {
        &self.0.descriptors
    }

    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub fn lifetime_key(&self) -> (usize, std::sync::Weak<dyn Send + Sync>) {
        (
            self.identity(),
            Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }

    pub fn texture_accesses(&self) -> &[TextureAccess] {
        &self.0.textures
    }

    pub fn texture_writes(&self) -> impl ExactSizeIterator<Item = &TextureAccess> {
        self.0.texture_writers.iter().map(|&i| &self.0.textures[i])
    }

    pub(crate) fn surfaces(&self) -> &Arc<[Surface]> {
        &self.0.surfaces
    }

    pub(crate) fn read_surfaces(&self) -> &[Surface] {
        &self.0.surfaces[..self.0.first_writer]
    }

    pub(crate) fn written_surfaces(&self) -> &[Surface] {
        &self.0.surfaces[self.0.first_writer..]
    }

    pub(crate) fn buffers(&self) -> &[PhysicalUse] {
        &self.0.buffers
    }
}
