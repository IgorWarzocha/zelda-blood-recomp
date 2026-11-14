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
    let waiting_since = std::time::Instant::now();
    let mut last_report = None;
    let mut request = platform::memory::DriverAdmissionRequest::new(job.spirv_words());
    let _permit = loop {
        let admission = request.poll(cancel).map_err(|error| {
            eprintln!("vk: native compilation memory admission failed: {error}");
            Error::Memory
        })?;
        match admission {
            platform::memory::DriverAdmission::Granted(permit) => break permit,
            platform::memory::DriverAdmission::Waiting(wait) => {
                if last_report.is_none_or(|at: std::time::Instant| at.elapsed().as_secs() >= 5) {
                    eprintln!(
                        "vk: native driver credit wait id={} words={} elapsed_ms={} {wait:?}; owner reclamation requested, driver not entered",
                        job.id(),
                        job.spirv_words(),
                        waiting_since.elapsed().as_millis()
                    );
                    last_report = Some(std::time::Instant::now());
                }
                job.driver_memory_pressure(wait.required_bytes());
                // Admission polling is cancellation-bounded, not a deadline for
                // external pressure or permission to enter the driver early.
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    };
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
