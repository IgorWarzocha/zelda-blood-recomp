use super::*;
use guest_memory::Sample;
use memory::{AddressSpace, GuestAddr};

pub(in crate::graphics) fn try_lock_publication(
    owner: &SharedDevice,
) -> Result<Option<std::sync::MutexGuard<'_, GuestDevice>>, BootFault> {
    match owner.gpu.try_lock() {
        Ok(guest) => Ok(Some(guest)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Poisoned(_)) => Err(BootFault::Poisoned {
            what: "native NVN device",
        }),
    }
}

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
    #[track_caller]
    pub(in crate::graphics) fn observe_array<const N: usize>(
        &mut self,
        address: u64,
    ) -> Result<[u8; N], BootFault> {
        self.observe_operand(address, false)
    }

    #[track_caller]
    pub(super) fn observe_timestamp(&mut self, address: u64) -> Result<[u8; 16], BootFault> {
        self.observe_operand(address, true)
    }

    #[track_caller]
    fn observe_operand<const N: usize>(
        &mut self,
        address: u64,
        timestamp: bool,
    ) -> Result<[u8; N], BootFault> {
        let at = GuestAddr::new(address);
        if let Some(bytes) = with_memory(|s| ordinary(s, at))? {
            platform::frame_trace::event("nvn_operand", format_args!("bytes={N} source=ordinary"));
            return Ok(bytes);
        }
        let caller = std::panic::Location::caller();
        let (space, native, workers, guest) = active::with_rest(|r| {
            (
                r.space.clone(),
                r.native_graphics.clone(),
                r.workers.clone(),
                r.thread.raw(),
            )
        });
        self.cpu.gpu_operand_page = address / memory::PAGE_SIZE;
        workers.wait_host_once(self.cpu, || {
            loop {
                let work = {
                    let mut gpu = lock_device(&native)?;
                    let GuestDevice {
                        resources, device, ..
                    } = &mut *gpu;
                    match resources.read_operand::<N>(&space, at)? {
                        Sample::Value(bytes) => return Ok(bytes),
                        Sample::Wait(receipt) => Err(receipt),
                        Sample::Device(span) if span.has_raw_host_mapping() => {
                            // This is an actual CPU read, not a GPU preview. The
                            // exact release is waited outside both owners, then
                            // the original logical operand is requalified.
                            let receipt =
                                resources.prepare_host_read(device, std::slice::from_ref(&span))?;
                            resources.remember_sdk_read(
                                address, N as u64, !receipt.completed().map_err(fault)?,
                            )?;
                            if timestamp {
                                device.observe_timestamp_storage(&span);
                            }
                            Err(receipt.into())
                        }
                        Sample::Device(_) | Sample::Unavailable => Ok(resources
                            .begin_cpu_range(device, &space, address, N as u64)?
                            .ok_or_else(|| fault("guarded NVN CPU operand has no producer"))?),
                    }
                };
                let work = match work {
                    Ok(page) => page,
                    Err(receipt) => {
                        let _wait = (N == 16 && platform::frame_trace::selected_guest_active(guest))
                            .then(|| {
                                platform::frame_trace::Span::begin(
                                    "nvn_raw_observer_wait",
                                    format_args!(
                                        "guest={guest} release={} address={address} bytes={N} caller={caller}",
                                        receipt.value()
                                    ),
                                )
                            });
                        if !receipt.wait_timeout(u64::MAX).map_err(fault)? {
                            return Err(fault("native operand producer did not complete"));
                        }
                        continue;
                    }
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
    ) -> Result<Sample<N>, BootFault> {
        let memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if self.canonical_operand(address.get(), N as u64) && memory.readable(address, N as u64) {
            let mut bytes = [0; N];
            memory
                .canonical_read(address, &mut bytes)
                .map_err(|detail| BootFault::Memory { detail })?;
            platform::frame_trace::event("nvn_operand", format_args!("bytes={N} source=canonical"));
            return Ok(Sample::Value(bytes));
        }
        match ordinary(&memory, address).map_err(|detail| BootFault::Memory { detail })? {
            Some(value) => Ok(Sample::Value(value)),
            None => self.sample_raw::<N>(&memory, address.get()),
        }
    }
}
