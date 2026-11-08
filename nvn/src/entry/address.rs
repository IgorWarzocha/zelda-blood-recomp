//! `nvnDeviceGetProcAddress`.
//!
//! The device pointer is ignored. A null name returns no address. Any other
//! name is the C string at that guest address.

use super::abi;
use super::error::Error;
use super::front::{self, clear_error, note};
use super::load;

pub(crate) extern "C" fn guest(cpu: *mut cpu::Cpu) {
    abi::with_cpu(cpu, |cpu| {
        let value = match lookup(cpu) {
            Ok(value) => {
                clear_error();
                value
            }
            Err(err) => {
                note(err);
                0
            }
        };
        abi::ret(cpu, value);
    });
}

fn lookup(cpu: &cpu::Cpu) -> Result<u64, Error> {
    let _device = abi::arg(cpu, 0)?;
    let pointer = abi::arg(cpu, 1)?;
    if pointer == 0 {
        return Ok(0);
    }
    front::with_front(|front| {
        let name = load::read_cstr(front.load.as_mut(), pointer)?;
        Ok(front
            .table
            .get(&name)
            .map(super::table::ProcAddress::value)
            .unwrap_or(0))
    })?
}
