//! Result of one supervisor call after the scheduler lock is released.

use crate::svc::SvcHandled;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Thread,
    Process(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvcStep {
    Returned(SvcHandled),
    Parked,
    Stopped(Stop),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exec {
    Done(SvcHandled),
    Parked,
    Stop(Stop),
}
