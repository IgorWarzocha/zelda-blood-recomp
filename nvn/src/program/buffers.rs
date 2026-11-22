//! Preserve each helper's actual buffer consumers beside retained launch uses.
use crate::{
    allocation::Span,
    commands::Op,
    hazards::{Scope, Use, Uses},
};
use ash::vk;
use std::borrow::Cow;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

pub(super) fn visit(op: &Op, mut add: impl FnMut(&Span, Scope)) {
    let read = Scope::new(P::COPY, A::TRANSFER_READ, false);
    let write = Scope::new(P::COPY, A::TRANSFER_WRITE, true);
    match op {
        Op::Compare(comparison) => {
            for operand in &comparison.operands {
                if let crate::PredicateOperand::Device(slice) = operand {
                    add(
                        &slice.span,
                        Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false),
                    );
                }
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
        Op::SampleBoundary(owner, _) => add(
            owner.words(),
            // Report batches use compute; clockless reset-only streams use fill.
            Scope::new(
                P::CLEAR | P::COMPUTE_SHADER,
                A::TRANSFER_WRITE | A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                true,
            ),
        ),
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
            let (span, write) = transfer.raw_access();
            let access = A::SHADER_STORAGE_READ
                | if write {
                    A::SHADER_STORAGE_WRITE
                } else {
                    A::empty()
                };
            add(&span, Scope::new(P::COMPUTE_SHADER, access, write));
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
        Op::Regions(regions) => add(&regions.buffer, if regions.read { write } else { read }),
        Op::Copy { src, dst, .. } => {
            add(src, read);
            add(dst, write);
        }
        Op::Fill { dst, .. } => add(dst, Scope::new(P::CLEAR, A::TRANSFER_WRITE, true)),
        Op::Image(copy) => add(
            &copy.buffer,
            if copy.transfer == crate::surface::Transfer::Read {
                write
            } else {
                read
            },
        ),
        Op::UploadImage(upload) => add(&upload.source, read),
        // Image-only work and private helper scratch own their internal dependencies.
        Op::Clear(_)
        | Op::ClearTexture(_)
        | Op::CopyImage(_)
        | Op::InitializeImage(_)
        | Op::Barrier(_)
        | Op::HostRead(_)
        | Op::HostRaw(_)
        | Op::SampleReduce(_) => {}
    }
}

pub(super) fn uses(op: &Op) -> Cow<'_, [Use]> {
    if let Op::Launch(launch) = op {
        return Cow::Borrowed(launch.buffer_uses());
    }
    let mut uses = Uses::default();
    visit(op, |span, scope| uses.add(span, scope));
    Cow::Owned(uses.finish())
}
