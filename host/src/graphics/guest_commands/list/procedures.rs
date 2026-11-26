//! The recorder appends the actual procedure cell alongside each programmable
//! launch. A retired control slot can lend only the cells at matching positions.
use super::super::draw_args::Command;
use super::*;
use std::mem::{discriminant, size_of};
mod retention;
pub(in crate::graphics::guest_commands) use retention::{Receipt, Registry, Retirement};

#[derive(Clone, Copy, PartialEq, Eq)]
struct DrawShape {
    command: std::mem::Discriminant<Command>,
    mesh: bool,
    indexed_indirect: bool,
    one_dimensional: bool,
}

enum Owner {
    Draw(DrawShape, Arc<render::DrawTemplate>),
    Compute(std::mem::Discriminant<Dispatch>, Arc<compute::Template>),
}

pub(in crate::graphics::guest_commands) struct Cell {
    position: usize,
    ordinal: usize,
    owner: Owner,
}

impl Cell {
    pub(in crate::graphics::guest_commands) fn recorded_draw(
        position: usize,
        ordinal: usize,
        draw: Draw,
        site: Arc<render::DrawTemplate>,
    ) -> Self {
        let shape = DrawShape {
            command: discriminant(&draw.command),
            mesh: draw.topology.is_none(),
            indexed_indirect: matches!(draw.command, Command::Indirect { index: Some(_), .. }),
            one_dimensional: matches!(
                draw.command,
                Command::MeshIndirect {
                    one_dimensional: true,
                    ..
                }
            ),
        };
        Self {
            position,
            ordinal,
            owner: Owner::Draw(shape, site),
        }
    }

    pub(in crate::graphics::guest_commands) fn recorded_compute(
        position: usize,
        ordinal: usize,
        dispatch: Dispatch,
        site: Arc<compute::Template>,
    ) -> Self {
        Self {
            position,
            ordinal,
            owner: Owner::Compute(discriminant(&dispatch), site),
        }
    }

    pub(super) fn draw(&self) -> &Arc<render::DrawTemplate> {
        let Owner::Draw(_, site) = &self.owner else {
            unreachable!("recorded draw cell")
        };
        site
    }

    pub(super) fn compute(&self) -> &Arc<compute::Template> {
        let Owner::Compute(_, site) = &self.owner else {
            unreachable!("recorded compute cell")
        };
        site
    }
}

pub(in crate::graphics::guest_commands) struct Product {
    device: DeviceRef,
    parts: usize,
    cells: Vec<Cell>,
}

impl Product {
    pub(in crate::graphics::guest_commands) fn seal(
        device: &DeviceRef,
        draft: &mut Draft,
    ) -> Option<Self> {
        (!draft.cells.is_empty()).then(|| Self {
            device: device.clone(),
            parts: draft.position(),
            cells: std::mem::take(&mut draft.cells),
        })
    }

    pub(super) fn cells(&self) -> &[Cell] {
        &self.cells
    }

    pub(in crate::graphics::guest_commands) fn eligible(&self) -> bool {
        self.parts <= 4096
    }

    fn lend(
        &self,
        current: &mut Self,
        draws: &mut [Arc<render::DrawTemplate>],
        computes: &mut [Arc<compute::Template>],
    ) -> (usize, Vec<Owner>) {
        let mut retired = Vec::new();
        let mut previous = self.cells.iter().peekable();
        let mut lent = 0;
        for cell in &mut current.cells {
            while previous
                .peek()
                .is_some_and(|old| old.position < cell.position)
            {
                previous.next();
            }
            let Some(old) = previous.next_if(|old| old.position == cell.position) else {
                continue;
            };
            match (&old.owner, &mut cell.owner) {
                (Owner::Draw(shape, source), Owner::Draw(current_shape, target))
                    if shape == current_shape =>
                {
                    if !Arc::ptr_eq(target, source) {
                        // This recorder still owns the displaced site. Carry its
                        // final possible reference outside the registry transaction.
                        let displaced = std::mem::replace(&mut draws[cell.ordinal], source.clone());
                        target.clone_from(source);
                        retired.push(Owner::Draw(*shape, displaced));
                    }
                }
                (Owner::Compute(shape, source), Owner::Compute(current_shape, target))
                    if shape == current_shape =>
                {
                    if !Arc::ptr_eq(target, source) {
                        let displaced =
                            std::mem::replace(&mut computes[cell.ordinal], source.clone());
                        target.clone_from(source);
                        retired.push(Owner::Compute(*shape, displaced));
                    }
                }
                _ => continue,
            }
            lent += 1;
        }
        (lent, retired)
    }

    fn nominate_inputs(
        &self,
        generation: u64,
        receipt: std::sync::Weak<std::sync::atomic::AtomicBool>,
    ) {
        for cell in &self.cells {
            match &cell.owner {
                Owner::Draw(_, site) => site.nominate_inputs(generation, receipt.clone()),
                Owner::Compute(_, site) => site.nominate_inputs(generation, receipt.clone()),
            }
        }
    }

    fn metadata_bytes(&self) -> usize {
        size_of::<Self>() + self.cells.capacity() * size_of::<Cell>() + 256
    }
}
