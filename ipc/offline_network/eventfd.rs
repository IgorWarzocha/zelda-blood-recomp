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
