//! Separate heap admission/cache lifetime from queue ownership and installation.
use super::*;
use std::sync::atomic::AtomicBool;

pub(super) fn run<J: NativeComputeJob>(
    logical: &crate::gpu::logical::Logical,
    job: &J,
    cancel: &AtomicBool,
    progress: &mut super::progress::Attempt<'_>,
    graphics_compile: &impl Fn(
        &graphics::GraphicsPipelinePreparation,
        NativePipelineOptions,
    ) -> Result<graphics::PreparedNative, Error>,
) -> Result<Compiled, Error> {
    // SPIR-V words expand into driver IR; reserve transient compilation, not
    // installed GPU memory. Shared headroom also covers cold CPU compilation.
    let estimate = platform::memory::CompilationPermit::driver_estimate(job.spirv_words());
    let _permit =
        platform::memory::CompilationPermit::acquire(estimate, false, cancel).map_err(|error| {
            eprintln!("vk: native compilation memory admission failed: {error}");
            Error::Memory
        })?;
    progress.admitted();
    if let Some(recipe) = job.graphics() {
        return graphics_compile(recipe, job.options()).map(Compiled::Graphics);
    }
    let shard = if let Some(key) = job.artifact_fingerprint() {
        logical.pipeline_cache.artifact(&logical.device, &key)?
    } else {
        logical.pipeline_cache.shader_artifact(
            &logical.device,
            [(ash::vk::ShaderStageFlags::COMPUTE, job.spirv())],
        )?
    };
    let result = create_program(
        logical,
        shard.cache(),
        job.spirv(),
        job.bindings(),
        job.options(),
    )
    .map(Compiled::Compute);
    // Save/destroy this one cache only after native creation returned. The
    // resulting Program owns the executable independently of its cache.
    drop(shard);
    result
}
