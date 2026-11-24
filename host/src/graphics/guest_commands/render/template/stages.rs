//! Evaluate only per-draw operands against the retained source declarations.
use super::*;

pub(super) struct Input {
    pub output: usize,
    pub slot: usize,
    pub first_mesh_group: u32,
    pub source: Arc<Source>,
    pub launch: Launch,
}

fn launch(next: Draw, slot: usize, initial: usize) -> (Launch, u32) {
    let mut driver = [0; 6];
    driver[0] = match next.command {
        Command::Direct { first_instance, .. } | Command::Indexed { first_instance, .. } => {
            first_instance
        }
        _ => 0,
    };
    let first = if let Command::Mesh { first, groups } = next.command {
        driver[2..5].copy_from_slice(&groups);
        first
    } else {
        0
    };
    driver[5] = if slot == initial { first } else { 0 };
    let launch = match next.command {
        Command::Indirect { .. } => Launch::GraphicsIndirect(driver),
        Command::MeshIndirect {
            one_dimensional, ..
        } => Launch::MeshIndirect {
            first_in_driver: one_dimensional && slot == initial,
            first_in_root: one_dimensional && slot >= 6,
        },
        _ => Launch::Graphics(driver),
    };
    (launch, if slot >= 6 { first } else { 0 })
}

pub(super) fn fragment_launch(next: Draw) -> Launch {
    // Fragment is neither possible producer of the mesh first-group words.
    launch(next, 1, 7).0
}

pub(super) fn inputs(
    next: Draw,
    operands: &LaunchOperands<'_>,
    shaders: &mut guest_shaders::State,
) -> [Option<Result<Input, BootFault>>; 4] {
    let mesh = next.topology.is_none();
    let task = (mesh && operands.graphics().geometry_mode() == Some(1))
        .then(|| operands.source(6))
        .flatten();
    let initial = if task.is_some() { 6 } else { 7 };
    let mut inputs = std::array::from_fn(|_| None);
    for (output, slot) in [(0, 0), (1, 1), (2, 6), (3, 7)] {
        if (slot == 0 && mesh) || (slot == 6 && task.is_none()) || (slot == 7 && !mesh) {
            continue;
        }
        let Some(source) = operands.source(slot) else {
            if slot == 0 || slot == 7 {
                inputs[output] = Some(Err(fault(("NVN draw missing required shader slot", slot))));
            }
            continue;
        };
        let source = if slot == 7 {
            shaders.pair_mesh(source, task)
        } else {
            source.clone()
        };
        let (launch, first_mesh_group) = launch(next, slot, initial);
        inputs[output] = Some(Ok(Input {
            output,
            slot,
            source,
            launch,
            first_mesh_group,
        }));
    }
    inputs
}
