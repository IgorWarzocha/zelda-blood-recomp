//! Asset-owned preparation on the device that would execute the guest.
use super::{BootFault, fault, guest_shaders, native_backend::GuestDevice, native_window::Screen};
use std::path::{Path, PathBuf};

pub(super) fn prepare_selected_compute(
    guest: &mut GuestDevice,
    root: &Path,
    sources: &[[u8; 32]],
    cancel: Option<PathBuf>,
) -> Result<bool, BootFault> {
    let mut screen = Screen::new("Preparing selected compute pipelines", cancel);
    let result = guest.shaders.prepare_archive_compute(
        &guest.device,
        root,
        sources,
        |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
    );
    let finished = screen.finish(&mut guest.renderer);
    let compute = result?;
    finished?;
    eprintln!(
        "nvn: archive driver compute scope=selected candidates={} cache_hits={} created={} \
         shared_product={} declined={} failed={} elapsed_ms={} no_title_coverage=true",
        sources.len(),
        compute.cache_hits,
        compute.created,
        compute.shared,
        compute.declined,
        compute.failed,
        compute.elapsed_ms,
    );
    Ok(compute.declined == 0 && compute.failed == 0)
}

pub(super) fn prepare(
    guest: &mut GuestDevice,
    romfs: &Path,
    cache: &Path,
    root: &Path,
    cancel: Option<PathBuf>,
) -> Result<bool, BootFault> {
    let compiler = shader::native::compiler_identity();
    let target = guest_shaders::archive_target(guest.device.caps());
    let mut screen = Screen::new("Preparing shaders and pipelines", cancel);
    eprintln!("nvn: pipeline preparation PREPARING native=true compiler={compiler} scope=archive");
    let result = (|| {
        let stages =
            shader_prep::prepare_archive_stages(romfs, cache, target, |phase, done, total| {
                screen
                    .show(&mut guest.renderer, phase, done, total)
                    .map_err(|error| error.to_string())
            })
            .map_err(fault)?;
        let compute = guest.shaders.prepare_archive_compute(
            &guest.device,
            root,
            stages.compute_candidates(),
            |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
        )?;
        guest.shaders.prepare_archive_libraries(
            &guest.device,
            root,
            target,
            &stages,
            |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
        )?;
        Ok::<_, BootFault>((stages, compute))
    })();
    let finished = screen.finish(&mut guest.renderer);
    let (stages, compute) = result?;
    finished?;
    eprintln!(
        "nvn: archive driver compute declarations={} candidates={} uncovered_sources={} \
         cache_hits={} created={} shared_product={} declined={} failed={} elapsed_ms={} creation_or_restore_not_residency=true",
        stages.compute_sources,
        stages.compute_candidates().len(),
        stages.compute_sources - stages.compute_candidates().len()
            + compute.declined
            + compute.failed,
        compute.cache_hits,
        compute.created,
        compute.shared,
        compute.declined,
        compute.failed,
        compute.elapsed_ms,
    );
    eprintln!(
        "nvn: pipeline preparation INCOMPLETE native=true compiler={compiler} scope=archive \
         programs={} declarations={} sources={} completed={} products={} \
         runtime_specialization={} unavailable={} candidate_products={} candidate_unavailable={} \
         stage_pass_reused={} \
         uncovered=runtime-specializations,driver-graphics-executables,driver-other-compute",
        stages.declared_programs,
        stages.declared_stages,
        stages.sources,
        stages.completed,
        stages.products,
        stages.requires_runtime_specialization,
        stages.unavailable,
        stages.candidate_products,
        stages.candidate_unavailable,
        stages.reused,
    );
    // This preparation-only path is intentionally not called by ordinary boot
    // until its stage producer and live driver owner can prove full coverage.
    Ok(false)
}
