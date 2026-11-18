//! The validated ordered entries are the key storage, not a second slot list.
use super::{
    super::descriptors::{ResolvedBuffer, ResolvedDescriptors, ResolvedImage},
    Plan,
};
use crate::{Error, gpu::resource_identity::Identity};
use ash::vk;
use std::hash::{Hash, Hasher};

#[derive(Eq, PartialEq, Hash)]
struct BufferKey {
    slot: (u32, u32, vk::DescriptorType),
    owner: Identity,
    handle: vk::Buffer,
    offset: u64,
    range: u64,
    address: Option<u64>,
}

impl From<&ResolvedBuffer> for BufferKey {
    fn from(entry: &ResolvedBuffer) -> Self {
        Self {
            slot: entry.slot,
            owner: entry.identity,
            handle: entry.info.buffer,
            offset: entry.info.offset,
            range: entry.info.range,
            address: entry.heap_address,
        }
    }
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

impl From<&ResolvedImage> for ImageKey {
    fn from(entry: &ResolvedImage) -> Self {
        Self {
            slot: entry.slot,
            view: entry.view_identity,
            sampler: entry.sampler_identity,
            image_view: entry.info.image_view,
            sampler_handle: entry.info.sampler,
            texel: entry.texel,
            layout: entry.info.image_layout,
        }
    }
}

pub(super) struct Key {
    plan: Plan,
    pub(super) buffers: Vec<ResolvedBuffer>,
    pub(super) images: Vec<ResolvedImage>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        // Logical source IDs and shader access intent are not descriptor bytes.
        self.plan == other.plan
            && self
                .buffers
                .iter()
                .map(BufferKey::from)
                .eq(other.buffers.iter().map(BufferKey::from))
            && self
                .images
                .iter()
                .map(ImageKey::from)
                .eq(other.images.iter().map(ImageKey::from))
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.plan.hash(state);
        self.buffers.len().hash(state);
        for entry in &self.buffers {
            BufferKey::from(entry).hash(state);
        }
        self.images.len().hash(state);
        for entry in &self.images {
            ImageKey::from(entry).hash(state);
        }
    }
}

impl Key {
    pub(super) fn new(plan: &Plan, resolved: ResolvedDescriptors) -> Result<Self, Error> {
        if resolved
            .buffers
            .iter()
            .any(|entry| entry.heap_address.is_none())
        {
            return Err(Error::Memory);
        }
        Ok(Self {
            plan: plan.clone(),
            buffers: resolved.buffers,
            images: resolved.images,
        })
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.buffers.capacity() * std::mem::size_of::<ResolvedBuffer>()
            + self.images.capacity() * std::mem::size_of::<ResolvedImage>()
            + self
                .plan
                .stages
                .iter()
                .map(|stage| {
                    std::mem::size_of::<super::StagePlan>()
                        + stage.bindings.len() * std::mem::size_of::<super::Binding>()
                })
                .sum::<usize>()
    }
}
