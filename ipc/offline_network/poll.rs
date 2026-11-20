use std::time::{Duration, Instant};

use super::{
    Errno, GuestMut, IoResult, Network, POLL_IN, POLL_MAX, POLL_NVAL, POLL_OUT, POLL_RDNORM,
    PollFd, SocketState, open_slot, store_errno,
};

/// An owned poll snapshot can sleep without retaining any guest-memory borrow.
pub struct Poll {
    fds: Vec<PollFd>,
    generations: Vec<u64>,
    epoch: u64,
    deadline: Option<Instant>,
}

impl Poll {
    pub fn fds(&self) -> &[PollFd] {
        &self.fds
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    fn step(&mut self, state: &mut SocketState) -> Option<IoResult> {
        let mut ready = 0;
        for (index, fd) in self.fds.iter_mut().enumerate() {
            fd.revents = 0;
            if fd.fd < 0 {
                continue;
            }
            match open_slot(state, fd.fd) {
                Some(slot) if state.fds[slot].generation == self.generations[index] => {
                    let counter = state.fds[slot].counter;
                    if counter != 0 {
                        fd.revents |= fd.events & (POLL_IN | POLL_RDNORM);
                    }
                    if counter < u64::MAX - 1 {
                        fd.revents |= fd.events & POLL_OUT;
                    }
                }
                _ => fd.revents = POLL_NVAL,
            }
            ready += i64::from(fd.revents != 0);
        }
        if ready > 0 || self.deadline.is_some_and(|end| Instant::now() >= end) {
            return Some(IoResult::value(ready));
        }
        if !state.initialized || state.epoch != self.epoch {
            return Some(store_errno(state, Errno::Inval));
        }
        None
    }
}

impl Network {
    pub fn begin_poll(&self, fds: Vec<PollFd>, timeout_ms: i32) -> Result<Poll, IoResult> {
        if fds.len() > POLL_MAX {
            return Err(self.fail_errno(Errno::Inval));
        }
        let mut state = self.lock();
        if !state.initialized {
            return Err(store_errno(&mut state, Errno::Inval));
        }
        Ok(Poll {
            generations: fds
                .iter()
                .map(|fd| {
                    open_slot(&state, fd.fd)
                        .map(|slot| state.fds[slot].generation)
                        .unwrap_or(0)
                })
                .collect(),
            fds,
            epoch: state.epoch,
            deadline: (timeout_ms >= 0)
                .then(|| Instant::now() + Duration::from_millis(timeout_ms as u64)),
        })
    }

    pub fn try_poll(&self, operation: &mut Poll) -> Option<IoResult> {
        operation.step(&mut self.lock())
    }

    pub fn poll(&self, fds: GuestMut<'_, [PollFd]>, count: usize, timeout_ms: i32) -> IoResult {
        let fds = match fds {
            GuestMut::Mapped(fds) => fds,
            GuestMut::Null | GuestMut::Fault if count == 0 => &mut [],
            GuestMut::Null => return self.fail_errno(Errno::Inval),
            GuestMut::Fault if count > POLL_MAX => return self.fail_errno(Errno::Inval),
            GuestMut::Fault => return self.fail_errno(Errno::Fault),
        };
        if fds.len() > POLL_MAX {
            return self.fail_errno(Errno::Inval);
        }
        let mut operation = match self.begin_poll(fds.to_vec(), timeout_ms) {
            Ok(operation) => operation,
            Err(error) => return error,
        };
        let mut state = self.lock();
        loop {
            if let Some(result) = operation.step(&mut state) {
                fds.copy_from_slice(operation.fds());
                return result;
            }
            state = match operation.deadline {
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner()),
                Some(end) => {
                    self.changed
                        .wait_timeout(state, end.saturating_duration_since(Instant::now()))
                        .unwrap_or_else(|poison| poison.into_inner())
                        .0
                }
            };
        }
    }
}
