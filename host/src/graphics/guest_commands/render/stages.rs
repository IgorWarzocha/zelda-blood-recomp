//! Stage inputs depend only on the retained draw and queue-state snapshots.
use super::*;

pub(super) struct Input {
    pub output: usize,
    pub first_mesh_group: u32,
    pub request: guest_shaders::PlanningRequest,
}

pub(super) fn inputs(
    next: Draw,
    graphics: &dyn GraphicsRead,
    register: &Registers,
    shaders: &mut guest_shaders::State,
) -> Vec<Result<Input, BootFault>> {
    let mesh = next.topology.is_none();
    let task = (mesh && graphics.geometry_mode() == Some(1))
        .then(|| register.stages[6].source.as_ref())
        .flatten();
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
    let initial = if task.is_some() { 6 } else { 7 };
    let mut inputs = Vec::with_capacity(4);
    for (output, slot) in [(0, 0), (1, 1), (2, 6), (3, 7)] {
        if (slot == 0 && mesh) || (slot == 6 && task.is_none()) || (slot == 7 && !mesh) {
            continue;
        }
        let stage = &register.stages[slot];
        let Some(source) = &stage.source else {
            if slot == 0 || slot == 7 {
                inputs.push(Err(fault(("NVN draw missing required shader slot", slot))));
            }
            continue;
        };
        let source = if slot == 7 {
            shaders.pair_mesh(source, task)
        } else {
            source.clone()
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
        inputs.push(Ok(Input {
            output,
            first_mesh_group: if slot >= 6 { first } else { 0 },
            request: guest_shaders::PlanningRequest {
                source,
                bindings: stage.bindings.clone(),
                launch,
            },
        }));
    }
    inputs
}

pub(in crate::graphics::guest_commands) fn planning_requests(
    next: Draw,
    graphics: &dyn GraphicsRead,
    register: &Registers,
    shaders: &mut guest_shaders::State,
) -> Vec<guest_shaders::PlanningRequest> {
    // This pass supplies optional plans. Capture still reports a missing stage
    // after all preceding draw inputs and stages at the original position.
    inputs(next, graphics, register, shaders)
        .into_iter()
        .filter_map(Result::ok)
        .map(|input| input.request)
        .collect()
}
