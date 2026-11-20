use super::*;
use memory::{AddressSpace, GuestAddr};

fn ordinary<const N: usize>(
    space: &AddressSpace,
    address: GuestAddr,
) -> Result<Option<[u8; N]>, memory::Error> {
    let mut bytes = [0; N];
    match space.read(address, &mut bytes) {
        Ok(()) => Ok(Some(bytes)),
        Err(memory::Error::Host { .. })
            if space
                .cpu_guard()
                .is_some_and(|g| g.overlaps(address.get(), N as u64)) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

impl Call<'_> {
    pub(in crate::graphics) fn observe_array<const N: usize>(
        &mut self,
        address: u64,
    ) -> Result<[u8; N], BootFault> {
        let at = GuestAddr::new(address);
        if let Some(bytes) = with_memory(|s| ordinary(s, at))? {
            platform::frame_trace::event("nvn_operand", format_args!("bytes={N} source=ordinary"));
            return Ok(bytes);
        }
        let (space, native, workers) = active::with_rest(|r| {
            (
                r.space.clone(),
                r.native_graphics.clone(),
                r.workers.clone(),
            )
        });
        self.cpu.gpu_operand_page = address / memory::PAGE_SIZE;
        let native = native.ok_or_else(|| fault("missing NVN operand owner"))?;
        workers.wait_host_once(self.cpu, || {
            loop {
                let work = {
                    let mut gpu = lock_device(&native)?;
                    let GuestDevice {
                        resources, device, ..
                    } = &mut *gpu;
                    if let Some(bytes) = resources.read_operand::<N>(&space, at)? {
                        return Ok(bytes);
                    }
                    resources
                        .begin_cpu_range(device, &space, address, N as u64)?
                        .ok_or_else(|| fault("guarded NVN CPU operand has no producer"))?
                };
                platform::frame_trace::event("nvn_operand", format_args!("bytes={N} source=gpu"));
                guest_memory::Resources::finish_cpu_publication(
                    work, &native, &space, address, N as u64,
                )?;
                // Recheck after reacquiring the owner; a later write can rearm the page.
            }
        })
    }
}

/// A hint match has no authority. Only CPU-owned bytes on an actually
/// guarded page can use its shared mapping; overlapping producers retain
/// the ordinary native store fault and publication path.
pub(crate) fn try_zero_pair(address: u64) -> Result<bool, BootFault> {
    let (space, owner) = active::with_rest(|r| (r.space.clone(), r.native_graphics.clone()));
    let Some(owner) = owner else { return Ok(false) };
    let gpu = match owner.gpu.try_lock() {
        Ok(gpu) => gpu,
        Err(TryLockError::WouldBlock) => return Ok(false),
        Err(_) => {
            return Err(BootFault::Poisoned {
                what: "native NVN device",
            });
        }
    };
    let stored = if gpu.resources.canonical_operand(address, 16) {
        space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?
            .try_shared_cpu_zero_pair(GuestAddr::new(address))
            .map_err(|detail| BootFault::Memory { detail })?
    } else {
        false
    };
    platform::frame_trace::event(
        "nvn_operand_store",
        format_args!("bytes=16 shared={stored}"),
    );
    Ok(stored)
}

impl guest_memory::Resources {
    fn read_operand<const N: usize>(
        &self,
        space: &crate::map::SharedSpace,
        address: GuestAddr,
    ) -> Result<Option<[u8; N]>, BootFault> {
        let memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if self.canonical_operand(address.get(), N as u64) && memory.readable(address, N as u64) {
            let mut bytes = [0; N];
            memory
                .canonical_read(address, &mut bytes)
                .map_err(|detail| BootFault::Memory { detail })?;
            platform::frame_trace::event("nvn_operand", format_args!("bytes={N} source=canonical"));
            return Ok(Some(bytes));
        }
        ordinary(&memory, address).map_err(|detail| BootFault::Memory { detail })
    }
}
