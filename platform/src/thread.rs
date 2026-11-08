//! Threads, fibers, and asynchronous interruption.
//!
//! Interruption is the Linux signal handshake: the caller requests a stop, the
//! target records its instruction and stack pointers, and resume either
//! continues there or redirects it. A target blocked in the kernel does not
//! stop. While it is stopped, the caller must not wait for anything that
//! thread could hold.

use crate::{pending, Address, CpuMask, Result};

/// How long `Interrupt::stop` waits before giving the thread back.
pub const INTERRUPT_WAIT_NS: u64 = 200_000;

/// Linux keeps 15 characters of a thread name.
pub const THREAD_NAME_MAX: usize = 15;

/// Scheduling levels. Without permission to raise nice again, Linux skips
/// every change and leaves the thread at [`Priority::Normal`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(i8)]
pub enum Priority {
    Idle = -15,
    Lowest = -2,
    BelowNormal = -1,
    Normal = 0,
    AboveNormal = 1,
    Highest = 2,
    TimeCritical = 15,
}

/// A join that timed out. The thread is still running and still owned.
#[derive(Debug)]
pub enum TimedJoin {
    Finished,
    StillRunning(Thread),
}

/// Joinable thread. Detach or join consumes it.
#[derive(Debug)]
pub struct Thread {
    _private: (),
}

impl Thread {
    /// Starts `entry` on a new thread. `stack` `None` uses [`crate::STACK_DEFAULT`].
    pub fn start<F>(_entry: F, _name: Option<&str>, _stack: Option<usize>) -> Result<Self>
    where
        F: FnOnce() + Send + 'static,
    {
        pending()
    }

    /// Starts a thread nobody joins.
    pub fn spawn<F>(entry: F, name: Option<&str>, stack: Option<usize>) -> Result<()>
    where
        F: FnOnce() + Send + 'static,
    {
        Self::start(entry, name, stack)?.detach()
    }

    pub fn join(self) -> Result<()> {
        pending()
    }

    /// Waits at most `timeout_ns`. On success the thread has finished.
    pub fn join_timeout(self, _timeout_ns: u64) -> Result<TimedJoin> {
        pending()
    }

    pub fn detach(self) -> Result<()> {
        pending()
    }

    /// `None` is the calling thread. Returns the previous mask.
    pub fn set_affinity(_thread: Option<&Self>, _mask: CpuMask) -> Result<CpuMask> {
        pending()
    }

    pub fn set_priority(&self, _priority: Priority) -> Result<()> {
        pending()
    }
}

/// Handle a thread makes for itself so another thread can stop it.
#[derive(Debug)]
pub struct Interrupt {
    _private: (),
}

/// Instruction and stack pointers captured while a thread is stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoppedContext {
    pub instruction: Address,
    pub stack: Address,
}

impl Interrupt {
    pub fn for_current() -> Result<Self> {
        pending()
    }

    /// `None` when the thread did not stop in time. It keeps running.
    pub fn stop(&self) -> Result<Option<StoppedContext>> {
        pending()
    }

    /// `redirect` `None` continues where the thread stopped.
    ///
    /// A failed redirect still lets the thread go on at the stop point.
    pub fn resume(&self, _redirect: Option<Address>) -> Result<()> {
        pending()
    }

    /// Drops the handle. The caller is the thread itself as it ends, or another
    /// thread once this one no longer runs.
    pub fn free(self) -> Result<()> {
        pending()
    }
}

/// Execution context with its own stack. A fiber may resume on another thread.
///
/// Each switch keeps the callee-saved registers and the floating-point control
/// state. The entry given to [`Fiber::new`] does not return.
#[derive(Debug)]
pub struct Fiber {
    _private: (),
}

impl Fiber {
    /// The calling thread's own context, once, before its first switch.
    pub fn current() -> Result<Self> {
        pending()
    }

    /// The calling thread is on its own context again.
    pub fn unself() -> Result<()> {
        pending()
    }

    pub fn new<F>(_stack: usize, _entry: F) -> Result<Self>
    where
        F: FnOnce() + Send + 'static,
    {
        pending()
    }

    /// Switches from the fiber the calling thread is running.
    pub fn switch(_to: &Self) -> Result<()> {
        pending()
    }

    /// Drops a fiber nobody is running.
    pub fn free(self) -> Result<()> {
        pending()
    }
}

/// Gives the rest of the time slice to another ready thread.
pub fn yield_now() -> Result<()> {
    pending()
}

pub fn priority() -> Result<Priority> {
    pending()
}

pub fn set_priority(_priority: Priority) -> Result<()> {
    pending()
}

/// Logical processors on the machine.
pub fn cpu_count() -> Result<u32> {
    pending()
}

/// Logical processors this process may run on. Size thread pools from this.
pub fn cpu_usable() -> Result<u32> {
    pending()
}

/// Usable processors, the lowest processor of each physical core, and the
/// physical-core count. A count of zero means the topology is unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CpuTopology {
    pub usable: CpuMask,
    pub first_of_each_core: CpuMask,
    pub physical_cores: u32,
}

pub fn cpu_topology() -> Result<CpuTopology> {
    pending()
}

/// Restricts every thread of this process to `mask`.
pub fn set_process_affinity(_mask: CpuMask) -> Result<()> {
    pending()
}

/// CPU time of the thread with this id, or unknown.
pub fn thread_cpu_time(_tid: u32) -> Result<Option<u64>> {
    pending()
}

/// Id of the calling thread, for unique file names.
pub fn thread_id() -> Result<u32> {
    pending()
}
