//! `nvnQueuePresentTexture`.
//!
//! x0 is the queue, x1 is the window, and x2 is the signed texture index.
//! The renderer presents that queue. The window object stays in guest memory.

use super::abi;
use super::error::Error;
use super::front::{self, call_result};

pub(crate) extern "C" fn guest(cpu: *mut cpu::Cpu) {
    abi::with_cpu(cpu, |cpu| call_result(invoke(cpu)));
}

fn invoke(cpu: &cpu::Cpu) -> Result<(), Error> {
    let queue = abi::arg(cpu, 0)?;
    let window = abi::arg(cpu, 1)?;
    let index = abi::arg(cpu, 2)? as u32 as i32;
    front::with_front(|front| {
        front.present_texture(queue, window, index)?;
        Ok(())
    })?
}
