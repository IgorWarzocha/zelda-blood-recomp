//! Feed the checked Main static depth output to the device consumer.
use super::{
    BootFault,
    authored_stages::{self, Submission},
    fault,
    guest_commands::AuthoredTarget,
    native_backend::GuestDevice,
    native_window::Screen,
};
use shader::{
    Stage,
    archive::{SourceInventory, vertex_profiles},
};
use shader_prep::authored::{IndexedFetch, MainStaticShadow};
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

pub(super) fn prepare_device(
    guest: &mut GuestDevice,
    root: &Path,
    romfs: &Path,
    target: &MainStaticShadow,
    screen: &mut Screen,
    verify: bool,
) -> Result<bool, BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let assets = vertex_profiles::persistence::try_load_current(root, romfs);
    let declarations = assets.as_ref().map(FetchDeclarations::new);
    let programs = inventory.programs.iter().filter(|p| p.model_shadow);
    let originals: HashMap<_, _> = programs
        .clone()
        .filter_map(|program| {
            let vertex = program
                .stages
                .iter()
                .find(|stage| stage.stage == Stage::Vertex)?;
            Some((program.name.as_str(), vertex.source))
        })
        .collect();
    let compiler = guest.device.pipeline_compiler();
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    let (mut driver_ready, mut driver_failed) = (0, 0);
    let (mut indexed_ready, mut indexed_uncovered, mut indexed_classes) = (0, 0, 0);
    let mut projected = HashMap::<_, Vec<IndexedFetch>>::new();
    let coverage = authored_stages::prepare(
        programs,
        |submission| matches!(submission, Submission::Indexed | Submission::TaskMesh),
        &[],
        &guest.shaders,
        &compiler,
        root,
        |done, total| screen.show(&mut guest.renderer, "Static depth shaders", done, total),
        |name, _, products| {
            match products {
                [Some(vertex), Some(_), None, None] => {
                    let fetches = match (
                        &declarations,
                        vertex.indexed_locations(),
                        originals.get(name),
                    ) {
                        (Some(declarations), Some(locations), Some(&original)) => projected
                            .entry((original, locations))
                            .or_insert_with(|| declarations.project(&original, locations, target)),
                        _ => {
                            indexed_uncovered += 1;
                            eprintln!(
                                "nvn.static_depth indexed uncovered name={name}: no checked fetch inventory or VS locations"
                            );
                            return Ok(());
                        }
                    };
                    if fetches.is_empty() {
                        indexed_uncovered += 1;
                        eprintln!(
                            "nvn.static_depth indexed uncovered name={name}: no matching conventional shared-stream fetch"
                        );
                        return Ok(());
                    }
                    match guest.commands.prepare_authored_graphics(
                        &mut priming,
                        products,
                        fetches,
                        AuthoredTarget::Depth(target),
                        verify,
                    ) {
                        Ok(()) => {
                            indexed_ready += 1;
                            indexed_classes += fetches.len();
                        }
                        Err(error) => {
                            indexed_uncovered += 1;
                            eprintln!("nvn.static_depth indexed uncovered name={name}: {error}");
                        }
                    }
                }
                [None, Some(_), Some(_), Some(_)] => {
                    match guest.commands.prepare_authored_graphics(
                        &mut priming,
                        products,
                        &[],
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
    eprintln!(
        "nvn.static_depth declarations={} rejected={} indexed_stage_ready={} indexed_stage_uncovered={} indexed_KEEP_scope_ready={indexed_ready} indexed_driver_uncovered={indexed_uncovered} indexed_fetch_classes={indexed_classes} indexed_parts={} task_mesh_stage_ready={} task_mesh_stage_uncovered={} task_mesh_driver_ready={driver_ready} task_mesh_driver_failed={driver_failed}",
        coverage.declarations,
        coverage.rejected,
        indexed.ready,
        indexed.uncovered,
        priming.indexed_parts_prepared(),
        mesh.ready,
        mesh.uncovered,
    );
    if indexed_ready != 0 {
        eprintln!(
            "nvn.static_depth indexed scope does not qualify other meshes, live variant selection or rate attachments"
        );
    }
    Ok(driver_ready != 0
        && driver_failed == 0
        && coverage.rejected == 0
        && indexed.ready == 0
        && indexed.uncovered == 0
        && mesh.uncovered == 0)
}

struct FetchDeclarations<'a> {
    owners: Vec<(&'a [[u8; 32]], BTreeSet<&'a vertex_profiles::IndexedFetch>)>,
}

impl<'a> FetchDeclarations<'a> {
    fn new(assets: &'a vertex_profiles::Inventory) -> Self {
        let mut owners = HashMap::<_, BTreeSet<_>>::new();
        for profile in &assets.profiles {
            if let (Some(owner), Some(fetch)) = (profile.declaration, &profile.indexed_fetch) {
                owners.entry(owner).or_default().insert(fetch);
            }
        }
        Self {
            owners: owners
                .into_iter()
                .map(|(owner, classes)| (assets.declarations[owner].sources.as_slice(), classes))
                .collect(),
        }
    }

    fn project(
        &self,
        source: &[u8; 32],
        locations: u32,
        target: &MainStaticShadow,
    ) -> Vec<IndexedFetch> {
        // An exact original VS belongs to these FSHA declarations. This is a
        // bound over their checked material fetches, not selected variants.
        self.owners
            .iter()
            .filter(|(sources, _)| sources.binary_search(source).is_ok())
            .flat_map(|(_, classes)| classes)
            .filter_map(|class| target.indexed_fetch(class, locations))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}
