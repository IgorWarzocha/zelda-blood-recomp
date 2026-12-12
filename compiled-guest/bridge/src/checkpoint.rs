use crate::{
    abi::Dispatch,
    dispatch::overridden_in,
    fp,
    frame::{Frame, current},
    services::{Step, callback, callback_in, fault, reserved_leaf, stop_check_in, stop_value},
};
use cpu::Cpu;
use std::mem::{MaybeUninit, take};

const MAX_GRANT: u64 = 250_000;
/// Stride between fresh `clock_gettime` probes on fast non-blocking host calls
/// while comfortably inside the 250 µs grant.
const HOST_CLOCK_STRIDE: u32 = 64;
/// Safety margin before deadline expiry where every call samples exact `monotonic_ns()`.
const CLOCK_SAFETY_MARGIN_NS: u64 = 24_000;

#[inline]
fn monotonic_ns() -> Option<u64> {
    let mut now = MaybeUninit::<libc::timespec>::uninit();
    unsafe {
        if libc::clock_gettime(libc::CLOCK_MONOTONIC, now.as_mut_ptr()) != 0 {
            return None;
        }
        let now = now.assume_init();
        Some(now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64)
    }
}

// This probe cannot call the host, fault or transfer stacks. No private Cpu
// registers have to be published for it; false requires ordinary dispatch.
#[unsafe(no_mangle)]
unsafe extern "C" fn cg_native_leaf_admit(pc: u64) -> i32 {
    let frame = current();
    if stop_value(frame) != 0 || (*frame).checkpoint_after_ns == 0 || (*frame).leaf_clock_failed {
        return 0;
    }
    if reserved_leaf(pc) || overridden_in(frame, pc) {
        return 0;
    }
    let req = (*frame).counters.requested;
    (*frame).counters.requested = req + 1;
    if (req & 255) == 0 {
        let Some(now) = monotonic_ns() else {
            (*frame).leaf_clock_failed = true;
            return 0;
        };
        (*frame).last_clock_ns = now;
        if now >= (*frame).checkpoint_after_ns {
            return 0;
        }
    }
    1
}

unsafe fn checkpoint_clock(frame: *mut Frame) -> Step<(bool, u64)> {
    stop_check_in(frame)?;
    (*frame).counters.requested += 1;
    if (*frame).leaf_clock_failed {
        return Err(fault(format_args!("cooperative checkpoint clock failed")));
    }
    let deadline = (*frame).checkpoint_after_ns;
    let cached = (*frame).last_clock_ns;
    let stride = (*frame).clock_stride;
    if deadline != 0
        && cached != 0
        && stride != 0
        && cached.saturating_add(CLOCK_SAFETY_MARGIN_NS) < deadline
    {
        (*frame).clock_stride = stride - 1;
        return Ok((false, cached));
    }
    if let Some(now) = monotonic_ns() {
        (*frame).last_clock_ns = now;
        let due = now >= deadline;
        (*frame).clock_stride = if !due && now.saturating_add(CLOCK_SAFETY_MARGIN_NS) < deadline {
            HOST_CLOCK_STRIDE - 1
        } else {
            0
        };
        return Ok((due, now));
    }
    Err(fault(format_args!("cooperative checkpoint clock failed")))
}

pub unsafe fn try_service(cpu: *mut Cpu, imm: u32) -> Step<bool> {
    let frame = current();
    let Some(service) = (*frame).lease.filter(|_| imm == 0x0b || imm == 0x10) else {
        return Ok(false);
    };
    stop_check_in(frame)?;
    if (*frame).leaf_clock_failed {
        return Ok(false);
    }
    let deadline = (*frame).checkpoint_after_ns;
    let cached = (*frame).last_clock_ns;
    let stride = (*frame).clock_stride;
    let start = if deadline != 0
        && cached != 0
        && stride != 0
        && cached.saturating_add(CLOCK_SAFETY_MARGIN_NS) < deadline
    {
        (*frame).clock_stride = stride - 1;
        cached
    } else {
        let Some(now) = monotonic_ns() else {
            return Ok(false);
        };
        (*frame).last_clock_ns = now;
        (*frame).clock_stride = HOST_CLOCK_STRIDE - 1;
        now
    };
    let receipt = service((*(*frame).call).context, imm, (*cpu).x[0], (*cpu).pc);
    if receipt.remaining_ns == 0 {
        (*frame).clock_stride = 0;
        return Ok(false);
    }
    if receipt.remaining_ns > MAX_GRANT {
        return Err(fault(format_args!("invalid cooperative service grant")));
    }
    (*cpu).x[0] = receipt.value;
    (*frame).counters.svc += 1;
    (*frame).checkpoint_after_ns = start + receipt.remaining_ns;
    if receipt.remaining_ns <= CLOCK_SAFETY_MARGIN_NS {
        (*frame).clock_stride = 0;
    }
    Ok(true)
}

/// True when control entered the host and prior frame-local facts are stale.
#[inline]
pub unsafe fn checkpoint(frame: *mut Frame, cpu: *mut Cpu) -> Step<bool> {
    stop_check_in(frame)?;
    let req = (*frame).counters.requested;
    (*frame).counters.requested = req + 1;
    if !(*frame).leaf_clock_failed && (*frame).checkpoint_after_ns != 0 && (req & 127) != 0 {
        return Ok(false);
    }
    checkpoint_due(frame, cpu)
}

