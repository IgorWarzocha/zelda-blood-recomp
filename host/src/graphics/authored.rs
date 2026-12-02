//! Feed the original shading-rate renderer's classes to the device consumer.
use super::{
    BootFault,
    authored_stages::{self, Submission},
    fault,
    guest_commands::AuthoredTarget,
    native_backend::GuestDevice,
};
use shader::{archive::SourceInventory, native::Scalar};
use shader_prep::authored::{Pass, Submission as AuthoredSubmission, shading_rate_passes};
use std::path::Path;

pub(super) fn verify_shading_rate_outputs(
    guest: &mut GuestDevice,
    root: &Path,
    main: &Path,
) -> Result<bool, BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let [indexed, mesh] = shading_rate_passes(main, &inventory).map_err(fault)?;
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    if mesh.submission != AuthoredSubmission::MeshTasks || mesh.programs.len() != 1 {
        return Err(fault("authored mesh program selection not qualified"));
    }
    let mesh_ready = verify_pass(guest, root, &mut priming, mesh)?;
    let indexed_ready = verify_pass(guest, root, &mut priming, indexed)?;
    Ok(mesh_ready && indexed_ready)
}

fn verify_pass(
    guest: &mut GuestDevice,
    root: &Path,
    priming: &mut nvn::GraphicsPriming,
    pass: Pass<'_>,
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
        |_, _| Ok(()),
        |name, _, products| {
            match guest.commands.prepare_authored_graphics(
                priming,
                products,
                pass.indexed_fetch.as_slice(),
                AuthoredTarget::Color(pass.target),
                true,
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
        "nvn.authored_output pass={} declarations={} rejected={} unique_pairs={} ready_pairs={ready} uncovered_pairs={uncovered}",
        pass.name,
        coverage.declarations,
        coverage.rejected,
        stages.ready + stages.uncovered,
    );
    if submission == Submission::Mesh && ready == 0 {
        return Err(fault(
            "authored shading-rate mesh stage products unavailable",
        ));
    }
    Ok(coverage.rejected == 0 && uncovered == 0)
}
