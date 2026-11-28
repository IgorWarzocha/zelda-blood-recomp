//! The execution view owns immutable addresses/functions/policy. Only call
//! counts change, sharing their exact atomics with registration/reporting.
use super::{Inner, RegisteredCall};
use crate::{
    addr::slot_index,
    error::Error,
    table::{HostCallTable, HostCallTarget},
};
use cpu::{Cpu, GuestFn};

pub(super) struct Sealed {
    table: HostCallTable,
    slots: Box<[RegisteredCall]>,
}

impl Sealed {
    pub(super) fn new(inner: &Inner) -> Self {
        Self {
            table: inner.table.clone(),
            slots: inner
                .slots
                .iter()
                .enumerate()
                .map(|(index, s)| RegisteredCall {
                    address: crate::HostFnAddr::from_index(index as u32)
                        .expect("registered slot index"),
                    name: s.name,
                    function: s.function,
                    original: s.original,
                    calls: s.calls.clone(),
                    blocking: s.blocking,
                })
                .collect(),
        }
    }

    pub(super) fn retained_calls(&self) -> &[RegisteredCall] {
        &self.slots
    }

    pub(super) fn lookup(&self, address: u64) -> Option<HostCallTarget> {
        if self.slot(address).is_some() {
            Some(HostCallTarget::Entry)
        } else {
            self.table.lookup(address)
        }
    }

    fn slot(&self, address: u64) -> Option<&RegisteredCall> {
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
        if let Some(slot) = self.slot(cpu.pc) {
            slot.invoke(cpu);
            return Ok(());
        }
        let function = match self
            .table
            .lookup(cpu.pc)
            .ok_or(Error::UnregisteredEntry { pc: cpu.pc })?
        {
            HostCallTarget::Entry => return Err(Error::UnregisteredEntry { pc: cpu.pc }),
            HostCallTarget::ReturnSentinel => {
                return Err(Error::ReturnSentinel { x0: cpu.x[0] });
            }
            HostCallTarget::Direct(function) => function,
        };
        function(cpu);
        Ok(())
    }

    pub(super) fn addresses(&self) -> Vec<u64> {
        self.table.addresses()
    }
}
