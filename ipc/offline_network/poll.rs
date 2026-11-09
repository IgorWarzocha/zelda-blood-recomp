use super::{
    Errno, GuestMut, IoResult, Network, POLL_IN, POLL_MAX, POLL_NVAL, POLL_OUT, POLL_RDNORM,
    PollFd, open_slot, store_errno,
};

impl Network {
    /// `count` is the guest `nfds` when the pointer is null or unmapped.
    /// A mapped list uses its own length.
    pub fn poll(&self, fds: GuestMut<'_, [PollFd]>, count: usize, timeout_ms: i32) -> IoResult {
        match fds {
            GuestMut::Mapped(fds) => self.poll_mapped(fds, timeout_ms),
            GuestMut::Null | GuestMut::Fault if count == 0 => self.poll_mapped(&mut [], timeout_ms),
            GuestMut::Null => self.fail_errno(Errno::Inval),
            GuestMut::Fault if count > POLL_MAX => self.fail_errno(Errno::Inval),
            GuestMut::Fault => self.fail_errno(Errno::Fault),
        }
    }

    fn poll_mapped(&self, fds: &mut [PollFd], timeout_ms: i32) -> IoResult {
        if fds.len() > POLL_MAX {
            return self.fail_errno(Errno::Inval);
        }
        let mut state = self.lock();
        if !state.initialized {
            return store_errno(&mut state, Errno::Inval);
        }
        let epoch = state.epoch;
        let mut generations = [0u64; POLL_MAX];
        for (index, fd) in fds.iter().enumerate() {
            generations[index] = open_slot(&state, fd.fd)
                .map(|slot| state.fds[slot].generation)
                .unwrap_or(0);
        }
        let deadline = (timeout_ms >= 0).then(|| {
            std::time::Instant::now()
                + std::time::Duration::from_millis(u64::from(timeout_ms as u32))
        });
        loop {
            let mut ready = 0i64;
            for (index, fd) in fds.iter_mut().enumerate() {
                fd.revents = 0;
                if fd.fd < 0 {
                    continue;
                }
                match open_slot(&state, fd.fd) {
                    Some(slot) if state.fds[slot].generation == generations[index] => {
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
                if fd.revents != 0 {
                    ready += 1;
                }
            }
            let now = std::time::Instant::now();
            if ready > 0 || deadline.is_some_and(|deadline| now >= deadline) {
                return IoResult::value(ready);
            }
            if !state.initialized || state.epoch != epoch {
                return store_errno(&mut state, Errno::Inval);
            }
            state = match deadline {
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner()),
                Some(deadline) => {
                    match self
                        .changed
                        .wait_timeout(state, deadline.saturating_duration_since(now))
                    {
                        Ok((guard, _)) => guard,
                        Err(poison) => poison.into_inner().0,
                    }
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Errno, GuestMut, Network, POLL_IN, POLL_NVAL, POLL_OUT, POLL_RDNORM, PollFd};
    use crate::offline_network::{FD_BASE, GuestRef};

    #[test]
    fn reports_in_out_and_nval() {
        let net = Network::install();
        let mut idle = [PollFd {
            fd: FD_BASE,
            events: POLL_IN,
            revents: 0,
        }];
        assert_eq!(
            net.poll(GuestMut::Mapped(&mut idle), 1, 0).errno,
            Some(Errno::Inval.code())
        );
        net.initialize();
        let fd = net.eventfd(0, 4).value as i32;
        let mut fds = [
            PollFd {
                fd,
                events: POLL_IN | POLL_OUT,
                revents: 9,
            },
            PollFd {
                fd: -1,
                events: POLL_IN,
                revents: 9,
            },
            PollFd {
                fd: 9,
                events: POLL_IN,
                revents: 0,
            },
        ];
        assert_eq!(net.poll(GuestMut::Mapped(&mut fds), 3, 0).value, 2);
        assert_eq!(fds[0].revents, POLL_OUT);
        assert_eq!(fds[1].revents, 0);
        assert_eq!(fds[2].revents, POLL_NVAL);
        let one = 1u64.to_ne_bytes();
        net.write(fd, GuestRef::Mapped(&one));
        let mut ready = [PollFd {
            fd,
            events: POLL_IN | POLL_RDNORM,
            revents: 0,
        }];
        assert_eq!(net.poll(GuestMut::Mapped(&mut ready), 1, 0).value, 1);
        assert_eq!(ready[0].revents, POLL_IN | POLL_RDNORM);
        assert_eq!(
            net.poll(GuestMut::Null, 1, 0).errno,
            Some(Errno::Inval.code())
        );
        assert_eq!(
            net.poll(GuestMut::Fault, 1, 0).errno,
            Some(Errno::Fault.code())
        );
    }
}
