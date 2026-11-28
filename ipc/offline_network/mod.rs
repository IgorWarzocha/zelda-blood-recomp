//! Offline network overrides.
//!
//! `runtime/ov_socket.c` serves `nn::socket` without a host socket, DNS lookup,
//! or external connection. EventFd is local synchronization. `ov_nsd.c` has no
//! service environment. `ov_ssl.c` does not start a TLS session.

mod byte_io;
mod eventfd;
mod nsd;
mod poll;
mod resolve;
mod ssl;
mod transfer;
mod types;

use std::sync::{Condvar, Mutex};

use platform::sync::Notifications;

pub use nsd::{ENVIRONMENT_IDENTIFIER_LEN, NSD_UNAVAILABLE, environment_identifier};
pub use poll::Poll;
pub use ssl::{SSL_NOT_INITIALIZED, Ssl};
pub use transfer::Transfer;
pub use types::{
    AI_AGAIN, AI_FAULT, Errno, FD_BASE, FD_COUNT, GuestMut, GuestRef, IoResult, NONBLOCK, POLL_IN,
    POLL_MAX, POLL_NVAL, POLL_OUT, POLL_RDNORM, PollFd,
};

pub const SOURCES: &[&str] = &[
    "runtime/ov_socket.c",
    "runtime/ov_nsd.c",
    "runtime/ov_ssl.c",
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct EventFd {
    pub(crate) counter: u64,
    pub(crate) generation: u64,
    pub(crate) open: bool,
    pub(crate) semaphore: bool,
    pub(crate) flags: u32,
}

impl Default for EventFd {
    fn default() -> Self {
        Self {
            counter: 0,
            generation: 0,
            open: false,
            semaphore: false,
            flags: 0,
        }
    }
}

pub(crate) struct SocketState {
    pub(crate) fds: [EventFd; FD_COUNT],
    pub(crate) initialized: bool,
    pub(crate) epoch: u64,
    pub(crate) errno: i32,
}

/// Local eventfd table. Networking calls fail without a host socket.
pub struct Network {
    pub(crate) state: Mutex<SocketState>,
    pub(crate) changed: Condvar,
    progress: Notifications,
}

impl Network {
    pub fn install() -> Self {
        Self {
            state: Mutex::new(SocketState {
                fds: [EventFd::default(); FD_COUNT],
                initialized: false,
                epoch: 0,
                errno: 0,
            }),
            changed: Condvar::new(),
            progress: Notifications::new(),
        }
    }

    pub fn initialize(&self) -> IoResult {
        self.lock().initialized = true;
        IoResult::value(0)
    }

    pub fn is_initialized(&self) -> u64 {
        u64::from(self.lock().initialized)
    }

    pub fn finalize(&self) -> IoResult {
        let mut state = self.lock();
        state.initialized = false;
        state.epoch = state.epoch.wrapping_add(1);
        for fd in &mut state.fds {
            fd.open = false;
            fd.generation = fd.generation.wrapping_add(1);
        }
        drop(state);
        self.notify_changed();
        IoResult::value(0)
    }

    pub fn last_errno(&self) -> u32 {
        self.lock().errno as u32
    }

    pub fn set_last_errno(&self, value: i32) -> IoResult {
        self.lock().errno = value;
        IoResult::value(0)
    }

    pub fn progress(&self) -> &Notifications {
        &self.progress
    }

    fn notify_changed(&self) {
        self.changed.notify_all();
        self.progress.notify();
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, SocketState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn fail_errno(&self, errno: Errno) -> IoResult {
        store_errno(&mut self.lock(), errno)
    }
}

pub(crate) fn open_slot(state: &SocketState, fd: i32) -> Option<usize> {
    if fd < FD_BASE || fd >= FD_BASE + FD_COUNT as i32 {
        return None;
    }
    let slot = (fd - FD_BASE) as usize;
    state.fds[slot].open.then_some(slot)
}

pub(crate) fn store_errno(state: &mut SocketState, errno: Errno) -> IoResult {
    state.errno = errno.code();
    IoResult::error(errno)
}
