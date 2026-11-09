//! Failures before a sealed ExeFS report.

use std::fmt;
use std::path::PathBuf;

/// Why the host did not print a seal report.
#[derive(Debug)]
pub enum Error {
    Usage,
    NotDirectory(PathBuf),
    Missing {
        name: &'static str,
        path: PathBuf,
    },
    Unexpected {
        name: String,
    },
    Read {
        name: &'static str,
        path: PathBuf,
        detail: String,
    },
    Truncated {
        name: &'static str,
        path: PathBuf,
    },
    NotNso {
        name: &'static str,
        path: PathBuf,
    },
    Place(lifter::PlaceError),
    Load(rt_module::LoadError),
    Report(String),
    Npdm(String),
    Memory(memory::Error),
    Schedule(kernel::KernelError),
    /// `spawn_main` returned without admitting the main thread to a core.
    Unscheduled,
    Boot(crate::fault::BootFault),
    RomFs(fs::romfs::LoadError),
    Fsr(fsr::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage => {
                write!(
                    f,
                    "expected an ExeFS directory, a RomFS directory, and FSR assets"
                )
            }
            Error::NotDirectory(path) => write!(f, "{} is not a directory", path.display()),
            Error::Missing { name, path } => {
                write!(f, "prepared ExeFS is missing {name} ({})", path.display())
            }
            Error::Unexpected { name } => {
                write!(f, "prepared ExeFS has extra module {name}")
            }
            Error::Read { name, path, detail } => {
                write!(f, "cannot read {name} at {}: {detail}", path.display())
            }
            Error::Truncated { name, path } => {
                write!(f, "{name} at {} is shorter than an NSO", path.display())
            }
            Error::NotNso { name, path } => {
                write!(f, "{name} at {} is not an NSO", path.display())
            }
            Error::Place(err) => write!(f, "{err}"),
            Error::Load(err @ rt_module::LoadError::Unresolved { .. }) => {
                write!(f, "{err}; this host installs no overrides")
            }
            Error::Load(err) => write!(f, "{err}"),
            Error::Report(detail) => write!(f, "cannot write the seal report: {detail}"),
            Error::Npdm(detail) => write!(f, "{detail}"),
            Error::Memory(err) => write!(f, "{err}"),
            Error::Schedule(err) => write!(f, "main thread was not scheduled ({err:?})"),
            Error::Unscheduled => write!(f, "main thread was not admitted to a core"),
            Error::Boot(err) => write!(f, "{err}"),
            Error::RomFs(err) => write!(f, "{err}"),
            Error::Fsr(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Place(err) => Some(err),
            Error::Load(err) => Some(err),
            Error::Memory(err) => Some(err),
            Error::Boot(err) => Some(err),
            Error::RomFs(err) => Some(err),
            Error::Fsr(err) => Some(err),
            _ => None,
        }
    }
}

impl From<lifter::PlaceError> for Error {
    fn from(err: lifter::PlaceError) -> Self {
        Error::Place(err)
    }
}

impl From<rt_module::LoadError> for Error {
    fn from(err: rt_module::LoadError) -> Self {
        Error::Load(err)
    }
}
