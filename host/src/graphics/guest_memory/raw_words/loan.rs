//! One AddressSpace loan for an operation's original byte dependency chain.
//! The capture owner may lend its existing guard; later operations only try
//! an independent nonblocking admission.
use super::*;
use std::sync::{MutexGuard, TryLockError};

pub(in crate::graphics::guest_memory) struct WordLoan<'a> {
    owner: Option<&'a SharedSpace>,
    guard: Option<MutexGuard<'a, memory::AddressSpace>>,
    from_capture: bool,
    unavailable: Option<CpuMiss>,
}

impl<'a> WordLoan<'a> {
    pub fn new(
        owner: Option<&'a SharedSpace>,
        guard: Option<MutexGuard<'a, memory::AddressSpace>>,
    ) -> Self {
        Self {
            owner,
            from_capture: guard.is_some(),
            guard,
            unavailable: None,
        }
    }

    pub fn finish_operation(&mut self) {
        self.guard = None;
        self.from_capture = false;
        self.unavailable = None;
    }

    pub(super) fn borrow(
        &mut self,
        expected: &Weak<Mutex<memory::AddressSpace>>,
    ) -> Result<(&mut memory::AddressSpace, bool), CpuMiss> {
        let Some(owner) = self.owner else {
            return Err(CpuMiss::NoLoan);
        };
        if !std::ptr::eq(Arc::as_ptr(owner), expected.as_ptr()) {
            return Err(CpuMiss::WrongSpace);
        }
        if let Some(failure) = self.unavailable {
            return Err(failure);
        }
        if self.guard.is_none() {
            match owner.try_lock() {
                Ok(guard) => self.guard = Some(guard),
                Err(error) => {
                    let fault = match error {
                        TryLockError::WouldBlock => CpuMiss::Locked,
                        TryLockError::Poisoned(_) => CpuMiss::Poisoned,
                    };
                    self.unavailable = Some(fault);
                    return Err(fault);
                }
            }
        }
        Ok((self.guard.as_deref_mut().unwrap(), self.from_capture))
    }
}
