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
