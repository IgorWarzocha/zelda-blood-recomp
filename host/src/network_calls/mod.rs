//! Offline SDK sockets: local eventfds, no host sockets, DNS or TLS.

mod io;
mod lifecycle;
mod poll;
mod resolve;
mod table;

use std::sync::{Arc, Mutex};

use ipc::offline_network::{Errno, IoResult, Network, Ssl};
use memory::GuestAddr;

use crate::{active, fault::BootFault};

pub(crate) use table::OVERRIDES;

pub(crate) struct State {
    network: Network,
    ssl: Mutex<Ssl>,
    errno_location: Option<u64>,
}

impl State {
    pub(crate) fn new() -> Self {
        Self {
            network: Network::install(),
            ssl: Mutex::new(Ssl::install()),
            errno_location: None,
        }
    }

    pub(crate) fn set_symbols(
        &mut self,
        symbols: &rt_module::SymbolTable,
    ) -> Result<(), BootFault> {
        self.errno_location = Some(
            symbols
                .get("__errno_location")
                .ok_or(BootFault::NoSymbol {
                    name: "__errno_location",
                })?
                .get(),
        );
        Ok(())
    }

    pub(crate) fn with_symbols(symbols: &rt_module::SymbolTable) -> Result<Self, BootFault> {
        let mut state = Self::new();
        state.set_symbols(symbols)?;
        Ok(state)
    }
}

fn shared() -> Arc<State> {
    active::with_rest(|rest| rest.network.clone())
}

fn fault(detail: &'static str) -> BootFault {
    BootFault::Ipc {
        detail: ipc::Error::Fatal(detail),
    }
}

fn run(cpu: *mut cpu::Cpu, body: impl FnOnce(&mut cpu::Cpu) -> Result<u64, BootFault>) {
    // SAFETY: native dispatch lends its live register file exclusively to this callback.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    match body(cpu) {
        Ok(value) => cpu.x[0] = value,
        Err(error) => active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        }),
    }
}

fn readable(address: u64, size: usize) -> bool {
    address != 0
        && address.checked_add(size as u64).is_some()
        && active::with_space(|space| Ok(space.readable(GuestAddr::new(address), size as u64)))
            .unwrap_or(false)
}

fn writable(address: u64, size: usize) -> bool {
    address != 0
        && address.checked_add(size as u64).is_some()
        && active::with_space(|space| Ok(space.writable(GuestAddr::new(address), size as u64)))
            .unwrap_or(false)
}

fn read(address: u64, bytes: &mut [u8], cpu: &mut cpu::Cpu) -> Result<bool, BootFault> {
    if !readable(address, bytes.len()) {
        return Ok(false);
    }
    crate::graphics::admit_cpu_ranges(cpu, &[(address, bytes.len() as u64)])?;
    Ok(active::with_space(|space| space.read(GuestAddr::new(address), bytes)).is_ok())
}

fn write(address: u64, bytes: &[u8], cpu: &mut cpu::Cpu) -> Result<bool, BootFault> {
    if !writable(address, bytes.len()) {
        return Ok(false);
    }
    crate::graphics::admit_cpu_write_ranges(cpu, &[(address, bytes.len() as u64)])?;
    Ok(active::with_space(|space| space.write(GuestAddr::new(address), bytes)).is_ok())
}

fn error(errno: Errno) -> IoResult {
    IoResult {
        value: -1,
        errno: Some(errno.code()),
    }
}

fn errno_address(cpu: &mut cpu::Cpu) -> Result<u64, BootFault> {
    let function = shared().errno_location.ok_or(BootFault::NoSymbol {
        name: "__errno_location",
    })?;
    // No state, memory or kernel lock can survive this per-fiber guest reentry.
    crate::native::call(cpu, function, &[])
}

fn finish(cpu: &mut cpu::Cpu, result: IoResult) -> Result<u64, BootFault> {
    if let Some(errno) = result.errno {
        let address = errno_address(cpu)?;
        if !write(address, &errno.to_le_bytes(), cpu)? {
            return Err(BootFault::Memory {
                detail: memory::Error::NotWritable {
                    addr: address,
                    size: 4,
                },
            });
        }
    }
    Ok(result.value as u64)
}
