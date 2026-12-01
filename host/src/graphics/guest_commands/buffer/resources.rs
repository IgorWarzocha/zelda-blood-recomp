//! Retain immutable registry results before waiting for the original recorder.
//! Deferred errors preserve its tombstone, recording and command-budget order.
use super::{Buffer, COMMAND_MIN, Call, GuestDevice, Recorder, fault};
use crate::{fault::BootFault, graphics::guest_commands::bindings::RetainedBinding};
use std::sync::Arc;

pub(in crate::graphics) enum Resources {
    Binding(Result<RetainedBinding, BootFault>),
    CommandMemory {
        size: u64,
        capacity: Result<Option<u64>, BootFault>,
    },
    Scratch(Result<(), BootFault>),
}

impl Resources {
    pub(in crate::graphics) const fn owns(name: &str) -> bool {
        matches!(
            name.as_bytes(),
            b"nvnCommandBufferBindProgram"
                | b"nvnCommandBufferSetTexturePool"
                | b"nvnCommandBufferSetSamplerPool"
                | b"nvnCommandBufferAddCommandMemory"
                | b"nvnCommandBufferSetShaderScratchMemory"
        )
    }

    /// Lock-free capture using shared `RwLock` mirrors without locking `owners.gpu`.
    pub(in crate::graphics) fn capture_shared(
        buffers: &crate::graphics::guest_memory::BufferObjects,
        programs: &crate::graphics::guest_shaders::SharedPrograms,
        descriptors: &crate::graphics::guest_memory::DescriptorObjects,
        x: &[u64],
        name: &str,
    ) -> Self {
        match name {
            "nvnCommandBufferAddCommandMemory" => Self::CommandMemory {
                size: x[3],
                capacity: command_capacity_shared(buffers, x),
            },
            "nvnCommandBufferSetShaderScratchMemory" => Self::Scratch(if x[1] != 0 {
                buffers.pool_range(x[1], x[2], x[3]).map(|_| ())
            } else if x[2] != 0 || x[3] != 0 {
                Err(fault("NVN shader scratch range has no memory pool"))
            } else {
                Ok(())
            }),
            _ => Self::Binding(RetainedBinding::capture_shared(
                programs,
                descriptors,
                x,
                name,
            )),
        }
    }

    /// No byte read, analysis nomination, recorder mutation or guest callback.
    pub(in crate::graphics) fn capture(guest: &GuestDevice, x: &[u64], name: &str) -> Self {
        match name {
            "nvnCommandBufferAddCommandMemory" => Self::CommandMemory {
                size: x[3],
                capacity: command_capacity(guest, x),
            },
            "nvnCommandBufferSetShaderScratchMemory" => Self::Scratch(if x[1] != 0 {
                guest.resources.pool_range(x[1], x[2], x[3]).map(|_| ())
            } else if x[2] != 0 || x[3] != 0 {
                Err(fault("NVN shader scratch range has no memory pool"))
            } else {
                Ok(())
            }),
            _ => Self::Binding(RetainedBinding::capture(
                &guest.shaders,
                &guest.resources,
                x,
                name,
            )),
        }
    }

    pub(in crate::graphics) fn record(
        self,
        recorder: &mut Recorder,
        call: &mut Call<'_>,
    ) -> Result<(), BootFault> {
        let buffer = recorder.buffer(call.cpu.x[0])?;
        match self {
            Self::Binding(binding) => {
                // set settles scalars and checks the live recording before
                // observing the retained registry verdict. Refill still uses
                // the original cloned-context validation and retry callback.
                buffer.set(call, move |context, _| {
                    binding?.apply(Arc::make_mut(&mut context.registers));
                    Ok(true)
                })?;
            }
            Self::CommandMemory { size, capacity } => {
                let capacity = capacity?;
                buffer.command_size = size;
                buffer.command_capacity = capacity;
                buffer.command_used = 0;
            }
            Self::Scratch(range) => {
                buffer.list()?;
                range?;
                // Ampere local memory is invocation-private SPIR-V. The guest
                // declaration is checked, but Vulkan owns physical spill bytes.
                charge_scratch(buffer, call)?;
            }
        }
        Ok(())
    }
}

fn command_capacity_shared(
    buffers: &crate::graphics::guest_memory::BufferObjects,
    x: &[u64],
) -> Result<Option<u64>, BootFault> {
    if x[1] == 0 {
        return Ok(None);
    }
    if !x[2].is_multiple_of(4) {
        return Err(fault(("unaligned NVN command memory offset", x[2])));
    }
    let checked = if x[3] == COMMAND_MIN { 1 } else { x[3] };
    Ok(Some(buffers.pool_remaining(x[1], x[2], checked)?.min(x[3])))
}

fn command_capacity(guest: &GuestDevice, x: &[u64]) -> Result<Option<u64>, BootFault> {
    if x[1] == 0 {
        // Pool-free recording measures a future allocation, with no byte cap.
        return Ok(None);
    }
    if !x[2].is_multiple_of(4) {
        return Err(fault(("unaligned NVN command memory offset", x[2])));
    }
    // The SDK minimum is a logical recorder budget, not a guest byte lease.
    let checked = if x[3] == COMMAND_MIN { 1 } else { x[3] };
    Ok(Some(
        guest
            .resources
            .pool_remaining(x[1], x[2], checked)?
            .min(x[3]),
    ))
}

fn charge_scratch(buffer: &mut Buffer, call: &mut Call<'_>) -> Result<(), BootFault> {
    if !buffer.can_charge(24) {
        return buffer.refill_command(call, 24);
    }
    buffer.charge(24)
}
