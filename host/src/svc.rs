//! SVC bridge shared by guest execution paths.
//!
//! Registers carry the SVC ABI; memory stays in the shared guest map. No lock
//! words, handle lists, or thread-local buffers are copied into kernel shadows.

mod operands {
    //! Immediate CPU operands are admitted before the kernel takes its owner.
    //!
    //! This does not retain a memory-validity proof or shadow synchronization words.
    //! The kernel still performs every read, atomic operation, and original error.
    //! Retained waiter/scheduler words keep their existing ownership mechanism; an
    //! earlier CPU admission does not cover a later GPU write to those words.

    use crate::fault::BootFault;
    use crate::graphics::native_backend::{admit_cpu_ranges, admit_cpu_write_ranges};

    pub(super) fn prepare(cpu: &mut cpu::Cpu, imm: u32) -> Result<(), BootFault> {
        let (x0, x1, x2) = (cpu.x[0], cpu.x[1], cpu.x[2]);
        match imm {
            0x18 => {
                let count = x2 as i32;
                // Invalid counts and null nonempty lists return BadState first.
                if count > 0 && count as usize <= kernel::WAIT_SYNC_MAX && x1 != 0 {
                    admit_cpu_ranges(cpu, &[(x1, count as u64 * 4)])?;
                }
            }
            0x1a if x1 & 3 == 0 => admit_cpu_ranges(cpu, &[(x1, 4)])?,
            0x1b | 0x1d if x0 & 3 == 0 => {
                admit_cpu_write_ranges(cpu, &[(x0, 4)])?;
            }
            0x1c => {
                // WaitKey publishes the key before handing off the mutex. An
                // invalid first store must retain its fault before any mutex work.
                if x1 & 3 == 0 && writable(x1, 4)? {
                    admit_cpu_write_ranges(cpu, &[(x1, 4)])?;
                    if x0 & 3 == 0 {
                        admit_cpu_write_ranges(cpu, &[(x0, 4)])?;
                    }
                }
            }
            0x27 if x1 > 0 && x1 <= 65536 => admit_cpu_ranges(cpu, &[(x0, x1)])?,
            0x34 => {
                let kind = x1 as i32;
                let bytes = if kind == 3 { 8 } else { 4 };
                // Alignment and enum validation precede the original memory read.
                if (0..=3).contains(&kind) && x0 & (bytes - 1) == 0 {
                    admit_cpu_ranges(cpu, &[(x0, bytes)])?;
                }
            }
            0x35 if matches!(x1 as i32, 1 | 2) && x0 & 3 == 0 => {
                // Wake-only signalling does not access the address at all.
                admit_cpu_write_ranges(cpu, &[(x0, 4)])?;
            }
            // Break's optional diagnostic word remains best effort. In particular,
            // a failed diagnostic read must not replace the requested guest break.
            _ => {}
        }
        Ok(())
    }

    fn writable(address: u64, bytes: u64) -> Result<bool, BootFault> {
        crate::active::with_space(
            |space| Ok(space.writable(memory::GuestAddr::new(address), bytes)),
        )
        .map_err(|detail| BootFault::Memory { detail })
    }
}
use kernel::{Registers, SvcHandled, SvcOwner, SvcStep};

use crate::active;
use crate::fault::BootFault;

