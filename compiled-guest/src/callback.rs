use crate::abi;
use cpu::Cpu;
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
};

#[derive(Clone, Copy, Debug)]
pub enum Event {
    HostCall {
        address: u64,
    },
    Svc {
        imm: u32,
        pc: u64,
    },
    Spin {
        head: u64,
    },
    Ticks,
    TickHz,
    Pacga {
        data: u64,
        modifier: u64,
    },
    /// Scheduler rendezvous. Return zero to require every boundary, or at most
    /// 250_000 remaining nanoseconds of the host's cooperative batching budget.
    /// The island anchors the grant before this callback, never after parking.
    Checkpoint,
    /// A negotiated scalar recorder operation already completed. Perform the
    /// ordinary post-call rendezvous and return its remaining grant, without
    /// invoking the SDK operation again.
    RecorderCompleted,
    /// A completed fiber's guest return value names the next fiber, or zero
    /// for this native worker's base context. The host must return Switch.
    FiberReturned {
        address: u64,
        next: u64,
    },
}

#[derive(Debug)]
pub enum CallbackError {
    Stop(u32),
    Fault(String),
    /// The claim moves into C only after the entire Rust callback returns.
    Switch(crate::FiberTarget),
}

/// Callbacks must return normally; panics are caught before returning to C.
/// Blocking here parks the native guest stack, including its continuations.
pub trait Host {
    fn callback(&mut self, event: Event, cpu: &mut Cpu) -> Result<u64, CallbackError>;
    /// A HostCall immediately following this host's successful Checkpoint in
    /// the same bridge transition, without intervening guest execution. The
    /// checkpoint target is unchanged, its grant is validated and installed,
    /// and the stop flag and receiving worker's FP environment are refreshed.
    ///
    /// Hosts may reuse that exact admission, while retaining all call-specific
    /// waits, blocking transitions, postflight checks and pending transfers.
    /// A granted timing budget alone does not prove a scheduler check occurred.
    fn host_call_after_checkpoint(
        &mut self,
        address: u64,
        cpu: &mut Cpu,
    ) -> Result<u64, CallbackError> {
        self.callback(Event::HostCall { address }, cpu)
    }

    /// Consume the already resolved ordinary token from this Host's service.
    ///
    /// # Safety
    /// The token must come from the receiving Host's live sealed table and
    /// name the registration for address.
    unsafe fn host_call_resolved(
        &mut self,
        _address: u64,
        _cpu: &mut Cpu,
        _token: u64,
    ) -> Result<u64, CallbackError> {
        Err(CallbackError::Fault("host has no resolved dispatch".into()))
    }

    /// A lifted pair store, not a scheduler boundary. False leaves both
    /// ordinary guest stores to C; true means all sixteen bytes were stored.
    fn try_zero_pair(&mut self, _address: u64) -> Result<bool, CallbackError> {
        Ok(false)
    }

    fn integer_services(&self) -> Option<IntegerServices> {
        None
    }
    /// Opt-in capability for the separately negotiated leased entry. Old
    /// libraries keep the ordinary callback and complete host FP transition.
    fn lease_service(&self) -> Option<crate::LeaseService> {
        None
    }
    fn recorder_service(&self) -> Option<crate::RecorderService> {
        None
    }
    fn cpu_statistics(&mut self, _counters: CpuCounters) {}
}

/// Delta since the previous negotiated checkpoint on this C execution frame.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CpuCounters {
    pub requested: u64,
    pub actual: u64,
    pub lookup_hits: u64,
    pub lookup_misses: u64,
    pub ticks: u64,
    pub tick_hz: u64,
    pub pacga: u64,
    pub host_calls: u64,
    pub svc: u64,
    pub spin: u64,
}

/// Integer-only services callable with the guest FP environment installed.
#[derive(Clone, Copy)]
pub struct IntegerServices {
    pub(crate) ticks: extern "C" fn() -> u64,
    pub(crate) tick_hz: extern "C" fn() -> u32,
    pub(crate) pacga: extern "C" fn(u64, u64) -> u64,
}

