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

pub use cpu::{
    CpuTopology, cpu_count, cpu_topology, cpu_usable, set_process_affinity, thread_cpu_time,
};
pub use fiber::Fiber;
pub use id::thread_id;
pub use interrupt::{INTERRUPT_WAIT_NS, Interrupt, StoppedContext};
pub use priority::{Priority, priority, set_priority, yield_now};
pub use spawn::{THREAD_NAME_MAX, Thread, TimedJoin};
pub(crate) use stack::ensure_alt_stack;
