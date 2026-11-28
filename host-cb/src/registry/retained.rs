//! Original immutable callback identity and its existing call counter.
use super::HostRegistry;
use crate::{GuestAddr, HostFnAddr};
use cpu::GuestFn;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// A sealed registered slot. Direct targets and observer routing are not
/// inferred from its name; consumers must qualify the actual function too.
pub struct RegisteredCall {
    pub(super) address: HostFnAddr,
    pub(super) name: &'static str,
    pub(super) function: GuestFn,
    pub(super) original: u64,
    pub(super) blocking: bool,
    pub(super) calls: Arc<AtomicU64>,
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