pub(crate) fn execute(cpu: *mut cpu::Cpu, pc: u64, imm: u32) -> Result<(), BootFault> {
    if cpu.is_null() {
        return Err(BootFault::Native {
            detail: format!("null CPU in SVC {imm:#x} at {pc:#x}"),
        });
    }
    let (workers, thread) = active::with_rest(|rest| (rest.workers.clone(), rest.thread));
    let mut regs = Registers { x: [0; 31], pc };
    // SAFETY: the native callback exclusively owns this thread's register file.
    let cpu = unsafe { &mut *cpu };
    operands::prepare(cpu, imm)?;
    regs.x.copy_from_slice(&cpu.x[..31]);
    let args = [regs.x[0], regs.x[1], regs.x[2], regs.x[3]];
    let lr = regs.x[30];
    let (step, retained) = workers.call_svc(cpu, imm, &mut regs)?;
    let (handled, retained) = match step {
        SvcStep::Returned(handled) => (handled, retained),
        SvcStep::Parked => workers.wait_gate(cpu, &mut regs, imm)?,
        SvcStep::Stopped(stop) => return Err(BootFault::Stopped { pc, stop }),
    };
    // The ordinary return checkpoint shares its call/poll guard. Memory and
    // IPC still drive after their service, and lifecycle/debug work cannot
    // carry a retained-core observation across that host work.
    let routed = matches!(handled, SvcHandled::Routed(_));
    route(handled, imm, &mut regs, cpu.tpidrro, pc)?;
    let bad_handle = regs.x[0] == u64::from(kernel::KernelResult::BadHandle.code());
    if bad_handle {
        eprintln!("host: SVC {imm:#x} at {pc:#x}, lr={lr:#x}, args={args:#x?}: BadHandle");
    }
    cpu.x[..31].copy_from_slice(&regs.x);
    // Admit a newly started child before this caller can park behind it.
    // Worker creation follows SVC completion, not every indirect guest call.
    if imm == 0x09 && regs.x[0] == 0 {
        workers.start_runnable()?;
    }
    if routed {
        workers.checkpoint(cpu)?;
    } else if !retained || bad_handle {
        // Diagnostic output can block, just like explicit host routing.
        workers.retain_core(cpu)?;
    } else {
        // Preserve stop/failure observation after the body without repeating
        // the scheduler and event-drain transaction just completed above.
        workers.check_stop(cpu.pc)?;
    }
    if platform::frame_trace::event_enabled("guest_svc_continue")
        && matches!(imm, 0x0b | 0x11 | 0x18..=0x1d | 0x34 | 0x35 | 0x43 | 0x44)
    {
        platform::frame_trace::event(
            "guest_svc_continue",
            format_args!(
                "guest={} svc={imm} pc={pc} lr={lr} x0={} cpu_ns={:?}",
                thread.raw(),
                regs.x[0],
                platform::frame_trace::thread_cpu_ns()
            ),
        );
    }
    Ok(())
}

/// Deferred SVCs returned by `Kernel::poll` use the same routing as immediate calls.
pub(crate) fn route(
    handled: SvcHandled,
    imm: u32,
    regs: &mut Registers,
    tls: u64,
    pc: u64,
) -> Result<(), BootFault> {
    if imm == 0x27 {
        use std::io::Write;
        let messages = active::with_kernel(|kernel| Ok(kernel.take_debug_text()))?;
        let mut out = std::io::stderr().lock();
        for message in messages {
            out.write_all(&message).map_err(|error| BootFault::Native {
                detail: format!("guest debug output: {error}"),
            })?;
        }
    }
    // Only CloseHandle produces session/transfer close work here. IPC's own
    // dispatch paths drain their closes internally; queued producer closes
    // are event handles and never enter the IPC teardown queue.
    if imm == 0x16 {
        crate::ipc_svc::drain_closed()?;
    }
    match handled {
        SvcHandled::Routed(SvcOwner::Memory) if imm == 0x06 => crate::query_svc::answer(regs),
        SvcHandled::Routed(SvcOwner::Memory) => crate::memory_svc::answer(regs, imm),
        SvcHandled::Routed(SvcOwner::Ipc) => crate::ipc_svc::answer(regs, tls, imm),
        SvcHandled::Routed(_) => Err(BootFault::UnsupportedSvc { pc, imm }),
        _ => Ok(()),
    }
}

#[allow(unsafe_code)]
pub(crate) mod query_svc {
    //! `QueryMemory` (SVC 0x06).
    //!
    //! The kernel routes the call. This writes the Horizon record at `x0` and
    //! returns success in `x0`, with the page-info word in `x1`.

    use kernel::Registers;
    use memory::{GuestAddr, MemoryInfo};

    use crate::active;
    use crate::fault::BootFault;

    pub(crate) fn answer(regs: &mut Registers) -> Result<(), BootFault> {
        let info_out = regs.x[0];
        let addr = regs.x[2];
        let mut info = active::with_space(|space| space.query(GuestAddr::new(addr)))
            .map_err(|detail| BootFault::Memory { detail })?;
        let view = active::with_kernel(|kernel| {
            Ok(kernel.finish_query(
                addr,
                kernel::QueryView {
                    base: info.base.get(),
                    size: info.size,
                    state: info.state as u32,
                    perm: info.perm as u32,
                },
            ))
        })?;
        info.base = GuestAddr::new(view.base);
        info.size = view.size;
        if view.state == memory::MemoryState::Stack as u32 {
            info.state = memory::MemoryState::Stack;
            info.perm = memory::Permission::ReadWrite;
            info.attr = memory::MemoryAttr::NONE;
        }
        if info_out != 0 {
            crate::graphics::admit_svc_cpu_ranges(regs.pc, &[(info_out, 0x28)], true)?;
            active::with_space(|space| space.write(GuestAddr::new(info_out), &record(&info)))
                .map_err(|detail| BootFault::Memory { detail })?;
        }
        regs.x[0] = 0;
        regs.x[1] = 0;
        Ok(())
    }

