//! Prepare the original shading-rate renderer's R8_UINT KEEP output.
use super::{
    BootFault,
    authored_stages::{self, Submission},
    fault,
    guest_commands::AuthoredTarget,
    native_backend::GuestDevice,
    native_window::Screen,
};
use nvn::abi as vk;
use shader::{archive::SourceInventory, native::Scalar};
use shader_prep::authored::{Pass, Submission as AuthoredSubmission, shading_rate_passes};
use std::path::Path;

/// Final executable linking and first-encode parts belong to this logical
/// device. A durable Float/GPL receipt cannot discharge this pass.
pub(super) fn prepare_shading_rate_outputs(
    guest: &mut GuestDevice,
    root: &Path,
    main: &Path,
    screen: &mut Screen,
    verify: bool,
) -> Result<bool, BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let [indexed, mesh] = shading_rate_passes(main, &inventory).map_err(fault)?;
    for pass in [&indexed, &mesh] {
        let format = nvn::guest_layout::format_info(pass.target.nvn_format).map_err(fault)?;
        if format.format != vk::Format::R8_UINT {
            return Err(fault("authored shading-rate attachment is not R8_UINT"));
        }
    }
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    if mesh.submission != AuthoredSubmission::MeshTasks || mesh.programs.len() != 1 {
        return Err(fault("authored mesh program selection not qualified"));
    }
    let mesh_ready = prepare_pass(guest, root, &mut priming, mesh, screen, verify)?;
    let indexed_ready = prepare_pass(guest, root, &mut priming, indexed, screen, verify)?;
    Ok(mesh_ready && indexed_ready)
}

fn prepare_pass(
    guest: &mut GuestDevice,
    root: &Path,
    priming: &mut nvn::GraphicsPriming,
    pass: Pass<'_>,
    screen: &mut Screen,
    verify: bool,
) -> Result<bool, BootFault> {
    let submission = match pass.submission {
        AuthoredSubmission::MeshTasks => Submission::Mesh,
        AuthoredSubmission::Indexed => Submission::Indexed,
    };
    let (mut ready, mut driver_failed) = (0, 0);
    let coverage = authored_stages::prepare(
        pass.programs,
        |actual| actual == submission,
        &[Scalar::Uint],
        &guest.shaders,
        &guest.device.pipeline_compiler(),
        root,
        |done, total| {
            screen.show(
                &mut guest.renderer,
                "Shading-rate output shaders",
                done,
                total,
            )
        },
        |name, _, products| {
            match guest.commands.prepare_authored_graphics(
                priming,
                products,
                pass.indexed_fetch.as_slice(),
                AuthoredTarget::Color(pass.target),
                verify,
            ) {
                Ok(()) => ready += 1,
                Err(error) if submission == Submission::Indexed => {
                    driver_failed += 1;
                    eprintln!("nvn.authored_output uncovered name={name} error={error:?}");
                }
                Err(error) => return Err(error),
            }
            Ok(())
        },
    )?;
    let stages = coverage.for_submission(submission);
    let uncovered = stages.uncovered + driver_failed;
    eprintln!(
        "nvn.authored_output pass={} format=R8_UINT rate_attachment=false declarations={} rejected={} unique_pairs={} stage_ready={} stage_uncovered={} ready_pairs={ready} driver_failed={driver_failed} uncovered_pairs={uncovered} recorded_output_parts={} indexed_parts={} no_submit=true",
        pass.name,
        coverage.declarations,
        coverage.rejected,
        stages.ready + stages.uncovered,
        stages.ready,
        stages.uncovered,
        priming.outputs_prepared(),
        priming.indexed_parts_prepared(),
    );
    if submission == Submission::Mesh && ready == 0 {
        return Err(fault(
            "authored shading-rate mesh stage products unavailable",
        ));
    }
    Ok(coverage.rejected == 0 && uncovered == 0)
}
