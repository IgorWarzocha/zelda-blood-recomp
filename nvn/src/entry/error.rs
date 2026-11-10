//! Failures of procedure registration and of a guest call that drives the renderer.

use std::fmt;

use host_cb::Error as HostError;

use crate::record::Error as RecordError;

/// Why a procedure address or a renderer call did not finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// [`super::register`] has not published the table.
    TableAbsent,
    /// The device is the CPU's integrated graphics function. It is not a render target.
    IntegratedGpu,
    /// The device is not a discrete Radeon RX 9070 XT on amdgpu.
    NotTargetGpu,
    /// A guest argument is outside the contract of that procedure.
    BadArgument,
    /// A record is not implemented by the connected game renderer.
    Unsupported(crate::record::Op),
    /// The procedure name is not a short UTF-8 C string.
    Name,
    /// Guest memory for an argument could not be read.
    Unreadable { addr: u64, len: usize },
    /// A finished recording still contains `Call` or `Jump`.
    NotFlat,
    /// The renderer did not make the queue's ticket visible.
    Stalled,
    /// `hostfn_register` refused the procedure.
    Host(HostError),
    /// Submit preparation rejected the recording.
    Recording(RecordError),
    /// The renderer rejected the call.
    Renderer(vk::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TableAbsent => write!(f, "nvn procedure table is not registered"),
            Self::IntegratedGpu => {
                write!(f, "integrated graphics are not a render target")
            }
            Self::NotTargetGpu => {
                write!(
                    f,
                    "render target must be a discrete Radeon RX 9070 XT on amdgpu"
                )
            }
            Self::BadArgument => write!(f, "nvn procedure argument is not valid"),
            Self::Unsupported(op) => write!(f, "nvn replay does not implement {}", op.name()),
            Self::Name => write!(f, "nvn procedure name is not a short UTF-8 string"),
            Self::Unreadable { addr, len } => {
                write!(
                    f,
                    "nvn guest memory at {addr:#x} ({len} bytes) is unreadable"
                )
            }
            Self::NotFlat => write!(f, "nvn recording still contains a call or a jump"),
            Self::Stalled => write!(f, "nvn queue ticket did not become visible"),
            Self::Host(err) => write!(f, "{err}"),
            Self::Recording(err) => write!(f, "nvn submit preparation failed ({err:?})"),
            Self::Renderer(err) => write!(f, "nvn renderer rejected the call ({err:?})"),
        }
    }
}
