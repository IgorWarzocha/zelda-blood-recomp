//! Original sealed callback slots and the receiving callback's current recorder.
use super::{Owners, SharedDevice, guest_commands};
use compiled_guest::HostCallSlot;
use host_cb::{HostRegistry, RegisteredCall};
use std::sync::Arc;

pub(crate) use guest_commands::RecorderDecline as Decline;

pub(super) struct Operations {
    registry: Arc<HostRegistry>,
    slots: Box<[HostCallSlot]>,
    _recorders: Box<[guest_commands::ScalarOperation]>,
}

impl Operations {
    fn new(registry: Arc<HostRegistry>) -> Self {
        let calls = registry
            .retained_calls()
            .expect("host entry follows registry seal");
        let mut slots: Box<[_]> = calls
            .iter()
            .map(|slot| HostCallSlot {
                ordinary: std::ptr::from_ref(slot).expose_provenance() as u64,
                recorder: 0,
            })
            .collect();
        let (mut recorders, mut indices) = (Vec::new(), Vec::new());
        let mut candidates = 0;
        let mut policy_declines = 0;
        let mut identity_declines = 0;
        for (index, original) in calls.iter().enumerate() {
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
            indices.push(index);
            recorders.push(operation);
        }
        let recorders = recorders.into_boxed_slice();
        for (index, operation) in indices.into_iter().zip(recorders.iter()) {
            slots[index].recorder = std::ptr::from_ref(operation).expose_provenance() as u64;
        }
        eprintln!(
            "native.recorder_operations slots={} candidates={candidates} admitted={} policy_declines={policy_declines} identity_declines={identity_declines}",
            slots.len(),
            recorders.len(),
        );
        Self {
            registry,
            slots,
            _recorders: recorders,
        }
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
        let operations = owners
            .recorder_operations
            .get_or_init(|| Arc::new(Operations::new(registry.clone())));
        Arc::ptr_eq(&operations.registry, registry).then(|| operations.clone())
    }

    /// Ordinary SDK completion establishes the exact original book/address
    /// selection. Retired graphs and replaced strong selections drop here.
    pub(crate) fn refresh(&mut self, address: u64) {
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

    pub(crate) fn slots(&self) -> Option<&[HostCallSlot]> {
        Some(&self.operations.as_ref()?.slots)
    }

    /// # Safety
    /// The bridge supplies a typed row from this receiving service's table.
    pub(crate) unsafe fn record(
        &self,
        slot: HostCallSlot,
        cpu: &mut cpu::Cpu,
    ) -> Result<(), Decline> {
        let current = self.current.as_ref().ok_or(Decline::NoCurrent)?;
        if current.address != cpu.x[0] {
            return Err(Decline::DifferentCurrent);
        }
        let operation = unsafe {
            *std::ptr::with_exposed_provenance::<guest_commands::ScalarOperation>(
                slot.recorder as usize,
            )
        };
        operation.apply(&current.owner, &cpu.x)?;
        // Match dispatch's original logical call and PC. No SDK call is replayed
        // if the post-write scheduler proof expires after this commit.
        let original = unsafe {
            &*std::ptr::with_exposed_provenance::<RegisteredCall>(slot.ordinary as usize)
        };
        original.record_call();
        cpu.pc = original.address().get();
        Ok(())
    }
}
