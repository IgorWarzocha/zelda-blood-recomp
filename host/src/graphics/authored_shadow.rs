//! Feed the checked Main static depth output to the device consumer.
use super::{
    BootFault,
    authored_stages::{self, Submission},
    fault,
    guest_commands::AuthoredTarget,
    guest_shaders::hex,
    native_backend::GuestDevice,
    native_window::Screen,
};
use shader::archive::SourceInventory;
use shader_prep::authored::MainStaticShadow;
use std::path::Path;

pub(super) fn prepare_device(
    guest: &mut GuestDevice,
    root: &Path,
    target: &MainStaticShadow,
    screen: &mut Screen,
    verify: bool,
) -> Result<bool, BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let compiler = guest.device.pipeline_compiler();
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    let (mut driver_ready, mut driver_failed) = (0, 0);
    let mut example_indexed = None;
    let coverage = authored_stages::prepare(
        inventory
            .programs
            .iter()
            .filter(|program| program.model_shadow),
        |submission| matches!(submission, Submission::Indexed | Submission::TaskMesh),
        &[],
        &guest.shaders,
        &compiler,
        root,
        |done, total| screen.show(&mut guest.renderer, "Static depth shaders", done, total),
        |name, _, products| {
            match products {
                [Some(vertex), Some(_), None, None] => {
                    example_indexed.get_or_insert(vertex.artifact.fingerprint);
                }
                [None, Some(_), Some(_), Some(_)] => {
                    match guest.commands.prepare_authored_graphics(
                        &mut priming,
                        products,
                        None,
                        AuthoredTarget::Depth(target),
                        verify,
                    ) {
                        Ok(()) => driver_ready += 1,
                        Err(error) => {
                            driver_failed += 1;
                            eprintln!(
                                "nvn.static_depth task_mesh driver uncovered name={name}: {error}"
                            );
                        }
                    }
                }
                _ => unreachable!("static depth submission shape checked during stage planning"),
            }
            Ok(())
        },
    )?;
    let indexed = coverage.for_submission(Submission::Indexed);
    let mesh = coverage.for_submission(Submission::TaskMesh);
    if let Some(fingerprint) = example_indexed {
        eprintln!(
            "nvn.static_depth indexed driver uncovered={}: original physical fetch classes not qualified (example vertex={})",
            indexed.ready,
            hex(fingerprint),
        );
    }
    eprintln!(
        "nvn.static_depth declarations={} rejected={} indexed_stage_ready={} indexed_stage_uncovered={} task_mesh_stage_ready={} task_mesh_stage_uncovered={} task_mesh_driver_ready={driver_ready} task_mesh_driver_failed={driver_failed}",
        coverage.declarations,
        coverage.rejected,
        indexed.ready,
        indexed.uncovered,
        mesh.ready,
        mesh.uncovered,
    );
    Ok(driver_ready != 0
        && driver_failed == 0
        && coverage.rejected == 0
        && indexed.ready == 0
        && indexed.uncovered == 0
        && mesh.uncovered == 0)
}
