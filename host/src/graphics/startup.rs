//! Asset-owned preparation on the device that would execute the guest.
use super::{BootFault, fault, guest_shaders, native_backend::GuestDevice, native_window::Screen};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) fn prepare_selected_originals(
    guest: &mut GuestDevice,
    root: &Path,
    sources: &[[u8; 32]],
    cancel: Option<PathBuf>,
) -> Result<bool, BootFault> {
    let mut compute_sources = Vec::new();
    let mut graphics_sources = HashSet::new();
    for id in sources {
        let source = shader::native::Source::load_original(root, id).map_err(fault)?;
        if source.info().map_err(fault)?.stage == shader::native::Stage::Compute {
            compute_sources.push(*id);
        } else {
            graphics_sources.insert(*id);
        }
    }
    let mut screen = Screen::new("Preparing selected original shader products", cancel);
    let result = (|| {
        let mut complete = true;
        if !graphics_sources.is_empty() {
            let target = guest_shaders::archive_target(guest.device.caps());
            let started = Instant::now();
            let stages = shader_prep::prepare_selected_archive_stages(
                root,
                target,
                &graphics_sources,
                |phase, done, total| {
                    screen
                        .show(&mut guest.renderer, phase, done, total)
                        .map_err(|error| error.to_string())
                },
            )
            .map_err(fault)?;
            eprintln!(
                "nvn: archive stage products scope=selected programs={} declarations={} sources={} \
                 products={} typed={} unavailable={} candidate_products={} candidate_unavailable={} \
                 elapsed_ms={} no_title_coverage=true",
                stages.declared_programs,
                stages.declared_stages,
                stages.sources,
                stages.products,
                stages.requires_runtime_specialization,
                stages.unavailable,
                stages.candidate_products,
                stages.candidate_unavailable,
                started.elapsed().as_millis(),
            );
            complete &= guest.shaders.prepare_archive_libraries(
                &guest.device,
                root,
                target,
                &stages,
                |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
            )? && stages.libraries.candidates().len()
                + stages.libraries.paired_candidate_sources()
                == stages.sources
                && stages.candidate_unavailable == 0;
        }
        if !compute_sources.is_empty() {
            let compute = guest.shaders.prepare_archive_compute(
                &guest.device,
                root,
                &compute_sources,
                |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
            )?;
            eprintln!(
                "nvn: archive driver compute scope=selected candidates={} cache_hits={} created={} \
                 shared_product={} declined={} failed={} elapsed_ms={} no_title_coverage=true",
                compute_sources.len(),
                compute.cache_hits,
                compute.created,
                compute.shared,
                compute.declined,
                compute.failed,
                compute.elapsed_ms,
            );
            complete &= compute.declined == 0 && compute.failed == 0;
        }
        Ok::<_, BootFault>(complete)
    })();
    let finished = screen.finish(&mut guest.renderer);
    let complete = result?;
    finished?;
    Ok(complete)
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