    fn record(info: &MemoryInfo) -> [u8; 0x28] {
        let mut out = [0u8; 0x28];
        out[0..8].copy_from_slice(&info.base.get().to_le_bytes());
        out[8..16].copy_from_slice(&info.size.to_le_bytes());
        out[16..20].copy_from_slice(&(info.state as u32).to_le_bytes());
        out[20..24].copy_from_slice(&info.attr.get().to_le_bytes());
        out[24..28].copy_from_slice(&(info.perm as u32).to_le_bytes());
        out[28..32].copy_from_slice(&info.ipc.to_le_bytes());
        out[32..36].copy_from_slice(&info.device.to_le_bytes());
        out
    }
}

pub(crate) mod memory_svc {
    //! Memory supervisor calls other than `QueryMemory`.
    //!
    //! The kernel routes them. Each call maps, unmaps, or updates only the range
    //! in its registers and returns that call's result.

    use kernel::Registers;
    use memory::{GuestAddr, MemoryAttr, Permission};

    use crate::active;
    use crate::fault::BootFault;

    pub(crate) fn answer(regs: &mut Registers, imm: u32) -> Result<(), BootFault> {
        // SetHeapSize, UnmapMemory and UnmapPhysicalMemory can discard freed pages
        // with madvise, which can run for milliseconds. UnmapMemory's stack move
        // also copies guest bytes. Heap growth and calls that change nothing use
        // this same wrapper. The virtual core is given up first. The address-space
        // lock is taken after that and stays held until the call finishes, so a
        // discarded range cannot be mapped again over pages still being dropped.
        // The SVC result is kept while the core returns.
        let discards = matches!(imm, 0x01 | 0x05 | 0x2d);
        let away = if discards {
            leave_core(regs.pc)?
        } else {
            false
        };
        let result = apply(regs, imm);
        if discards {
            finish_discard(regs.pc, away, result)
        } else {
            result
        }
    }

    fn apply(regs: &mut Registers, imm: u32) -> Result<(), BootFault> {
        let result = match imm {
            0x01 => heap(regs)?,
            0x02 => permission(regs)?,
            0x03 => attribute(regs)?,
            0x04 => moved(regs, false)?,
            0x05 => moved(regs, true)?,
            0x2c => physical(regs, false)?,
            0x2d => physical(regs, true)?,
            _ => return Err(BootFault::UnsupportedSvc { pc: regs.pc, imm }),
        };
        regs.x[0] = u64::from(result);
        Ok(())
    }

    fn leave_core(pc: u64) -> Result<bool, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        active::with_kernel(|kernel| {
            kernel
                .core_away(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })
        })
    }

    fn finish_discard<T>(
        pc: u64,
        away: bool,
        result: Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let resumed = if away {
            let thread = active::with_rest(|rest| rest.thread);
            active::with_kernel(|kernel| {
                kernel
                    .core_back(thread)
                    .map_err(|detail| BootFault::Kernel { pc, detail })
            })
        } else {
            Ok(())
        };
        // Restore the core on failure too, retaining the original service fault.
        result.and_then(|value| resumed.map(|()| value))
    }

    fn heap(regs: &mut Registers) -> Result<u32, BootFault> {
        let size = regs.x[1];
        match active::with_space(|space| space.set_heap_size(size)) {
            Ok(base) => {
                // SVC 0x01 returns the base in x1; x0 is not an output pointer.
                regs.x[1] = base.get();
                Ok(0)
            }
            Err(memory::Error::HeapSize(result)) => Ok(result.get()),
            Err(detail) => Err(BootFault::Memory { detail }),
        }
    }

    fn permission(regs: &mut Registers) -> Result<u32, BootFault> {
        let Some(perm) = perm(regs.x[2]) else {
            return Ok(memory::SvcResult::INVALID_NEW_PERMISSION.get());
        };
        guest(|space| space.set_permission(GuestAddr::new(regs.x[0]), regs.x[1], perm))
    }

    fn attribute(regs: &mut Registers) -> Result<u32, BootFault> {
        guest(|space| {
            space.set_attribute(
                GuestAddr::new(regs.x[0]),
                regs.x[1],
                MemoryAttr::new(regs.x[2] as u32),
                MemoryAttr::new(regs.x[3] as u32),
            )
        })
    }

    fn moved(regs: &mut Registers, unmap: bool) -> Result<u32, BootFault> {
        let dst = GuestAddr::new(regs.x[0]);
        let src = GuestAddr::new(regs.x[1]);
        let size = regs.x[2];
        guest(|space| {
            if unmap {
                space.unmap(dst, src, size)
            } else {
                space.map(dst, src, size)
            }
        })
    }

    fn physical(regs: &mut Registers, unmap: bool) -> Result<u32, BootFault> {
        let addr = GuestAddr::new(regs.x[0]);
        let size = regs.x[1];
        guest(|space| {
            if unmap {
                space.unmap_physical(addr, size)
            } else {
                space.map_physical(addr, size)
            }
        })
    }

    fn perm(raw: u64) -> Option<Permission> {
        Some(match raw as u32 {
            0 => Permission::None,
            1 => Permission::Read,
            3 => Permission::ReadWrite,
            5 => Permission::ReadExecute,
            _ => return None,
        })
    }

    fn guest(
        body: impl FnOnce(&mut memory::AddressSpace) -> Result<memory::SvcResult, memory::Error>,
    ) -> Result<u32, BootFault> {
        match active::with_space(body) {
            Ok(result) => Ok(result.get()),
            Err(detail) => Err(BootFault::Memory { detail }),
        }
    }
}

