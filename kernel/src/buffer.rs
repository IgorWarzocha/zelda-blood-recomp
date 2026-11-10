//! Service buffers use the kernel's authoritative mapped guest memory.

use crate::{Kernel, KernelError};

impl Kernel {
    pub fn read_bytes(&self, addr: u64, len: usize) -> Result<Vec<u8>, KernelError> {
        self.words.read_bytes(addr, len)
    }
}
