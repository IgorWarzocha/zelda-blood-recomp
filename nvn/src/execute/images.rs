//! Merge all aliases of one launch before choosing its image dependencies.
use super::{Action, Pipeline, ShaderPacket};
use crate::{
    Surface, WeakSurface,
    output::{AttachmentSlot, AttachmentStores},
};
use ash::vk;
use std::{collections::HashMap, sync::Arc};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(crate) struct ImageUse {
    pub(crate) surface: Surface,
    pub(crate) stages: P,
    pub(crate) access: A,
    pub(crate) shader_read: bool,
    pub(crate) attachment_only: bool,
    pub(crate) guest_write: bool,
}

/// A physical role is stable across wrapper lifetimes, not across an image
/// incarnation. Holding it does not keep an image or its bytes alive.
pub(crate) struct ImageRole {
    image: WeakSurface,
    stages: P,
    access: A,
    shader_read: bool,
    attachment_only: bool,
    guest_write: bool,
}

impl ImageRole {
    pub(crate) fn capture(row: &ImageUse) -> Self {
        Self {
            image: row.surface.downgrade(),
            stages: row.stages,
            access: row.access,
            shader_read: row.shader_read,
            attachment_only: row.attachment_only,
            guest_write: row.guest_write,
        }
    }

    pub(super) fn restore(&self) -> Option<ImageUse> {
        Some(ImageUse {
            surface: self.image.upgrade()?,
            stages: self.stages,
            access: self.access,
            shader_read: self.shader_read,
            attachment_only: self.attachment_only,
            guest_write: self.guest_write,
        })
    }

    pub(crate) fn matches(&self, row: &ImageUse) -> bool {
        self.image.matches(&row.surface)
            && self.stages == row.stages
            && self.access == row.access
            && self.shader_read == row.shader_read
            && self.attachment_only == row.attachment_only
            && self.guest_write == row.guest_write
    }

    pub(crate) fn expired(&self) -> bool {
        !self.image.is_live()
    }
}

impl ImageUse {
    pub(crate) fn writes(&self) -> bool {
        self.access.intersects(
            A::SHADER_STORAGE_WRITE | A::COLOR_ATTACHMENT_WRITE | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
        )
    }
}

#[derive(Default)]
struct Uses {
    indices: HashMap<vk::Image, usize>,
    rows: Vec<ImageUse>,
}

impl Uses {
    fn add(
        &mut self,
        surface: &Surface,
        stages: P,
        access: A,
        shader_read: bool,
        attachment_only: bool,
        guest_write: bool,
    ) -> usize {
        use std::collections::hash_map::Entry;
        match self.indices.entry(surface.0.handle) {
            Entry::Occupied(entry) => {
                let index = *entry.get();
                let old = &mut self.rows[index];
                old.stages |= stages;
                old.access |= access;
                old.shader_read &= shader_read;
                old.attachment_only &= attachment_only;
                old.guest_write |= guest_write;
                index
            }
            Entry::Vacant(entry) => {
                let index = self.rows.len();
                entry.insert(index);
                self.rows.push(ImageUse {
                    surface: surface.clone(),
                    stages,
                    access,
                    shader_read,
                    attachment_only,
                    guest_write,
                });
                index
            }
        }
    }

    fn requires_store(&mut self, index: usize, aspect: vk::ImageAspectFlags) -> bool {
        let use_ = &mut self.rows[index];
        if !use_.writes() {
            return false;
        }
        // A storage writer or another aliased attachment also requires this
        // attachment's physical STORE write, even when its pipeline masks writes.
        use_.access |= if aspect == vk::ImageAspectFlags::COLOR {
            A::COLOR_ATTACHMENT_WRITE
        } else {
            A::DEPTH_STENCIL_ATTACHMENT_WRITE
        };
        true
    }
}

pub(super) fn collect(
    pipeline: &Pipeline,
    packet: &ShaderPacket,
    action: &Action,
) -> (Arc<[ImageUse]>, AttachmentStores) {
    let mut uses = Uses::default();
    let mut stores = AttachmentStores::default();
    let shaders = super::buffers::shader_stages(pipeline.0.stages);
    for material in packet.materials.iter().flatten() {
        for surface in material.read_surfaces() {
            uses.add(
                surface,
                shaders,
                A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ,
                true,
                false,
                false,
            );
        }
        for surface in material.written_surfaces() {
            uses.add(
                surface,
                shaders,
                A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                false,
                false,
                true,
            );
        }
    }
    if let Action::Draw(draw) = action {
        if let Some(rate) = &draw.rate {
            uses.add(
                rate.source().surface(),
                P::COMPUTE_SHADER,
                A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ,
                true,
                false,
                false,
            );
        }
        let output = pipeline.0.output.as_ref().unwrap();
        let mut slots = [(AttachmentSlot::Depth, 0); u64::BITS as usize + 2];
        let mut slot_count = 0;
        output.attachment_slots(draw, |slot, view, write| {
            let represented = slot.represented();
            let physical_write = write || !represented;
            let (stages, read, written) = if slot.aspect() == vk::ImageAspectFlags::COLOR {
                (
                    P::COLOR_ATTACHMENT_OUTPUT,
                    A::COLOR_ATTACHMENT_READ,
                    A::COLOR_ATTACHMENT_WRITE,
                )
            } else {
                (
                    P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                    A::DEPTH_STENCIL_ATTACHMENT_READ,
                    A::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )
            };
            let index = uses.add(
                view.surface(),
                stages,
                read | if physical_write { written } else { A::empty() },
                false,
                true,
                write,
            );
            // Writers already carry the physical STORE access for their aspect.
            if !physical_write {
                slots[slot_count] = (slot, index);
                slot_count += 1;
            }
        });
        // Decide only after every admitted writer has joined the canonical use.
        // Even different views/aspects of one image conservatively share a writer.
        // LOAD remains a real attachment read under NONE; it is never shader-only.
        for &(slot, index) in &slots[..slot_count] {
            if !uses.requires_store(index, slot.aspect()) {
                stores.retain_readonly(slot);
            }
        }
    }
    (uses.rows.into(), stores)
}