impl IntegerServices {
    /// # Safety
    /// Functions must not unwind, change FP controls, access guest state, enter
    /// the scheduler or re-enter guest execution. They must use integer-only
    /// operations; initialization may not acquire guest/GPU-owned locks.
    pub unsafe fn new(
        ticks: extern "C" fn() -> u64,
        tick_hz: extern "C" fn() -> u32,
        pacga: extern "C" fn(u64, u64) -> u64,
    ) -> Self {
        Self {
            ticks,
            tick_hz,
            pacga,
        }
    }
}

pub(crate) unsafe extern "C" fn invoke<H: Host>(
    context: *mut c_void,
    cpu: *mut Cpu,
    tag: u32,
    a: u64,
    b: u64,
    out: *mut abi::Reply,
) {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if tag == 10 {
            return unsafe { (&mut *context.cast::<H>()).try_zero_pair(a).map(u64::from) };
        }
        if tag == 9 {
            return unsafe { invoke_fused_dispatch(&mut *context.cast::<H>(), &mut *cpu, a, b) };
        }
        if tag == 7 && a != 0 {
            if b != size_of::<CpuCounters>() as u64 || a % align_of::<CpuCounters>() as u64 != 0 {
                return Err(CallbackError::Fault("invalid CPU statistics ABI".into()));
            }
            // The trusted native library retains this stack snapshot until we return.
            unsafe { (&mut *context.cast::<H>()).cpu_statistics((a as *const CpuCounters).read()) };
        }
        let event = match tag {
            1 if b != 0 => {
                return unsafe { (&mut *context.cast::<H>()).host_call_resolved(a, &mut *cpu, b) };
            }
            1 => Event::HostCall { address: a },
            2 => Event::Svc {
                imm: a as u32,
                pc: b,
            },
            3 => Event::Spin { head: a },
            4 => Event::Ticks,
            5 => Event::TickHz,
            6 => Event::Pacga {
                data: a,
                modifier: b,
            },
            7 => Event::Checkpoint,
            11 => Event::RecorderCompleted,
            8 => Event::FiberReturned {
                address: a,
                next: b,
            },
            _ => return Err(CallbackError::Fault(format!("unknown bridge event {tag}"))),
        };
        unsafe { (&mut *context.cast::<H>()).callback(event, &mut *cpu) }
    }));
    let reply = unsafe { &mut *out };
    match result {
        Ok(Ok(value)) => reply.value = value,
        Ok(Err(CallbackError::Stop(code))) => {
            reply.kind = 1;
            reply.code = code;
        }
        Ok(Err(CallbackError::Switch(target))) => {
            reply.kind = 3;
            reply.value = target.into_raw() as usize as u64;
        }
        error => {
            reply.kind = 2;
            let message = match error {
                Ok(Err(CallbackError::Fault(message))) => message,
                _ => "host callback panicked".into(),
            };
            let n = message.len().min(reply.message.len() - 1);
            reply.message[..n].copy_from_slice(&message.as_bytes()[..n]);
        }
    }
}

// One transition for a checkpoint immediately followed by a host call.
#[repr(C)]
struct Dispatch {
    counters: CpuCounters,
    start_ns: u64,
    remaining_ns: u64,
    address: u64,
    prepare: extern "C" fn(*mut Dispatch) -> u32,
    dispatched: u32,
}

unsafe fn invoke_fused_dispatch<H: Host>(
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
    // The guest bridge keeps this ABI record on its stack until we return.
    let dispatch = unsafe { &mut *(address as *mut Dispatch) };
    host.cpu_statistics(dispatch.counters);
    let remaining = match host.callback(Event::Checkpoint, cpu) {
        Err(CallbackError::Switch(target)) => {
            // Checkpoints cannot switch. Drop the reservation before unwinding,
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
    // The bridge helper installs the grant, restores the host fenv and reads
    // stop. It returns normally; only the outer bridge may unwind or switch
    // stacks once this whole Rust callback has returned.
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
