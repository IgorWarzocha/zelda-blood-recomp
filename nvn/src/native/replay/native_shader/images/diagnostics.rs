//! Bounded actual typed facts, rendered only after compilation fails.
use super::*;

pub(in crate::native::replay::native_shader) fn compile_failure_facts(
    spec: &n::Specialization,
) -> String {
    use std::fmt::Write;
    let mut facts =
        String::from("immutable native image/sampler specialization at compilation failure:\n");
    for image in spec.images.iter().take(255) {
        let kept = image.instructions.len().min(16);
        let _ = writeln!(
            facts,
            "binding={} count={} kind={:?} shape={:?} component={:?} arrayed={} multisampled={} physical_depth={} format={:#x} access={:#x} swizzle={:?} instructions={:x?} omitted_instructions={}",
            image.binding,
            image.count,
            image.kind,
            image.shape,
            image.component,
            image.arrayed,
            image.multisampled,
            image.depth,
            image.format,
            image.access,
            image.texel_swizzle,
            &image.instructions[..kept],
            image.instructions.len() - kept
        );
    }
    for sampler in spec.samplers.iter().take(8) {
        let kept = sampler.address_modes.len().min(16);
        let _ = writeln!(
            facts,
            "sampler_binding={} count={} address_modes={:?} omitted_address_modes={}",
            sampler.binding,
            sampler.count,
            &sampler.address_modes[..kept],
            sampler.address_modes.len() - kept
        );
    }
    let _ = write!(
        facts,
        "image_groups={} omitted_image_groups={} sampler_groups={} omitted_samplers={}; declared typed facts, not proof of an executed descriptor selection",
        spec.images.len(),
        spec.images.len().saturating_sub(255),
        spec.samplers.len(),
        spec.samplers.len().saturating_sub(8)
    );
    facts
}
