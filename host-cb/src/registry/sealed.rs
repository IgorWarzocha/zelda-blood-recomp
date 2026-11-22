//! The execution view owns immutable addresses/functions/policy. Only call
//! counts change, sharing their exact atomics with registration/reporting.
use super::{Inner, RegisteredCall};
use crate::{
    addr::slot_index,
    error::Error,
    table::{HostCallTable, HostCallTarget},
};
use cpu::{Cpu, GuestFn};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

struct Slot {
    name: &'static str,
    function: GuestFn,
    original: u64,
    calls: Arc<AtomicU64>,
    blocking: bool,
}

pub(super) struct Sealed {
    table: HostCallTable,
    slots: Box<[Slot]>,
}

impl Sealed {
    pub(super) fn new(inner: &Inner) -> Self {
        Self {
            table: inner.table.clone(),
            slots: inner
                .slots
                .iter()
                .map(|s| Slot {
                    name: s.name,
                    function: s.function,
                    original: s.original,
                    calls: s.calls.clone(),
                    blocking: s.blocking,
                })
                .collect(),
        }
    }

    pub(super) fn retained_calls(&self) -> Vec<RegisteredCall> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                Some(RegisteredCall {
                    address: crate::HostFnAddr::from_index(index as u32).ok()?,
                    name: slot.name,
                    function: slot.function,
                    original: slot.original,
                    blocking: slot.blocking,
                    calls: slot.calls.clone(),
                })
            })
            .collect()
    }

    pub(super) fn lookup(&self, address: u64) -> Option<HostCallTarget> {
        if self.slot(address).is_some() {
            Some(HostCallTarget::Entry)
        } else {
            self.table.lookup(address)
        }
    }

    fn slot(&self, address: u64) -> Option<&Slot> {
        self.slots.get(slot_index(address)?)
    }

    pub(super) fn name_at(&self, address: u64) -> Option<&'static str> {
        self.slot(address).map(|s| s.name)
    }

    pub(super) fn blocking_at(&self, address: u64) -> Option<bool> {
        self.slot(address).map(|s| s.blocking)
    }

    pub(super) fn original(&self, pc: u64) -> Result<u64, Error> {
        self.slot(pc)
            .map(|s| s.original)
            .filter(|pc| *pc != 0)
            .ok_or(Error::NotAnObserver { pc })
    }

    pub(super) fn dispatch(&self, cpu: &mut Cpu) -> Result<(), Error> {
        // Successful binding installs both records, and seal forbids later
        // mutations. A dense slot proves Entry without hashing the same PC.
        let function = if let Some(slot) = self.slot(cpu.pc) {
            slot.calls.fetch_add(1, Ordering::Relaxed);
            slot.function
        } else {
            match self
                .table
                .lookup(cpu.pc)
                .ok_or(Error::UnregisteredEntry { pc: cpu.pc })?
            {
                HostCallTarget::Entry => return Err(Error::UnregisteredEntry { pc: cpu.pc }),
                HostCallTarget::ReturnSentinel => {
                    return Err(Error::ReturnSentinel { x0: cpu.x[0] });
                }
                HostCallTarget::Direct(function) => function,
            }
        };
        function(cpu);
        Ok(())
    }

    pub(super) fn addresses(&self) -> Vec<u64> {
        self.table.addresses()
    }
}
