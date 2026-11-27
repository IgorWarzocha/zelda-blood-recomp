//! Preserve each helper's actual buffer consumers beside retained launch uses.
use crate::{
    allocation::Span,
    commands::Op,
    hazards::{BufferScope, Scope},
};
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(crate) fn visit(op: &Op, mut add: impl FnMut(&Span, Scope)) {
    let read = Scope::new(P::COPY, A::TRANSFER_READ, false);
    let write = Scope::new(P::COPY, A::TRANSFER_WRITE, true);
    match op {
        Op::Compare(comparison) => {
            add(comparison.result(), comparison.result_scope());
            for span in comparison.reads() {
                add(span, comparison.read_scope());
            }
        }
        Op::EventSignal(signal) => add(
            &signal.destination,
            Scope::new(
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_WRITE
                    | if signal.add {
                        A::SHADER_STORAGE_READ
                    } else {
                        A::empty()
                    },
                true,
            ),
        ),
        Op::Launch(launch) => {
            for use_ in launch.buffer_uses() {
                add(&use_.span, use_.scope);
            }
        }
        Op::SampleBoundary(owner, boundary) => add(
            owner.words(),
            Scope::new(
                P::COMPUTE_SHADER
                    | if matches!(boundary, crate::samples::Boundary::Reset) {
                        P::CLEAR
                    } else {
                        P::empty()
                    },
                A::SHADER_STORAGE_READ
                    | A::SHADER_STORAGE_WRITE
                    | if matches!(boundary, crate::samples::Boundary::Reset) {
                        A::TRANSFER_WRITE
                    } else {
                        A::empty()
                    },
                true,
            ),
        ),
        Op::SampleReduce(queries) => {
            if let Some(query) = queries.first() {
                add(
                    query.owner().words(),
                    Scope::new(
                        P::COMPUTE_SHADER,
                        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                        true,
                    ),
                );
            }
        }
        Op::SampleReport(owner, report) => {
            add(
                owner.words(),
                Scope::new(
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                    true,
                ),
            );
            add(
                &report.dst,
                Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
            );
        }
        Op::Timestamp(report) => add(
            &report.dst,
            Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
        ),
        Op::Scene(scene) => scene.spans(|span| add(span, read)),
        Op::TileTransfer(transfer) => {
            let write = !transfer.to_image();
            let access = A::SHADER_STORAGE_READ
                | if write {
                    A::SHADER_STORAGE_WRITE
                } else {
                    A::empty()
                };
            let scope = Scope::new(P::COMPUTE_SHADER, access, write);
            transfer.visit_raw(|span| add(span, scope));
        }
        Op::ReadBlocks(blocks) => add(&blocks.target, write),
        Op::Astc(decode) => decode.spans(|span| {
            add(
                span,
                Scope::new(
                    P::COPY | P::COMPUTE_SHADER,
                    A::TRANSFER_READ | A::SHADER_STORAGE_READ,
                    false,
                ),
            )
        }),
        Op::Regions(regions) => {
            let scope = if regions.read { write } else { read };
            regions.buffer_spans(|span| add(span, scope));
        }
        Op::Copy { src, dst, .. } => {
            add(src, read);
            add(dst, write);
        }
        Op::CopyRegions(copy) => copy.visit(|src, dst| {
            add(src, read);
            add(dst, write);
        }),
        Op::Fill { dst, .. } => add(dst, Scope::new(P::CLEAR, A::TRANSFER_WRITE, true)),
        Op::Image(copy) => add(
            &copy.buffer,
            if copy.transfer == crate::surface::Transfer::Read {
                write
            } else {
                read
            },
        ),
        // Image-only work and private helper scratch own their internal dependencies.
        Op::Clear(_)
        | Op::ColorMask(_)
        | Op::StencilMask(_)
        | Op::ClearTexture(_)
        | Op::CopyImage(_)
        | Op::InitializeImage(_)
        | Op::Barrier(_)
        | Op::HostRead(_)
        | Op::HostRaw(_) => {}
    }
}

/// Encoding and submission must name the actual conditional implementation,
/// while source footprints keep their original exact read/write ranges.
pub(super) fn visit_execution(
    op: &Op,
    gate: Option<&crate::predicate::Gate>,
    mut add: impl FnMut(&Span, Scope),
) {
    if gate.is_some() && crate::predicate::transfer::is_action(op) {
        let read = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false);
        let write = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true);
        match op {
            Op::Copy { src, dst, .. } => {
                add(src, read);
                add(dst, write);
            }
            Op::Fill { dst, .. } => add(dst, write),
            _ => unreachable!("conditional transfer class"),
        }
    } else {
        visit(op, add);
    }
}

pub(super) fn scope(op: &Op, gate: Option<&crate::predicate::Gate>) -> BufferScope {
    if let Op::Launch(launch) = op {
        return launch.buffer_scope();
    }
    let mut result = BufferScope::default();
    visit_execution(op, gate, |span, scope| result.add(span, scope));
    result
}
