//! Threads, fibers, and asynchronous interruption.
//!
//! Interruption is the Linux signal handshake. The fiber switch keeps the
//! callee-saved registers, MXCSR, and the x87 control word.

mod cpu;
mod fiber;
mod id;
mod interrupt;
mod priority;
mod spawn;
mod stack;

pub use cpu::{cpu_count, cpu_topology, cpu_usable, set_process_affinity, thread_cpu_time, CpuTopology};
pub use priority::{priority, set_priority, yield_now, Priority};
pub use fiber::Fiber;
pub use id::thread_id;
pub use interrupt::{Interrupt, StoppedContext, INTERRUPT_WAIT_NS};
pub use spawn::{Thread, TimedJoin, THREAD_NAME_MAX};
pub(crate) use stack::ensure_alt_stack;
