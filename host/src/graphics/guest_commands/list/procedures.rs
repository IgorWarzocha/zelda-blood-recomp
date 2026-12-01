//! A control-slot generation may lend procedure cells, never its old List or
//! input authority. Current typed operations and their positions qualify the
//! handoff; Source/IO, arguments and resource proofs still enter fresh capture.
use super::*;
use std::mem::{Discriminant, discriminant, size_of};
mod retention;
pub(in crate::graphics::guest_commands) use retention::{Receipt, Registry, Retirement};

#[derive(PartialEq, Eq)]
enum Shape {
    Barrier,
    Native,
    Call,
    Samples,
    Clear,
    Draw {
        command: Discriminant<super::super::draw_args::Command>,
        mesh: bool,
        indexed_indirect: bool,
        one_dimensional: bool,
    },
    Dispatch(Discriminant<Dispatch>),
    Texture,
    Point(Discriminant<Point>),
}
impl Shape {
    fn of(part: &Part) -> Self {
        match part {
            Part::Barrier(_) => Self::Barrier,
            Part::Native(_) => Self::Native,
            Part::Call { .. } => Self::Call,
            Part::Point(point) => Self::Point(discriminant(point)),
            Part::Launch { operation, .. } => match operation {
                Launch::Samples(_) => Self::Samples,
                Launch::Timestamp { .. } | Launch::Transfer(_) => Self::Native,
                Launch::Clear(_) => Self::Clear,
                Launch::Texture(_) => Self::Texture,
                Launch::Dispatch(dispatch) => Self::Dispatch(discriminant(dispatch)),
                Launch::Draw(draw) => {
                    use super::super::draw_args::Command;
                    Self::Draw {
                        command: discriminant(&draw.command),
                        mesh: draw.topology.is_none(),
                        indexed_indirect: matches!(
                            draw.command,
                            Command::Indirect { index: Some(_), .. }
                        ),
                        one_dimensional: matches!(
                            draw.command,
                            Command::MeshIndirect {
                                one_dimensional: true,
                                ..
                            }
                        ),
                    }
                }
            },
        }
    }
}

#[derive(Clone)]
enum Cell {
    Draw(usize, Arc<render::DrawTemplate>),
    Compute(usize, Arc<compute::Template>),
}

impl Cell {
    fn index(&self) -> usize {
        match self {
            Self::Draw(index, _) | Self::Compute(index, _) => *index,
        }
    }
}

pub(in crate::graphics::guest_commands) struct Product {
    device: DeviceRef,
    shape: Box<[Shape]>,
    cells: Box<[Cell]>,
}
impl Product {
    pub(in crate::graphics::guest_commands) fn capture(
        device: &DeviceRef,
        draft: &Draft,
    ) -> Option<Arc<Self>> {
        // This is optional procedure storage. Oversized lists retain their
        // original recorder cells and take the ordinary preparation path.
        if draft.parts.len() > 16384 {
            return None;
        }
        let cells: Vec<_> = draft
            .parts
            .iter()
            .enumerate()
            .filter_map(|(index, part)| match part {
                Part::Launch {
                    operation: Launch::Draw(_),
                    site: Some(site),
                    ..
                } => Some(Cell::Draw(index, site.clone())),
                Part::Launch {
                    operation: Launch::Dispatch(_),
                    compute_site: Some(site),
                    ..
                } => Some(Cell::Compute(index, site.clone())),
                _ => None,
            })
            .collect();
        (!cells.is_empty()).then(|| {
            Arc::new(Self {
                device: device.clone(),
                shape: draft.parts.iter().map(Shape::of).collect(),
                cells: cells.into(),
            })
        })
    }
    fn mismatch(&self, current: &Self) -> Option<usize> {
        if !self.device.same_owner(&current.device) {
            Some(0)
        } else if self.shape.len() != current.shape.len() {
            Some(1)
        } else if self.shape != current.shape {
            Some(2)
        } else {
            None
        }
    }
    fn install(&self, current: &mut Self, draft: &mut Draft) -> (usize, Vec<Cell>) {
        let mut retired = Vec::new();
        let mut lent = 0;
        if self.shape == current.shape {
            let mut previous = self.cells.iter().peekable();
            for cell in &mut current.cells {
                let index = cell.index();
                while previous.peek().is_some_and(|old| old.index() < index) {
                    previous.next();
                }
                let Some(old) = previous.peek().filter(|old| old.index() == index) else {
                    continue;
                };
                Self::lend_cell(old, cell, draft, &mut retired);
                lent += 1;
            }
            return (lent, retired);
        }
        // Frustum culling shifts draw indices between frames. Match warm draw
        // and compute cells sequentially by compatible cell kind/shape instead
        // of dropping the tail whenever one draw enters or leaves the list.
        let mut prev_draw = self
            .cells
            .iter()
            .filter(|c| matches!(c, Cell::Draw(..)));
        let mut prev_compute = self
            .cells
            .iter()
            .filter(|c| matches!(c, Cell::Compute(..)));
        for cell in &mut current.cells {
            let old = match cell {
                Cell::Draw(..) => prev_draw.next(),
                Cell::Compute(..) => prev_compute.next(),
            };
            let Some(old) = old else {
                continue;
            };
            Self::lend_cell(old, cell, draft, &mut retired);
            lent += 1;
        }
        (lent, retired)
    }

    fn lend_cell(old: &Cell, cell: &mut Cell, draft: &mut Draft, retired: &mut Vec<Cell>) {
        let index = cell.index();
        match old {
            Cell::Draw(_, owner) => {
                let Part::Launch { site, .. } = &mut draft.parts[index] else {
                    unreachable!()
                };
                if let Some(old_site) = site.replace(owner.clone()) {
                    retired.push(Cell::Draw(index, old_site));
                }
                retired.push(std::mem::replace(cell, Cell::Draw(index, owner.clone())));
            }
            Cell::Compute(_, owner) => {
                let Part::Launch { compute_site, .. } = &mut draft.parts[index] else {
                    unreachable!()
                };
                if let Some(old_site) = compute_site.replace(owner.clone()) {
                    retired.push(Cell::Compute(index, old_site));
                }
                retired.push(std::mem::replace(cell, Cell::Compute(index, owner.clone())));
            }
        }
    }

    fn nominate_inputs(&self, generation: u64, receipt: std::sync::Weak<nvn::DormantReceipt>) {
        for cell in &self.cells {
            match cell {
                Cell::Draw(_, owner) => owner.nominate_inputs(generation, receipt.clone()),
                Cell::Compute(_, owner) => owner.nominate_inputs(generation, receipt.clone()),
            }
        }
    }

    pub(in crate::graphics::guest_commands) fn remember(
        &self,
        draws: &mut Vec<Arc<render::DrawTemplate>>,
        computes: &mut Vec<Arc<compute::Template>>,
    ) {
        let (mut draw, mut compute) = (0, 0);
        for cell in &self.cells {
            match cell {
                Cell::Draw(_, owner) => {
                    draws[draw] = owner.clone();
                    draw += 1;
                }
                Cell::Compute(_, owner) => {
                    computes[compute] = owner.clone();
                    compute += 1;
                }
            }
        }
    }
    fn metadata_bytes(&self) -> usize {
        size_of::<Self>()
            + self.shape.len() * size_of::<Shape>()
            + self.cells.len() * size_of::<Cell>()
            + 256
    }
}
