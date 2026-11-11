//! Native descriptor bits belong to the exact immutable image-view facts.
use crate::{
    Error,
    gpu::descriptor_heap::{Bytes, Heap, ImageInfo, ResourceInfo},
};
use ash::vk;

pub(in crate::gpu::game::graphics) fn descriptors(
    heap: &Heap,
    device: &ash::Device,
    view: &vk::ImageViewCreateInfo<'_>,
    usage: vk::ImageUsageFlags,
) -> Result<[Option<Bytes>; 4], Error> {
    let mut out = std::array::from_fn(|_| None);
    for (index, kind, required) in [
        (
            0,
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::ImageUsageFlags::SAMPLED,
        ),
        (
            1,
            vk::DescriptorType::STORAGE_IMAGE,
            vk::ImageUsageFlags::STORAGE,
        ),
    ] {
        if !usage.contains(required) {
            continue;
        }
        for feedback in [false, true] {
            if feedback && !usage.contains(vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT) {
                continue;
            }
            let layout = if feedback {
                vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT
            } else {
                vk::ImageLayout::GENERAL
            };
            let image = ImageInfo::new(view, layout);
            let mut bytes = Bytes::new(heap.properties.image_size)?;
            heap.resource(
                device,
                &ResourceInfo::new(kind, &image),
                bytes.as_mut_slice(),
            )?;
            out[index + if feedback { 2 } else { 0 }] = Some(bytes);
        }
    }
    Ok(out)
}
