//! Recorder settings whose values need no live device or resource owner.
use super::{Buffer, Call, Part, Point, add, fault};
use crate::fault::BootFault;

pub(super) fn record(
    buffer: &mut Buffer,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = &call.cpu.x;
    let bytes = match name {
        "nvnCommandBufferSetRecordingMode" => {
            let engine = super::super::count(x[1], 4)? as u8;
            call.write(add(x[0], 0x18)?, &u32::from(engine).to_le_bytes())?;
            buffer.engine = engine;
            if buffer.open.is_some() {
                buffer.seal_chunk()?;
                buffer
                    .list()?
                    .parts
                    .push(Part::Point(Point::Engine(engine)));
            }
            return Ok(true);
        }
        "nvnCommandBufferSetComputeOverlapMode" | "nvnCommandBufferSetComputeWorkloadPriority" => {
            // Both guest engines use the same native queue and fixed priority.
            8
        }
        "nvnCommandBufferSetConservativeRasterEnable"
        | "nvnCommandBufferSetConservativeRasterDilate" => {
            let ordinary = match name {
                "nvnCommandBufferSetConservativeRasterEnable" => x[1] as u8 == 0,
                _ => f32::from_bits(call.cpu.v[0] as u32) == 0.,
            };
            if !ordinary {
                return Err(fault(
                    "NVN conservative rasterization is not enabled on the Vulkan device",
                ));
            }
            16
        }
        _ => return Ok(false),
    };
    if !buffer.can_charge(bytes) {
        buffer.refill_command(call, bytes)?;
    } else {
        buffer.charge(bytes)?;
    }
    Ok(true)
}
