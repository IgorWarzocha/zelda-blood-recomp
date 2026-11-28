//! Offline network overrides.
//!
//! `runtime/ov_socket.c` serves `nn::socket` without a host socket, DNS lookup,
//! or external connection. EventFd is local synchronization. `ov_nsd.c` has no
//! service environment. `ov_ssl.c` does not start a TLS session.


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

mod byte_io {
use super::{Errno, GuestMut, GuestRef, IoResult, Network};

impl Network {
    /// SDK `Read` returns 0 for a zero length before it checks the descriptor.
    /// An empty mapped slice is that length. `Null` is a missing non-zero buffer.
    pub fn read(&self, fd: i32, buffer: GuestMut<'_, [u8]>) -> IoResult {
        self.copy_out(fd, buffer, false)
    }

    pub fn write(&self, fd: i32, buffer: GuestRef<'_, [u8]>) -> IoResult {
        match buffer {
            GuestRef::Mapped(bytes) if bytes.is_empty() => IoResult::value(0),
            GuestRef::Mapped(bytes) => self.write_bytes(fd, bytes, false),
            GuestRef::Null => self.fail_errno(Errno::Inval),
            GuestRef::Fault => self.fail_errno(Errno::Fault),
        }
    }

    pub fn eventfd_read(&self, fd: i32, buffer: GuestMut<'_, [u8]>) -> IoResult {
        self.copy_out(fd, buffer, true)
    }

    pub fn eventfd_write(&self, fd: i32, value: u64) -> IoResult {
        match self.transfer(fd, Some(value)) {
            Ok(_) => IoResult::value(0),
            Err(error) => error,
        }
    }

    fn copy_out(&self, fd: i32, buffer: GuestMut<'_, [u8]>, eventfd: bool) -> IoResult {
        match buffer {
            GuestMut::Mapped(bytes) if bytes.is_empty() && !eventfd => IoResult::value(0),
            GuestMut::Mapped(bytes) if bytes.len() < 8 => self.fail_errno(Errno::Inval),
            GuestMut::Mapped(bytes) => match self.transfer(fd, None) {
                Ok(taken) => {
                    bytes[..8].copy_from_slice(&taken.to_ne_bytes());
                    IoResult::value(if eventfd { 0 } else { 8 })
                }
                Err(error) => error,
            },
            GuestMut::Null => self.fail_errno(Errno::Inval),
            GuestMut::Fault => self.fail_errno(Errno::Fault),
        }
    }

    fn write_bytes(&self, fd: i32, bytes: &[u8], eventfd: bool) -> IoResult {
        if bytes.len() < 8 {
            return self.fail_errno(Errno::Inval);
        }
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&bytes[..8]);
        match self.transfer(fd, Some(u64::from_ne_bytes(raw))) {
            Ok(_) => IoResult::value(if eventfd { 0 } else { 8 }),
            Err(error) => error,
        }
    }

