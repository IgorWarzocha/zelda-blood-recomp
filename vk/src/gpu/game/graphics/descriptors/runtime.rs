//! Resolve native heap runtime-array occupancy before ordinary validation.
use super::*;
use std::{borrow::Cow, collections::HashMap};

pub(super) fn counts<'a>(
    owner: &GameRenderer,
    declared: &'a [DescriptorBinding],
    images: &[ImageBinding],
    limits: &vk::PhysicalDeviceLimits,
    validation: &mut Validation,
) -> Cow<'a, [DescriptorBinding]> {
    if !declared.iter().any(|binding| binding.count == 0) {
        return Cow::Borrowed(declared);
    }
    let enabled = owner.logical.native_bindless
        && owner
            .logical
            .native_graphics
            .as_ref()
            .is_some_and(|device| {
                !device.diagnostic_sets
                    && device.heap.properties.max_push_data
                        >= super::super::super::native::NATIVE_HEAP_END
            });
    let legal = enabled
        && declared
            .iter()
            .all(|binding| binding.count != 0 || binding.kind == vk::DescriptorType::SAMPLED_IMAGE);
    validation.require(
        legal,
        Error::Unsupported,
        format_args!("runtime descriptor counts require enabled native heap sampled arrays"),
    );
    if !legal {
        return Cow::Borrowed(declared);
    }
    let mut counts: HashMap<u32, u32> = declared
        .iter()
        .filter(|binding| binding.count == 0)
        .map(|binding| (binding.binding, 0))
        .collect();
    for image in images {
        if let Some(count) = counts.get_mut(&image.binding) {
            *count = (*count).max(image.element.saturating_add(1));
        }
    }
    let limit = limits
        .max_per_stage_descriptor_sampled_images
        .min(limits.max_descriptor_set_sampled_images);
    let mut effective = declared.to_vec();
    for binding in &mut effective {
        if binding.count != 0 {
            continue;
        }
        let count = counts[&binding.binding];
        let bounded = count > 1 && count <= limit && u64::from(count) <= images.len() as u64;
        validation.require(
            bounded,
            Error::Pipeline,
            format_args!(
                "runtime sampled binding={} count={count} limit={limit} supplied={}",
                binding.binding,
                images.len(),
            ),
        );
        // Invalid element indices must not create an enormous validation loop.
        // Duplicates, holes, wrong kinds and resource ownership are checked by
        // the same complete-array validators as every exact binding below.
        binding.count = if bounded { count } else { 0 };
    }
    let sampled = |binding: &&DescriptorBinding| {
        matches!(
            binding.kind,
            vk::DescriptorType::SAMPLED_IMAGE
                | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                | vk::DescriptorType::UNIFORM_TEXEL_BUFFER
        )
    };
    let total: u64 = effective
        .iter()
        .filter(sampled)
        .map(|b| u64::from(b.count))
        .sum();
    validation.require(
        total <= u64::from(limits.max_descriptor_set_sampled_images),
        Error::Unsupported,
        format_args!("live sampled descriptor total={total} exceeds device set limit"),
    );
    for stage in [
        vk::ShaderStageFlags::VERTEX,
        vk::ShaderStageFlags::TESSELLATION_CONTROL,
        vk::ShaderStageFlags::TESSELLATION_EVALUATION,
        vk::ShaderStageFlags::GEOMETRY,
        vk::ShaderStageFlags::FRAGMENT,
        vk::ShaderStageFlags::TASK_EXT,
        vk::ShaderStageFlags::MESH_EXT,
    ] {
        let count: u64 = effective
            .iter()
            .filter(sampled)
            .filter(|binding| binding.stages.contains(stage))
            .map(|binding| u64::from(binding.count))
            .sum();
        validation.require(
            count <= u64::from(limits.max_per_stage_descriptor_sampled_images),
            Error::Unsupported,
            format_args!(
                "live sampled descriptors stage={stage:?} count={count} exceeds device stage limit"
            ),
        );
    }
    Cow::Owned(effective)
}
