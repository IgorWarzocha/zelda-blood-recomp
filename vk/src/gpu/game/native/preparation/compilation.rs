//! Separate heap admission/cache lifetime from queue ownership and installation.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn run<J: NativeComputeJob>(
    logical: &crate::gpu::logical::Logical,
    job: &J,
    worker_ceiling: usize,
    cancel: &AtomicBool,
    progress: &mut super::progress::Attempt<'_>,
    graphics_compile: &impl Fn(
        &graphics::GraphicsPipelinePreparation,
        NativePipelineOptions,
    ) -> Result<graphics::PreparedNative, Error>,
) -> Result<Compiled, Error> {
    let options = job.options();
    if cancel.load(Ordering::Acquire) {
        return Err(Error::ShutDown);
    }
    if options.cache_only && !logical.pipeline_cache_control {
        return Err(Error::PipelineCompileRequired);
    }
    // Cache-only creation forbids driver compilation. It needs no cold-driver
    // heap reservation, just like direct native cache probes; reserving one
    // would make optional hits/misses compete with required compilation.
    let mut permit = if options.cache_only {
        None
    } else {
        Some(admit(job, worker_ceiling, cancel)?)
    };
    progress.admitted();
    job.driver_started();
    let mut activity = Activity {
        job,
        success: false,
    };
    let result = create(logical, job, graphics_compile);
    activity.success = result.is_ok();
    if result.is_ok()
        && let Some(permit) = &mut permit
    {
        permit.driver_completed();
    }
    result
}

struct Activity<'a, J: NativeComputeJob> {
    job: &'a J,
    success: bool,
}

impl<J: NativeComputeJob> Drop for Activity<'_, J> {
    fn drop(&mut self) {
        self.job.driver_returned(self.success);
    }
}

fn create<J: NativeComputeJob>(
    logical: &crate::gpu::logical::Logical,
    job: &J,
    graphics_compile: &impl Fn(
        &graphics::GraphicsPipelinePreparation,
        NativePipelineOptions,
    ) -> Result<graphics::PreparedNative, Error>,
) -> Result<Compiled, Error> {
    let options = job.options();
    if let Some(recipe) = job.graphics() {
        return graphics_compile(recipe, options).map(Compiled::Graphics);
    }
    let shard = if let Some(key) = job.artifact_fingerprint() {
        logical.pipeline_cache.artifact(&logical.device, &key)?
    } else {
        logical.pipeline_cache.shader_artifact(
            &logical.device,
            [(ash::vk::ShaderStageFlags::COMPUTE, job.spirv())],
        )?
    };
    let result = create_program(logical, shard.cache(), job.spirv(), job.bindings(), options)
        .map(Compiled::Compute);
    // Save/destroy this one cache only after native creation returned. The
    // resulting Program owns the executable independently of its cache.
    drop(shard);
    result
}

fn admit<J: NativeComputeJob>(
    job: &J,
    worker_ceiling: usize,
    cancel: &AtomicBool,
) -> Result<platform::memory::CompilationPermit, Error> {
    // SPIR-V words expand into driver IR; reserve transient compilation, not
    // installed GPU memory. Shared headroom also covers cold CPU compilation.
    let waiting_since = std::time::Instant::now();
    let mut last_report = None;
    let kind = if job.graphics().is_some() {
        platform::memory::DriverKind::Graphics
    } else {
        platform::memory::DriverKind::Compute
    };
    let (ceiling, required) = job.live_admission().unwrap_or((worker_ceiling, true));
    let mut request = platform::memory::DriverAdmissionRequest::for_pipeline(
        job.spirv_words(),
        kind,
        ceiling,
        required,
    );
    loop {
        if let Some((_, required)) = job.live_admission() {
            request.set_required(required);
        }
        let admission = request.poll(cancel).map_err(|error| {
            eprintln!("vk: native compilation memory admission failed: {error}");
            Error::Memory
        })?;
        match admission {
            platform::memory::DriverAdmission::Granted(permit) => return Ok(permit),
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
                job.driver_memory_pressure(wait.pressure_bytes());
                // A permit return or priority handoff wakes the same request.
                // Timeout still observes cancellation/external headroom; only
                // the next authoritative poll may admit native creation.
                request.wait_for_change(cancel).map_err(|error| {
                    eprintln!("vk: native compilation admission wait failed: {error}");
                    Error::Memory
                })?;
            }
        }
    }
}
