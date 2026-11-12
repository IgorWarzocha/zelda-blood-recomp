//! Exact resolved resource incarnations, not guest IDs or reusable Vulkan handles.
use super::Plan;
use crate::{
    Error,
    gpu::{
        game::{GameRenderer, graphics::descriptors::ResolvedDescriptors},
        resource_identity::Identity,
    },
};
use ash::vk;

#[derive(Eq, PartialEq, Hash)]
pub(super) struct BufferKey {
    pub slot: (u32, u32, vk::DescriptorType),
    pub owner: Identity,
    pub handle: vk::Buffer,
    pub offset: u64,
    pub range: u64,
    pub address: u64,
}

#[derive(Eq, PartialEq, Hash)]
struct ImageKey {
    slot: (u32, u32, vk::DescriptorType),
    view: Option<Identity>,
    sampler: Option<Identity>,
    image_view: vk::ImageView,
    sampler_handle: vk::Sampler,
    texel: vk::BufferView,
    layout: vk::ImageLayout,
}

#[derive(Eq, PartialEq, Hash)]
pub(super) struct Key {
    plan: Plan,
    pub buffers: Vec<BufferKey>,
    images: Vec<ImageKey>,
}

impl Key {
    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.buffers.capacity() * std::mem::size_of::<BufferKey>()
            + self.images.capacity() * std::mem::size_of::<ImageKey>()
            + self
                .plan
                .stages
                .iter()
                .map(|stage| {
                    std::mem::size_of::<super::StagePlan>()
                        + stage.bindings.capacity() * std::mem::size_of::<super::Binding>()
                })
                .sum::<usize>()
    }
}

impl GameRenderer {
    pub(in crate::gpu::game::graphics::heap) fn heap_snapshot_key(
        &self,
        plan: &Plan,
        resolved: &ResolvedDescriptors,
    ) -> Result<Key, Error> {
        if resolved.buffers.len() != resolved.buffer_keys.len()
            || resolved.buffers.len() != resolved.buffer_sources.len()
            || resolved.images.len() != resolved.image_keys.len()
            || resolved.images.len() != resolved.image_sources.len()
            || resolved.images.len() != resolved.texels.len()
        {
            return Err(Error::Phase);
        }
        let mut buffers = Vec::with_capacity(resolved.buffers.len());
        for ((info, &slot), source) in resolved
            .buffers
            .iter()
            .zip(&resolved.buffer_keys)
            .zip(&resolved.buffer_sources)
        {
            let owner = self.buffers.get(source).ok_or(Error::Missing)?;
            if owner.buffer != info.buffer || info.range == 0 {
                return Err(Error::Phase);
            }
            let base = unsafe {
                self.logical.device.get_buffer_device_address(
                    &vk::BufferDeviceAddressInfo::default().buffer(info.buffer),
                )
            };
            if base == 0 {
                return Err(Error::Memory);
            }
            buffers.push(BufferKey {
                slot,
                owner: owner.identity,
                handle: info.buffer,
                offset: info.offset,
                range: info.range,
                address: base.checked_add(info.offset).ok_or(Error::Memory)?,
            });
        }
        let mut images = Vec::with_capacity(resolved.images.len());
        for (((info, &slot), &(view, sampler)), &texel) in resolved
            .images
            .iter()
            .zip(&resolved.image_keys)
            .zip(&resolved.image_sources)
            .zip(&resolved.texels)
        {
            let view = view
                .filter(|_| slot.2 != vk::DescriptorType::SAMPLER)
                .map(|id| {
                    if super::super::texel::is_texel(slot.2) {
                        self.graphics.texels.get(&id).map(|view| view.identity)
                    } else {
                        self.graphics.views.get(&id).map(|view| view.identity)
                    }
                    .ok_or(Error::Missing)
                })
                .transpose()?;
            let sampler = sampler
                .filter(|_| {
                    matches!(
                        slot.2,
                        vk::DescriptorType::SAMPLER | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                    )
                })
                .map(|id| {
                    self.graphics
                        .samplers
                        .get(&id)
                        .map(|sampler| sampler.identity)
                        .ok_or(Error::Missing)
                })
                .transpose()?;
            images.push(ImageKey {
                slot,
                view,
                sampler,
                image_view: info.image_view,
                sampler_handle: info.sampler,
                texel,
                layout: info.image_layout,
            });
        }
        Ok(Key {
            plan: plan.clone(),
            buffers,
            images,
        })
    }
}
