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
    /// Scheduler rendezvous before every indirect guest dispatch.
    Checkpoint,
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
        let event = match tag {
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
