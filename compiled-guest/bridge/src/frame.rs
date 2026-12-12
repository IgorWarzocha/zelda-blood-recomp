use crate::{
    abi::{Call, Counters, Lease},
    fiber, fp,
    jump::Jump,
    recorder_service::RecorderService,
};
use cpu::{Cpu, RtGuestJump};
use std::{cell::Cell, ptr, sync::atomic::AtomicU32};

pub const RET_HOST: u64 = 0x70200ff000;

#[repr(C)]
pub struct Frame {
    pub stop: Jump,
    pub call: *mut Call,
    pub previous: *mut Frame,
    pub caller_fp: fp::Env,
    pub checkpoint_after_ns: u64,
    pub last_clock_ns: u64,
    pub clock_stride: u32,
    pub counters: Counters,
    pub first_override: u64,
    pub fused: bool,
    pub leaf_clock_failed: bool,
    pub lease: Option<Lease>,
    pub recorder: *const RecorderService,
    // Borrowed from the active Call; refresh suspended roots before resuming.
    pub stop_word: *const AtomicU32,
    saved_base: *mut Frame,
    saved_pc: u64,
    saved_lr: u64,
    saved_jumps: *mut RtGuestJump,
}

thread_local! {
    static CURRENT: Cell<*mut Frame> = const { Cell::new(ptr::null_mut()) };
    static BASE: Cell<*mut Frame> = const { Cell::new(ptr::null_mut()) };
}

#[inline]
pub fn current() -> *mut Frame {
    CURRENT.get()
}

#[inline]
pub fn base() -> *mut Frame {
    BASE.get()
}

#[inline]
pub fn set_current(frame: *mut Frame) {
    CURRENT.set(frame);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_enter_begin(
    frame: *mut Frame,
    call: *mut Call,
    fused: u32,
    lease: Option<Lease>,
    recorder: *const RecorderService,
) -> *mut Cpu {
    let c = (*call).cpu;
    let previous = current();
    frame.write(Frame {
        stop: Jump::EMPTY,
        call,
        previous,
        caller_fp: fp::Env::capture(),
        checkpoint_after_ns: 0,
        last_clock_ns: 0,
        clock_stride: 0,
        counters: Counters::default(),
        first_override: if (*call).override_count == 0 {
            u64::MAX
        } else {
            *(*call).overrides
        },
        fused: fused != 0,
        leaf_clock_failed: false,
        lease,
        recorder,
        stop_word: (*call).stop,
        saved_base: base(),
        saved_pc: (*c).pc,
        saved_lr: (*c).x[30],
        saved_jumps: (*c).guest_jumps,
    });
    set_current(frame);
    if fiber::current().is_null() && previous.is_null() {
        BASE.set(frame);
    }
    (*c).guest_jumps = ptr::null_mut();
    (*c).pc = (*call).entry;
    (*c).x[30] = RET_HOST;
    fp::reset(c);
    c
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_enter_end(frame: *mut Frame) {
    let call = (*frame).call;
    let c = (*call).cpu;
    (*call).reply.value = if (*call).reply.kind != 0 {
        (*c).pc
    } else {
        (*c).x[0]
    };
    (*c).guest_jumps = (*frame).saved_jumps;
    (*c).pc = (*frame).saved_pc;
    (*c).x[30] = (*frame).saved_lr;
    // A fibre root's exit may take place on a different worker. The old
    // caller environment belongs to its original worker; only base and
    // nested entries restore a caller on their own stack.
    if (*frame).previous.is_null() && !fiber::current().is_null() {
        fp::host();
    } else {
        (*frame).caller_fp.restore();
    }
    set_current((*frame).previous);
    if base() == frame {
        BASE.set((*frame).saved_base);
    }
}