pub(crate) mod ipc_svc {
    //! Guest SVC buffers and registers around the process-owned IPC transport.

    use kernel::Registers;
    use memory::{ADDRESS_LIMIT, GuestAddr};

    use crate::active;
    use crate::fault::BootFault;

    pub(crate) fn answer(regs: &mut Registers, tls: u64, imm: u32) -> Result<(), BootFault> {
        match imm {
            0x1f => connect(regs),
            0x21 => send(regs, tls, ipc::Handle(regs.x[0] as u32)),
            0x22 if regs.x[1] >= ipc::IPC_MSG_BYTES as u64 => {
                send(regs, regs.x[0], ipc::Handle(regs.x[2] as u32))
            }
            0x22 => {
                regs.x[0] = u64::from(ipc::ResultCode::INVALID_SIZE.0);
                Ok(())
            }
            0x15 => transfer(regs),
            _ => Err(BootFault::UnsupportedSvc { pc: regs.pc, imm }),
        }
    }

    fn transfer(regs: &mut Registers) -> Result<(), BootFault> {
        let (addr, size, perm) = (regs.x[1], regs.x[2], regs.x[3]);
        let invalid =
            if addr & 0xfff != 0 || addr.checked_add(size).is_none_or(|end| end > ADDRESS_LIMIT) {
                Some(ipc::ResultCode::INVALID_ADDRESS.0)
            } else if size == 0 || size & 0xfff != 0 {
                Some(ipc::ResultCode::INVALID_SIZE.0)
            } else if !matches!(perm, 0 | 1 | 3) {
                Some(memory::SvcResult::INVALID_NEW_PERMISSION.get())
            } else {
                None
            };
        if let Some(result) = invalid {
            regs.x[0] = u64::from(result);
            return Ok(());
        }
        let backed = active::with_space(|space| Ok(space.writable(GuestAddr::new(addr), size)))
            .map_err(|detail| BootFault::Memory { detail })?;
        if !backed {
            regs.x[0] = u64::from(ipc::ResultCode::INVALID_ADDRESS.0);
            return Ok(());
        }
        // As in runtime/ipc.c, in-process services borrow validated host-visible
        // memory, not a second virtual mapping. The process owns these pages;
        // Kernel CloseHandle retires the store's metadata through IpcClosed.
        // Audio consumes only the work-buffer description, never a retained pointer.
        let handle = with_store(|store, kernel| {
            store.create_transfer_memory(
                ipc::TransferMemory {
                    addr,
                    size,
                    perm: perm as u32,
                },
                kernel,
            )
        })?;
        regs.x[0] = 0;
        regs.x[1] = u64::from(handle.0);
        Ok(())
    }

    fn connect(regs: &mut Registers) -> Result<(), BootFault> {
        let name = port_name(regs.pc, regs.x[1])?;
        let name = std::str::from_utf8(&name).map_err(|_| BootFault::Ipc {
            detail: ipc::Error::Malformed("port name is not UTF-8"),
        })?;
        let handle = with_store(|store, kernel| store.connect_to_named_port(name, kernel))?;
        regs.x[0] = 0;
        regs.x[1] = u64::from(handle.0);
        Ok(())
    }

