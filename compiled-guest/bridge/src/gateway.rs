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
    // 0: normal return; 1: tail call; 2: jump; otherwise: save stack here.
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

#[repr(u32)]
enum Op {
    Dispatch,
    Returned,
    Callback,
    Stop,
    Checkpoint,
    CheckpointHostCall,
    TryService,
    Svc,
    Spin,
    ZeroPair,
    Ticks,
    TickHz,
    Pacga,
    TicksToNs,
    NsToTicks,
    Brk,
    Udf,
    Longjmp,
    ContFault,
    Fnprof,
    DispatchBound,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bridge_operation(
    first: u64,
    second: u64,
    third: u64,
    fourth: u64,
    op: Op,
) -> Action {
    let cpu = first as *mut Cpu;
    let result: Step<u64> = match op {
        Op::Dispatch | Op::DispatchBound => {
            let bound = matches!(op, Op::DispatchBound).then(|| {
                // Strict emission relocates this operand to a GuestFn in the
                // same linked image. The ordinary gateway has no such operand.
                (
                    second,
                    std::mem::transmute::<usize, GuestFn>(third as usize),
                )
            });
            match dispatch::resolve(cpu, bound) {
                Ok(Some(entry)) => return Action::tail(entry),
                Ok(None) => Ok(0),
                Err(control) => Err(control),
            }
        }
        Op::Returned => services::returned(cpu),
        Op::Callback => services::callback(cpu, second as u32, third, fourth),
        Op::Stop => services::stop_check().map(|()| 0),
        Op::Checkpoint => checkpoint::checkpoint(cpu).map(|_| 0),
        Op::CheckpointHostCall => checkpoint::host_call(cpu, second).map(u64::from),
        Op::TryService => checkpoint::try_service(cpu, second as u32).map(u64::from),
        Op::Svc => checkpoint::try_service(cpu, second as u32).and_then(|done| {
            if done {
                Ok(0)
            } else {
                services::callback(cpu, 2, u64::from(second as u32), third)
            }
        }),
        Op::Spin => services::callback(cpu, 3, second, 0),
        Op::ZeroPair => services::callback(cpu, 10, second, 0).map(|v| u64::from(v != 0)),
        Op::Ticks => services::ticks(),
        Op::TickHz => services::tick_hz(),
        Op::Pacga => services::pacga(first, second),
        Op::TicksToNs => {
            services::tick_hz().map(|hz| (first as u128 * 1_000_000_000 / hz as u128) as u64)
        }
        Op::NsToTicks => {
            services::tick_hz().map(|hz| (first as u128 * hz as u128 / 1_000_000_000) as u64)
        }
        Op::Brk => {
            (*cpu).pc = third;
            Err(services::fault(format_args!(
                "guest BRK {:#x}",
                second as u32
            )))
        }
        Op::Udf => {
            (*cpu).pc = second;
            Err(services::fault(format_args!("guest undefined instruction")))
        }
        Op::Longjmp => Err(jump::restore(cpu)),
        Op::ContFault => Err(services::fault(format_args!(
            "invalid native setjmp continuation"
        ))),
        Op::Fnprof => Err(services::fault(format_args!(
            "unexpected generated-code profiler entry"
        ))),
    };
    match result {
        Ok(value) => Action::value(value),
        Err(control) => Action::control(cpu, control),
    }
}

const _: () = {
    assert!(offset_of!(Frame, stop) == 0);
    assert!(align_of::<Frame>() <= 16);
    assert!(align_of::<*mut c_void>() > 2);
};

global_asm!(
    include_str!("gateway.s"),
    frame_bytes = const size_of::<Frame>().next_multiple_of(16),
    dispatch = const Op::Dispatch as u32,
    dispatch_bound = const Op::DispatchBound as u32,
    cpu_pc = const offset_of!(Cpu, pc),
    returned = const Op::Returned as u32,
    callback = const Op::Callback as u32,
    stop = const Op::Stop as u32,
    checkpoint = const Op::Checkpoint as u32,
    checkpoint_host = const Op::CheckpointHostCall as u32,
    try_service = const Op::TryService as u32,
    svc = const Op::Svc as u32,
    spin = const Op::Spin as u32,
    zero_pair = const Op::ZeroPair as u32,
    ticks = const Op::Ticks as u32,
    tick_hz = const Op::TickHz as u32,
    pacga = const Op::Pacga as u32,
    ticks_to_ns = const Op::TicksToNs as u32,
    ns_to_ticks = const Op::NsToTicks as u32,
    brk = const Op::Brk as u32,
    udf = const Op::Udf as u32,
    longjmp = const Op::Longjmp as u32,
    cont_fault = const Op::ContFault as u32,
    fnprof = const Op::Fnprof as u32,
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
