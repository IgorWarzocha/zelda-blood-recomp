//! Observe just one aligned counter value; never read the timestamp between operands.
use super::*;
use crate::map::SharedSpace;
use memory::GuestAddr;

pub(in crate::graphics) enum Operand {
    Ready(u64),
    Publish(u64),
    Device(nvn::Readback),
}

impl Resources {
    pub(in crate::graphics) fn predicate_operand(
        &mut self,
        space: &SharedSpace,
        device: &mut nvn::Device,
        address: u64,
    ) -> Result<Operand, BootFault> {
        let limit = add(address, 8)?;
        let mut cpu = None;
        self.pools.cpu_aliases(address, limit, |_, start, end, at| {
            if start == address && end == limit {
                cpu = Some(at);
            }
        });
        if let Some(at) = cpu {
            let mem = space
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "memory" })?;
            let va = GuestAddr::new(at);
            let mut word = [0u8; 8];
            if !mem.readable(va, 8) {
                return Err(BootFault::Memory {
                    detail: memory::Error::Unreadable { addr: at, size: 8 },
                });
            }
            if self.canonical_operand(at, 8) {
                mem.canonical_read(va, &mut word)
            } else if mem.cpu_guard().is_some_and(|g| g.overlaps(at, 8)) {
                return Ok(Operand::Publish(at));
            } else {
                mem.read(va, &mut word)
            }
            .map_err(|detail| BootFault::Memory { detail })?;
            return Ok(Operand::Ready(u64::from_le_bytes(word)));
        }
        let span = device.binding(address, 8).map_err(fault)?;
        self.prepare_texel_read(device, std::slice::from_ref(&span), None)?;
        Ok(Operand::Device(
            device.begin_read_physical_ranges(&[span]).map_err(fault)?,
        ))
    }
}
