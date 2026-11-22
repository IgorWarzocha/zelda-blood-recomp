//! Qualify original render bodies whose guest writes are covered by a device gate.
use super::Program;
use crate::{Device, commands::Op};
use std::sync::Arc;

pub(super) fn admit(program: &Program, device: &Device) -> Result<(), &'static str> {
    let body = &program.0;
    if !Arc::ptr_eq(&body.ctx, device.context()) || body.validate(&device.maps).is_err() {
        return Err("draw-mapping");
    }
    // with_gpu_gate retains this original source. Already linked physical
    // products must not lose their replacements, bridges or later fragments.
    if !body._bridges.is_empty() || !body._launches.is_empty() || !body.tail.is_empty() {
        return Err("draw-linked");
    }
    if body.gate.is_some() {
        return Err("draw-nested-gate");
    }
    if !body.source.can_group() {
        return Err("draw-grouping");
    }
    if !body.uploads_ready().is_ok_and(|ready| ready) {
        return Err("draw-upload");
    }
    if body.source.ops.is_empty() {
        return Err("draw-empty");
    }
    for op in &body.source.ops {
        match op {
            // Clear::encode uses LOAD plus gated ClearAttachments, never an
            // unconditional load-op clear. Launch::encode gates the actual
            // graphics invocation, including its shader storage writes.
            Op::Clear(_) => {}
            Op::Launch(launch) if launch.draw().is_some() => {
                launch.predicate_ready()?;
            }
            other => return Err(unsupported(other)),
        }
    }
    // A skipped writer preserves the existing image version. The host also
    // qualifies exact raw writes and rejects representation changes that
    // cannot preserve the original version. State setup and ordered alias
    // copies may run outside the gate; they do not invent a new guest value.
    if program
        .texture_writes()
        .iter()
        .any(|access| access.surface.last_write_value().is_none())
    {
        return Err("uninitialized-target");
    }
    Ok(())
}

fn unsupported(op: &Op) -> &'static str {
    match op {
        Op::Launch(_) => "draw-dispatch",
        Op::Compare(_) => "draw-comparison",
        Op::EventSignal(_) => "draw-event",
        Op::Timestamp(_) | Op::SampleBoundary(..) | Op::SampleReport(..) | Op::SampleReduce(_) => {
            "draw-query"
        }
        Op::Scene(_) => "draw-scene",
        Op::Barrier(_) => "draw-barrier",
        Op::HostRead(_) | Op::HostRaw(_) => "draw-host-visibility",
        Op::TileTransfer(_)
        | Op::Astc(_)
        | Op::ReadBlocks(_)
        | Op::CopyImage(_)
        | Op::Regions(_)
        | Op::ClearTexture(_)
        | Op::Copy { .. }
        | Op::Fill { .. }
        | Op::Image(_)
        | Op::InitializeImage(_)
        | Op::UploadImage(_) => "draw-transfer",
        Op::Clear(_) => unreachable!("render operations were admitted"),
    }
}
