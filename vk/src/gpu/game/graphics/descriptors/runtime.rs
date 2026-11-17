//! Resolve native heap runtime-array occupancy before ordinary validation.
use super::*;
use std::{borrow::Cow, collections::HashMap};

// Native sampler handles have twelve bits. Keep this renderer-side bound in
// step with the compiler's MAX_RUNTIME_SAMPLER_COUNT without a compiler dependency.
const MAX_RUNTIME_SAMPLER_COUNT: u32 = 1 << 12;

pub(in crate::gpu::game::graphics) fn enabled(logical: &crate::gpu::logical::Logical) -> bool {
    logical.native_bindless
        && logical.native_graphics.as_ref().is_some_and(|device| {
            !device.diagnostic_sets
                && device.heap.properties.max_push_data
                    >= super::super::super::native::NATIVE_HEAP_END
        })
}

pub(in crate::gpu::game::graphics) fn supported_kind(kind: vk::DescriptorType) -> bool {
    matches!(
        kind,
        vk::DescriptorType::SAMPLED_IMAGE | vk::DescriptorType::SAMPLER
    )
}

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
    let legal = enabled(&owner.logical)
        && declared
            .iter()
            .all(|binding| binding.count != 0 || supported_kind(binding.kind));
    validation.require(
        legal,
        Error::Unsupported,
        format_args!(
            "runtime descriptor counts require enabled native heap sampled/sampler arrays"
        ),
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
    let mut effective = declared.to_vec();
    for binding in &mut effective {
        if binding.count != 0 {
            continue;
        }
        let limit = if binding.kind == vk::DescriptorType::SAMPLER {
            limits
                .max_per_stage_descriptor_samplers
                .min(limits.max_descriptor_set_samplers)
                .min(MAX_RUNTIME_SAMPLER_COUNT)
        } else {
            limits
                .max_per_stage_descriptor_sampled_images
                .min(limits.max_descriptor_set_sampled_images)
        };
        let count = counts[&binding.binding];
        let bounded = count > 1 && count <= limit && u64::from(count) <= images.len() as u64;
        validation.require(
            bounded,
            Error::Pipeline,
            format_args!(
                "runtime binding={} kind={:?} count={count} limit={limit} supplied={}",
                binding.binding,
                binding.kind,
                images.len(),
            ),
        );
        // Invalid indices cannot create an enormous validation loop. The
        // ordinary complete-array validators still reject holes, duplicates,
        // wrong kinds and missing owners before any descriptor bytes are written.
        binding.count = if bounded { count } else { 0 };
    }
    let sampled: &[vk::DescriptorType] = &[
        vk::DescriptorType::SAMPLED_IMAGE,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
        vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
    ];
    let samplers: &[vk::DescriptorType] = &[
        vk::DescriptorType::SAMPLER,
        vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
    ];
    for (name, kinds, set_limit, stage_limit) in [
        (
            "sampled",
            sampled,
            limits.max_descriptor_set_sampled_images,
            limits.max_per_stage_descriptor_sampled_images,
        ),
        (
            "sampler",
            samplers,
            limits.max_descriptor_set_samplers,
            limits.max_per_stage_descriptor_samplers,
        ),
    ] {
        let total: u64 = effective
            .iter()
            .filter(|binding| kinds.contains(&binding.kind))
            .map(|binding| u64::from(binding.count))
            .sum();
        validation.require(
            total <= u64::from(set_limit),
            Error::Unsupported,
            format_args!(
                "live {name} descriptor total={total} exceeds device set limit={set_limit}"
            ),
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
                .filter(|binding| kinds.contains(&binding.kind))
                .filter(|binding| binding.stages.contains(stage))
                .map(|binding| u64::from(binding.count))
                .sum();
            validation.require(
                count <= u64::from(stage_limit),
                Error::Unsupported,
                format_args!(
                    "live {name} descriptors stage={stage:?} count={count} exceeds device stage limit={stage_limit}"
                ),
            );
        }
    }
    Cow::Owned(effective)
}