#[inline(never)]
unsafe fn checkpoint_due(frame: *mut Frame, cpu: *mut Cpu) -> Step<bool> {
    if (*frame).leaf_clock_failed {
        return Err(fault(format_args!("cooperative checkpoint clock failed")));
    }
    let Some(start) = monotonic_ns() else {
        return Err(fault(format_args!("cooperative checkpoint clock failed")));
    };
    (*frame).last_clock_ns = start;
    if start < (*frame).checkpoint_after_ns {
        return Ok(false);
    }
    (*frame).counters.actual += 1;
    let snapshot = take(&mut (*frame).counters);
    let remaining = callback(
        cpu,
        7,
        &raw const snapshot as u64,
        size_of_val(&snapshot) as u64,
    )?;
    if remaining > MAX_GRANT {
        return Err(fault(format_args!("invalid cooperative checkpoint grant")));
    }
    // Anchor before the callback: scheduling/return time cannot extend a grant.
    (*frame).checkpoint_after_ns = start + remaining;
    (*frame).clock_stride = if remaining > CLOCK_SAFETY_MARGIN_NS {
        HOST_CLOCK_STRIDE - 1
    } else {
        0
    };
    Ok(true)
}

// Host callback calls this between its two logical operations, before a
// possible nested guest entry. It must return normally even when stopped.
unsafe extern "C" fn prepare_host_call(dispatch: *mut Dispatch) -> u32 {
    let frame = current();
    (*frame).last_clock_ns = (*dispatch).start_ns;
    (*frame).checkpoint_after_ns = (*dispatch).start_ns + (*dispatch).remaining_ns;
    (*frame).clock_stride = if (*dispatch).remaining_ns > CLOCK_SAFETY_MARGIN_NS {
        HOST_CLOCK_STRIDE - 1
    } else {
        0
    };
    let stop = stop_value(frame);
    fp::host();
    stop
}

pub unsafe fn host_call(
    frame: *mut Frame,
    cpu: *mut Cpu,
    address: u64,
    slot: Option<usize>,
) -> Step<bool> {
    let (due, start) = checkpoint_clock(frame)?;
    if !due {
        let resolved = slot.and_then(|index| {
            let service = (*frame).recorder.as_ref()?;
            (index < service.slot_count).then(|| (service, *service.slots.add(index)))
        });
        let mut ordinary = 0;
        if let Some((service, slot)) = resolved {
            ordinary = slot.ordinary;
            if slot.recorder != 0 {
                let receipt = (service.invoke)((*(*frame).call).context, cpu, slot);
                if complete_recorder(cpu, frame, start, receipt)? {
                    return Ok(true);
                }
            }
        }
        callback_in(frame, cpu, 1, address, ordinary)?;
        return Ok(true);
    }
    dispatch_due(frame, cpu, address, start)
}

#[inline(never)]
unsafe fn dispatch_due(frame: *mut Frame, cpu: *mut Cpu, address: u64, start: u64) -> Step<bool> {
    (*frame).counters.actual += 1;
    let mut dispatch = Dispatch {
        counters: take(&mut (*frame).counters),
        start_ns: start,
        remaining_ns: u64::MAX,
        address,
        prepare: prepare_host_call,
        dispatched: 0,
    };
    callback(
        cpu,
        9,
        &raw mut dispatch as u64,
        size_of_val(&dispatch) as u64,
    )?;
    // Re-resolve Cpu.pc when the checkpoint redirected execution.
    Ok(dispatch.dispatched != 0)
}

unsafe fn complete_recorder(
    cpu: *mut Cpu,
    frame: *mut Frame,
    start: u64,
    receipt: crate::recorder_service::RecorderReceipt,
) -> Step<bool> {
    if receipt.result == 0 {
        return Ok(false);
    }
    if receipt.result > 2 || receipt.reserved != 0 || receipt.remaining_ns > MAX_GRANT {
        return Err(fault(format_args!("invalid recorder service result")));
    }
    (*frame).counters.host_calls += 1;
    if receipt.result == 2 || receipt.remaining_ns == 0 {
        // Only the rendezvous remains. Redispatch would repeat the setter.
        (*frame).counters.actual += 1;
        (*frame).checkpoint_after_ns = 0;
        (*frame).clock_stride = 0;
        let anchor = monotonic_ns().unwrap_or(start);
        (*frame).last_clock_ns = anchor;
        let remaining = callback(cpu, 11, 0, 0)?;
        if remaining > MAX_GRANT {
            return Err(fault(format_args!("invalid cooperative recorder grant")));
        }
        (*frame).checkpoint_after_ns = anchor + remaining;
        if remaining > CLOCK_SAFETY_MARGIN_NS {
            (*frame).clock_stride = HOST_CLOCK_STRIDE - 1;
        }
    } else {
        (*frame).checkpoint_after_ns = (*frame)
            .checkpoint_after_ns
            .min(start + receipt.remaining_ns);
        if receipt.remaining_ns <= CLOCK_SAFETY_MARGIN_NS {
            (*frame).clock_stride = 0;
        }
    }
    Ok(true)
}
