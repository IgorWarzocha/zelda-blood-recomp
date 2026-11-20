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
