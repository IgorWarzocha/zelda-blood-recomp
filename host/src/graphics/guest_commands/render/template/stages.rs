//! Evaluate only per-draw operands against the retained source declarations.
use super::*;
use crate::graphics::guest_commands::{graphics::RenderMode, predicate::Condition};

/// Original program operands and launch form of one projected draw. Shader
/// preview can use the same projection without admitting any live inputs.
#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) struct DrawSources<'a> {
    pub draw: Draw,
    pub active: bool,
    pub condition: Option<Condition>,
    programs: [Option<&'a Arc<Source>>; 4],
}

impl<'a> DrawSources<'a> {
    #[inline]
    pub fn activity(draw: Draw, operands: &LaunchOperands<'a>) -> (bool, Option<Condition>) {
        if draw.empty() {
            return (false, None);
        }
        let mode = operands.graphics().render_mode();
        if mode == Some(RenderMode::Disabled) {
            (false, None)
        } else {
            (true, mode.and_then(RenderMode::condition))
        }
    }

    pub fn new(draw: Draw, operands: &LaunchOperands<'a>) -> Self {
        let mesh = draw.topology.is_none();
        let (active, condition) = Self::activity(draw, operands);
        Self {
            draw,
            active,
            condition,
            programs: [
                (!mesh).then(|| operands.source(0)).flatten(),
                operands.source(1),
                (active && mesh && operands.graphics().geometry_mode() == Some(1))
                    .then(|| operands.source(6))
                    .flatten(),
                (active && mesh).then(|| operands.source(7)).flatten(),
            ],
        }
    }

    pub fn original(self, output: usize) -> Option<&'a Arc<Source>> {
        self.programs[output]
    }

    pub fn analysis(self) -> [Option<&'a Arc<Source>>; 4] {
        if self.active {
            self.programs
        } else {
            [None; 4]
        }
    }

    pub fn fragment_launch(self) -> Launch {
        // Fragment is neither possible producer of the mesh first-group words.
        launch(self.draw, 1, 7).0
    }
}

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

pub(super) fn inputs(
    sources: DrawSources<'_>,
    shaders: &guest_shaders::State,
) -> [Option<Result<Input, BootFault>>; 4] {
    let next = sources.draw;
    let mesh = next.topology.is_none();
    let task = sources.original(2);
    let initial = if task.is_some() { 6 } else { 7 };
    let mut inputs = std::array::from_fn(|_| None);
    for (output, slot) in [(0, 0), (1, 1), (2, 6), (3, 7)] {
        if (slot == 0 && mesh) || (slot == 6 && task.is_none()) || (slot == 7 && !mesh) {
            continue;
        }
        let Some(source) = sources.original(output) else {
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
