//! The execution view owns immutable addresses/functions/policy. Only call
//! counts change, sharing their exact atomics with registration/reporting.
use super::{HostRegistry, Inner};
use crate::{
    addr::{GuestAddr, HostFnAddr, slot_index},
    error::Error,
    table::{HostCallTable, HostCallTarget},
};
use cpu::{Cpu, GuestFn};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// A sealed registered slot. Direct targets and observer routing are not
/// inferred from its name; consumers must qualify the actual function too.
pub struct RegisteredCall {
    address: HostFnAddr,
    name: &'static str,
    function: GuestFn,
    original: u64,
    blocking: bool,
    calls: Arc<AtomicU64>,
}

impl RegisteredCall {
    pub fn address(&self) -> GuestAddr {
        self.address.get()
    }
    pub fn name(&self) -> &'static str {
        self.name
    }
    pub fn function(&self) -> GuestFn {
        self.function
    }
    pub fn is_observer(&self) -> bool {
        self.original != 0
    }
    pub fn is_blocking(&self) -> bool {
        self.blocking
    }

    /// Account one completed specialised call through this original slot.
    /// A declined attempt leaves ordinary dispatch responsible for the count.
    pub fn record_call(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }

    /// Enter this already resolved registration and account its ordinary call.
    pub fn invoke(&self, cpu: &mut cpu::Cpu) {
        self.record_call();
        (self.function)(cpu);
    }
}

impl HostRegistry {
    /// Lend stable registered identities only after registration has sealed.
    /// Construct specialised dispatch tables once from these original owners.
    pub fn retained_calls(&self) -> Option<&[RegisteredCall]> {
        Some(self.sealed.get()?.retained_calls())
    }
}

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
