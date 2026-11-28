//! Project original byte fragments under the input-capture owner's guard.
//! Ordered fallback may try one independent loan per dependency chain.
use super::*;
use std::collections::HashMap;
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

const READ_LIMIT: usize = 8192;
const VALUE_LIMIT: usize = READ_LIMIT * 2;

type Key = (usize, u64, u8);

/// Exact CPU fragments collected by the submission's input-capture loan.
/// No predicted address or selected surface is carried to ordered admission.
#[derive(Default)]
struct Projection {
    values: HashMap<Key, (Weak<Source>, [u8; 4])>,
    reads: usize,
    completed: usize,
    bytes: usize,
}

impl Projection {
    fn key(source: &Arc<Source>, offset: u64, len: usize) -> Key {
        (Arc::as_ptr(source) as usize, offset, len as u8)
    }

    fn read(&self, source: &Arc<Source>, offset: u64, out: &mut [u8]) -> bool {
        let Some((_, bytes)) = self.values.get(&Self::key(source, offset, out.len())) else {
            return false;
        };
        out.copy_from_slice(&bytes[..out.len()]);
        true
    }

    fn remember(&mut self, source: &Arc<Source>, offset: u64, value: &[u8]) {
        if self.values.len() == VALUE_LIMIT {
            return;
        }
        let mut bytes = [0; 4];
        bytes[..value.len()].copy_from_slice(value);
        // The weak owner prevents pointer reuse until this projection ends,
        // but does not pin the source or its payload after an ordered write.
        if let std::collections::hash_map::Entry::Vacant(slot) =
            self.values.entry(Self::key(source, offset, value.len()))
        {
            slot.insert((Arc::downgrade(source), bytes));
            self.bytes += value.len();
        }
    }

    fn completed_read(&mut self) {
        self.completed += 1;
    }

    fn admit_read(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.reads += 1;
        true
    }

    fn exhausted(&self) -> bool {
        self.reads >= READ_LIMIT || self.values.len() >= VALUE_LIMIT
    }

    fn report(&self, audit: bool) {
        if self.values.is_empty() && self.reads == 0 {
            return;
        }
        let (attempts, completed, fragments, bytes, exhausted) = (
            self.reads,
            self.completed,
            self.values.len(),
            self.bytes,
            self.exhausted(),
        );
        if audit {
            eprintln!(
                "nvn.word_projection cpu_attempts={attempts} cpu_completed={completed} fragments={fragments} bytes={bytes} exhausted={exhausted}"
            );
        }
        platform::frame_trace::event(
            "nvn_word_projection",
            format_args!(
                "cpu_attempts={attempts} cpu_completed={completed} fragments={fragments} bytes={bytes} exhausted={exhausted}"
            ),
        );
    }
}