    /// `Some` adds that value. `None` reads. `Ok` is the value moved.
    pub(crate) fn transfer(&self, fd: i32, write: Option<u64>) -> Result<u64, IoResult> {
        let operation = self.begin_transfer(fd, write);
        let mut state = self.lock();
        loop {
            if let Some(moved) = operation.step(&mut state)? {
                drop(state);
                if moved != 0 {
                    self.notify_changed();
                }
                return Ok(moved);
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}
}

mod eventfd {
use super::{Errno, FD_BASE, IoResult, NONBLOCK, Network, open_slot, store_errno};

const F_GETFL: u32 = 3;
const F_SETFL: u32 = 4;

impl Network {
    pub fn eventfd(&self, value: u64, flags: u32) -> IoResult {
        let mut state = self.lock();
        if !state.initialized || value == u64::MAX || flags & !7 != 0 {
            return store_errno(&mut state, Errno::Inval);
        }
        let Some(slot) = state.fds.iter().position(|fd| !fd.open) else {
            return store_errno(&mut state, Errno::Mfile);
        };
        let fd = &mut state.fds[slot];
        fd.counter = value;
        fd.generation = fd.generation.wrapping_add(1);
        fd.open = true;
        fd.semaphore = flags & 1 != 0;
        fd.flags = if flags & 4 != 0 { NONBLOCK } else { 0 };
        // Opening a new generation cannot satisfy a wait on an old one.
        // Invalid descriptors already return immediately.
        IoResult::value(i64::from(slot as i32 + FD_BASE))
    }

    pub fn close(&self, fd: i32) -> IoResult {
        let mut state = self.lock();
        let Some(slot) = open_slot(&state, fd) else {
            return store_errno(&mut state, Errno::Badf);
        };
        state.fds[slot].open = false;
        state.fds[slot].generation = state.fds[slot].generation.wrapping_add(1);
        drop(state);
        self.notify_changed();
        IoResult::value(0)
    }

    pub fn fcntl(&self, fd: i32, command: u32, flags: u32) -> IoResult {
        let mut state = self.lock();
        let Some(slot) = open_slot(&state, fd) else {
            return store_errno(&mut state, Errno::Badf);
        };
        if command == F_GETFL {
            return IoResult::value(i64::from(state.fds[slot].flags));
        }
        if command == F_SETFL && flags & !NONBLOCK == 0 {
            if state.fds[slot].flags != flags {
                state.fds[slot].flags = flags;
                drop(state);
                self.notify_changed();
            }
            return IoResult::value(0);
        }
        store_errno(&mut state, Errno::Inval)
    }
}
}

mod nsd {
use crate::ResultCode;

/// `nn::nsd` result when no service environment is configured (module 141, description 7).
pub const NSD_UNAVAILABLE: ResultCode = ResultCode::from_parts(141, 7);
pub const ENVIRONMENT_IDENTIFIER_LEN: usize = 8;

/// Clears a mapped identifier so the caller cannot format uninitialized stack.
pub fn environment_identifier(out: Option<&mut [u8; ENVIRONMENT_IDENTIFIER_LEN]>) -> ResultCode {
    if let Some(out) = out {
        out.fill(0);
    }
    NSD_UNAVAILABLE
}
}

mod poll {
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
}

mod resolve {
use super::{AI_AGAIN, AI_FAULT, Errno, GuestMut, IoResult, Network, open_slot, store_errno};
use crate::Error;

impl Network {
    /// `nnsocketSocket`: no socket is created.
    pub fn socket(&self) -> IoResult {
        let mut state = self.lock();
        store_errno(&mut state, Errno::Netdown)
    }

    /// Socket calls on an eventfd are `ENOTSOCK`. Anything else is `EBADF`.
    pub fn not_socket(&self, fd: i32) -> IoResult {
        let mut state = self.lock();
        let errno = if open_slot(&state, fd).is_some() {
            Errno::Notsock
        } else {
            Errno::Badf
        };
        store_errno(&mut state, errno)
    }

    pub fn getaddrinfo(&self, out: GuestMut<'_, Option<u64>>) -> i64 {
        let GuestMut::Mapped(out) = out else {
            return AI_FAULT;
        };
        *out = None;
        AI_AGAIN
    }

    pub fn freeaddrinfo(&self, pointer: u64) -> Result<(), Error> {
        if pointer != 0 {
            return Err(Error::Fatal(
                "socket: FreeAddrInfo pointer not allocated by offline resolver",
            ));
        }
        Ok(())
    }

    pub fn resolver_option(&self) -> IoResult {
        let mut state = self.lock();
        store_errno(&mut state, Errno::Opnotsupp)
    }
}
}

mod ssl {
use crate::ResultCode;

/// `nn::ssl` result when no SSL service session exists (module 123, description 101).
pub const SSL_NOT_INITIALIZED: ResultCode = ResultCode::from_parts(123, 101);

/// SSL stays uninitialized. Both entry points report the SDK's no-session result.
#[derive(Debug, Default)]
pub struct Ssl {
    initialize_logged: bool,
}

impl Ssl {
    pub fn install() -> Self {
        Self::default()
    }

    pub fn initialize(&mut self) -> ResultCode {
        self.initialize_logged = true;
        SSL_NOT_INITIALIZED
    }

    pub fn finalize(&self) -> ResultCode {
        SSL_NOT_INITIALIZED
    }
}
}

mod transfer {
use super::{Errno, IoResult, NONBLOCK, Network, SocketState, open_slot, store_errno};

/// One operation owns the descriptor generation, never merely its reusable slot.
pub struct Transfer {
    fd: i32,
    generation: u64,
    write: Option<u64>,
}

impl Network {
    pub fn begin_transfer(&self, fd: i32, write: Option<u64>) -> Transfer {
        let state = self.lock();
        Transfer {
            fd,
            generation: open_slot(&state, fd)
                .map(|slot| state.fds[slot].generation)
                .unwrap_or(0),
            write,
        }
    }

    /// `None` means pending. The caller may release its virtual core and retry.
    pub fn try_transfer(&self, operation: &Transfer) -> Result<Option<u64>, IoResult> {
        let result = operation.step(&mut self.lock());
        if matches!(result, Ok(Some(moved)) if moved != 0) {
            self.notify_changed();
        }
        result
    }
}

impl Transfer {
    pub(super) fn step(&self, state: &mut SocketState) -> Result<Option<u64>, IoResult> {
        if self.write == Some(u64::MAX) {
            return Err(store_errno(state, Errno::Inval));
        }
        let Some(slot) = open_slot(state, self.fd) else {
            return Err(store_errno(state, Errno::Badf));
        };
        if state.fds[slot].generation != self.generation {
            return Err(store_errno(state, Errno::Badf));
        }
        let fd = &mut state.fds[slot];
        let can = match self.write {
            Some(value) => value <= (u64::MAX - 1) - fd.counter,
            None => fd.counter != 0,
        };
        if can {
            let moved = if let Some(value) = self.write {
                fd.counter += value;
                value
            } else {
                let value = if fd.semaphore { 1 } else { fd.counter };
                fd.counter -= value;
                value
            };
            return Ok(Some(moved));
        }
        if fd.flags & NONBLOCK != 0 {
            return Err(store_errno(state, Errno::Again));
        }
        Ok(None)
    }
}
}

mod types {
/// Linux errno numbers used by the C socket override, including `EAGAIN` = 11.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Errno {
    Badf = 9,
    Again = 11,
    Fault = 14,
    Inval = 22,
    Mfile = 24,
    Notsock = 88,
    Opnotsupp = 95,
    Netdown = 100,
}

impl Errno {
    pub const fn code(self) -> i32 {
        self as i32
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollFd {
    pub fd: i32,
    pub events: u16,
    pub revents: u16,
}

const _: () = assert!(std::mem::size_of::<PollFd>() == 8);

/// Guest pointer class for calls that distinguish null from an unmapped range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestRef<'a, T: ?Sized> {
    Null,
    Fault,
    Mapped(&'a T),
}

#[derive(Debug, PartialEq, Eq)]
pub enum GuestMut<'a, T: ?Sized> {
    Null,
    Fault,
    Mapped(&'a mut T),
}

/// Value returned in `x0`, and the errno write when the C helper sets one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoResult {
    pub value: i64,
    /// `Some` when this call stored errno. `None` leaves the previous errno.
    pub errno: Option<i32>,
}

impl IoResult {
    pub(crate) fn value(value: i64) -> Self {
        Self { value, errno: None }
    }

    pub(crate) fn error(errno: Errno) -> Self {
        Self {
            value: -1,
            errno: Some(errno.code()),
        }
    }
}

pub const FD_BASE: i32 = 3;
pub const FD_COUNT: usize = 256;
pub const POLL_MAX: usize = 1024;
pub const POLL_IN: u16 = 1;
pub const POLL_OUT: u16 = 4;
pub const POLL_NVAL: u16 = 32;
pub const POLL_RDNORM: u16 = 64;
pub const NONBLOCK: u32 = 0x800;

/// `nnsocketGetAddrInfo` when the output pointer is missing or not writable.
pub const AI_FAULT: i64 = 4;
/// SDK `AiErrno::Again`. The offline resolver never calls host DNS.
pub const AI_AGAIN: i64 = 2;
}
