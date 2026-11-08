use super::{IoResult, Network};

impl Network {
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
        self.changed.notify_all();
        IoResult::value(0)
    }

    pub fn last_errno(&self) -> u32 {
        self.lock().errno as u32
    }

    pub fn set_last_errno(&self, value: i32) -> IoResult {
        self.lock().errno = value;
        IoResult::value(0)
    }
}

#[cfg(test)]
mod tests {
    use super::Network;
    use crate::offline_network::Errno;

    #[test]
    fn finalize_drops_descriptors() {
        let net = Network::install();
        assert_eq!(net.eventfd(1, 0).errno, Some(Errno::Inval.code()));
        net.initialize();
        assert_eq!(net.is_initialized(), 1);
        let fd = net.eventfd(0, 4).value as i32;
        assert_eq!(net.finalize().value, 0);
        assert_eq!(net.is_initialized(), 0);
        assert_eq!(net.close(fd).errno, Some(Errno::Badf.code()));
    }
}
