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
