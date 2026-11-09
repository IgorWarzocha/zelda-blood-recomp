//! Nice values. A change is skipped when the process cannot raise nice again.

use std::sync::atomic::{AtomicI32, Ordering};

use crate::{Result, os};

/// Scheduling levels. Without permission to raise nice again, every change is skipped.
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

/// Gives the rest of the time slice to another ready thread.
pub fn yield_now() -> Result<()> {
    unsafe { libc::sched_yield() };
    Ok(())
}

pub fn priority() -> Result<Priority> {
    os::clear_errno();
    let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, os::gettid() as libc::id_t) };
    if os::errno() != 0 {
        return Ok(Priority::Normal);
    }
    Ok(from_nice(nice))
}

pub fn set_priority(priority: Priority) -> Result<()> {
    renice(os::gettid() as i32, priority);
    Ok(())
}

pub(crate) fn renice(tid: i32, priority: Priority) {
    let nice = to_nice(priority);
    if tid > 0 && may_renice(nice) {
        unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) };
    }
}

fn to_nice(priority: Priority) -> i32 {
    match priority {
        Priority::Idle => 19,
        Priority::Lowest => 4,
        Priority::BelowNormal => 2,
        Priority::Normal => 0,
        Priority::AboveNormal => -2,
        Priority::Highest => -5,
        Priority::TimeCritical => -10,
    }
}

fn from_nice(nice: i32) -> Priority {
    if nice >= 19 {
        Priority::Idle
    } else if nice >= 4 {
        Priority::Lowest
    } else if nice >= 2 {
        Priority::BelowNormal
    } else if nice >= 0 {
        Priority::Normal
    } else if nice >= -2 {
        Priority::AboveNormal
    } else if nice >= -5 {
        Priority::Highest
    } else {
        Priority::TimeCritical
    }
}

fn may_renice(nice: i32) -> bool {
    static ONCE: std::sync::Once = std::sync::Once::new();
    static LOWEST: AtomicI32 = AtomicI32::new(100);
    ONCE.call_once(|| LOWEST.store(probe(), Ordering::Relaxed));
    let lowest = LOWEST.load(Ordering::Relaxed);
    lowest <= 0 && nice >= lowest
}

fn probe() -> i32 {
    let mut limit = unsafe { std::mem::zeroed() };
    let mut lowest = if unsafe { libc::getrlimit(libc::RLIMIT_NICE, &mut limit) } == 0
        && limit.rlim_cur != libc::RLIM_INFINITY
    {
        20 - limit.rlim_cur as i32
    } else {
        -20
    };
    let tid = os::gettid() as libc::id_t;
    os::clear_errno();
    let current = unsafe { libc::getpriority(libc::PRIO_PROCESS, tid) };
    if os::errno() == 0
        && lowest > current - 1
        && unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, current - 1) } == 0
    {
        unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, current) };
        lowest = -20;
    }
    lowest
}
