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

#[cfg(test)]
mod tests {
    use super::{AI_AGAIN, AI_FAULT, Errno, GuestMut, Network};

    #[test]
    fn networking_stays_offline() {
        let net = Network::install();
        net.initialize();
        let fd = net.eventfd(0, 4).value as i32;
        assert_eq!(net.socket().errno, Some(Errno::Netdown.code()));
        assert_eq!(net.not_socket(fd).errno, Some(Errno::Notsock.code()));
        assert_eq!(net.not_socket(50).errno, Some(Errno::Badf.code()));
        assert_eq!(net.resolver_option().errno, Some(Errno::Opnotsupp.code()));
        let mut out = Some(0x55);
        assert_eq!(net.getaddrinfo(GuestMut::Mapped(&mut out)), AI_AGAIN);
        assert_eq!(out, None);
        assert_eq!(net.getaddrinfo(GuestMut::Null), AI_FAULT);
        assert!(net.freeaddrinfo(0).is_ok());
        assert!(net.freeaddrinfo(0x20).is_err());
    }
}
