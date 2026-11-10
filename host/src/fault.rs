//! Failures after the modules are sealed, while entering the guest.

use std::fmt;

/// Why guest entry stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BootFault {
    /// `ldr_symbol` found no definition.
    NoSymbol {
        name: &'static str,
    },
    /// The module has no `DT_INIT`.
    MissingInit {
        module: &'static str,
    },
    /// The constructor flag could not be decoded.
    MissingFlag {
        module: &'static str,
    },
    /// `DT_INIT` left the constructor flag at some value other than 2.
    CtorState {
        module: &'static str,
        state: u32,
    },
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
    /// Two backends attempted to own the same relocated symbol.
    DuplicateOverride {
        name: &'static str,
    },
    /// `nn::init::Start` returned. The C boot treats that as the guest exiting.
    StartReturned,
    /// A guest mapping operation failed.
    Memory {
        detail: memory::Error,
    },
    /// The guest kernel rejected an operation.
    Kernel {
        pc: u64,
        detail: kernel::KernelError,
    },
    /// The kernel stopped the thread or process.
    Stopped {
        pc: u64,
        stop: kernel::Stop,
    },
    /// A routed SVC has no host implementation.
    UnsupportedSvc {
        pc: u64,
        imm: u32,
    },
    /// IPC transport or a named service is not supported.
    Ipc {
        detail: ipc::Error,
    },
    FileSystem {
        detail: fs::CallError,
    },
    Media {
        detail: String,
    },
    Graphics {
        detail: String,
    },
    Native {
        detail: String,
    },
    NativeThread {
        detail: String,
    },
    /// An explicitly configured diagnostic run budget expired, not a game fault.
    RunLimit {
        limit_ms: u64,
    },
    Poisoned {
        what: &'static str,
    },
}

impl fmt::Display for BootFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootFault::NoSymbol { name } => write!(f, "{name} is not exported"),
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
            BootFault::DuplicateOverride { name } => {
                write!(f, "two host overrides are registered for {name}")
            }
            BootFault::StartReturned => write!(f, "nn::init::Start returned"),
            BootFault::Memory { detail } => write!(f, "guest memory: {detail}"),
            BootFault::Kernel { pc, detail } => write!(f, "kernel at {pc:#x}: {detail:#x?}"),
            BootFault::Stopped { pc, stop } => write!(f, "guest stopped at {pc:#x}: {stop:?}"),
            BootFault::UnsupportedSvc { pc, imm } => {
                write!(f, "SVC {imm:#x} at {pc:#x} has no host implementation")
            }
            BootFault::Ipc { detail } => write!(f, "IPC: {detail:?}"),
            BootFault::FileSystem { detail } => write!(f, "filesystem: {detail}"),
            BootFault::Media { detail } => write!(f, "media: {detail}"),
            BootFault::Graphics { detail } => write!(f, "graphics: {detail}"),
            BootFault::Native { detail } => write!(f, "compiled guest: {detail}"),
            BootFault::NativeThread { detail } => write!(f, "native guest thread: {detail}"),
            BootFault::RunLimit { limit_ms } => {
                write!(
                    f,
                    "diagnostic run limit reached after {limit_ms} ms (not a game fault)"
                )
            }
            BootFault::Poisoned { what } => write!(f, "{what} lock poisoned"),
        }
    }
}

impl std::error::Error for BootFault {}
