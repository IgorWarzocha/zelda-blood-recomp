//! `nvnQueueSubmitCommands`.
//!
//! x0 is the queue, x1 is the signed handle count, and x2 is the guest pointer
//! to that many command handles. The call returns no value.

use super::abi;
use super::error::Error;
use super::front::{self, call_result};

pub(crate) extern "C" fn guest(cpu: *mut cpu::Cpu) {
    abi::with_cpu(cpu, |cpu| call_result(invoke(cpu)));
}

fn invoke(cpu: &cpu::Cpu) -> Result<(), Error> {
    let queue = abi::arg(cpu, 0)?;
    let count = abi::arg(cpu, 1)? as u32 as i32;
    let handles = abi::arg(cpu, 2)?;
    front::with_front(|front| {
        front.submit_commands(queue, count, handles)?;
        Ok(())
    })?
}
