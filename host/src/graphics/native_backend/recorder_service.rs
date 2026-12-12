//! Original sealed callback slots and the receiving callback's current recorder.
use super::{Owners, ProcMeta, SharedDevice, guest_commands, recording};
use compiled_guest::HostCallSlot;
use host_cb::{HostRegistry, RegisteredCall};
use std::sync::Arc;

pub(crate) use guest_commands::RecorderDecline as Decline;

pub(super) struct Operations {
    registry: Arc<HostRegistry>,
    slots: Box<[HostCallSlot]>,
    procedures: Box<[Option<&'static ProcMeta>]>,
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
        let mut procedures = vec![None; calls.len()].into_boxed_slice();
        let mut admitted = 0;
        let mut scalar = 0;
        let mut candidates = 0;
        let mut policy_declines = 0;
        let mut identity_declines = 0;
        for (index, original) in calls.iter().enumerate() {
            // register_procs installs the catalogue's original bare names.
            // The bootstrap's separate prefixed name is not its namespace.
            let name = original.name();
            let Some((meta, expected)) = crate::graphics::procs::original_proc(name) else {
                continue;
            };
            candidates += 1;
            if original.is_observer() || original.is_blocking() {
                policy_declines += 1;
                continue;
            }
            // The name chooses a candidate only. The actual immutable callback
            // must be the original SDK procedure, not an observer or redirect.
            if !std::ptr::fn_addr_eq(original.function(), expected) {
                identity_declines += 1;
                continue;
            }
            procedures[index] = Some(meta);
            admitted += 1;
            if let Some(operation) = &meta.scalar {
                slots[index].recorder = std::ptr::from_ref(operation).expose_provenance() as u64;
                scalar += 1;
            }
        }
        eprintln!(
            "native.recorder_operations slots={} candidates={candidates} admitted={admitted} scalar={scalar} policy_declines={policy_declines} identity_declines={identity_declines}",
            slots.len(),
        );
        Self {
            registry,
            slots,
            procedures,
        }
    }
}

/// Construct, refresh and drop only while the original host FP environment is
/// installed. The integer entry borrows its original strong owner in place.
pub(crate) struct Service {
    owners: SharedDevice,
    operations: Option<Arc<Operations>>,
    selection: recording::Selection,
}

impl Service {
    pub(crate) fn new(owners: SharedDevice, registry: &Arc<HostRegistry>) -> Self {
        let operations = Self::operations(&owners, registry);
        Self {
            owners,
            operations,
            selection: recording::Selection::default(),
        }
    }

    fn operations(owners: &Owners, registry: &Arc<HostRegistry>) -> Option<Arc<Operations>> {
        let operations = owners
            .recorder_operations
            .get_or_init(|| Arc::new(Operations::new(registry.clone())));
        Arc::ptr_eq(&operations.registry, registry).then(|| operations.clone())
    }

    // The resolved registration and the procedure row come from the same
    // sealed table. Only original SDK entries can borrow this selection.
    #[inline]
    pub(crate) fn invoke(&mut self, slot: &RegisteredCall, cpu: &mut cpu::Cpu) {
        let index = (slot.address().get() - host_cb::HOSTFN_BASE.get()) / host_cb::HOSTFN_STRIDE;
        if let Some(meta) = self
            .operations
            .as_ref()
            .and_then(|ops| ops.procedures[index as usize])
        {
            crate::graphics::run(cpu, |cpu| {
                super::invoke(meta, cpu, &self.owners, &mut self.selection)
            });
        } else {
            slot.invoke(cpu);
        }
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
        let owner = self.selection.owner(cpu.x[0])?;
        let operation = unsafe {
            *std::ptr::with_exposed_provenance::<guest_commands::ScalarOperation>(
                slot.recorder as usize,
            )
        };
        operation.apply(owner, &cpu.x)?;
        // Match dispatch's original logical call and PC. No SDK call is replayed
        // if the post-write scheduler proof expires after this commit.
        let original = unsafe {
            &*std::ptr::with_exposed_provenance::<RegisteredCall>(slot.ordinary as usize)
        };
        cpu.pc = original.address().get();
        Ok(())
    }
}
