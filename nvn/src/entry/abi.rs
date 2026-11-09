//! Integer arguments and the x0 result of one guest procedure call.
//!
//! The first eight arguments sit in x0–x7, as `arg_x` does. These procedures
//! do not read stack arguments.

use guest_fn::{IntArg, int_arg};

use super::error::Error;

pub(crate) fn arg(cpu: &cpu::Cpu, index: u32) -> Result<u64, Error> {
    match int_arg(index) {
        IntArg::Reg(reg) => Ok(cpu.x[reg.index() as usize]),
        IntArg::Stack(_) => Err(Error::BadArgument),
    }
}

pub(crate) fn ret(cpu: &mut cpu::Cpu, value: u64) {
    cpu.x[0] = value;
}

/// Run `body` on the register file the host dispatcher passed in.
///
/// # Safety
///
/// `cpu` is the live register file `host_cb` lends for this call. The
/// dispatcher does not read it again until `body` returns. A null pointer
/// does not run `body`.
#[allow(unsafe_code)]
pub(crate) fn with_cpu(cpu: *mut cpu::Cpu, body: impl FnOnce(&mut cpu::Cpu)) {
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    body(cpu);
}
