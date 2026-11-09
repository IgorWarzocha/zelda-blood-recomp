use super::{Errno, GuestMut, GuestRef, IoResult, Network, open_slot, store_errno};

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
        if write == Some(u64::MAX) {
            return Err(self.fail_errno(Errno::Inval));
        }
        let mut state = self.lock();
        let generation = open_slot(&state, fd)
            .map(|slot| state.fds[slot].generation)
            .unwrap_or(0);
        loop {
            let Some(slot) = open_slot(&state, fd) else {
                return Err(store_errno(&mut state, Errno::Badf));
            };
            if state.fds[slot].generation != generation || !state.fds[slot].open {
                return Err(store_errno(&mut state, Errno::Badf));
            }
            let counter = state.fds[slot].counter;
            let can = match write {
                Some(value) => value <= (u64::MAX - 1).saturating_sub(counter),
                None => counter != 0,
            };
            if can {
                let moved = if let Some(value) = write {
                    state.fds[slot].counter = counter + value;
                    value
                } else {
                    let taken = if state.fds[slot].semaphore {
                        1
                    } else {
                        counter
                    };
                    state.fds[slot].counter = counter - taken;
                    taken
                };
                drop(state);
                self.changed.notify_all();
                return Ok(moved);
            }
            if state.fds[slot].flags & super::NONBLOCK != 0 {
                return Err(store_errno(&mut state, Errno::Again));
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Errno, GuestMut, GuestRef, IoResult, Network};

    #[test]
    fn counter_read_write_and_semaphore() {
        let net = Network::install();
        net.initialize();
        let fd = net.eventfd(2, 4).value as i32;
        let mut buf = [0u8; 8];
        assert_eq!(net.read(fd, GuestMut::Mapped(&mut buf)).value, 8);
        assert_eq!(u64::from_ne_bytes(buf), 2);
        let again = net.read(fd, GuestMut::Mapped(&mut buf));
        assert_eq!(again.errno, Some(Errno::Again.code()));
        assert_eq!(net.read(fd, GuestMut::Mapped(&mut [])), IoResult::value(0));
        assert_eq!(net.last_errno(), Errno::Again.code() as u32);

        let sem = net.eventfd(0, 1 | 4).value as i32;
        let three = 3u64.to_ne_bytes();
        assert_eq!(net.write(sem, GuestRef::Mapped(&three)).value, 8);
        let mut out = [0u8; 8];
        assert_eq!(net.eventfd_read(sem, GuestMut::Mapped(&mut out)).value, 0);
        assert_eq!(u64::from_ne_bytes(out), 1);
        assert_eq!(
            net.eventfd_write(sem, u64::MAX).errno,
            Some(Errno::Inval.code())
        );
    }
}
