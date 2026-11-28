//! Pack a consecutive run without crossing a pending report consumer.
use super::{Hazards, Images, Op, outputs};
use crate::{
    hazards::Scope,
    tiling::{DetileRun, DetileWork},
};
use ash::vk;
use std::iter::Peekable;

pub(super) fn select<'a>(
    first: &'a Op,
    remaining: &mut Peekable<impl Iterator<Item = &'a Op>>,
    outputs: &outputs::Pending,
) -> Option<DetileRun<'a>> {
    let Op::TileTransfer(first) = first else {
        return None;
    };
    let next = *remaining.peek()?;
    let Op::TileTransfer(second) = next else {
        return None;
    };
    if outputs.before(next, None).is_some() {
        return None;
    }
    let mut run = DetileRun::start(first, second)?;
    remaining.next();
    while let Some(&next @ Op::TileTransfer(transfer)) = remaining.peek() {
        if outputs.before(next, None).is_some() || !run.push(transfer) {
            break;
        }
        remaining.next();
    }
    Some(run)
}

pub(super) fn record(
    run: DetileRun<'_>,
    cmd: vk::CommandBuffer,
    seen: &mut Hazards,
    images: &mut Images,
    work: &mut DetileWork,
) {
    // The grouped acquire publishes precisely these raw ranges at COMPUTE.
    // Each is read-only, so overlapping raw inputs cannot depend on each other.
    run.record(cmd, work);
    let scope = Scope::new(
        vk::PipelineStageFlags2::COMPUTE_SHADER,
        vk::AccessFlags2::SHADER_STORAGE_READ,
        false,
    );
    for (transfer, reads_raw) in run.transfers() {
        debug_assert!(transfer.to_image());
        if reads_raw {
            transfer.visit_raw(|span| seen.acquired_read(span, scope));
        }
        images.write(transfer.image());
    }
}