    fn port_name(pc: u64, addr: u64) -> Result<Vec<u8>, BootFault> {
        let invalid = || BootFault::Memory {
            detail: memory::Error::Unreadable {
                addr,
                size: ipc::PORT_NAME_LEN as u64,
            },
        };
        let mut name = Vec::new();
        for offset in 0..ipc::PORT_NAME_LEN {
            let at = addr
                .checked_add(offset as u64)
                .filter(|&at| at < ADDRESS_LIMIT)
                .ok_or_else(invalid)?;
            // Only reached bytes are observed. NUL before another page or an
            // invalid suffix retains its original first-fault precedence.
            crate::graphics::admit_svc_cpu_ranges(pc, &[(at, 1)], false)?;
            let byte = active::with_space(|space| {
                let mut byte = [0];
                space.read(GuestAddr::new(at), &mut byte)?;
                Ok(byte[0])
            })
            .map_err(|detail| BootFault::Memory { detail })?;
            if byte == 0 {
                return Ok(name);
            }
            name.push(byte);
        }
        Err(invalid())
    }

    fn send(regs: &mut Registers, addr: u64, handle: ipc::Handle) -> Result<(), BootFault> {
        let mut message = [0; ipc::IPC_MSG_BYTES];
        active::with_space(|space| validate_writable(space, addr, message.len() as u64))
            .map_err(|detail| BootFault::Memory { detail })?;
        crate::graphics::admit_svc_cpu_ranges(regs.pc, &[(addr, message.len() as u64)], false)?;
        active::with_space(|space| space.read(GuestAddr::new(addr), &mut message))
            .map_err(|detail| BootFault::Memory { detail })?;
        let result = send_sync(handle, &mut message, regs.pc)?;
        crate::graphics::admit_svc_cpu_ranges(regs.pc, &[(addr, message.len() as u64)], true)?;
        active::with_space(|space| space.write(GuestAddr::new(addr), &message))
            .map_err(|detail| BootFault::Memory { detail })?;
        regs.x[0] = u64::from(result.0);
        Ok(())
    }

    fn send_sync(
        handle: ipc::Handle,
        message: &mut [u8; ipc::IPC_MSG_BYTES],
        pc: u64,
    ) -> Result<ipc::ResultCode, BootFault> {
        loop {
            match with_store(|store, kernel| store.begin_sync(handle, message, kernel))? {
                ipc::SyncStep::Complete(result) => return Ok(result),
                ipc::SyncStep::Work(work) => {
                    let away = leave_core(pc);
                    // Accepted work must reach finish even if leaving the core
                    // failed. Completion owns the original service and its refs.
                    let completion = work.execute();
                    let result =
                        with_store(|store, kernel| store.finish_sync(completion, message, kernel));
                    return return_core(pc, away, result);
                }
                ipc::SyncStep::Wait(wait) => {
                    let workers = active::with_rest(|rest| rest.workers.clone());
                    workers.wait_ipc(pc, &wait)?;
                    // Revalidate the original saved request after the prior
                    // endpoint response commits. A wake grants no service result.
                }
            }
        }
    }

    fn leave_core(pc: u64) -> Result<bool, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        active::with_kernel(|kernel| {
            kernel
                .core_away(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })
        })
    }

    fn return_core<T>(
        pc: u64,
        away: Result<bool, BootFault>,
        result: Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        let resumed = away.and_then(|away| {
            if !away {
                return Ok(());
            }
            let thread = active::with_rest(|rest| rest.thread);
            active::with_kernel(|kernel| {
                kernel
                    .core_back(thread)
                    .map_err(|detail| BootFault::Kernel { pc, detail })
            })
        });
        // Restore ownership on failure too, retaining the original service fault.
        // The shared SVC exit checkpoint admits guest execution after this returns.
        result.and_then(|value| resumed.map(|()| value))
    }

    fn validate_writable(
        space: &mut memory::AddressSpace,
        addr: u64,
        size: u64,
    ) -> Result<(), memory::Error> {
        if !space.writable(GuestAddr::new(addr), size) {
            return Err(memory::Error::NotWritable { addr, size });
        }
        Ok(())
    }

    pub(crate) fn drain_closed() -> Result<(), BootFault> {
        with_store(|store, kernel| {
            store.drain_closed(kernel);
            Ok(())
        })
    }

    fn with_store<R>(
        body: impl FnOnce(&mut ipc::SessionStore, &mut kernel::Kernel) -> Result<R, ipc::Error>,
    ) -> Result<R, BootFault> {
        // Kernel -> IPC is the process-wide lock order. Handlers must not call
        // guest code, acquire another kernel guard, or retain borrowed requests.
        // Deferred service work and endpoint waits run after both guards drop.
        let store = active::with_rest(|rest| rest.ipc.clone());
        active::with_kernel(|kernel| {
            let mut store = store
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "IPC" })?;
            body(&mut store, kernel).map_err(|detail| BootFault::Ipc { detail })
        })
    }
}
