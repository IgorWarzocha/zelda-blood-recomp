//! Join original render-state rows to their checked archive stage products.
use super::{
    BootFault, fault,
    guest_commands::{AuthoredGraphics, AuthoredInput},
    guest_shaders::{GraphicsStartupProduct, GraphicsStartupWorker},
    native_backend::GuestDevice,
};
use shader::{
    Stage,
    archive::{SourceInventory, SourceStage},
    native::Scalar,
};
use shader_prep::authored::{Pass, Submission, shading_rate_passes};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::atomic::AtomicBool,
};

pub(super) fn verify_shading_rate_outputs(
    guest: &mut GuestDevice,
    root: &Path,
    main: &Path,
) -> Result<bool, BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let passes = shading_rate_passes(main, &inventory).map_err(fault)?;
    let [indexed, mesh] = passes;
    let caps = guest.device.caps();
    let mut worker = guest.shaders.fork_graphics_startup(root, caps);
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    if mesh.submission != Submission::MeshTasks || mesh.programs.len() != 1 {
        return Err(fault("authored mesh program selection not qualified"));
    }
    verify_pass(guest, &mut worker, &mut priming, mesh)?;
    verify_pass(guest, &mut worker, &mut priming, indexed)
}

fn verify_pass(
    guest: &mut GuestDevice,
    worker: &mut GraphicsStartupWorker,
    priming: &mut nvn::GraphicsPriming,
    pass: Pass<'_>,
) -> Result<bool, BootFault> {
    let geometry = match pass.submission {
        Submission::MeshTasks => Stage::Mesh,
        Submission::Indexed => Stage::Vertex,
    };
    let cancel = AtomicBool::new(false);
    let mut fragments = HashMap::new();
    let mut geometries = HashMap::new();
    let mut pairs = HashSet::new();
    let mut ready = 0;
    let mut uncovered = 0;
    for program in &pass.programs {
        let stage = |stage| {
            program
                .stages
                .iter()
                .find(|s| s.stage == stage)
                .ok_or_else(|| fault("authored shading-rate stage pair is incomplete"))
        };
        let fragment = stage(Stage::Fragment)?;
        let input = stage(geometry)?;
        if !pairs.insert((input.source, fragment.source)) {
            continue;
        }
        let mut prepare = || {
            let fragment = product(&mut fragments, worker, fragment, &[Scalar::Uint], &cancel)?;
            let input = product(&mut geometries, worker, input, &[], &cancel)?;
            let input = match pass.submission {
                Submission::MeshTasks => AuthoredInput::Mesh(input),
                Submission::Indexed => AuthoredInput::Indexed(
                    input,
                    pass.indexed_fetch
                        .ok_or_else(|| fault("authored indexed fetch is missing"))?,
                ),
            };
            guest.commands.prepare_authored_graphics(
                priming,
                AuthoredGraphics {
                    input,
                    fragment,
                    target: pass.target,
                },
                true,
            )
        };
        match prepare() {
            Ok(()) => ready += 1,
            Err(error) if pass.submission == Submission::Indexed => {
                uncovered += 1;
                eprintln!(
                    "nvn.authored_output uncovered name={} error={error:?}",
                    program.name
                );
            }
            Err(error) => return Err(error),
        }
    }
    eprintln!(
        "nvn.authored_output pass={} declarations={} unique_pairs={} ready_pairs={ready} uncovered_pairs={uncovered} geometry_products={} fragment_products={}",
        pass.name,
        pass.programs.len(),
        pairs.len(),
        geometries.len(),
        fragments.len()
    );
    Ok(uncovered == 0)
}

fn product<'a>(
    cache: &'a mut HashMap<[u8; 32], GraphicsStartupProduct>,
    worker: &mut GraphicsStartupWorker,
    stage: &SourceStage,
    colors: &[Scalar],
    cancel: &AtomicBool,
) -> Result<&'a GraphicsStartupProduct, BootFault> {
    use std::collections::hash_map::Entry;
    Ok(match cache.entry(stage.source) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => entry.insert(
            worker
                .prepare_authored(stage, colors, cancel)?
                .ok_or_else(|| fault(("authored shading-rate stage declined", stage.stage)))?,
        ),
    })
}
