//! Read consumed slots from original local owners and the incoming owner.
use super::{Mask, Registers, Slot, Stage, Value};
use crate::graphics::guest_commands::list::Context;
use crate::{
    fault::BootFault,
    graphics::{
        fault,
        guest_shaders::{BindingRead, BindingWrites, BufferOwners, Range},
    },
};
use std::{collections::BTreeMap, sync::Arc};
mod owners;
pub(in crate::graphics::guest_commands) use owners::BindingOwners;

#[derive(Clone, Copy)]
pub(in crate::graphics) struct BindingProjection<'a> {
    local: &'a [Context],
    owners: &'a owners::StageOwners,
    incoming: &'a Registers,
    values: &'a BTreeMap<u64, u64>,
    stage: usize,
}

impl<'a> BindingProjection<'a> {
    pub(in crate::graphics::guest_commands) fn new(
        owners: &'a BindingOwners,
        incoming: &'a Registers,
        values: &'a BTreeMap<u64, u64>,
        stage: usize,
    ) -> Self {
        Self {
            local: &owners.local,
            owners: owners.stage(stage),
            incoming,
            values,
            stage,
        }
    }

    fn owner(&self, slot: Slot) -> &'a Stage {
        self.owners
            .owner(slot)
            .map_or(&self.incoming.stages[self.stage], |index| {
                &self.local[index].registers.stages[self.stage]
            })
    }

    fn handle(&self, slot: Slot) -> Result<u64, BootFault> {
        match self.owner(slot).value(slot) {
            Value::Handle(value) => Ok(value),
            Value::Deferred(address) => self
                .values
                .get(&address)
                .copied()
                .ok_or_else(|| fault("missing submit-time NVN handle")),
            _ => unreachable!("typed descriptor binding"),
        }
    }
}

impl BindingRead for BindingProjection<'_> {
    fn buffer_owners(&self, consumed: u64) -> Option<BufferOwners<'_>> {
        let (local, inherited) = self.owners.buffer_routes(consumed);
        let mut owners = self.incoming.stages[self.stage]
            .bindings
            .inherited_buffers(inherited);
        owners.local = local;
        Some(owners)
    }

    fn writes(&self) -> Option<BindingWrites> {
        Some(
            self.owners
                .written(self.incoming.patch.writes[self.stage].as_deref()),
        )
    }

    fn uniform(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.owner(Slot::Uniform(slot)).bindings.ubo[slot])
    }
    fn storage(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.owner(Slot::Storage(slot)).bindings.ssbo[slot])
    }
    fn texture(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Texture(slot))
    }
    fn sampler(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Sampler(slot))
    }
    fn image(&self, slot: usize) -> Result<u64, BootFault> {
        self.handle(Slot::Image(slot))
    }
    fn root(&self, bank: usize, word: usize) -> Result<u32, BootFault> {
        Ok(self.owner(Slot::Constant(bank, word)).bindings.roots[bank][word])
    }
}

/// Compile the final explicit writes once; queue-state publication runs only
/// those instructions, without rewalking masks or merging transient Contexts.
pub(in crate::graphics::guest_commands) struct OutputBindings {
    local: Arc<Registers>,
    writes: Box<[(usize, Slot)]>,
}

impl OutputBindings {
    pub(in crate::graphics::guest_commands) fn new(local: Arc<Registers>) -> Self {
        let writes = local
            .patch
            .writes
            .iter()
            .enumerate()
            .flat_map(|(stage, mask)| {
                mask.iter()
                    .flat_map(move |mask| mask.slots().map(move |slot| (stage, slot)))
            })
            .collect();
        Self { local, writes }
    }

    pub(in crate::graphics::guest_commands) fn apply(
        &self,
        incoming: &Arc<Registers>,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Arc<Registers>, BootFault> {
        let mut out = incoming.clone();
        for &(stage, slot) in &self.writes {
            let value = match self.local.stages[stage].value(slot) {
                Value::Deferred(address) => Value::Handle(
                    *values
                        .get(&address)
                        .ok_or_else(|| fault("missing submit-time NVN handle"))?,
                ),
                value => value,
            };
            let written = out.patch.writes[stage]
                .as_ref()
                .is_some_and(|mask| mask.contains(slot));
            if !written || out.stages[stage].value(slot) != value {
                Arc::make_mut(&mut out).set(stage, slot, value);
            }
        }
        if let Some(pool) = &self.local.patch.texture_pool
            && incoming
                .patch
                .texture_pool
                .as_ref()
                .is_none_or(|current| current.identity() != pool.identity())
        {
            Arc::make_mut(&mut out).patch.texture_pool = Some(pool.clone());
        }
        if let Some(pool) = &self.local.patch.sampler_pool
            && incoming
                .patch
                .sampler_pool
                .as_ref()
                .is_none_or(|current| current.identity() != pool.identity())
        {
            Arc::make_mut(&mut out).patch.sampler_pool = Some(pool.clone());
        }
        Ok(out)
    }
}

impl Registers {
    /// Check only symbols selected by the original overlay. A later explicit
    /// write masks an earlier deferred value, even if that value is unavailable.
    pub(in crate::graphics::guest_commands) fn deferred_projection_addresses(
        owners: &[Context],
    ) -> Vec<u64> {
        let mut addresses = Vec::new();
        let active = std::array::from_fn::<_, 8, _>(|stage| {
            owners
                .iter()
                .any(|owner| owner.registers.stages[stage].deferred.is_some())
        });
        let mut overwritten = [Mask::EMPTY; 8];
        // Visit in reverse source order and restore the original order below.
        // One cumulative mask replaces a later-layer search for every symbol.
        for owner in owners.iter().rev() {
            for (stage, values) in owner.registers.stages.iter().enumerate().rev() {
                if !active[stage] {
                    continue;
                }
                if let Some(symbols) = &values.deferred {
                    for (slot, address) in symbols.iter().rev() {
                        if !overwritten[stage].contains(*slot) {
                            addresses.push(*address);
                        }
                    }
                }
                if let Some(writes) = &owner.registers.patch.writes[stage] {
                    overwritten[stage] = overwritten[stage].union(writes);
                }
            }
        }
        addresses.reverse();
        addresses
    }
}
