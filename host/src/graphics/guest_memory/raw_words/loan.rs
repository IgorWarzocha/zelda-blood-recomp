//! Project original byte fragments under the input-capture owner's guard.
//! Ordered fallback may try one independent loan per dependency chain.
use super::projection::Projection;
use super::*;
use std::sync::{MutexGuard, TryLockError};

pub(in crate::graphics::guest_memory) struct WordLoan<'a> {
    owner: Option<&'a SharedSpace>,
    guard: Option<MutexGuard<'a, memory::AddressSpace>>,
    from_capture: bool,
    unavailable: Option<CpuMiss>,
    projection: Projection,
    projecting: bool,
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
            projection: Projection::default(),
            projecting: false,
        }
    }

    /// Continue with the original immutable source fragments after the capture
    /// guard has ended. Ordered writes select a different Source identity.
    pub fn with_projection(owner: Option<&'a SharedSpace>, projection: Projection) -> Self {
        let mut loan = Self::new(owner, None);
        loan.projection = projection;
        loan
    }

    /// Keep the captured fragments, never the address-space guard, across
    /// descriptor realization or later native work.
    pub fn into_projection(mut self) -> Projection {
        self.projecting = false;
        self.finish_operation();
        self.projection
    }

    pub fn start_projection(&mut self) -> bool {
        self.projecting = self.from_capture;
        self.projecting
    }

    pub fn finish_projection(&mut self, audit: bool) {
        self.projecting = false;
        self.finish_operation();
        self.projection.report(audit);
    }

    pub fn projection_exhausted(&self) -> bool {
        self.projection.exhausted()
    }

    pub(super) fn projected(&self, source: &Arc<Source>, offset: u64, out: &mut [u8]) -> bool {
        self.projection.read(source, offset, out)
    }

    pub(super) fn remember(&mut self, source: &Arc<Source>, offset: u64, value: &[u8]) -> bool {
        if self.projecting {
            self.projection.remember(source, offset, value);
        }
        self.projecting
    }

    pub(super) fn completed_read(&mut self) {
        if self.projecting {
            self.projection.completed_read();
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
    ) -> Result<&mut memory::AddressSpace, CpuMiss> {
        if self.projecting && !self.projection.admit_read() {
            return Err(CpuMiss::ProjectionBudget);
        }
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
        Ok(self.guard.as_deref_mut().unwrap())
    }
}
