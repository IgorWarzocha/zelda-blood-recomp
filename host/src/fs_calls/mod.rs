//! nn::fs AAPCS64 bindings. Guest pointers are always copied through AddressSpace.

mod directory;
mod file;
mod memory;
mod storage;
mod table;

use crate::{active, fault::BootFault};
pub(crate) use table::OVERRIDES;

#[derive(Debug)]
enum Error {
    Guest(fs::FsResult),
    Fault(BootFault),
}
type Result<T> = std::result::Result<T, Error>;

impl From<fs::CallError> for Error {
    fn from(detail: fs::CallError) -> Self {
        match detail {
            fs::CallError::Guest(result) => Self::Guest(result),
            _ => Self::Fault(BootFault::FileSystem { detail }),
        }
    }
}
impl From<BootFault> for Error {
    fn from(fault: BootFault) -> Self {
        Self::Fault(fault)
    }
}

fn files<T>(
    op: impl FnOnce(&mut fs::FileSystem) -> std::result::Result<T, fs::CallError>,
) -> Result<T> {
    active::with_files(|fs| Ok(op(fs)))?.map_err(Error::from)
}

// Positional reads can overlap while the shared guard keeps handles and their
// backing files alive. Closing, resizing, save changes and directory cursors
// still require the exclusive owner. Release either guard before guest writes.
fn files_read<T>(
    op: impl FnOnce(&fs::FileSystem) -> std::result::Result<T, fs::CallError>,
) -> Result<T> {
    active::with_files_read(|fs| Ok(op(fs)))?.map_err(Error::from)
}

fn run(cpu: *mut cpu::Cpu, void: bool, op: impl FnOnce(&mut cpu::Cpu, [u64; 8]) -> Result<u64>) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: callbacks receive the exclusive CPU from synchronous guest dispatch.
    let cpu = unsafe { &mut *cpu };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    let mut args = [0; 8];
    args.copy_from_slice(&cpu.x[..8]);
    match op(cpu, args) {
        Ok(value) => {
            if !void {
                cpu.x[0] = value;
            }
        }
        Err(Error::Guest(result)) if !void => cpu.x[0] = u64::from(result.code()),
        Err(error) => {
            let fault = match error {
                Error::Fault(fault) => fault,
                Error::Guest(result) => BootFault::FileSystem {
                    detail: fs::CallError::Guest(result),
                },
            };
            active::with_rest(|rest| {
                if rest.error.is_none() {
                    rest.error = Some(fault);
                }
            });
        }
    }
}

macro_rules! binding {
    ($name:ident, $cpu:ident, $args:ident, $body:block) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            super::run(cpu, false, |$cpu, $args| {
                let _ = &$cpu;
                $body
            });
        }
    };
    (void $name:ident, $cpu:ident, $args:ident, $body:block) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            super::run(cpu, true, |$cpu, $args| {
                let _ = &$cpu;
                $body
            });
        }
    };
}
use binding;
