//! Failures after the modules are sealed, while entering the guest.

use std::fmt;

/// Why guest entry stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BootFault {
    /// `ldr_symbol` found no definition.
    NoSymbol { name: &'static str },
    /// The guest address has no lifted native body.
    NoBody { what: String, addr: u64 },
    /// The module has no `DT_INIT`.
    MissingInit { module: &'static str },
    /// The constructor flag could not be decoded.
    MissingFlag { module: &'static str },
    /// `DT_INIT` left the constructor flag at some value other than 2.
    CtorState { module: &'static str, state: u32 },
    /// The constructor flag could not be read.
    FlagRead {
        module: &'static str,
        detail: memory::Error,
    },
    /// `nn::init::Start` asked for module constructors twice.
    InitsTwice,
    /// The guest asked for module finalizers.
    Finalizers,
    /// A host-callback registration or dispatch failed.
    Host(host_cb::Error),
    /// `rt_call` rejected the argument list.
    Arguments,
    /// Two native bodies were registered at one guest address.
    DuplicateBody { addr: u64 },
    /// `nn::init::Start` returned. The C boot treats that as the guest exiting.
    StartReturned,
    /// A lifted instruction in Start could not be applied.
    Lift { pc: u64 },
    /// The shared guest map could not be locked after a previous failure.
    MemoryLock,
    /// A guest mapping operation failed.
    Memory { detail: memory::Error },
    /// The guest kernel rejected an operation.
    Kernel {
        pc: u64,
        detail: kernel::KernelError,
    },
    /// The SVC is blocked until the scheduler resumes it.
    Parked { pc: u64 },
    /// The kernel stopped the thread or process.
    Stopped { pc: u64, stop: kernel::Stop },
    /// A routed SVC has no host implementation.
    UnsupportedSvc { pc: u64, imm: u32 },
    /// IPC transport or a named service is not supported.
    Ipc { detail: ipc::Error },
}

impl fmt::Display for BootFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootFault::NoSymbol { name } => write!(f, "{name} is not exported"),
            BootFault::NoBody { what, addr } => write!(
                f,
                "no native body for {what} at {addr:#x}; the lifted function table is not linked"
            ),
            BootFault::MissingInit { module } => write!(f, "{module} has no DT_INIT"),
            BootFault::MissingFlag { module } => {
                write!(f, "{module} constructor flag was not decoded")
            }
            BootFault::CtorState { module, state } => write!(
                f,
                "{module} DT_INIT left its constructor flag at {state}, not 2"
            ),
            BootFault::FlagRead { module, detail } => {
                write!(f, "{module} constructor flag could not be read: {detail}")
            }
            BootFault::InitsTwice => write!(f, "module constructors were requested twice"),
            BootFault::Finalizers => {
                write!(f, "the game asked for module finalizers: the guest exited")
            }
            BootFault::Host(err) => write!(f, "{err}"),
            BootFault::Arguments => write!(f, "rt_call rejected the guest arguments"),
            BootFault::DuplicateBody { addr } => {
                write!(f, "two native bodies are registered at {addr:#x}")
            }
            BootFault::StartReturned => write!(f, "nn::init::Start returned"),
            BootFault::Lift { pc } => write!(f, "lifted instruction at {pc:#x} was not applied"),
            BootFault::MemoryLock => write!(f, "guest address-space lock poisoned"),
            BootFault::Memory { detail } => write!(f, "guest memory: {detail}"),
            BootFault::Kernel { pc, detail } => write!(f, "kernel at {pc:#x}: {detail:?}"),
            BootFault::Parked { pc } => write!(f, "guest SVC at {pc:#x} is parked"),
            BootFault::Stopped { pc, stop } => write!(f, "guest stopped at {pc:#x}: {stop:?}"),
            BootFault::UnsupportedSvc { pc, imm } => {
                write!(f, "SVC {imm:#x} at {pc:#x} has no host implementation")
            }
            BootFault::Ipc { detail } => write!(f, "IPC: {detail:?}"),
        }
    }
}

impl std::error::Error for BootFault {}
