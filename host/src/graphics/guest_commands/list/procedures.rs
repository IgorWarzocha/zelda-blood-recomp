//! A control-slot generation may lend procedure cells, never its old List or
//! input authority. Current typed operations and their positions qualify the
//! handoff; Source/IO, arguments and resource proofs still enter fresh capture.
use super::*;
use std::mem::{Discriminant, discriminant, size_of};
mod retention;
pub(in crate::graphics::guest_commands) use retention::{Nomination, Receipt, Registry};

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

enum Cell {
    Draw(usize, Arc<render::DrawTemplate>),
    Compute(usize, Arc<compute::Template>),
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
        if draft.parts.len() > 4096 {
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
    fn install(&self, draft: &mut Draft) -> Vec<Cell> {
        let mut retired = Vec::with_capacity(self.cells.len());
        for cell in &self.cells {
            match cell {
                Cell::Draw(index, owner) => {
                    let Part::Launch { site, .. } = &mut draft.parts[*index] else {
                        unreachable!()
                    };
                    if let Some(old) = site.replace(owner.clone()) {
                        retired.push(Cell::Draw(*index, old));
                    }
                }
                Cell::Compute(index, owner) => {
                    let Part::Launch { compute_site, .. } = &mut draft.parts[*index] else {
                        unreachable!()
                    };
                    if let Some(old) = compute_site.replace(owner.clone()) {
                        retired.push(Cell::Compute(*index, old));
                    }
                }
            }
        }
        retired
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
            + 128
    }
}
