//! Ordered canonical copies into owned spare capacity, with exact prefix errors.
use super::super::{IoVec, cpu_io::READ_BATCH_LIMIT, process_identity, process_vm_readv};
use super::{Fail, HostMap};

struct Batch {
    remote: [IoVec; READ_BATCH_LIMIT],
    original: [(u64, usize); READ_BATCH_LIMIT],
    count: usize,
    bytes: usize,
}

impl Batch {
    fn new() -> Self {
        Self {
            remote: std::array::from_fn(|_| IoVec {
                iov_base: std::ptr::null_mut(),
                iov_len: 0,
            }),
            original: [(0, 0); READ_BATCH_LIMIT],
            count: 0,
            bytes: 0,
        }
    }

    fn fits(&self, size: usize, out: &Vec<u8>) -> bool {
        self.count < READ_BATCH_LIMIT
            && self.bytes.checked_add(size).is_some_and(|bytes| {
                bytes <= isize::MAX as usize && bytes <= out.capacity() - out.len()
            })
    }

    fn push(&mut self, address: u64, size: usize, pointer: u64) {
        self.remote[self.count] = IoVec {
            iov_base: pointer as *mut _,
            iov_len: size,
        };
        self.original[self.count] = (address, size);
        self.count += 1;
        self.bytes += size;
    }

    fn flush(&mut self, out: &mut Vec<u8>) -> Result<(), Fail> {
        if self.count == 0 {
            return Ok(());
        }
        let original_len = out.len();
        let local = IoVec {
            iov_base: out.spare_capacity_mut().as_mut_ptr().cast(),
            iov_len: self.bytes,
        };
        // The map owner and ordinary canonical checks retain these addresses.
        // fits() bounds both vector length and ssize_t total. No u8 slice covers
        // the spare capacity, and no guest pointer becomes a Rust reference.
        let copied = unsafe {
            process_vm_readv(
                process_identity::current(),
                &local,
                1,
                self.remote.as_ptr(),
                self.count as _,
                0,
            )
        };
        let copied = usize::try_from(copied)
            .ok()
            .filter(|&copied| copied <= self.bytes)
            .unwrap_or(0);
        let mut complete = 0;
        let mut failure = None;
        for i in 0..self.count {
            let (address, size) = self.original[i];
            if size > copied - complete {
                failure = Some(Fail {
                    addr: address,
                    size: size as u64,
                });
                break;
            }
            complete += size;
        }
        // Linux reads remote vectors in order and stops at the first failure.
        // A short read may split one vector. Only whole earlier spans become
        // visible, exactly as successful sequential appends before that error.
        // SAFETY: the synchronous syscall initialized all complete bytes, and
        // fits() retained that much spare capacity without any reallocation.
        unsafe { out.set_len(original_len + complete) };
        if let Some(failure) = failure {
            return Err(failure);
        }
        self.count = 0;
        self.bytes = 0;
        Ok(())
    }
}

impl HostMap {
    pub(crate) fn canonical_read_append_parts(
        &self,
        parts: impl IntoIterator<Item = (u64, usize)>,
        out: &mut Vec<u8>,
    ) -> Result<(), Fail> {
        let mut batch = Batch::new();
        for (address, size) in parts {
            if size == 0 {
                continue;
            }
            if !batch.fits(size, out) {
                batch.flush(out)?;
                if !batch.fits(size, out) {
                    // Preserve ordinary reservation and error ordering when
                    // the caller has not already retained enough spare space.
                    if !self.canonical_read_append(address, size, out) {
                        return Err(Fail {
                            addr: address,
                            size: size as u64,
                        });
                    }
                    continue;
                }
            }
            let pointer = self
                .is_readable(address, size as u64)
                .then(|| self.canonical_address(address, size as u64))
                .transpose();
            match pointer {
                Ok(Some(pointer)) => batch.push(address, size, pointer),
                _ => {
                    // An earlier kernel-copy failure must precede this later
                    // mapping error. Validation itself changes no map state.
                    batch.flush(out)?;
                    return Err(Fail {
                        addr: address,
                        size: size as u64,
                    });
                }
            }
        }
        batch.flush(out)
    }
}
