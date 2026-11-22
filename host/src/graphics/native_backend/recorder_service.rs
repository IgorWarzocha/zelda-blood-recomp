//! Original sealed callback slots and the receiving callback's current recorder.
use super::{Owners, SharedDevice, guest_commands};
use host_cb::{GuestAddr, HostFnAddr, HostRegistry, RegisteredCall};
use std::sync::Arc;

pub(crate) use guest_commands::RecorderDecline as Decline;

pub(super) struct Operations {
    registry: Arc<HostRegistry>,
    slots: Box<[Option<Bound>]>,
}

pub(crate) struct Bound {
    original: RegisteredCall,
    operation: guest_commands::ScalarOperation,
}

impl Operations {
    fn new(registry: Arc<HostRegistry>) -> Option<Self> {
        let calls = registry.retained_calls()?;
        let mut slots = Vec::new();
        slots.resize_with(calls.len(), || None);
        let mut candidates = 0;
        let mut policy_declines = 0;
        let mut identity_declines = 0;
        let mut admitted = 0;
        for original in calls {
            // register_procs installs each catalogue's original bare name.
            // The bootstrap's separate prefixed name is not its namespace.
            let name = original.name();
            let Some(operation) = guest_commands::ScalarOperation::named(name) else {
                continue;
            };
            candidates += 1;
            if original.is_observer() || original.is_blocking() {
                policy_declines += 1;
                continue;
            }
            // The name chooses a candidate only. The actual immutable callback
            // must be the original SDK procedure, not an observer or redirect.
            let Some(expected) = crate::graphics::procs::GROUPS
                .iter()
                .flat_map(|g| g.iter())
                .find_map(|(n, f)| (*n == name).then_some(*f))
            else {
                identity_declines += 1;
                continue;
            };
            if !std::ptr::fn_addr_eq(original.function(), expected) {
                identity_declines += 1;
                continue;
            }
            let index = HostFnAddr::try_from_guest(original.address()).ok()?.index() as usize;
            slots[index] = Some(Bound {
                original,
                operation,
            });
            admitted += 1;
        }
        eprintln!(
            "native.recorder_operations slots={} candidates={candidates} admitted={admitted} policy_declines={policy_declines} identity_declines={identity_declines}",
            slots.len(),
        );
        Some(Self {
            registry,
            slots: slots.into_boxed_slice(),
        })
    }
}

struct Current {
    address: u64,
    owner: Arc<guest_commands::RecorderOwner>,
}

/// Construct, refresh and drop only while the original host FP environment is
/// installed. The integer entry borrows its original strong owner in place.
pub(crate) struct Service {
    owners: SharedDevice,
    operations: Option<Arc<Operations>>,
    current: Option<Current>,
}

impl Service {
    pub(crate) fn new(owners: SharedDevice, registry: &Arc<HostRegistry>) -> Self {
        let operations = Self::operations(&owners, registry);
        Self {
            owners,
            operations,
            current: None,
        }
    }

    fn operations(owners: &Owners, registry: &Arc<HostRegistry>) -> Option<Arc<Operations>> {
        if owners.recorder_operations.get().is_none() {
            let operations = Arc::new(Operations::new(registry.clone())?);
            let _ = owners.recorder_operations.set(operations);
        }
        let operations = owners.recorder_operations.get()?;
        Arc::ptr_eq(&operations.registry, registry).then(|| operations.clone())
    }

    /// Ordinary SDK completion establishes the exact original book/address
    /// selection. Retired graphs and replaced strong selections drop here.
    pub(crate) fn refresh(&mut self, registry: &Arc<HostRegistry>, address: u64) {
        if self.operations.is_none() {
            self.operations = Self::operations(&self.owners, registry);
        }
        let selected = guest_commands::cached_recorder(&self.owners.recorders, address);
        if let (Some(current), Some(selected)) = (&self.current, &selected)
            && current.address == address
            && Arc::ptr_eq(&current.owner, selected)
        {
            return;
        }
        if let Some(owner) = selected {
            self.current = Some(Current { address, owner });
        }
        // An unrelated callback does not revoke the last admitted recorder.
        // Keep only this original owner; its mutex and tombstone qualify use.
        // Finalize empties the buffer graph even while this capability survives.
    }

    pub(crate) fn operation(&self, address: u64) -> Option<&Bound> {
        let index = HostFnAddr::try_from_guest(GuestAddr::new(address))
            .ok()?
            .index() as usize;
        self.operations.as_ref()?.slots.get(index)?.as_ref()
    }

    pub(crate) fn record(&self, bound: &Bound, cpu: &mut cpu::Cpu) -> Result<(), Decline> {
        let current = self.current.as_ref().ok_or(Decline::NoCurrent)?;
        if current.address != cpu.x[0] {
            return Err(Decline::DifferentCurrent);
        }
        bound.operation.apply(&current.owner, &cpu.x)?;
        // Match dispatch's original logical call and PC. No SDK call is replayed
        // if the post-write scheduler proof expires after this commit.
        bound.original.record_call();
        cpu.pc = bound.original.address().get();
        Ok(())
    }
}
