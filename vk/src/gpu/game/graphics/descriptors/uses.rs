//! Carry one operation's validated declaration matches into hazards and publication.
use super::*;
use crate::gpu::game::dependencies::{Access, shader_stages};
use std::collections::HashSet;

#[derive(Default)]
pub(in crate::gpu::game) struct Uses {
    pub(in crate::gpu::game) accesses: Vec<Access>,
    texels: Vec<(u64, u64, u64)>,
    written_views: Vec<u64>,
    readonly: u64,
    writers: u64,
}

impl GameRenderer {
    /// Call only after the owning validation succeeds. Keep this result local
    /// to that draw/dispatch; it is not a resource-validity cache across calls.
    pub(in crate::gpu::game::graphics) fn descriptor_uses(
        &self,
        resolved: &ResolvedDescriptors,
    ) -> Result<Uses, Error> {
        let mut uses = Uses {
            accesses: Vec::with_capacity(resolved.buffers.len() + resolved.images.len()),
            ..Uses::default()
        };
        for entry in resolved.buffers.iter() {
            uses.accesses.push(self.buffer_range_access(
                entry.source,
                entry.info.offset,
                entry.info.range,
                shader_stages(entry.stages),
                entry.slot.2 == vk::DescriptorType::STORAGE_BUFFER,
            ));
        }
        let mut written = HashSet::new();
        for entry in resolved.images.iter() {
            let kind = entry.slot.2;
            if kind == vk::DescriptorType::SAMPLER {
                continue;
            }
            let Some(view) = entry.source.0 else {
                continue;
            };
            let stage = shader_stages(entry.stages);
            if super::super::texel::is_texel(kind) {
                let (buffer, offset, size) = self.texel_buffer_range(view)?;
                uses.texels.push((buffer, offset, size));
                uses.accesses.push(self.buffer_range_access(
                    buffer,
                    offset,
                    size,
                    stage,
                    entry.storage_write,
                ));
            } else {
                uses.accesses
                    .push(self.image_access(view, stage, entry.storage_write));
                if kind == vk::DescriptorType::STORAGE_IMAGE {
                    if entry.storage_write {
                        uses.writers += 1;
                        if written.insert(view) {
                            uses.written_views.push(view);
                        }
                    } else {
                        uses.readonly += 1;
                    }
                }
            }
        }
        Ok(uses)
    }
}

impl Uses {
    pub(in crate::gpu::game::graphics) fn aliases_attachment(
        &self,
        graphics: &super::super::Graphics,
        written: &[(u64, u32, u32, vk::ImageAspectFlags)],
    ) -> bool {
        written.iter().any(|&(id, ..)| {
            let target = graphics.images[&id].handle;
            self.accesses
                .iter()
                .any(|access| access.image() == Some(target))
        })
    }

    pub(in crate::gpu::game) fn note_texels(&self, owner: &mut GameRenderer) -> Result<(), Error> {
        owner.note_buffer_ranges(self.texels.iter().copied())
    }

    pub(in crate::gpu::game) fn written_images(
        &self,
        owner: &mut GameRenderer,
    ) -> Result<(), Error> {
        for &view in &self.written_views {
            owner.storage_image_written(view)?;
        }
        super::lifetime::record_accesses(
            self.readonly,
            self.writers,
            self.written_views.len() as u64,
        );
        Ok(())
    }
}
