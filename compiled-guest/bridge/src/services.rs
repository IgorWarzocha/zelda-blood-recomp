use crate::{
    abi::Dispatch,
    fiber::{self, Fiber},
    fp,
    frame::{Frame, RET_HOST, current},
    jump::Jump,
};
use cpu::Cpu;
use std::{fmt, io::Write, sync::atomic::Ordering};

pub enum Control {
    Jump(*mut Jump),
    Switch(*mut Fiber),
}
pub type Step<T> = Result<T, Control>;

#[inline]
pub unsafe fn stop_value(frame: *mut Frame) -> u32 {
    (*(*frame).stop_word).load(Ordering::Relaxed)
}

#[inline]
pub unsafe fn stop_check() -> Step<()> {
    stop_check_in(current())
}

#[inline]
pub unsafe fn stop_check_in(frame: *mut Frame) -> Step<()> {
    let code = stop_value(frame);
    if code != 0 {
        let call = (*frame).call;
        (*call).reply.kind = 1;
        (*call).reply.code = code;
        Err(Control::Jump(&raw mut (*frame).stop))
    } else {
        Ok(())
    }
}

#[cold]
pub unsafe fn fault(message: fmt::Arguments<'_>) -> Control {
    fp::host();
    let frame = current();
    let reply = &mut (*(*frame).call).reply;
    reply.kind = 2;
    reply.message.fill(0);
    let mut text = &mut reply.message[..255];
    let _ = write!(text, "{message}");
    Control::Jump(&raw mut (*frame).stop)
}

pub unsafe fn callback(c: *mut Cpu, tag: u32, a: u64, b: u64) -> Step<u64> {
    callback_in(current(), c, tag, a, b)
}

#[inline(always)]
pub unsafe fn callback_in(frame: *mut Frame, c: *mut Cpu, tag: u32, a: u64, b: u64) -> Step<u64> {
    stop_check_in(frame)?;
    match tag {
        1 => (*frame).counters.host_calls += 1,
        2 => (*frame).counters.svc += 1,
        3 => (*frame).counters.spin += 1,
        _ => {}
    }
    let call = (*frame).call;
    let Some(invoke) = (*call).callback else {
        return Err(fault(format_args!("guest call has no callback")));
    };
    // Each entry (including reentry and fibre roots) owns an initialized
    // reply. Success only writes value. Fault and stop terminate this entry.
    let reply = &raw mut (*call).reply;
    let guest_fp = fp::Env::capture();
    (*frame).caller_fp.restore_from(guest_fp.raw());
    invoke((*call).context, c, tag, a, b, reply);
    guest_fp.restore_and_sync(c);

    let dispatched = if tag == 9 {
        let dispatch = a as *const Dispatch;
        if (*dispatch).dispatched != 0 {
            (*frame).counters.host_calls += 1;
            true
        } else {
            if (*dispatch).remaining_ns <= 250_000 {
                (*frame).checkpoint_after_ns = (*dispatch).start_ns + (*dispatch).remaining_ns;
            }
            false
        }
    } else {
        false
    };
    if (*reply).kind == 3 {
        let target = (*reply).value as *mut Fiber;
        // The switch is a command, not an exit status. Consume it before
        // resumption can inspect this entry's reply on another worker.
        (*reply).kind = 0;
        if tag != 1 && tag != 8 && !dispatched {
            if !target.is_null() {
                fiber::cg_fiber_release(target);
            }
            return Err(fault(format_args!(
                "fiber switch requested outside SDK switch or fiber return"
            )));
        }
        return Err(Control::Switch(target));
    }
    if (*reply).kind != 0 {
        return Err(Control::Jump(&raw mut (*frame).stop));
    }
    Ok((*reply).value)
}

pub unsafe fn ticks() -> Step<u64> {
    let frame = current();
    let call = (*frame).call;
    (*frame).counters.ticks += 1;
    if let Some(service) = (*call).ticks {
        crate::checkpoint::checkpoint(frame, (*call).cpu)?;
        Ok(service())
    } else {
        callback((*call).cpu, 4, 0, 0)
    }
}

pub unsafe fn tick_hz() -> Step<u64> {
    let frame = current();
    let call = (*frame).call;
    (*frame).counters.tick_hz += 1;
    let cpu = (*call).cpu;
    let hz = if let Some(service) = (*call).tick_hz {
        crate::checkpoint::checkpoint(frame, cpu)?;
        u64::from(service())
    } else {
        callback(cpu, 5, 0, 0)?
    };
    if hz == 0 || hz > u64::from(u32::MAX) {
        return Err(fault(format_args!("invalid guest counter frequency")));
    }
    Ok(hz)
}

pub unsafe fn pacga(data: u64, modifier: u64) -> Step<u64> {
    let frame = current();
    let call = (*frame).call;
    (*frame).counters.pacga += 1;
    if let Some(service) = (*call).pacga {
        crate::checkpoint::checkpoint(frame, (*call).cpu)?;
        Ok(service(data, modifier))
    } else {
        callback((*call).cpu, 6, data, modifier)
    }
}

pub unsafe fn returned(c: *mut Cpu) -> Step<u64> {
    if let Some(address) = fiber::mark_returned() {
        callback(c, 8, address, (*c).x[0])?;
        return Err(fault(format_args!(
            "finished fiber resumed or return handler did not switch"
        )));
    }
    Ok(0)
}

pub fn in_host_window(pc: u64) -> bool {
    pc.wrapping_sub(HOST_BASE) < HOST_SIZE
}

const HOST_BASE: u64 = 0x7020000000;
const HOST_SIZE: u64 = 0x100000;

pub fn host_slot(pc: u64) -> Option<usize> {
    let offset = pc.wrapping_sub(HOST_BASE);
    (offset < HOST_SIZE && offset & 15 == 0).then_some((offset >> 4) as usize)
}

pub fn reserved_leaf(pc: u64) -> bool {
    pc == RET_HOST || in_host_window(pc)
}
