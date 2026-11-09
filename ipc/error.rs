/// Host-side failure. Guest result codes stay in [`crate::ResultCode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Named, not ported. Not a guest result code.
    Unimplemented,
    InvalidServiceName,
    Malformed(&'static str),
    UnknownPort {
        name: [u8; crate::PORT_NAME_LEN],
    },
    UnknownService(crate::ServiceName),
    UnknownCommand {
        service: &'static str,
        command: u32,
    },
    UnsupportedMessage(u32),
    UnsupportedDomainInputs,
    /// Receiver-owned request handles are not implemented; caller keeps them.
    UnsupportedRequestMoves,
    BadHandle,
    ResourceLimit,
    Kernel(kernel::KernelError),
    /// Process stop (`rt_fatal`). The text is the C reason.
    Fatal(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownService(name) => write!(
                f,
                "IPC service {:?} is not implemented",
                String::from_utf8_lossy(name.as_bytes())
            ),
            Self::UnknownPort { name } => write!(
                f,
                "IPC port {:?} is not implemented",
                String::from_utf8_lossy(name).trim_end_matches('\0')
            ),
            Self::UnknownCommand { service, command } => {
                write!(f, "IPC {service} command {command} is not implemented")
            }
            other => write!(f, "IPC {other:?}"),
        }
    }
}

impl std::error::Error for Error {}
