//! Join original render-state rows to their checked archive stage products.
use super::{BootFault, fault, guest_commands::AuthoredGraphics, native_backend::GuestDevice};
use shader::{Stage, archive::SourceInventory, native::Scalar};
use shader_prep::authored::{Submission, shading_rate_passes};
use std::{path::Path, sync::atomic::AtomicBool};

pub(super) fn prime_mesh_output(
    guest: &mut GuestDevice,
    root: &Path,
    main: &Path,
    verify: bool,
) -> Result<(), BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let passes = shading_rate_passes(main, &inventory).map_err(fault)?;
    let [pass] = passes
        .iter()
        .filter(|pass| pass.submission == Submission::MeshTasks)
        .collect::<Vec<_>>()[..]
    else {
        return Err(fault(
            "expected exactly one authored shading-rate mesh pass",
        ));
    };
    let [program] = pass.programs.as_slice() else {
        return Err(fault("authored mesh program selection not qualified"));
    };
    let [fragment, mesh] = program.stages.as_slice() else {
        return Err(fault("authored mesh stage pair is incomplete"));
    };
    if fragment.stage != Stage::Fragment || mesh.stage != Stage::Mesh {
        return Err(fault("authored mesh stage order changed"));
    }
    let caps = guest.device.caps();
    let mut worker = guest.shaders.fork_graphics_startup(root, caps);
    let cancel = AtomicBool::new(false);
    let fragment = worker
        .prepare_authored(fragment, &[Scalar::Uint], &cancel)?
        .ok_or_else(|| fault("authored shading-rate fragment declined"))?;
    let mesh = worker
        .prepare_authored(mesh, &[], &cancel)?
        .ok_or_else(|| fault("authored shading-rate mesh declined"))?;
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    guest.commands.prepare_authored_graphics(
        &mut priming,
        AuthoredGraphics {
            mesh: &mesh,
            fragment: &fragment,
            target: pass.target,
        },
        verify,
    )
}
