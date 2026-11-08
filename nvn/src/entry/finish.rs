//! `nvnQueueFinish`.
//!
//! x0 is the queue. The call returns when that queue's latest ticket is visible.

use super::abi;
use super::error::Error;
use super::front::{self, call_result};

pub(crate) extern "C" fn guest(cpu: *mut cpu::Cpu) {
    abi::with_cpu(cpu, |cpu| call_result(invoke(cpu)));
}

fn invoke(cpu: &cpu::Cpu) -> Result<(), Error> {
    let queue = abi::arg(cpu, 0)?;
    front::with_front(|front| {
        front.finish_queue(queue)?;
        Ok(())
    })?
}
