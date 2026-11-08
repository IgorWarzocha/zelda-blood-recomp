//! Guest procedure table.
//!
//! `nvn_procs_register` assigns every TotK 1.2.1 and NVN 2 name a host address
//! before the host-function table is sealed. `nvnDeviceGetProcAddress` ignores
//! the device and returns that address. An unknown name returns no address.
//! A known name with no strong body stops in the C runtime.

/// Why a proc address cannot be answered yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The name lists are not installed, so a missing proc and a known stub
    /// cannot be told apart.
    TableAbsent,
}

/// Host address a guest loader receives after registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ProcAddress(u64);

impl ProcAddress {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Install the proc table. No names are registered in this scaffold.
pub fn register() -> Result<(), Error> {
    Err(Error::TableAbsent)
}

/// Address of `nvnp_<name>`, or `Ok(None)` once the table exists and the name
/// is unknown. This scaffold has no table.
pub fn proc_address(_name: &str) -> Result<Option<ProcAddress>, Error> {
    Err(Error::TableAbsent)
}
