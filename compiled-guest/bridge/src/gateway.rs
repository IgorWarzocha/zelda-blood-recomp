use crate::{
    checkpoint, dispatch, fiber,
    frame::Frame,
    jump::{self, Jump},
    services::{self, Control, Step},
};
use cpu::{Cpu, GuestFn};
use std::mem::offset_of;
use std::{arch::global_asm, ffi::c_void};

/// SysV returns this in (RAX, RDX). Rust finishes the helper, including any
/// host callback and Rust destructors, before assembly consumes control.
#[repr(C)]
pub struct Action {
    value: usize,
    // 0: return; 1: tail; 2: jump; 3: diagnostic call; otherwise: save stack.
    op: usize,
}

impl Action {
    pub fn value(value: u64) -> Self {
        Self {
            value: value as usize,
            op: 0,
        }
    }

    fn tail(entry: GuestFn) -> Self {
        Self {
            value: entry as usize,
            op: 1,
        }
    }

    pub fn jump(jump: *mut Jump) -> Self {
        Self {
            value: jump as usize,
            op: 2,
        }
    }

    pub fn transfer(save: *mut *mut c_void, load: *mut c_void) -> Self {
        Self {
            value: load as usize,
            op: save as usize,
        }
    }

    unsafe fn control(cpu: *mut Cpu, control: Control) -> Self {
        match control {
            Control::Jump(jump) => Self::jump(jump),
            Control::Switch(target) => fiber::switch(cpu, target),
        }
    }
}

#[inline]
unsafe fn resolve(cpu: *mut Cpu, bound: Option<(u64, GuestFn)>) -> Action {
    match dispatch::resolve(cpu, bound) {
        Ok(Some(entry)) => {
            #[cfg(feature = "original-call-observer")]
            if crate::observation::contains((*cpu).pc) {
                return Action {
                    value: entry as usize,
                    op: 3,
                };
            }
            Action::tail(entry)
        }
        Ok(None) => Action::value(0),
        Err(control) => Action::control(cpu, control),
    }
}

unsafe extern "C" fn dispatch(cpu: *mut Cpu) -> Action {
    resolve(cpu, None)
}

// Strict emission relocates the bound operand to an entry in the linked image.
unsafe extern "C" fn dispatch_bound(cpu: *mut Cpu, pc: u64, entry: GuestFn) -> Action {
    resolve(cpu, Some((pc, entry)))
}

#[inline]
unsafe fn finish(cpu: *mut Cpu, result: Step<u64>) -> Action {
    match result {
        Ok(value) => Action::value(value),
        Err(control) => Action::control(cpu, control),
    }
}

macro_rules! gate {
    ($name:ident($cpu:ident $(, $arg:ident: $ty:ty)*) => $step:expr) => {
        unsafe extern "C" fn $name($cpu: *mut Cpu, $($arg: $ty),*) -> Action {
            finish($cpu, $step)
        }
    };
    ($name:ident!($($arg:ident: $ty:ty),*) => $step:expr) => {
        unsafe extern "C" fn $name($($arg: $ty),*) -> Action {
            // These service tags and checkpoint callbacks reject fibre switches.
            match $step {
                Ok(value) => Action::value(value),
                Err(Control::Jump(jump)) => Action::jump(jump),
                Err(Control::Switch(_)) => unreachable!(),
            }
        }
    };
}

gate!(returned(cpu) => services::returned(cpu));
gate!(callback(cpu, tag: u32, a: u64, b: u64) => services::callback(cpu, tag, a, b));
gate!(stop!() => services::stop_check().map(|()| 0));
gate!(poll(cpu) => checkpoint::checkpoint(cpu).map(|_| 0));
gate!(checkpoint_host(cpu, address: u64) =>
    checkpoint::host_call(cpu, address, services::host_slot(address)).map(u64::from)
);
gate!(try_service(cpu, imm: u32) => checkpoint::try_service(cpu, imm).map(u64::from));
gate!(svc(cpu, imm: u32, pc: u64) => checkpoint::try_service(cpu, imm).and_then(|done| {
    if done {
        Ok(0)
    } else {
        services::callback(cpu, 2, u64::from(imm), pc)
    }
}));
gate!(spin(cpu, address: u64) => services::callback(cpu, 3, address, 0));
gate!(zero_pair(cpu, address: u64) => services::callback(cpu, 10, address, 0).map(|v| u64::from(v != 0)));
gate!(ticks!() => services::ticks());
gate!(tick_hz!() => services::tick_hz());
gate!(pacga!(data: u64, modifier: u64) => services::pacga(data, modifier));
gate!(ticks_to_ns!(ticks: u64) => services::tick_hz().map(|hz| {
    (ticks as u128 * 1_000_000_000 / hz as u128) as u64
}));
gate!(ns_to_ticks!(ns: u64) => services::tick_hz().map(|hz| {
    (ns as u128 * hz as u128 / 1_000_000_000) as u64
}));
gate!(brk(cpu, imm: u32, pc: u64) => {
    (*cpu).pc = pc;
    Err(services::fault(format_args!("guest BRK {imm:#x}")))
});
gate!(udf(cpu, pc: u64) => {
    (*cpu).pc = pc;
    Err(services::fault(format_args!("guest undefined instruction")))
});
gate!(longjmp(cpu) => Err(jump::restore(cpu)));
gate!(cont_fault!() => Err::<u64, _>(services::fault(format_args!("invalid native setjmp continuation"))));
gate!(fnprof!() => Err::<u64, _>(services::fault(format_args!("unexpected generated-code profiler entry"))));

const _: () = {
    assert!(offset_of!(Frame, stop) == 0);
    assert!(align_of::<Frame>() <= 16);
    assert!(align_of::<*mut c_void>() > 3);
};

global_asm!(
    include_str!("gateway.s"),
    frame_bytes = const size_of::<Frame>().next_multiple_of(16),
    cpu_pc = const offset_of!(Cpu, pc),
    observation_enabled = const cfg!(feature = "original-call-observer") as u8,
    dispatch = sym dispatch,
    dispatch_bound = sym dispatch_bound,
    returned = sym returned,
    callback = sym callback,
    stop = sym stop,
    checkpoint = sym poll,
    checkpoint_host = sym checkpoint_host,
    try_service = sym try_service,
    svc = sym svc,
    spin = sym spin,
    zero_pair = sym zero_pair,
    ticks = sym ticks,
    tick_hz = sym tick_hz,
    pacga = sym pacga,
    ticks_to_ns = sym ticks_to_ns,
    ns_to_ticks = sym ns_to_ticks,
    brk = sym brk,
    udf = sym udf,
    longjmp = sym longjmp,
    cont_fault = sym cont_fault,
    fnprof = sym fnprof,
    options(att_syntax),
);

global_asm!(
    include_str!("continuation.s"),
    cpu_jumps = const offset_of!(Cpu, guest_jumps),
    cpu_lr = const offset_of!(Cpu, x) + 30 * size_of::<u64>(),
    cpu_pc = const offset_of!(Cpu, pc),
    site_bytes = const jump::SITE_BYTES,
    options(att_syntax),
);
