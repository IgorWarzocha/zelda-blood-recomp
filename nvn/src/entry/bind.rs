//! Bind each catalog procedure on the host-function registry.
//!
//! The host name is `nvn:` plus the NVN name, as `nvn_procs_register` writes
//! it. The same name and function return the same address.

use host_cb::HostRegistry;

use super::catalog::PROCS;
use super::error::Error;
use super::table::{ProcAddress, Table};

pub(crate) fn bind(host: &HostRegistry) -> Result<Table, Error> {
    let mut rows = Vec::with_capacity(PROCS.len());
    for proc in PROCS {
        let addr = host
            .register(proc.host_name, proc.function)
            .map_err(Error::Host)?;
        rows.push((proc.name, ProcAddress::new(addr.get().get())));
    }
    Ok(Table::from_pairs(rows))
}
