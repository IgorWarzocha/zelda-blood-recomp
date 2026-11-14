//! One C transition for a checkpoint immediately followed by a host call.
use crate::{CallbackError, CpuCounters, Event, Host};
use cpu::Cpu;

#[repr(C)]
struct Dispatch {
    counters: CpuCounters,
    start_ns: u64,
    remaining_ns: u64,
    address: u64,
    prepare: extern "C" fn(*mut Dispatch) -> u32,
    dispatched: u32,
}

pub(crate) unsafe fn invoke<H: Host>(
    host: &mut H,
    cpu: &mut Cpu,
    address: u64,
    size: u64,
) -> Result<u64, CallbackError> {
    if address == 0
        || size != size_of::<Dispatch>() as u64
        || address % align_of::<Dispatch>() as u64 != 0
    {
        return Err(CallbackError::Fault("invalid fused dispatch ABI".into()));
    }
    // The negotiated C entry keeps this record on its stack until we return.
    let dispatch = unsafe { &mut *(address as *mut Dispatch) };
    host.cpu_statistics(dispatch.counters);
    let remaining = match host.callback(Event::Checkpoint, cpu) {
        Err(CallbackError::Switch(target)) => {
            // Checkpoints cannot switch. Drop the reservation before C unwinds,
            // just as the separate checkpoint callback releases its claim.
            drop(target);
            return Err(CallbackError::Fault(
                "fiber switch requested outside SDK switch or fiber return".into(),
            ));
        }
        result => result?,
    };
    if remaining > 250_000 {
        return Err(CallbackError::Fault(
            "invalid cooperative checkpoint grant".into(),
        ));
    }
    dispatch.remaining_ns = remaining;
    if cpu.pc != dispatch.address {
        return Ok(0);
    }
    // This private C helper installs the grant, restores the host fenv and
    // reads stop. It returns normally; only the outer C frame may unwind or
    // switch stacks once this whole Rust callback has returned.
    let stop = (dispatch.prepare)(std::ptr::from_mut(dispatch));
    if stop != 0 {
        return Err(CallbackError::Stop(stop));
    }
    dispatch.dispatched = 1;
    host.host_call_after_checkpoint(dispatch.address, cpu)
}

const _: () = {
    assert!(std::mem::offset_of!(Dispatch, prepare) == 104);
    assert!(size_of::<Dispatch>() == 120);
};
