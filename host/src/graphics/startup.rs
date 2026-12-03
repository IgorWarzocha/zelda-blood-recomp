//! Asset-owned preparation on the device that would execute the guest.
use super::{BootFault, fault, guest_shaders, native_backend::GuestDevice, native_window::Screen};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Instant,
};
mod driver_domains;

pub(super) fn prepare_selected_originals(
    guest: &mut GuestDevice,
    root: &Path,
    sources: &[[u8; 32]],
    cancel: Option<PathBuf>,
) -> Result<bool, BootFault> {
    let selected = sources.iter().copied().collect::<HashSet<_>>();
    let target = guest_shaders::archive_target(guest.device.caps());
    let mut screen = Screen::new("Preparing selected original shader products", cancel);
    let result = (|| {
        let started = Instant::now();
        let stages = shader_prep::prepare_selected_archive_stages(
            root,
            target,
            &selected,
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
        let durable =
            driver_domains::prepare(guest, root, target, &stages, &mut screen, "selected")?;
        Ok::<_, BootFault>(
            durable
                && stages.libraries.candidates().len()
                    + stages.libraries.paired_candidate_sources()
                    == stages.sources - stages.compute_sources
                && stages.compute_candidates().len() == stages.compute_sources
                && stages.candidate_unavailable == 0,
        )
    })();
    let finished = screen.finish(&mut guest.renderer);
    let complete = result?;
    finished?;
    Ok(complete)
}

pub(super) fn prepare(
    guest: &mut GuestDevice,
    romfs: &Path,
    main: Option<&Path>,
    cache: &Path,
    root: &Path,
    cancel: Option<PathBuf>,
) -> Result<bool, BootFault> {
    let compiler = shader::native::compiler_identity();
    let target = guest_shaders::archive_target(guest.device.caps());
    let scope = if main.is_some() {
        "title"
    } else {
        "archive-only"
    };
    let mut screen = Screen::new("Preparing shaders and pipelines", cancel);
    eprintln!("nvn: pipeline preparation PREPARING native=true compiler={compiler} scope={scope}");
    let result = (|| {
        let stages =
            shader_prep::prepare_archive_stages(romfs, cache, target, |phase, done, total| {
                screen
                    .show(&mut guest.renderer, phase, done, total)
                    .map_err(|error| error.to_string())
            })
            .map_err(fault)?;
        let durable =
            driver_domains::prepare(guest, root, target, &stages, &mut screen, "archive")?;
        // The durable archive domains don't authorize numeric outputs or any
        // first-encode parts on a new device.
        let authored_shading_rate = if let Some(main) = main {
            if super::authored::prepare_shading_rate_outputs(guest, root, main, &mut screen, false)?
            {
                "ready"
            } else {
                "uncovered"
            }
        } else {
            "not-requested"
        };
        Ok::<_, BootFault>((stages, durable, authored_shading_rate))
    })();
    let finished = screen.finish(&mut guest.renderer);
    let (stages, durable, authored_shading_rate) = result?;
    finished?;
    eprintln!(
        "nvn: pipeline preparation INCOMPLETE native=true compiler={compiler} scope={scope} \
         programs={} declarations={} sources={} completed={} products={} \
         runtime_specialization={} unavailable={} candidate_products={} candidate_unavailable={} \
         stage_pass_reused={} nominated_driver_domains_durable={durable} \
         authored_r8_uint_keep={authored_shading_rate} \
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
