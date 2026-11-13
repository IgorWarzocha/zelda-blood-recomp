//! Separate heap admission/cache lifetime from queue ownership and installation.
use super::*;
use std::sync::atomic::AtomicBool;

pub(super) fn run<J: NativeComputeJob>(
    logical: &crate::gpu::logical::Logical,
    job: &J,
    cancel: &AtomicBool,
    graphics_compile: &impl Fn(
        &graphics::GraphicsPipelinePreparation,
        NativePipelineOptions,
    ) -> Result<graphics::PreparedNative, Error>,
) -> Result<Compiled, Error> {
    // SPIR-V words expand into driver IR; reserve transient compilation, not
    // installed GPU memory. Shared headroom also covers cold CPU compilation.
    let estimate = (64u64 << 20).saturating_add((job.spirv_words() as u64).saturating_mul(256));
    let _permit =
        platform::memory::CompilationPermit::acquire(estimate, false, cancel).map_err(|error| {
            eprintln!("vk: native compilation memory admission failed: {error}");
            Error::Memory
        })?;
    if let Some(recipe) = job.graphics() {
        return graphics_compile(recipe, job.options()).map(Compiled::Graphics);
    }
    let shard = job
        .artifact_fingerprint()
        .map(|key| logical.pipeline_cache.artifact(&logical.device, &key))
        .transpose()?;
    let cache = shard
        .as_ref()
        .map_or(&logical.pipeline_cache, |shard| shard.cache());
    let result = create_program(logical, cache, job.spirv(), job.bindings(), job.options())
        .map(Compiled::Compute);
    // Save/destroy this one cache only after native creation returned. The
    // resulting Program owns the executable independently of its cache.
    drop(shard);
    result
}
